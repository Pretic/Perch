#!/usr/bin/env python3
"""Build portable, MSI-embedded setup and a clean source archive. See installer/README.md."""
from pathlib import Path
from zipfile import ZipFile,ZIP_DEFLATED
import hashlib,os,sys,shutil,tempfile,subprocess

if not __debug__:
    raise RuntimeError("Release checks require Python assertions. Run without -O.")

root=Path(__file__).resolve().parent
app=root/'perch'
setup=root/'installer'
target='x86_64-pc-windows-gnu'
prefix='Perch-1.0.1'
icons={'Mint':'brand.ico', 'Night':'art/night.ico', 'Neon':'art/neon.ico', 'Cloud':'art/cloud.ico'}
icons.update({k.capitalize():'art/'+k+'.ico' for k in ('dawn','day','breeze','sunset','dusk')})
build_root=Path(os.environ.get('PERCH_DIST_TARGET',root/'target')).resolve()
binpath=build_root/target/'release'
env=dict(os.environ,CARGO_TARGET_DIR=str(build_root),CARGO_PROFILE_RELEASE_LTO='thin')

def cargo(where):
    subprocess.run(['cargo','build','--release','--locked','--target',target,
                    '--manifest-path',str(where/'Cargo.toml')],check=True,env=env)

MODEL_EXTENSIONS = {'.gguf', '.onnx', '.traineddata', '.safetensors', '.pt', '.pth', '.ggml', '.pdmodel', '.pdiparams', '.ort'}

# Only release fixtures and manuals may contribute free-form text or JSON.
RELEASE_DATA = {
    'docs/试用材料/交接任务清单.txt',
    'docs/试用材料/会议提醒.txt',
    'docs/试用材料/客户服务记录.txt',
    'docs/试用材料/购书订单说明.txt',
    'docs/试用材料/项目交付说明.txt',
    'docs/试用材料/验收安排（讨论稿）.txt',
    'parser-tests/compat54/seeds/seed.doc.zlib.txt',
    'parser-tests/compat54/seeds/seed.ppt.zlib.txt',
    'parser-tests/compat54/seeds/seed.xls.zlib.txt',
    'perch/qa/focus41.json',
    'perch/src/ocr/ppkeys.txt',
    'perch/使用说明.txt',
    'scripts/windows-runtime.json',
}

def entries(base):
    if base == root:
        for rel in (".gitignore", ".gitattributes", ".github/workflows/ci.yml"):
            f = root / rel
            assert f.resolve() == f and f.is_file()
            yield f
    for d,dirs,names in os.walk(base):
        if Path(d)==app:
            dirs[:]=[n for n in dirs if n in {'art','field','licenses','qa','runtime','src','tools','ui'}]
        dirs[:]=sorted(n for n in dirs if n.casefold() not in ('target','__pycache__','temp','data','perch-bench','perch-monitor-data','perch-notes','perch-index','qa-reports','node_modules','dist','out') and not n.casefold().startswith(("data-", ".", "qa-fast-", "qa-0.6b-", "qa-4b-")))
        for n in sorted(names):
            f=Path(d,n)
            if f.is_symlink() or n.startswith('.'):
                continue
            if base == root:
                rel = f.relative_to(root)
                if rel.parent == Path('docs/images'):
                    if f.suffix.lower() in {'.jpg','.jpeg','.png','.webp','.svg'}:
                        yield f
                    continue
                if rel.parts[0]=='scripts' and f.suffix.lower()=='.html':
                    continue
                if rel.as_posix().startswith('perch/runtime/'):
                    import json
                    if rel.as_posix() not in json.loads((root/'scripts/windows-runtime.json').read_text('utf-8')):
                        continue
                if f.suffix.casefold() in ('.txt', '.json') and rel.as_posix() not in RELEASE_DATA and not rel.as_posix().startswith(('perch/licenses/', 'perch/runtime/')):
                    continue
                if rel.parts[0] not in ("perch","installer","scripts","crates","docs","names-test","bigtests","parser-tests") and (len(rel.parts)!=1 or n not in ("Cargo.toml","Cargo.lock","README.md","LICENSE","package_release.py","SECURITY.md","CONTRIBUTING.md")):
                    continue
                if not rel.as_posix().startswith("perch/runtime/") and n not in ("WebView2Loader.dll","LICENSE") and f.suffix.lower() not in (".toml",".lock",".rs",".py",".txt",".html",".md",".svg",".ico",".ps1",".cmd",".js",".mjs",".css",".rc",".manifest",".json"):
                    continue
            if n.casefold().startswith(('perch-qa','perch-check-','perch-memory-','perch-space-')) and n.casefold().endswith('.json'):
                continue
            if n.casefold().startswith('summary') and n.casefold().endswith('.txt'):
                continue
            if n.casefold() in ('share.json','samples.csv','summary.txt','profile-v2.json','profile-v1.json') or n.casefold().startswith(('catalog.sqlite3','disclosure-v1.sqlite3','perch-measure-')):
                continue
            if f.suffix.casefold() in MODEL_EXTENSIONS or f.suffix.lower() in ('.jpg','.jpeg','.webp','.png','.log','.pyc','.bak','.sqlite','.sqlite3','.msi','.zip','.gguf'):
                continue
            if f.suffix.lower()=='.exe' and (base==root or f!=base/'Perch.exe'):
                continue
            yield f

