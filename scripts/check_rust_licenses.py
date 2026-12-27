"""Offline Rust notice audit. Python 3.11+.

Default: compare every Cargo.lock with the checked-in inventory and notices.
--archives: additionally validate cached crate archives and license texts.
--write: after manual review, regenerate from a complete Cargo cache and the
build toolchain's rust-docs component. Review the diff before distribution.

A lockfile is a superset of linked production dependencies. This script does
not grant licenses, fetch content, evaluate custom terms, or validate DLLs.
"""
import argparse
import hashlib
import html
import io
import json
import os
from pathlib import Path
import re
import subprocess
import tarfile
import textwrap
import tomllib

ROOT = Path(__file__).resolve().parents[1]
NOTICES = ROOT / "perch/licenses"
UPSTREAM = NOTICES / "rust-upstream"
INVENTORY = NOTICES / "Rust-Inventory.json"
BUNDLE = NOTICES / "Rust-Dependencies.txt"
WPS = NOTICES / "WPS-Rust-Licenses.txt"
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
CACHE = Path(os.getenv("CARGO_HOME", Path.home() / ".cargo")) / "registry/cache"
WPS_NAMES = {"cfb", "fnv", "uuid", "web-time"}
# Preserve exact upstream expressions (including legacy Cargo slash syntax).
# New expressions require manual review before refreshing the checked-in record.
REVIEWED = {
    "MIT", "Apache-2.0", "ISC", "BSD-3-Clause", "Zlib", "CC0-1.0",
    "MIT OR Apache-2.0", "MIT/Apache-2.0", "Apache-2.0 OR MIT", "Apache-2.0 / MIT",
    "0BSD OR MIT OR Apache-2.0", "MIT OR Zlib OR Apache-2.0", "Zlib OR Apache-2.0 OR MIT",
    "Unlicense OR MIT", "Unlicense/MIT", "(Apache-2.0 OR MIT) AND BSD-3-Clause",
    "BSD-3-Clause AND BSD-2-Clause", "(MIT OR Apache-2.0) AND Unicode-3.0",
    "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT",
    "MIT OR Apache-2.0 OR LGPL-2.1-or-later",
}
NOTICE_FILE = re.compile(r"^(?:copyright|license|licence|notice|copying)(?:$|[.-])", re.I)


