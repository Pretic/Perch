"""Compare two real MSI databases without running either installer.

python installer/check_upgrade.py previous.msi candidate.msi
For a release with a lower or equal version number use --expect-blocked.
Requires msiinfo from msitools. A Windows VM is still needed to test rollback.
"""
from pathlib import Path
import subprocess
import argparse


def check(ok, message):
    if not ok:
        raise RuntimeError(message)


def table(package, name):
    output = subprocess.check_output(['msiinfo', 'export', str(package), name])
    return [s.split('\t') for s in output.decode('utf-8').splitlines()[3:]]


def keyed(package, name):
    return {key: fields for key, *fields in table(package, name)}


def version(text):
    parts = tuple(map(int, text.split('.')))
    check(len(parts) == 3, 'Expected a three-part ProductVersion')
    return parts


def verify_transaction(guards, execute, ui, actions, properties):
    """Check exact rollback guards and ordering, including silent setup."""
    required = {
        'Installed OR NOT PERCHNEWPRODUCTS',
        'Installed OR NOT (PERCHOLDPRODUCTS >< ";")',
        'Installed OR PERCHOLDPRODUCTS OR (NOT PERCHINSTALLDIR AND NOT PERCHCORE)',
        'Installed OR NOT PERCHOLDPRODUCTS OR (PERCHINSTALLDIR AND PERCHCORE = "#1")',
        'NOT PERCHEXPECTEDPRODUCT OR (PERCHOLDPRODUCTS AND PERCHOLDPRODUCTS ~= PERCHEXPECTEDPRODUCT)',
        'NOT PERCHOLDPRODUCTS OR (NOT RollbackDisabled AND NOT DISABLEROLLBACK)',
        'Installed OR NOT ALLUSERS',
        'Installed OR VersionNT64',
    }
    check(required.issubset(guards), 'Missing or modified rollback/identity guard')
    check(not any(p in properties for p in ('DISABLEROLLBACK', 'RollbackDisabled', 'ALLUSERS')),
          'Unexpected rollback or installation scope override')
    for sequence in (ui, execute):
        for k in ('FindRelatedProducts', 'AppSearch', 'LaunchConditions', 'CostFinalize'):
            check(k in sequence and not sequence[k][0], 'Missing or conditional ' + k)
        check('RestorePath' in sequence and sequence['RestorePath'][0] ==
              '(Installed OR PERCHOLDPRODUCTS) AND PERCHINSTALLDIR', 'Installation path guard')
        order = [int(sequence[k][1]) for k in (
            'FindRelatedProducts', 'AppSearch', 'LaunchConditions', 'RestorePath', 'CostFinalize')]
        check(0 < order[0] and order == sorted(set(order)), 'Launch condition sequence')
        check('DisableRollback' not in sequence, 'Unexpected rollback override')
    check('RemoveExistingProducts' not in ui, 'Early removal in UI sequence')
    check('RemoveExistingProducts' in execute and execute['RemoveExistingProducts'][0] ==
          'NOT Installed AND PERCHOLDPRODUCTS', 'Unexpected removal scope')
    for k in ('InstallValidate', 'InstallInitialize', 'ProcessComponents', 'InstallFiles',
              'WriteRegistryValues', 'InstallFinalize'):
        check(k in execute and not execute[k][0], 'Conditional installation action ' + k)
    flow = ('CostFinalize', 'InstallValidate', 'GetExpectedRun', 'SelectOwnedRun',
            'InstallInitialize', 'RemoveExistingProducts', 'ProcessComponents',
            'RemoveRegistryValues', 'RemoveFiles', 'InstallFiles', 'WriteRegistryValues',
            'InstallFinalize')
    check(set(flow).issubset(execute), 'Missing transaction step')
    values = [int(execute[k][1]) for k in flow]
    check(values == sorted(set(values)), 'Invalid installation transaction ordering')
    start, removal = (int(execute[k][1]) for k in ('InstallInitialize', 'RemoveExistingProducts'))
    check(all(int(row[1]) < start or int(row[1]) > removal
              for k, row in execute.items() if k not in ('InstallInitialize', 'RemoveExistingProducts')),
          'Old product removal must be the first step inside the transaction')
    check(set(actions) == {'RestorePath', 'RememberPath', 'GetExpectedRun', 'SelectOwnedRun'}
          and all(a[0] == '51' and a[1] not in ('DISABLEROLLBACK', 'RollbackDisabled') for a in actions.values()),
          'Production package contains an unexpected custom action')


