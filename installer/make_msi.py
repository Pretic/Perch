#!/usr/bin/env python3
"""Build and verify Perch per-user MSI with wixl and msitools.

Run: python installer/make_msi.py <staged directory> <out.msi>
Requires Python 3.9+, wixl + msitools 0.106. No network at build or install.
Components have stable, per-path identities within this product family.
"""
import hashlib
import os
import re
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import uuid
import xml.etree.ElementTree as ET

PRODUCT_CODE = '{AC555D9F-E794-4767-9CAE-BC1BF9A182FE}'
UPGRADE_CODE = '{E3CDF48D-9DE1-4D8E-A8B4-5B08C4C4EBDF}'
VERSION = '1.0.1'
REG = r'Software\Perch\Installer'
RUN = r'Software\Microsoft\Windows\CurrentVersion\Run'
EXE = 'Perch.exe'
ICON = Path(__file__).resolve().parents[1] / 'perch' / 'brand.ico'
ARP_ICON = 'Perch.ico'
INSTALL_DIR = 'INSTALLFOLDER'
FEATURE = 'PerchCore'
SECURE = ('DESKTOPSHORTCUT;PERCHLINKSTATE;INSTALLFOLDER;PERCHINSTALLDIR;PERCHTRAY;'
          'PERCHOLDPRODUCTS;PERCHNEWPRODUCTS;PERCHEXPECTEDPRODUCT;PERCHCORE')
DESKTOP_CONDITION = (
    '((Installed OR PERCHOLDPRODUCTS) AND PERCHLINKSTATE = "#1") OR '
    '(NOT Installed AND NOT PERCHOLDPRODUCTS AND (NOT DESKTOPSHORTCUT OR DESKTOPSHORTCUT = "1"))'
)
RUN_OPERATION = '(REMOVE="ALL" AND NOT UPGRADINGPRODUCTCODE) OR (NOT Installed AND PERCHOLDPRODUCTS)'
MSI = 'app.msi'


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as f:
        for buf in iter(lambda: f.read(1024*1024), b''):
            h.update(buf)
    return h.digest()


def guid(name):
    return '{' + str(uuid.uuid5(uuid.UUID(UPGRADE_CODE), name.casefold())).upper() + '}'


def symbol(prefix, name):
    return prefix + hashlib.sha256(name.casefold().encode()).hexdigest()[:24]


def msi_filename(part):
    """Supply a deterministic DOS alias for names outside the 8.3 syntax."""
    if re.fullmatch(r'[A-Za-z0-9_-]{1,8}(?:\.[A-Za-z0-9_-]{1,3})?', part):
        return part
    stem = 'P' + hashlib.sha256(part.casefold().encode()).hexdigest()[:7].upper()
    ext = re.sub('[^A-Za-z0-9]', '', Path(part).suffix)[:3].upper()
    return stem + ('.' + ext if ext else '') + '|' + part


def validate(part):
    check(part != '' and part not in ('.', '..') and part[-1] not in ' .'
          and not any(ord(c) < 32 or c in r'<>:"/\|?*' for c in part), 'Invalid filename: ' + part)
    check(part == part.encode('cp936').decode('cp936'), 'Filename must round-trip in CP936: ' + part)
    check(part.lower() not in ('data','models','perch-bench','perch-monitor-data','perch-index','.git','summary.txt','samples.csv','profile-v1.json','profile-v2.json')
          and not re.fullmatch(r'data-v[0-9]+',part,re.I)
          and not part.lower().endswith(('.sqlite','.sqlite3','.db','.gguf','.onnx','.traineddata','.safetensors','.pt','.pth','.ggml','.pdmodel','.pdiparams','.ort','.zip'))
          and not part.lower().startswith(('catalog.sqlite3','disclosure-v1.sqlite3','.perch-','perch-measure-')),
          'User data may not be packaged: ' + part)


