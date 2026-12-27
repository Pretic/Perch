"""Check output of package_release.py against this source tree. No execution of binaries."""
import argparse
from hashlib import sha256
from pathlib import Path
import re
import struct
import sys
from zipfile import ZipFile
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from package_release import prefix, check_desktop_image, entries, app, root

def check(ok, where):
    if not ok:
        raise ValueError(f"Release check failed: {where}")

def check_pe(image, label):
    import tomllib
    author, = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["workspace"]["package"]["authors"]
    check((author + "\0").encode("utf-16-le") in image, label + " missing author")
    check(image[:2] == b'MZ', label)
    pos = struct.unpack_from('<I', image, 60)[0]
    check(image[pos:pos+6] == b'PE\x00\x00\x64\x86', label + ' x64')
    check(struct.unpack_from('<H', image, pos+24)[0] == 0x20b, label + ' PE32+')
    check(struct.unpack_from('<H', image, pos+92)[0] == 2, label + ' GUI')
    major, minor, patch = map(int, re.findall(r'\d+', prefix))
    signature = struct.pack('<IIII', 0xfeef04bd, 0x10000, (major<<16)+minor, patch<<16)
    check(signature in image, label + ' PE version')

def check_names(z):
    names = z.namelist()
    check(len(set(n.casefold() for n in names)) == len(names), 'duplicate filenames')
    check(all('\\' not in n and ':' not in n and not set(n.split('/')) & {'', '.', '..'} for n in names), 'relative paths')
    check(not z.testzip(), 'zip CRC')
    return set(names)

def check_manifest(z, folder):
    manifest = folder + 'SHA256SUMS.txt'
    files = check_names(z) - {manifest}
    for row in z.read(manifest).decode('utf-8-sig').splitlines():
        h, name = row.split('  ',1)
        member = folder+name
        check(member in files and sha256(z.read(member)).hexdigest() == h, name)
        check(Path(name).suffix.lower() not in ('.ps1','.bat','.cmd','.vbs','.py','.sh','.js','.html','.sqlite','.db','.log','.gguf','.traineddata'),name)
        files.remove(member)
    check(not files, 'unlisted files')

def verify(dest):
    def artifact(suffix):
        return dest / (prefix + suffix)
    allowed = {artifact(s) for s in ('-Portable-x64.zip', '-GitHub-Source.zip', '-Rust-Source.zip')}
    check(set(dest.glob(prefix+'-*.zip')) == allowed, 'unexpected or missing release archive')
    image = artifact('-Setup-x64.exe').read_bytes()
    check_pe(image,'Setup')
    msi = artifact('.msi')
    if msi.is_file():
        check(msi.stat().st_size>0 and msi.read_bytes() in image, 'embedded MSI')
    with ZipFile(artifact('-Portable-x64.zip')) as z:
        folder = prefix+'/'
        check_manifest(z, folder)
        check(not any(n.lower().endswith('.installed') for n in z.namelist()), 'portable mode')
        data=z.read(folder+'Perch.exe')
        check_pe(data, 'Perch')
        check_desktop_image(data)
        binaries = {n.removeprefix(folder) for n in z.namelist() if n.lower().endswith(('.exe','.dll'))}
        check(binaries == {'Perch.exe','runtime/pdfium.dll','WebView2Loader.dll'}, 'public runtime policy')
        check(z.read(folder+'使用说明.txt') == (app/'使用说明.txt').read_bytes(), 'guide')
    for code_only, source, folder in [(False,'Rust','Perch-Source/'),(True,'GitHub','Perch/')]:
        with ZipFile(artifact('-'+source+'-Source.zip')) as z:
            files=check_names(z)
            for f in entries(root):
                if code_only and (f.is_relative_to(app/'runtime') or f == app/'WebView2Loader.dll'):
                    continue
                name=folder+f.relative_to(root).as_posix()
                check(name in files and z.read(name)==f.read_bytes(), name)
                if code_only:
                    check(f.suffix.casefold() not in ('.dll','.exe','.msi'), name)
                files.remove(name)
            check(not files, 'unexpected source files')
    print('PASS x64 GUI versions, manifests, embedded pages, source file sets and bytes')
    print('Intermediate MSI checked' if msi.exists() else 'No intermediate MSI supplied')

if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('dest', type=Path)
    verify(parser.parse_args().dest)
