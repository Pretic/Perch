"""Validate pinned Windows runtime files. Only the explicit fetch command uses the network."""
import hashlib
import tarfile
import urllib.request
import json
import sys
import tempfile
import shutil
from zipfile import ZipFile, ZIP_DEFLATED
from pathlib import Path

root = Path(__file__).resolve().parents[1]
manifest = json.loads((root / "scripts/windows-runtime.json").read_text("utf-8"))
for name in manifest:
    path = Path(name)
    if (path.suffix.casefold() in {".traineddata",".gguf",".onnx",".safetensors",".pt",".pth",".ggml",".pdmodel",".pdiparams",".ort"}
        or path.as_posix() != name or ".." in path.parts or "\\" in name or ":" in name
        or not (name.startswith("perch/runtime/") or name == "perch/WebView2Loader.dll")):
        raise ValueError("Unsafe runtime manifest entry")

def check_file(name, data):
    size, digest = manifest[name]
    if len(data) != size or hashlib.sha256(data).hexdigest() != digest:
        raise ValueError(f"Windows dependency checksum mismatch: {name}")

def verify():
    runtime = root / "perch/runtime"
    if not runtime.is_dir():
        raise FileNotFoundError("Run python scripts/windows_runtime.py fetch or import a verified runtime ZIP first.")
    for p in [root/"perch", runtime, *runtime.rglob("*")]:
        if p.is_symlink() or (p.is_file() and p.relative_to(root).as_posix() not in manifest):
            raise ValueError(f"Unexpected runtime entry: {p.name}")
    for name in manifest:
        p = root / name
        if p.is_symlink() or not p.is_file():
            raise ValueError(f"Missing runtime entry: {name}")
        check_file(name, p.read_bytes())

def restore(archive):
    target = root / "perch"
    if target.is_symlink() or not target.is_dir():
        raise ValueError("Missing regular perch directory")
    with tempfile.TemporaryDirectory(dir=root) as temp, ZipFile(archive) as z:
        if sorted(z.namelist()) != sorted(manifest):
            raise ValueError("Wrong Windows runtime file list")
        for name, (size, _) in manifest.items():
            if z.getinfo(name).file_size != size:
                raise ValueError(f"Unexpected size: {name}")
            data = z.read(name)
            check_file(name, data)
            output = Path(temp) / name
            output.parent.mkdir(parents=True, exist_ok=True)
            output.write_bytes(data)
        for name in ("runtime", "WebView2Loader.dll"):
            if (target / name).exists() or (target / name).is_symlink():
                raise FileExistsError("Use a clean checkout or run verify to check existing dependencies")
        for name in ("runtime", "WebView2Loader.dll"):
            shutil.move(str(Path(temp) / "perch" / name), target / name)
    verify()

# Developers opt in to fetching the exact upstream archives. End-user Perch
# never runs this script. Never extract arbitrary members from a source archive.
UPSTREAM = {
    "web.nupkg": ("https://api.nuget.org/v3-flatcontainer/microsoft.web.webview2/1.0.3800.47/microsoft.web.webview2.1.0.3800.47.nupkg",
                  "56c9f26bdd07916a2d1949fb58a5c7e434dfa1173577dca879206050c4e718db"),
    "pdf.tgz": ("https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F8206/pdfium-win-x64.tgz",
                "6b24b1d1247e2471ef90042546ec8500bffc3d6948b03c367bc148e87dd45489"),
}

def upstream(cache=None):
    with tempfile.TemporaryDirectory() as temp:
        folder = Path(temp)
        for key, (url, expected) in UPSTREAM.items():
            path = folder/key
            if cache is None:
                with urllib.request.urlopen(url, timeout=90) as response:
                    path.write_bytes(response.read(24 * 1024 * 1024))
            else:
                shutil.copyfile(Path(cache)/key, path)
            if hashlib.sha256(path.read_bytes()).hexdigest() != expected:
                raise ValueError("Unexpected upstream bytes: "+key)
        bundle = folder/'native.zip'
        with ZipFile(folder/'web.nupkg') as web, tarfile.open(folder/'pdf.tgz') as pdf, ZipFile(bundle,'w') as out:
            for name in manifest:
                if name == 'perch/WebView2Loader.dll':
                    data = web.read('runtimes/win-x64/native/WebView2Loader.dll')
                else:
                    member = Path(name).name
                    if member == 'pdfium.dll':
                        member = 'bin/pdfium.dll'
                    elif member not in ('LICENSE','VERSION'):
                        member = 'licenses/'+member
                    with pdf.extractfile(member) as f:
                        data = f.read()
                check_file(name, data)
                out.writestr(name,data)
        restore(bundle)

if __name__ == "__main__":
    match sys.argv[1:]:
        case ["fetch"]:
            upstream()
        case ["from-archives", cache]:
            upstream(cache)
        case ["verify"]:
            verify()
        case ["import", path]:
            restore(path)
        case ["export", path]:
            verify()
            with ZipFile(path, 'w', compression=ZIP_DEFLATED, compresslevel=9) as z:
                for name in manifest:
                    z.write(root/name, name)
        case _:
            raise SystemExit("usage: windows_runtime.py verify | fetch | from-archives DIR | export RUNTIME.zip | import RUNTIME.zip")
    print(f"Verified {len(manifest)} Windows runtime files")

