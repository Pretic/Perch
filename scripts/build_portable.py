"""Build the Perch x64 Windows portable ZIP from a complete Perch source tree.

Run scripts/Build-Portable.cmd or python scripts/build_portable.py.
Requires Python 3.11+, Rust 1.92+ MSVC, VS C++ desktop tools and Windows SDK.
No installer, GUI startup, or changes to personal configuration.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from zipfile import ZipFile

if not __debug__:
    raise SystemExit("Run Python without -O so the release checks are enabled.")

sys.dont_write_bytecode = True
SCRIPTS = Path(__file__).resolve().parent
ROOT = SCRIPTS.parent
sys.path.insert(0, str(ROOT))
import package_release as release
from check_delivery import check_manifest, check_pe

TARGET = "x86_64-pc-windows-msvc"
APP = release.app
PAGES = ("index.html", "quick.html", "capture.html", "convert.html")
FILES = ("使用说明.txt", "LICENSE", "WebView2Loader.dll")


def find_rc(env):
    """Prefer the active SDK, then inspect installed SDKs, newest first."""
    if env.get("WindowsSdkVerBinPath"):
        rc = Path(env["WindowsSdkVerBinPath"]) / "x64/rc.exe"
        if rc.is_file():
            return rc
    for directory in env.get("PATH", "").split(os.pathsep):
        rc = Path(directory.strip('"')) / "rc.exe"
        if rc.is_absolute() and rc.is_file():
            return rc
    roots = []
    if env.get("WindowsSdkDir"):
        roots.append(Path(env["WindowsSdkDir"]))
    if os.name == "nt":
        import winreg
        try:
            with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE,
                                r"SOFTWARE\Microsoft\Windows Kits\Installed Roots") as key:
                roots.append(Path(winreg.QueryValueEx(key, "KitsRoot10")[0]))
        except OSError:
            pass
    roots.extend(Path(env[k]) / "Windows Kits/10" for k in
                 ("ProgramFiles(x86)", "ProgramFiles") if env.get(k))
    for kit in roots:
        versions = (v for v in (kit / "bin").glob("*/x64/rc.exe")
                    if v.is_file() and all(n.isdecimal() for n in v.parents[1].name.split(".")))
        rc = max(versions, key=lambda v: tuple(map(int, v.parents[1].name.split("."))), default=None)
        if rc:
            return rc
    raise SystemExit("rc.exe missing. Install Windows SDK in Visual Studio Installer and rerun Build-Portable.cmd.")


def run(*command, env=None):
    print(">", subprocess.list2cmdline(command), flush=True)
    subprocess.run(command, cwd=ROOT, check=True, env=env)


def compile_program(build):
    rc = find_rc(os.environ)
    print("Windows SDK:", rc, flush=True)
    env = os.environ.copy()
    env.update(PATH=str(rc.parent) + os.pathsep + env.get("PATH", ""),
               CARGO_TARGET_DIR=str(build))
    if not shutil.which("cargo", path=env["PATH"]):
        raise SystemExit("Cargo missing. Install Rust 1.92+ with x86_64-pc-windows-msvc and reopen the terminal.")
    target = ("--target", TARGET)
    run("cargo", "test", "--locked", "-p", "perch-search", *target, env=env)
    args = ("-p", "perch-desktop", "--no-default-features", *target)
    env["PATH"] = str(APP) + os.pathsep + env["PATH"]
    run("cargo", "test", "--locked", *args, "--lib", "trace::", env=env)
    run("cargo", "build", "--locked", "--release", *args, env=env)
    output = build / TARGET / "release"
    binary = output / "Perch.exe"
    # Existing verifier checks PE32+, x64, resource groups and all ICO payloads.
    check = (sys.executable, "-B", APP / "qa/check_icon.py")
    run(*check, *(f"{i}={APP / asset}" for i, asset in enumerate(release.icons.values(), 101)), binary)
    image = binary.read_bytes()
    release.check_desktop_image(image)
    return binary


def stage_files(stage):
    (stage / "Icons").mkdir(parents=True)
    for name, asset in release.icons.items():
        shutil.copyfile(APP / asset, stage / "Icons" / (name + ".ico"))
    release.stage_runtime(stage)
    release.stage_support(stage)
    for name in FILES:
        shutil.copy2(APP / name, stage / name)


def archive(stage, output):
    release.sums(stage)
    # Validate the staged copy too, including the WebView2 loader and PDFium notices.
    manifest = json.loads((SCRIPTS / "windows-runtime.json").read_text(encoding="utf-8"))
    for name, (size, digest) in manifest.items():
        path = stage / Path(name).relative_to("perch")
        if path.stat().st_size != size or release.sha(path) != digest:
            raise RuntimeError(f"Unexpected runtime file: {name}")
    files = {f.relative_to(stage).as_posix() for f in release.entries(stage)}
    staged = {f.relative_to(stage).as_posix() for f in stage.rglob("*") if f.is_file()}
    required = {*FILES, "Perch.exe", "SHA256SUMS.txt",
                "licenses/Original-MIT.txt", "licenses/Perch-MIT.txt",
                "licenses/WebView2-LICENSE.txt", "licenses/WebView2-NOTICE.txt",
                "licenses/vendors/PDFium-Credits.txt", "runtime/pdfium.dll",
                "licenses/Rust-Inventory.json", "licenses/Rust-Dependencies.txt"}
    if required - files:
        raise RuntimeError(f"Missing portable payload files: {sorted(required - files)}")
    if files != staged:
        raise RuntimeError(f"Unexpected payload files: {sorted(staged - files)}")
    release.check_separation(stage)
    release.pack(stage, release.prefix, output)
    with ZipFile(output) as z:
        check_manifest(z, release.prefix + "/")
        check_pe(z.read(release.prefix + "/Perch.exe"), "Perch")
        expected = sorted(release.prefix + "/" + name for name in files)
        if sorted(z.namelist()) != expected:
            raise RuntimeError("ZIP file list differs from the verified portable payload.")


def build():
    if sys.version_info < (3, 11):
        raise SystemExit("Python 3.11 or newer is required for the license audit.")
    if os.name != "nt":
        raise SystemExit("This helper builds on Windows. Run scripts/Build-Portable.cmd on Windows x64.")
    run(sys.executable, "-B", SCRIPTS / "test_local_release.py")
    if not (APP / "WebView2Loader.dll").is_file() or not (APP / "runtime/pdfium.dll").is_file():
        raise SystemExit("Missing WebView2 loader or PDFium. On a clean checkout, explicitly run "
                         "python scripts/windows_runtime.py fetch or use from-archives DIR.")
    run(sys.executable, "-B", SCRIPTS / "windows_runtime.py", "verify")
    run(sys.executable, "-B", SCRIPTS / "check_rust_licenses.py")
    build_dir = ROOT / "target/portable-msvc"
    dist = ROOT / "dist"
    for directory in (build_dir, dist):
        if directory.resolve() != directory:
            raise SystemExit(f"Refusing to build through a redirected directory: {directory}")
        directory.mkdir(parents=True, exist_ok=True)
    print("Building", release.prefix, flush=True)
    binary = compile_program(build_dir)
    with tempfile.TemporaryDirectory(dir=dist, prefix=".portable-") as tmp:
        work = Path(tmp)
        stage = work / "payload"
        stage_files(stage)
        shutil.copy2(binary, stage / binary.name)
        output = work / (release.prefix + "-Portable-x64.zip")
        archive(stage, output)
        # On Windows rename is non-overwriting, including for concurrent builds.
        path = dist / output.name
        number = 1
        while True:
            try:
                output.rename(path)
                break
            except FileExistsError:
                number += 1
                path = dist / f"{output.stem}-{number}.zip"
    print("Portable ZIP:", path, flush=True)


if __name__ == "__main__":
    try:
        import argparse
        cli = argparse.ArgumentParser(description=__doc__)
        cli.parse_args()
        build()
    except subprocess.CalledProcessError as exc:
        raise SystemExit(f"Build stopped. {exc.cmd[0]} exited with code {exc.returncode}.") from exc
