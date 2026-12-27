"""Negative controls for the release gate. Never install or modify an MSI.

python -B installer/test_transaction.py path/to/candidate.msi
Requires msiinfo. Use a production MSI, not the deliberately failing Sandbox MSI.
"""
from copy import deepcopy
import json
from pathlib import Path
import sys

from check_upgrade import keyed, table, verify_transaction


def run(filename):
    seed = (
        dict(table(filename, 'LaunchCondition')), keyed(filename, 'InstallExecuteSequence'),
        keyed(filename, 'InstallUISequence'), keyed(filename, 'CustomAction'),
        dict(table(filename, 'Property')),
    )
    verify_transaction(*seed)
    tested = 0

    def reject(mutate):
        nonlocal tested
        candidate = deepcopy(seed)
        mutate(candidate)
        try:
            verify_transaction(*candidate)
        except RuntimeError:
            tested += 1
            return
        raise AssertionError('Accepted invalid guard or ordering')

    for condition in seed[0]:
        reject(lambda state: state[0].pop(condition))
        reject(lambda state: state[0].update({'1 OR ('+condition+')':state[0].pop(condition)}))
    for flag in ('ALLUSERS', 'RollbackDisabled', 'DISABLEROLLBACK'):
        reject(lambda state: state[4].update({flag:'1'}))
    for section in (1, 2):
        for key in ('FindRelatedProducts', 'AppSearch', 'LaunchConditions', 'RestorePath', 'CostFinalize'):
            reject(lambda state: state[section].pop(key))
            reject(lambda state: state[section][key].__setitem__(0, '0'))
            reject(lambda state: state[section][key].__setitem__(1, '0'))
        reject(lambda state: state[section].update({'DisableRollback':['','101']}))
    for key in ('InstallValidate', 'GetExpectedRun', 'SelectOwnedRun', 'InstallInitialize',
                'RemoveExistingProducts', 'ProcessComponents', 'RemoveRegistryValues', 'RemoveFiles',
                'InstallFiles', 'WriteRegistryValues', 'InstallFinalize'):
        reject(lambda state: state[1].pop(key))
        for seq in ('1','1500','6601'):
            if key == 'InstallInitialize' and seq == '1500' or key == 'InstallFinalize' and seq == '6601':
                continue
            reject(lambda state: state[1][key].__setitem__(1, seq))
    for condition in ('','PERCHOLDPRODUCTS','Installed','PERCHNEWPRODUCTS'):
        reject(lambda state: state[1]['RemoveExistingProducts'].__setitem__(0, condition))
    reject(lambda state: state[1].update({'EarlyAction':['','1501']}))
    reject(lambda state: state[2].update({'RemoveExistingProducts':['','1100']}))
    reject(lambda state: state[3].update({'FaultAfterRemove':['19','','Intentional failure']}))
    for key in seed[3]:
        reject(lambda state: state[3][key].__setitem__(1, 'DISABLEROLLBACK'))
    print(json.dumps(dict(version=seed[4]['ProductVersion'], unmodified_passed=True,
                          modified_tables_rejected=tested, installed=False)))


if __name__ == '__main__':
    run(Path(sys.argv[1]))

