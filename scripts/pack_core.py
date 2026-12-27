"""Package a native Unix command-line build with notices and no Windows runtime."""
import json, re, shutil, subprocess, sys, tarfile, tempfile
from pathlib import Path

root = Path(__file__).resolve().parents[1]
exe, out = Path(sys.argv[1]).resolve(strict=True), Path(sys.argv[2]).resolve()
out.mkdir(parents=True, exist_ok=True)
info = json.loads(subprocess.check_output([exe, "capabilities"]))
os_name = {"linux":"Linux", "macos":"macOS"}[info["host"]]
arch = {"x86_64":"x64","aarch64":"arm64"}[info["arch"]]
version = info["version"]
if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
    raise ValueError("Unexpected version")
name = f"Perch-{version}-{os_name}-{arch}-Core"
archive = out / (name + ".tar.gz")
with tempfile.TemporaryDirectory() as tmp:
    directory = Path(tmp) / name
    directory.mkdir()
    shutil.copy2(exe, directory/"Perch")
    (directory/"Perch").chmod(0o755)
    shutil.copy2(root/"perch/LICENSE", directory)
    shutil.copy2(root/"docs/CLI.md", directory/"README.md")
    (directory/"licenses").mkdir()
    for notice in ("Original-MIT.txt", "Perch-MIT.txt", "Rust-Dependencies.txt", "WPS-Rust-Licenses.txt",
                   "Zstd-LICENSE.txt", "pinyin-data-LICENSE.txt"):
        shutil.copyfile(root/"perch/licenses"/notice,directory/"licenses"/notice)
    shutil.copytree(root/"perch/licenses/OCR",directory/"licenses/OCR")
    def anonymous(info):
        info.uid=info.gid=0
        info.uname=info.gname=""
        return info
    with tarfile.open(archive, "w:gz", compresslevel=9) as tar:
        tar.add(directory, arcname=name, filter=anonymous)
with tarfile.open(archive) as tar:
    assert tar.getmember(name+"/Perch").mode & 0o111
    assert tar.extractfile(name+"/Perch").read() == exe.read_bytes()
    assert not any(i.name.endswith((".exe",".dll",".gguf")) for i in tar)
print(archive.name, archive.stat().st_size)