def verify_payload(files, setup):
    for member in files:
        if member.lower().endswith(('.exe', '.dll')):
            check(member in {EXE, 'WebView2Loader.dll', 'runtime/pdfium.dll'},
                  'Unexpected executable in the installation: ' + member)
        check(not member.lower().endswith(('.cmd', '.bat', '.ps1', '.vbs', '.py', '.sh')),
              'Development scripts do not belong in the installed package: ' + member)
        check(not re.fullmatch(r'(msvcp|vcruntime|concrt|vcomp|mfc|vcamp|vccorlib)\d+[^/]*\.dll',
                               Path(member).name, re.I),
              'Visual C++ libraries must be installed separately: ' + member)
    required = [EXE, 'Perch.installed', 'SHA256SUMS.txt', 'WebView2Loader.dll',
                'runtime/pdfium.dll', 'Icons/Mint.ico',
                'Icons/Night.ico', 'Icons/Neon.ico', 'Icons/Cloud.ico',
                'LICENSE', 'licenses/Perch-MIT.txt', 'licenses/Original-MIT.txt',
                'licenses/WebView2-LICENSE.txt', 'licenses/WebView2-NOTICE.txt',
                'licenses/Rust-Dependencies.txt', 'runtime/pdfium-licenses/LICENSE']
    if any(member.casefold().startswith('runtime/tesseract/') for member in files):
        required.extend(['runtime/tesseract/tesseract.exe', 'runtime/tesseract/tesseract55.dll',
                         'runtime/tesseract/NOTICE.txt', 'runtime/tesseract/tessdata/LICENSE-tessdata_fast',
                         'runtime/tesseract/leptonica-1.87.0.dll'])
    for member in required:
        check(member in files and files[member].stat().st_size > 0, 'Missing or empty file: ' + member)
    if 'runtime/llama-server.exe' in files:
        check('runtime/LICENSE-llama.cpp.txt' in files, 'Missing llama.cpp license')
    for name in required:
        if name == 'LICENSE' or name.startswith('licenses/'):
            source = setup.parent / ('' if name == 'LICENSE' else 'perch') / name
            check(files[name].read_bytes() == source.read_bytes(), 'Mismatched notice: ' + name)


