"""Offline preflight for the files selected by the source packager (Python 3.11+).

Run --tracked in a clean Git checkout to check that the index contains
exactly this source set. Report only a rule and file, never matched values.
"""
import argparse
from pathlib import Path
import re
import subprocess
import sys
import tomllib

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from package_release import entries, prefix

PATTERNS = {
    "private key": rb"-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----",
    "access token": rb"\b(?:gh[pousr]_[A-Za-z0-9]{30,}|github_pat_\w{30,}|AKIA[A-Z0-9]{16}|sk-(?:proj-)?[A-Za-z0-9_-]{32,})\b",
    "builder home": rb"(?:/workspace/|(?<!:)/(?:Users|home)/[^/\s<>]+/|[A-Z]:[\\/]+Users[\\/]+(?!Demo[\\/]|a[\\/])[^\\/\s<>]+[\\/])",
    "development label": rb"\b(?:perchBeta|beta[ ._-]*\d{1,3})\b",
}
EXCLUDED = {'.dll', '.exe', '.zip', '.msi', '.pdb', '.pfx', '.pem', '.key',
            '.p12', '.cer', '.log', '.sqlite', '.sqlite3', '.db', '.jsonl'}

def check(ok, message):
    if not ok:
        raise ValueError(message)

def main(tracked):
    version = tomllib.loads((ROOT / 'Cargo.toml').read_text('utf-8'))['workspace']['package']['version']
    check(prefix == 'Perch-' + version and re.fullmatch(r'\d+\.\d+\.\d+', version), "package version mismatch")
    lic = (ROOT / 'LICENSE').read_bytes()
    check(lic == (ROOT / 'perch/LICENSE').read_bytes() and
          b'LicenseRef-MITNC-1.0' in lic and b'NO CLAUDE EXCLUSION' in lic, "project license mismatch")
    selected = set()
    for path in entries(ROOT):
        rel = path.relative_to(ROOT).as_posix()
        if rel.startswith("perch/runtime/") or rel == "perch/WebView2Loader.dll":
            continue
        check(rel not in selected and not path.is_symlink(), "repeated file or link " + rel)
        selected.add(rel)
        check(path.suffix.lower() not in EXCLUDED, "local file " + rel)
        raw = path.read_bytes()
        check(not raw.startswith((b'MZ', b'\x7fELF', b'SQLite format 3\0', b'GGUF', b'PK\x03\x04')), 'unexpected header ' + rel)
        if path.name == "Cargo.toml":
            package = tomllib.loads(raw.decode()).get("package")
            if package:
                check(package.get("version") in (version, {"workspace": True}), "stale version " + rel)
                check("license" not in package and 'license-file' in package, "missing license " + rel)
                location = package["license-file"]
                if location != {"workspace": True}:
                    check((path.parent / location).read_bytes() == lic, "stale license " + rel)
        if path.name == "Cargo.lock":
            for dep in tomllib.loads(raw.decode())["package"]:
                if "source" not in dep:
                    check(dep["version"] == version, "stale local package " + rel)
        if rel.startswith("perch/licenses/") or path.suffix == '.ico':
            continue
        if path != Path(__file__).resolve():
            for label, expression in PATTERNS.items():
                check(not re.search(expression, raw, re.I), label + " in " + rel)
        if path.suffix == '.py':
            compile(raw, rel, 'exec')
        if path.suffix == '.md':
            for target in re.findall(r'\]\(([^)#]+)', raw.decode('utf-8')):
                if '://' not in target:
                    resolved = (path.parent / target).resolve()
                    check(resolved.is_relative_to(ROOT) and resolved.exists(), 'missing local link in ' + rel)
    if tracked:
        diff = subprocess.check_output(['git', 'ls-files', '-z'], cwd=ROOT)
        actual = set(diff.decode('utf-8').split('\0')) - {''}
        check(actual == selected, f"Git and source package differ by {len(actual ^ selected)} file(s)")
    print(f"PASS v{version}, {len(selected)} source files, versions, license, local links and privacy patterns")

if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('--tracked', action='store_true')
    main(cli.parse_args().tracked)