def check(condition, message):
    if not condition:
        raise SystemExit(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def file_hash(path):
    return digest(path.read_bytes().replace(b"\r\n", b"\n"))


def packages():
    all_packages = {}
    for folder, dirs, files in os.walk(ROOT):
        dirs[:] = sorted(d for d in dirs if not d.startswith(".") and d not in {
            "target", "out", "dist", "node_modules", "runtime", "Data", "__pycache__"
        })
        if "Cargo.lock" not in files:
            continue
        path = Path(folder) / "Cargo.lock"
        source = path.relative_to(ROOT).as_posix()
        for pkg in tomllib.loads(path.read_text("utf8"))["package"]:
            if "source" not in pkg:
                continue
            check(pkg["source"] == REGISTRY, f"Review non-registry source in {source}")
            key = pkg["name"] + "-" + pkg["version"]
            check(re.fullmatch(r"[\w.+-]+", key), "Unexpected crate name")
            entry = all_packages.setdefault(key, {
                "name": pkg["name"], "version": pkg["version"],
                "sha256": pkg["checksum"], "locks": []
            })
            check(entry["sha256"] == pkg["checksum"], f"{key} archive differs across locks")
            entry["locks"].append(source)
    check(all_packages, "No registry packages")
    return dict(sorted(all_packages.items()))


def compiled_inputs():
    return {f.relative_to(NOTICES).as_posix(): file_hash(f)
            for f in [NOTICES / "pinyin-data-LICENSE.txt", *sorted(UPSTREAM.glob("*.txt"))]}


def read_crate(key, pkg):
    for archive in CACHE.glob("*/" + key + ".crate"):
        data = archive.read_bytes()
        if digest(data) == pkg["sha256"]:
            break
    else:
        raise SystemExit(f"{key}: no archive matching Cargo.lock. Run cargo fetch --locked.")
    buf = {}
    # Inspect only the crate bytes covered by the lockfile. Never extract or execute code.
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as tar:
        for item in tar:
            if not item.isfile():
                continue
            name = item.name.removeprefix(key + "/")
            if ("/" not in name and (NOTICE_FILE.match(name) or name in
                    {"Cargo.toml", ".cargo_vcs_info.json", "AUTHORS"})) or name in {
                    "pinyin-data/pinyin.txt", "zstd/LICENSE", "sqlite3/sqlite3.c",
                    "zstd/lib/dictBuilder/divsufsort.c", "zstd/lib/common/threading.c",
                    "zstd/lib/common/xxhash.h", "src/rng.rs"} or name.endswith(".rs"):
                buf[name] = tar.extractfile(item).read()
    meta = tomllib.loads(buf["Cargo.toml"].decode())["package"]
    check((meta["name"], meta["version"]) == (pkg["name"], pkg["version"]), key)
    pkg["license"] = meta["license"]
    check(pkg["license"] in REVIEWED, f"{key}: review the declared license")
    if "LGPL" in pkg["license"]:
        check(pkg["name"] == "r-efi", f"{key}: review license selection")
    pkg["registry_url"] = f"https://crates.io/crates/{pkg['name']}/{pkg['version']}"
    if meta.get("repository"):
        pkg["repository"] = meta["repository"]
    if ".cargo_vcs_info.json" in buf:
        pkg["revision"] = json.loads(buf[".cargo_vcs_info.json"])["git"]["sha1"]
    return buf


def crate_notices(key, pkg, raw):
    def read(name):
        return raw[name].decode("utf-8-sig").replace("\r\n", "\n").strip()

    texts = {n: read(n) for n in sorted(raw) if NOTICE_FILE.match(n)}
    name = pkg["name"]
    # Additional attribution embedded in source headers rather than LICENSE.
    credits = sorted({line for path in raw if path.startswith("src/") and path.endswith(".rs")
                      for line in re.findall(r"(?mi)^// (copyright [^\n]+)", read(path))})
    if credits:
        texts["source headers"] = "\n".join(credits)
    if name.startswith("webview2-com"):
        check(pkg.get("revision") in {
            "edc2caf886175ccaebe86078c9cfe1ae2a187328", "dffa41a8a46d3f5565eefbff2de57d38d399f158"
        }, f"{key}: recheck MIT notice against the upstream revision")
        texts["repository LICENSE"] = (UPSTREAM / "WebView2-Rust-MIT.txt").read_text("utf8")
        pkg["notice_url"] = pkg["repository"] + "/blob/" + pkg["revision"] + "/LICENSE"
    if name.startswith("objc2-"):
        check(pkg.get("revision") == "7b1abfd750a2cacaea71d6a56ecfb83cb7de560b",
              f"{key}: review objc2 SDK notices")
        pkg["notice_url"] = pkg["repository"] + "/blob/" + pkg["revision"] + "/LICENSE.md"
        pkg["option"] = "Apache-2.0"
        texts["repository LICENSE.md"] = (UPSTREAM / "objc2-NOTICE.txt").read_text("utf8")
        texts["Apache-2.0"] = (UPSTREAM / "Apache-2.0.txt").read_text("utf8")
    if name == "r-efi":
        authors = read("AUTHORS")
        pkg["option"] = "MIT"
        texts["AUTHORS (MIT terms and copyright)"] = (
            authors.split("AUTHORS-MIT:")[1].split("AUTHORS-ASL:")[0].strip()
            + "\n\nCOPYRIGHT:" + authors.split("COPYRIGHT:")[1].split("AUTHORS:")[0])
    if name == "uuid":
        texts["src/rng.rs (optional webcrypto)"] = textwrap.dedent(
            read("src/rng.rs").split("mod webcrypto {")[1].split("/*")[1].split("*/")[0])
    if name == "pinyin":
        check(digest(raw["pinyin-data/pinyin.txt"]) ==
              "6170ab4ff7c9740fe765b1d35e6d3ad43554dd02874199388db513c44dcddf9d",
              "Review upstream pinyin-data version and terms")
        texts["pinyin-data 0.15.0 (https://github.com/mozillazg/pinyin-data/tree/v0.15.0)"] = (
            NOTICES / "pinyin-data-LICENSE.txt").read_text("utf8")
        texts["Unicode data (https://www.unicode.org/license.txt)"] = (
            UPSTREAM / "Unicode-3.0.txt").read_text("utf8")
    if name == "libsqlite3-sys":
        c = read("sqlite3/sqlite3.c")
        ver = re.search(r"version ([0-9.]+)\.", c)[1]
        texts[f"SQLite {ver} (https://sqlite.org/copyright.html)"] = (
            c[c.index("** 2001 September 15"):c.index("** Internal interface definitions")])
    if name == "zstd-sys":
        texts["zstd/LICENSE (BSD option)"] = read("zstd/LICENSE")
        for path in ("zstd/lib/dictBuilder/divsufsort.c", "zstd/lib/common/threading.c",
                     "zstd/lib/common/xxhash.h"):
            texts[path] = read(path).split("*/")[0] + "*/"
    check(any(len(t) > 250 and "source headers" != n for n, t in texts.items()),
          f"{key}: missing license text, review upstream")
    return texts


class Texts:
    """Store identical notices once, with per-package references."""
    def __init__(self):
        self.ids = {}

    def add(self, body):
        key = body.replace("\r\n", "\n").strip()
        check(key, "Empty notice")
        return self.ids.setdefault(key, f"N{len(self.ids) + 1:03d}")

    def render(self):
        return "\n\n".join(f"===== {value} =====\n{body}" for body, value in self.ids.items())


def standard_library(texts):
    """Include toolchain notices for the in-tree code and standard library rlibs."""
    sysroot = Path(subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip())
    version = subprocess.check_output(["rustc", "--version"], text=True).strip()
    docs = sysroot / "share/doc/rust"
    info = (docs / "COPYRIGHT-library.html").read_text("utf8")
    intro = info.split('<h2 id="out-of-tree-dependencies">')[0].split('<h2 id="short-version">')[-1]
    sections = [version, "https://rust-lang.org/policies/licenses/"]
    sections.extend(line.strip() for line in html.unescape(re.sub("<[^>]+>", "", intro)).splitlines()
                    if line.strip() and line.strip() not in {"File/Directory:", "Exceptions:"})
    for key in ["MIT", "Apache-2.0", "LLVM-exception", "Unicode-3.0", "BSD-2-Clause",
                "GCC-exception-3.1"]:
        body = (docs / "licenses" / (key + ".txt")).read_text("utf8")
        body = body.replace("<year> <copyright holders>", "The Rust Project Developers and contributors")
        body = body.replace("<year> <owner>", "2016 The Fuchsia Authors")
        sections.append(key + " " + texts.add(body))
    names = {path.name[3:].split("-")[0] for path in sysroot.glob("lib/rustlib/*/lib/lib*.rlib")}
    names |= {"libm", "compiler_builtins", "rustc_std_workspace_core"}
    count = 0
    for block in info.split("<h3>")[1:]:
        pkg = block.split("</h3>")[0].split()[-1]
        if pkg.rsplit("-", 1)[0].replace("-", "_") not in names:
            continue
        refs = [texts.add(html.unescape(t)) for t in re.findall(r"<pre>(.*?)</pre>", block, re.S)
                if t.strip()]
        sections.append(pkg + " " + " ".join(refs))
        count += 1
    check(count >= 8, "Review changed Rust toolchain notice format")
    sections.append("MinGW-w64 runtime " + texts.add((UPSTREAM / "MinGW-CRT.txt").read_text("utf8")))
    return "\n".join(sections)


def collect(pkgs, texts):
    wps = []
    lines = []
    for key, pkg in pkgs.items():
        notices = crate_notices(key, pkg, read_crate(key, pkg))
        pkg["notices"] = {name: texts.add(body) for name, body in notices.items()}
        lines.extend(["", key + "  " + pkg["license"], pkg["registry_url"]])
        if "notice_url" in pkg:
            lines.append(pkg["notice_url"])
        if "option" in pkg:
            lines.append("Option used here: " + pkg["option"])
        lines.extend(f"  {ref}  {path}" for path, ref in pkg["notices"].items())
        if pkg["name"] in WPS_NAMES:
            wps.append(key + "  " + pkg["license"] + "\n" + pkg["registry_url"])
            wps.extend(body.strip() for path, body in notices.items() if "MIT" in path or path == "LICENSE")
    return "\n".join(lines), "\n\n".join(wps) + "\n"


def run():
    cmd = argparse.ArgumentParser(description=__doc__)
    cmd.add_argument("--write", action="store_true")
    cmd.add_argument("--archives", action="store_true")
    args = cmd.parse_args()
    pkgs = packages()
    if args.archives or args.write:
        texts = Texts()
        index, wps = collect(pkgs, texts)
    if args.write:
        std = standard_library(texts)
        data = ("Rust dependency notices\n"
                "Scope: all registry packages in this source tree's Cargo locks, including\n"
                "build helpers, tests, optional features and other platforms. A listed\n"
                "package is not necessarily linked into every binary. Original licensing\n"
                "terms are retained independently of the application license. The N-numbers\n"
                "refer to full texts below. A slash in a legacy license expression means OR.\n"
                "The Zstandard C library uses the BSD option. The WebView2 Rust bindings\n"
                "are distinct from Microsoft's SDK and loader, whose terms apply separately.\n"
                + index + "\n\nToolchain and runtime notices for the reference build\n"
                + std + "\n\n" + texts.render() + "\n")
        BUNDLE.write_text(data, "utf8", newline="\n")
        WPS.write_text(wps, "utf8", newline="\n")
        inventory = {"format": 1, "registry": REGISTRY, "packages": pkgs,
                     "inputs": compiled_inputs(), "notice_sha256": file_hash(BUNDLE),
                     "wps_sha256": file_hash(WPS)}
        INVENTORY.write_text(json.dumps(inventory, indent=2, ensure_ascii=False) + "\n",
                             "utf8", newline="\n")

    inventory = json.loads(INVENTORY.read_text("utf8"))
    check(inventory["format"] == 1 and inventory["registry"] == REGISTRY, "Unknown inventory")
    check(inventory["inputs"] == compiled_inputs(), "Review changed upstream notices")
    check(file_hash(BUNDLE) == inventory["notice_sha256"] and file_hash(WPS) == inventory["wps_sha256"],
          "Modified license text")
    recorded = inventory["packages"]
    check(pkgs.keys() == recorded.keys(), "Review new or removed Rust packages")
    data = BUNDLE.read_text("utf8")
    refs = set(re.findall(r"(?m)^===== (N[0-9]+) =====$", data))
    for key, pkg in pkgs.items():
        row = recorded[key]
        check(all(row[k] == v for k, v in pkg.items()), f"{key}: stale inventory")
        check(row["license"] in REVIEWED, f"{key}: license not reviewed")
        check(row["notices"] and "\n" + key + "  " + row["license"] + "\n" in data,
              f"{key}: missing notice")
        for ref in row["notices"].values():
            check(ref in refs, f"{key}: missing {ref}")
    if args.archives or args.write:
        check(index in data and texts.render() in data and WPS.read_text("utf8") == wps,
              "Regenerated crate notices differ")
    print(f"PASS {len(pkgs)} registry package versions in "
          f"{len(set(p for row in pkgs.values() for p in row['locks']))} Cargo locks"
          + (" with archive and notice verification" if args.archives or args.write else ""))


if __name__ == "__main__":
    run()