def build(payload, out):
    setup = Path(__file__).resolve().parent
    rust = (setup/'upgrade.rs').read_text(encoding='utf-8')
    check(f'const PRODUCT: &str = "{PRODUCT_CODE}"' in rust and
          f'const FAMILY: &str = "{UPGRADE_CODE}"' in rust and
          re.search(r'(?m)^version\s*=\s*"' + re.escape(VERSION) + r'"\s*$',
                    (setup/'Cargo.toml').read_text(encoding='utf-8')),
          'Setup and MSI product metadata must agree')
    payload = payload.resolve(strict=True)
    out = out.resolve()
    files = {}
    aliases = set()
    check(payload.is_dir() and payload not in out.parents, 'Place the output outside the staged application.')
    for path in sorted(payload.rglob('*')):
        check(not path.is_symlink(), 'Unexpected symlink: ' + str(path))
        validate(path.name)
        alias = msi_filename(path.name).split('|')[0]
        k = (path.parent / alias).as_posix().casefold()
        check(k not in aliases, 'Duplicate DOS alias: ' + alias)
        aliases.add(k)
        if path.is_dir():
            continue
        check(path.is_file(), 'Not a regular file: ' + str(path))
        files[path.relative_to(payload).as_posix()] = path
    check(len({p.casefold() for p in files}) == len(files), 'Duplicate case-insensitive path')
    verify_payload(files, setup)
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='perch-msi-', dir=out.parent) as tmp:
        temp = Path(tmp)
        def run(*args):
            r = subprocess.run(list(args), cwd=temp, stdout=subprocess.PIPE, check=True)
            return r.stdout

        # Only the temporary WiX names are ASCII. msitools 0.106 needs an
        # explicit database code page BEFORE importing any Chinese file names.
        root = ET.Element('Wix', xmlns='http://schemas.microsoft.com/wix/2006/wi')
        add = ET.SubElement
        product = add(root, 'Product', Id=PRODUCT_CODE[1:-1], UpgradeCode=UPGRADE_CODE[1:-1],
                      Name='Perch', Manufacturer='Pre by LINUX DO', Version=VERSION, Language='2052', Codepage='936')
        add(product, 'Package', InstallerVersion='500', Compressed='yes', InstallScope='perUser')
        add(product, 'Media', Id='1', Cabinet='perch.cab', EmbedCab='yes')
        # Windows Installer caches the stream under its Icon.Name. Uninstallers
        # that load *.exe as PE resources cannot extract icons from a raw ICO
        # renamed to *.exe. Use an actual ICO for the product registration.
        shutil.copyfile(ICON, temp / ARP_ICON)
        add(product, 'Icon', Id=ARP_ICON, SourceFile=ARP_ICON)
        for key, value in {
            'ARPPRODUCTICON':ARP_ICON, 'ARPNOMODIFY':'1',
            'SecureCustomProperties':SECURE,
            'PerchStartupKey':REG+r'\StartupMarker',
        }.items():
            add(product, 'Property', Id=key, Value=value)
        target = add(product, 'Directory', Id='TARGETDIR', Name='SourceDir')
        local = add(target, 'Directory', Id='LocalAppDataFolder')
        progs = add(local, 'Directory', Id='PerchPrograms', Name='Programs')
        folders = {'.':add(progs, 'Directory', Id=INSTALL_DIR, Name='Perch')}
        folder_names = {INSTALL_DIR:'Perch'}
        feat = add(product, 'Feature', Id=FEATURE, Title='Perch', Level='1')
        names = {}
        for rel, src in files.items():
            parent = Path('.')
            for part in Path(rel).parent.parts:
                base = folders[parent.as_posix()]
                parent /= part
                key = parent.as_posix()
                if key not in folders:
                    did = symbol('Dir', key)
                    folders[key] = add(base,'Directory',Id=did,Name=did)
                    folder_names[did] = part
            fid = 'PerchExe' if rel == EXE else symbol('F', rel)
            cid = 'C'+fid
            node = add(folders[parent.as_posix()], 'Component', Id=cid, Guid=guid('file/'+rel)[1:-1], Win64='yes')
            shutil.copyfile(src, temp / fid)
            add(node, 'File', Id=fid, Name=fid, Source=fid, KeyPath='yes')
            add(feat, 'ComponentRef', Id=cid)
            names[fid] = src.name
        ET.ElementTree(root).write(temp/'app.wxs',encoding='UTF-8',xml_declaration=True)
        run('wixl','-a','x64','-o',MSI,'app.wxs')
        (temp/'cp.idt').write_bytes(b'\r\n\r\n936\t_ForceCodepage\r\n')
        run('msibuild',MSI,'-i','cp.idt','-s','Perch','Perch','x64;2052')

        def export(name):
            return [s.split('\t') for s in run('msiinfo','export',MSI,name).decode('utf-8').splitlines()]
        headers, tables = {}, {}
        for t in ('File','Directory','Component','FeatureComponents','Registry','Shortcut','RemoveFile',
                  'Upgrade','LaunchCondition','CustomAction','AppSearch','RegLocator',
                  'InstallUISequence','InstallExecuteSequence'):
            contents = export(t)
            headers[t], tables[t] = contents[:3], contents[3:]
        for row in tables['File']:
            row[2] = msi_filename(names[row[0]])
        for row in tables['Directory']:
            if row[0] in folder_names:
                row[2] = msi_filename(folder_names[row[0]])
        for did in ('ProgramMenuFolder','DesktopFolder'):
            tables['Directory'].append([did,'TARGETDIR','.'])

        # Per-user components must use HKCU key paths. Never register the
        # portable application's data or its startup value in this package.
        for row in tables['Component']:
            cid = row[0]
            row[3],row[5] = 260,'Reg'+cid
            tables['Registry'].append(['Reg'+cid,1,REG+r'\Files',cid,'#1',cid])
        for name, did, desktop in [('StartLink','ProgramMenuFolder',False),('DesktopLink','DesktopFolder',True)]:
            tables['Component'].append([name,guid('link/'+name),did,324 if desktop else 260,
                                        DESKTOP_CONDITION if desktop else '', 'Reg'+name])
            tables['Registry'].append(['Reg'+name,1,REG,name,'#1',name])
            tables['FeatureComponents'].append([FEATURE,name])
            # Non-advertised links inherit the target executable's first icon.
            # The installed app can switch the links to its other theme groups.
            tables['Shortcut'].append([name,did,'Perch',name,'[#PerchExe]','','Perch · 本地文档检索','',
                                       '','',1,INSTALL_DIR,'','','',''])
        for did in folder_names:
            # Null FileName only removes empty folders. No recursive delete.
            tables['RemoveFile'].append(['Empty'+did,'CPerchExe','',did,2])

        # Save the resolved directory separately from the user catalogue.
        # During maintenance, AppSearch runs before CostFinalize.
        # InstallDir is the directory-valued MSI property with a trailing slash.
        # OwnedRun stays under a private marker unless the user's current
        # tray value is an exact match for the location being removed.
        # All actions are declarative type 51, with no custom executable code.
        tables['Registry'] += [
            ['InstallDir',1,REG,'InstallDir','[INSTALLFOLDER]','CPerchExe'],
            ['OwnedRun',1,'[PerchStartupKey]','Perch.Desktop','"[INSTALLFOLDER]Perch.exe" --tray','CPerchExe'],
            ['DropMarker',1,REG+r'\StartupMarker','-','','CPerchExe'],
        ]
        tables['RegLocator'].append(['RegisteredTray',1,RUN,'Perch.Desktop',18])
        tables['AppSearch'].append(['PERCHTRAY','RegisteredTray'])
        tables['RegLocator'].append(['RegisteredDesktop',1,REG,'DesktopLink',18])
        tables['AppSearch'].append(['PERCHLINKSTATE','RegisteredDesktop'])
        tables['RegLocator'].append(['RegisteredPath',1,REG,'InstallDir',18])
        tables['AppSearch'].append(['PERCHINSTALLDIR','RegisteredPath'])
        tables['RegLocator'].append(['RegisteredCore',1,REG+r'\Files','CPerchExe',18])
        tables['AppSearch'].append(['PERCHCORE','RegisteredCore'])
        tables['CustomAction'] += [
            ['RestorePath',51,INSTALL_DIR,'[PERCHINSTALLDIR]',''],
            ['RememberPath',51,'ARPINSTALLLOCATION','[INSTALLFOLDER]',''],
            ['GetExpectedRun',51,'PerchExpectedRun','"[INSTALLFOLDER]Perch.exe" --tray',''],
            ['SelectOwnedRun',51,'PerchStartupKey',RUN,''],
        ]

        # VersionMax is exclusive. OnlyDetect | VersionMinInclusive protects
        # newer releases and differently coded builds of the same version.
        tables['Upgrade'] += [
            [UPGRADE_CODE,'',VERSION,'',0,'','PERCHOLDPRODUCTS'],
            [UPGRADE_CODE,VERSION,'','',2 | 256,'','PERCHNEWPRODUCTS'],
        ]
        tables['LaunchCondition'] += [
            ['Installed OR NOT PERCHNEWPRODUCTS','已安装相同或更高版本的 Perch，无法覆盖。'],
            ['Installed OR NOT (PERCHOLDPRODUCTS >< ";")','检测到多个 Perch 安装，请检查重复记录。'],
            ['Installed OR PERCHOLDPRODUCTS OR (NOT PERCHINSTALLDIR AND NOT PERCHCORE)',
             '未能确认已有 Perch 安装的归属。请使用原版本安装包修复。'],
            ['Installed OR NOT PERCHOLDPRODUCTS OR (PERCHINSTALLDIR AND PERCHCORE = "#1")',
             '原安装记录不完整。请先使用原版本安装包修复。'],
            ['NOT PERCHEXPECTEDPRODUCT OR (PERCHOLDPRODUCTS AND PERCHOLDPRODUCTS ~= PERCHEXPECTEDPRODUCT)',
             '待升级的版本已发生变化。请重新打开安装程序。'],
            ['NOT PERCHOLDPRODUCTS OR (NOT RollbackDisabled AND NOT DISABLEROLLBACK)',
             '升级需要 Windows Installer 回滚功能。请检查系统策略。'],
            ['Installed OR NOT ALLUSERS','仅支持为当前用户安装 Perch。'],
            ['Installed OR VersionNT64','请使用 64 位 Windows。'],
        ]
        for table in ('InstallUISequence','InstallExecuteSequence'):
            sequence = tables[table]
            for action,number in [('FindRelatedProducts',25),('AppSearch',50),('LaunchConditions',100)]:
                sequence.append([action,'',number])
            sequence.append(['RestorePath','(Installed OR PERCHOLDPRODUCTS) AND PERCHINSTALLDIR',795])
        # Restore only a startup value that belongs to this installation.
        # Schedule removal INSIDE the transaction, before ProcessComponents.
        tables['InstallExecuteSequence'] += [
            ['RememberPath','NOT (REMOVE="ALL")',1010],
            ['GetExpectedRun',RUN_OPERATION,1421],
            ['SelectOwnedRun',f'({RUN_OPERATION}) AND PERCHTRAY AND PERCHTRAY ~= PerchExpectedRun',1422],
            ['RemoveExistingProducts','NOT Installed AND PERCHOLDPRODUCTS',1501],
            ['RemoveRegistryValues','',2600],['RemoveShortcuts','',3200],
            ['RemoveFolders','',3600],['CreateFolders','',3700],
            ['CreateShortcuts','',4500],['WriteRegistryValues','',5000],
        ]

        # msibuild IDT text uses UTF-8. The resulting MSI string pool uses
        # code page 936, with the same language in the SummaryInformation.
        args = ['msibuild',MSI]
        for table,rows in tables.items():
            body = []
            for row in headers[table]+rows:
                check(len(row)==len(headers[table][0]) or row is headers[table][2],table+' column count')
                body.append('\t'.join(map(str,row)))
            (temp/(table+'.idt')).write_bytes(('\r\n'.join(body)+'\r\n').encode('utf-8'))
            args += ['-i', table+'.idt']
        run(*args)

        # Validate tables, code page, launcher icon and uncompressed bytes
        # before replacing the requested output.
        for name, rows in tables.items():
            check(sorted(export(name)[3:])==sorted([list(map(str,row)) for row in rows]), 'MSI table changed: '+name)
        props = dict(export('Property')[3:])
        check(props['ProductCode']==PRODUCT_CODE and props['UpgradeCode']==UPGRADE_CODE and
              props['ProductVersion']==VERSION and props['ProductLanguage']=='2052' and not props.get('ALLUSERS'),
              'MSI product metadata mismatch')
        check(set(SECURE.split(';')) <= set(props['SecureCustomProperties'].split(';')),
              'Upgrade properties must survive MSI handoff')
        order={row[0]:int(row[2]) for row in tables['InstallExecuteSequence']}
        check(order['AppSearch'] < order['RestorePath'] < order['CostFinalize'] < order['RememberPath'] < order['RegisterProduct'],
              'Incorrect installation location sequencing')
        for table in ('InstallUISequence','InstallExecuteSequence'):
            seq = {row[0]:int(row[2]) for row in tables[table]}
            check(seq['FindRelatedProducts'] < seq['AppSearch'] < seq['LaunchConditions']
                  < seq['RestorePath'] < seq['CostInitialize'], 'Incorrect upgrade discovery order')
        check(len(tables['Upgrade']) == 2 and
              tables['Upgrade'][0] == [UPGRADE_CODE,'',VERSION,'',0,'','PERCHOLDPRODUCTS'] and
              tables['Upgrade'][1] == [UPGRADE_CODE,VERSION,'','',258,'','PERCHNEWPRODUCTS'],
              'Only earlier products of this family may be removed')
        check(order['InstallValidate'] < order['GetExpectedRun'] < order['SelectOwnedRun']
              < order['InstallInitialize'] < order['RemoveExistingProducts'] < order['ProcessComponents']
              < order['RemoveRegistryValues'] < order['WriteRegistryValues'] < order['InstallFinalize'],
              'Incorrect upgrade transaction sequence')
        check(all(len(name.encode('utf-16le'))//2+196+1 < 260 for name in files), 'Recheck destination length bound')
        summary = dict(export('_SummaryInformation')[3:])
        check(summary['7']=='x64;2052' and int(summary['15'])==10, 'Not a per-user x64 MSI')
        check(b'936\t_ForceCodepage' in run('msiinfo','export',MSI,'_ForceCodepage'), 'MSI code page')
        arp = props.get('ARPPRODUCTICON', '')
        check(arp == ARP_ICON and arp.lower().endswith('.ico') and
              [row[0] for row in export('Icon')[3:]] == [arp],
              'Missing or incorrectly named MSI product icon')
        icon_bytes = run('msiinfo','extract',MSI,'Icon.' + arp)
        check(icon_bytes.startswith(b'\x00\x00\x01\x00') and icon_bytes == ICON.read_bytes(),
              'MSI product icon is not the expected ICO')
        check(len(tables['Shortcut']) == 2 and all(row[4] == '[#PerchExe]' and row[8:10] == ['','']
              for row in tables['Shortcut']), 'Shortcuts must use the target executable icon')
        run('msiextract','-C','extract',MSI)
        extracted = temp/'extract'/'Programs'/'Perch'
        got = {p.relative_to(extracted).as_posix():p for p in extracted.rglob('*') if p.is_file()}
        check(got.keys()==files.keys(),'MSI files mismatch: '+str(sorted(got.keys() ^ files.keys())))
        for rel,path in files.items():
            check(digest(got[rel])==digest(path),'MSI bytes mismatch: '+rel)
        run(sys.executable, '-B', str(ICON.parent/'qa'/'check_icon.py'), '101='+str(ICON), str(got[EXE]))
        os.replace(temp/MSI,out)
        print('OK',out,VERSION,PRODUCT_CODE,len(files),'files, SHA256',digest(out).hex())


if __name__=='__main__':
    if len(sys.argv)!=3:
        raise SystemExit('Usage: python make_msi.py <payload-directory> <output.msi>')
    build(Path(sys.argv[1]),Path(sys.argv[2]))