def sha(f):
    return hashlib.sha256(f.read_bytes()).hexdigest()

def pack(base,folder,archive,*,code_only=False):
    with ZipFile(archive,'w',compression=ZIP_DEFLATED,compresslevel=9) as z:
        for f in entries(base):
            if code_only and (f.is_relative_to(app/'runtime') or f == app/'WebView2Loader.dll'):
                continue
            z.write(f,folder+'/'+f.relative_to(base).as_posix())
    with ZipFile(archive,'r') as z:
        assert not z.testzip()
        assert not any(Path(n).suffix.casefold() in MODEL_EXTENSIONS for n in z.namelist())
        assert not any(n.endswith('/Perch.installed') or set(Path(n.casefold()).parts) & {'data','perch-bench','perch-monitor-data','perch-notes','perch-index'} for n in z.namelist())
        if code_only:
            assert not any('/runtime/' in n or n.lower().endswith(('.exe','.dll','.traineddata')) for n in z.namelist())
        if base==root:
            for n in ("LICENSE", "README.md", "scripts/check_delivery.py", "scripts/check_rust_licenses.py",
                      "scripts/windows-runtime.json", ".github/workflows/ci.yml", "Cargo.lock",
                      "perch/LICENSE", "perch/licenses/Rust-Inventory.json", "perch/src/engine_import.rs",
                      "installer/Cargo.lock",
                      "perch/ui/index.html", "perch/ui/quick.html", "perch/ui/capture.html",
                      "docs/THIRD-PARTY-RUNTIME.md", "installer/setup.html"):
                assert z.read(folder+'/'+n)==(base/n).read_bytes()
        for name,asset in icons.items():
            relative='perch/'+asset if base==root else 'Icons/'+name+'.ico'
            assert z.read(folder+'/'+relative)==(app/asset).read_bytes()
    print(archive.name,sha(archive),flush=True)

def sums(stage):
    (stage/'SHA256SUMS.txt').write_bytes((''.join(sha(f)+'  '+f.relative_to(stage).as_posix()+'\r\n'
        for f in entries(stage) if f.name!='SHA256SUMS.txt')).encode('utf-8'))

def stage_runtime(stage):
    # Build exclusively from the public runtime manifest. Local imports and
    # registered system components must not become redistributable files.
    import json
    plan = json.loads((root / 'scripts/windows-runtime.json').read_text('utf-8'))
    for name, (size, sha256) in plan.items():
        if name == 'perch/WebView2Loader.dll':
            continue
        relative = Path(name).relative_to('perch/runtime')
        if '..' in relative.parts or (name != 'perch/runtime/pdfium.dll' and not name.startswith('perch/runtime/pdfium-licenses/')):
            raise ValueError(f'Unexpected native dependency {name}')
        path = stage / 'runtime' / relative
        path.parent.mkdir(parents=True,exist_ok=True)
        shutil.copyfile(root/name,path)
        if path.stat().st_size!=size or sha(path)!=sha256:
            raise ValueError(f'Native dependency mismatch {name}')

def check_desktop_image(raw):
    """Require this build's UI and reject a stale dual-edition desktop."""
    for page in ('index.html','quick.html','capture.html','convert.html'):
        if (app/'ui'/page).read_bytes() not in raw:
            raise RuntimeError(f"Missing current {page} in Perch.exe")
    if any(flag in raw for flag in (b'perch_request', b'perch_collect', b'id="sharePrefs"', b'/v1/chat/completions', b'pickChat', b'id="chatSettings"' )):
        raise RuntimeError("Unexpected retired integration in Perch.exe")

def stage_support(stage):
    shutil.copytree(app/'licenses',stage/'licenses')

