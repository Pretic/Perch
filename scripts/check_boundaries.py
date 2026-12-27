"""Guard the cross-platform cut at the Cargo graph, not through text matching."""
from pathlib import Path
import json
import subprocess

root = Path(__file__).resolve().parents[1]
def cargo(*args):
    return subprocess.check_output(["cargo", *args, "--locked"], cwd=root, text=True)

def require(flag, message):
    if not flag:
        raise SystemExit(message)

manifest = json.loads(cargo("metadata", "--format-version=1", "--no-deps"))
libs = {"perch-" + k for k in ("index", "search", "embedding", "document", "platform", "capture")}
pkgs = {p["name"]: p for p in manifest["packages"]}
main = pkgs["perch-desktop"]
version = main["version"]
require(libs <= pkgs.keys(), "Missing shared package")
for name in sorted(libs):
    package = pkgs[name]
    require(package["version"] == version, f"Version skew in {name}")
    for dep in package["dependencies"]:
        if dep["kind"] == "dev":
            continue
        key = dep["name"]
        require(key != "perch-desktop" and not key.startswith("webview2"), f"UI leak into {name}")
        if key.startswith("windows"):
            require(name == "perch-platform" and dep["target"] == "cfg(windows)", f"Ungated Win32: {name}")
for target in ("x86_64-unknown-linux-gnu", "aarch64-apple-darwin", "x86_64-apple-darwin",
               "x86_64-pc-windows-gnu", "x86_64-pc-windows-msvc"):
    tree = cargo("tree", "--prefix", "none", "-e", "normal", "-p", "perch-desktop", "--target", target)
    deps = {line.split()[0] for line in tree.splitlines()}
    require(libs - {"perch-capture"} <= deps, f"Missing core on {target}")
    system = {"perch-capture", "webview2-com", "windows", "windows-core"}
    if "windows" in target:
        require(system <= deps, "Incomplete Windows desktop dependencies")
    else:
        require(not deps.intersection(system), "Windows or unused GUI dependencies on " + target)
    print(f"{target}: PASS ({len(deps)} runtime packages including core)")
short = version
require(f"prefix='Perch-{short}'" in (root / "package_release.py").read_text("utf8"), "Stale package name")
for sub in ("installer", "installer/diagnostic"):
    package = json.loads(cargo("metadata", "--format-version=1", "--no-deps", "--manifest-path", sub+"/Cargo.toml"))
    require(package["packages"][0]["version"] == version, "Stale version: "+sub)
print("PASS versions and crate isolation", version)