def verify(previous, candidate, *, expect_blocked=False):
    old, new = (dict(table(package, 'Property')) for package in (previous, candidate))
    family = old['UpgradeCode']
    check(old['ProductName'] == new['ProductName'] == 'Perch', 'Unexpected product')
    check(family == new['UpgradeCode'] and old['ProductCode'] != new['ProductCode'],
          'A major upgrade requires the same family and a different ProductCode')
    check((version(old['ProductVersion']) >= version(new['ProductVersion'])) == expect_blocked,
          'Use --expect-blocked only when the first product version is equal to or higher than the candidate')
    packages = set()
    for package, props in [(previous, old), (candidate, new)]:
        summary = dict(table(package, '_SummaryInformation'))
        code = summary.get('9', '').strip().upper()
        check(code and code not in packages, 'PackageCode must be present and distinct per MSI')
        packages.add(code)
        check(not props.get('ALLUSERS') and summary['15'] == '10' and
              summary['7'] == 'x64;' + props['ProductLanguage'], 'MSI scope or language mismatch')
        check(all(row[2] == '' and row[4] == '2' for row in table(package, 'RemoveFile')),
              'RemoveFile entries may only prune empty folders on removal')
        check(keyed(package, 'CustomAction')['RememberPath'][1:3] ==
              ['ARPINSTALLLOCATION', '[INSTALLFOLDER]'], 'MSI must record the actual installation location')

    # Verify the new package can discover exactly the values that the old
    # package actually wrote. These names are the migration contract.
    legacy = keyed(previous, 'Registry')
    locators = keyed(candidate, 'RegLocator')
    searches = dict(table(candidate, 'AppSearch'))
    for row, prop, value in [('InstallDir', 'PERCHINSTALLDIR', '[INSTALLFOLDER]'),
                             ('RegCPerchExe', 'PERCHCORE', '#1'),
                             ('RegDesktopLink', 'PERCHLINKSTATE', '#1')]:
        root, key, name, stored, _ = legacy[row]
        check(root == '1' and stored == value and locators[searches[prop]] == [root, key, name, '18'],
              'Cannot read prior HKCU setting ' + row)
    actions = keyed(candidate, 'CustomAction')
    run = actions['SelectOwnedRun'][2]
    check(locators[searches['PERCHTRAY']] == ['1', run, legacy['OwnedRun'][2], '18'] and
          legacy['OwnedRun'][3] == actions['GetExpectedRun'][2] and
          legacy['OwnedRun'] == keyed(candidate, 'Registry')['OwnedRun'], 'Startup command mismatch')

    # Equivalent boundaries to FindRelatedProducts for this family's
    # language-independent ranges. Never remove a peer or a newer release.
    rows = table(candidate, 'Upgrade')
    secure = set(new['SecureCustomProperties'].split(';'))
    for code, minimum, maximum, language, flags, remove, prop in rows:
        check(code == family and not language and not remove and prop in secure and not int(flags) & 4,
              'Unexpected upgrade target, removal policy or insecure handoff')

    def matches(v):
        result = []
        for _, minimum, maximum, _, flags, _, prop in rows:
            flags = int(flags)
            if minimum and (v < version(minimum) or (v == version(minimum) and not flags & 256)):
                continue
            if maximum and (v > version(maximum) or (v == version(maximum) and not flags & 512)):
                continue
            result.append((prop, bool(flags & 2)))
        return result

    current = version(new['ProductVersion'])
    expected = ('PERCHNEWPRODUCTS', True) if expect_blocked else ('PERCHOLDPRODUCTS', False)
    check(matches(version(old['ProductVersion'])) == [expected],
          'Unexpected MSI detection or removal scope for supplied product')
    for v in [current, (current[0], current[1], current[2] + 1), (current[0] + 1, 0, 0)]:
        check(matches(v) == [('PERCHNEWPRODUCTS', True)], 'Same or newer product could be removed')
    seq = keyed(candidate, 'InstallExecuteSequence')
    verify_transaction(dict(table(candidate, 'LaunchCondition')), seq,
                       keyed(candidate, 'InstallUISequence'), actions, new)
    check('PERCHOLDPRODUCTS' in seq['RestorePath'][0] and
          'PERCHTRAY ~= PerchExpectedRun' in seq['SelectOwnedRun'][0] and
          'PERCHLINKSTATE' in keyed(candidate, 'Component')['DesktopLink'][3],
          'Missing installation preference migration')
    print('PASS MSI metadata', 'blocked' if expect_blocked else 'upgrade',
          old['ProductVersion'], '->', new['ProductVersion'], old['ProductCode'])


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--expect-blocked', action='store_true',
                        help='require detection without replacement for same/newer products')
    parser.add_argument('previous', type=Path)
    parser.add_argument('candidate', type=Path)
    args = parser.parse_args()
    verify(args.previous, args.candidate, expect_blocked=args.expect_blocked)