def check_separation(stage):
    excluded={'samples.csv','summary.txt'}
    assert not any(f.name.casefold() in excluded for f in stage.rglob('*'))
    assert not any(f.suffix.lower() in ('.cmd','.bat','.ps1','.vbs','.py','.sh') for f in stage.rglob('*'))
    binaries = {f.relative_to(stage).as_posix() for f in stage.rglob('*') if f.suffix.lower() in ('.dll','.exe')}
    if binaries != {'Perch.exe','WebView2Loader.dll','runtime/pdfium.dll'}:
        raise ValueError('User package has a missing or unexpected executable')
    host=(stage/'Perch.exe').read_bytes()
    for flag in (b'launchHealth', b'copyLaunchHealth'):
        assert flag not in host, flag

def build(dest, *, previous_msi=(), keep_msi=False):
    if not __debug__:
        raise SystemExit('Run Python without -O to keep release checks active.')
    dest=dest.resolve()
    if dest==root or root in dest.parents:
        raise SystemExit('Choose an output directory outside Perch-Source.')
    previous_msi = [p.resolve(strict=True) for p in previous_msi]
    for prior in previous_msi:
        if not prior.is_file() or prior.suffix.casefold() != '.msi' or prior == dest/(prefix+'.msi'):
            raise SystemExit('Use a separate, existing previous version MSI for comparison.')
    dest.mkdir(exist_ok=True,parents=True)
    subprocess.run([sys.executable, '-B', str(root/'scripts/check_public.py')], check=True)
    subprocess.run([sys.executable, str(root/'scripts/windows_runtime.py'), 'verify'], check=True)
    subprocess.run([sys.executable, '-B', str(root/'scripts/test_local_release.py')], check=True)
    subprocess.run([sys.executable, '-B', str(root/'scripts/check_rust_licenses.py')], check=True)
    cargo(app)
    binary=binpath/'Perch.exe'
    raw=binary.read_bytes()
    check_desktop_image(raw)
    with tempfile.TemporaryDirectory(prefix='perch-',dir=dest) as d:
        work=Path(d)
        stage=work/'payload'
        stage.mkdir()
        (stage/'Icons').mkdir()
        for name,asset in icons.items():
            shutil.copyfile(app/asset,stage/'Icons'/(name+'.ico'))
        stage_runtime(stage)
        stage_support(stage)
        for n in ['使用说明.txt','LICENSE','WebView2Loader.dll']:
            shutil.copy2(app/n,stage/n)
        shutil.copy2(binary,stage/binary.name)
        check_separation(stage)
        sums(stage)
        pack(stage,prefix,dest/(prefix+'-Portable-x64.zip'))
        (stage/'Perch.installed').write_bytes(b'Perch | Per-user installation | 1.0.1\r\n')
        sums(stage)
        msi=work/'Perch.msi'
        subprocess.run([sys.executable, str(setup/'make_msi.py'),str(stage),str(msi)],check=True)
        info=subprocess.check_output(['msiinfo','suminfo',str(msi)],env=dict(os.environ,LC_ALL='C')).decode()
        assert 'x64;2052' in info and 'Source: 10' in info,info
        assert 'ALLUSERS' not in subprocess.check_output(['msiinfo','export',str(msi),'Property']).decode()
        for prior in previous_msi:
            subprocess.run([sys.executable, '-B', str(setup/'check_upgrade.py'), str(prior), str(msi)], check=True)
        env['PERCH_SETUP_MSI']=str(msi)
        env['PERCH_SETUP_SUMS_SHA256']=sha(stage/'SHA256SUMS.txt')
        cargo(setup)
        exe=dest/(prefix+'-Setup-x64.exe')
        shutil.copy2(binpath/'PerchSetup.exe',exe)
        image=exe.read_bytes()
        assert msi.read_bytes() in image and (app/'WebView2Loader.dll').read_bytes() in image
        assert (setup/'setup.html').read_bytes() in image or (setup/'setup.html').read_text().replace('<!--ART-->',(app/'brand.svg').read_text()).encode() in image
        print(exe.name,sha(exe),flush=True)
        if keep_msi:
            shutil.copyfile(msi,dest/(prefix+'.msi'))
    pack(root,'Perch-Source',dest/(prefix+'-Rust-Source.zip'))
    pack(root,'Perch',dest/(prefix+'-GitHub-Source.zip'),code_only=True)

if __name__=='__main__':
    import argparse
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('dest', type=Path)
    cli.add_argument('--msi', action='store_true', help='keep the intermediate MSI')
    cli.add_argument('--previous-msi', type=Path, action='append', default=[],
                     help='check an earlier Perch MSI before building Setup (repeatable)')
    args = cli.parse_args()
    build(args.dest, previous_msi=args.previous_msi, keep_msi=args.msi)

