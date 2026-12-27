"""Run against the shipping Unix command-line binary with synthetic, private temporary files."""
import hashlib
import json
import os
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path

exe = Path(sys.argv[1]).resolve(strict=True)
with tempfile.TemporaryDirectory(prefix="perch-smoke-") as w:
    w = Path(w).resolve()
    db = w / "index data"
    folder = w / "Reports"
    folder.mkdir()
    file = folder / "样本 合同.txt"
    file.write_text("特殊标识 A-77442 以及正文技术评审", encoding="utf-8")
    filler = folder / "记录.md"
    filler.write_text("测试索引", encoding="utf-8")
    settings = dict(os.environ, XDG_DATA_HOME=str(w / "xdg"), HOME=str(w))

    def call(*args, fail=False, profile=db):
        cmd = [exe] + (["--data", profile] if profile else []) + list(args)
        res = subprocess.run(cmd, cwd=w, env=settings, capture_output=True, timeout=60)
        assert res.returncode == (1 if fail else 0), (args, res.returncode, res.stderr)
        if not fail:
            return json.loads(res.stdout)

    cap = call("capabilities", profile=None)
    assert cap["host"] in ("linux", "macos") and not cap["desktop"]
    call("--absent", fail=True, profile=None)
    call("search", "合同", fail=True)
    assert not db.exists()
    assert call("index", folder)["files"] == 2
    assert call("status")["indexed"] == 0
    assert call("search", "合同")["items"][0]["name"] == file.name
    assert call("search", "--full-text", "技术评审")["items"] == []
    assert call("index", "--full-text", folder)["indexed"] == 2
    catalog = db / "catalog.sqlite3"
    sha = lambda: hashlib.sha256(catalog.read_bytes()).digest()
    before = sha()
    assert call("search", "--full-text", "技术评审")["items"][0]["matchType"] == "body"
    assert call("search", "不存在")["total"] == 0
    assert sha() == before
    call("index", db, fail=True)
    call("index", w, fail=True)
    alias = w / "alias"
    alias.symlink_to(folder, target_is_directory=True)
    assert call("index", alias)["roots"] == 1
    file.unlink()
    filler.write_text("新版已修改中文测试文档", encoding="utf-8")
    if cap["host"] == "linux":
        bad = os.fsencode(folder) + b"/\xff.bin"
        with open(bad, "xb") as fd:
            fd.write(b"synthetic")
        call("index", bad, fail=True)
    state = call("index", folder)
    assert state["files"] == 1 and state["skippedOrFailed"] == 0, state
    assert call("search", "合同")["total"] == 0
    assert call("search", "--full-text", "已修改")["items"][0]["name"] == filler.name
    lower = w / "reports"
    if not lower.exists():
        lower.mkdir()
        (lower / "记录.txt").write_text("example", encoding="utf-8")
        assert call("index", lower)["files"] == 2
    if cap["host"] == "linux":
        assert state["unrepresentablePaths"] == 1
    other = w / "other"
    other.mkdir()
    alien = other / "catalog.sqlite3"
    with sqlite3.connect(alien) as c:
        c.execute("CREATE TABLE foreign_data(id INTEGER)")
    c.close()
    original = alien.read_bytes()
    call("status", profile=other, fail=True)
    call("index", folder, profile=other, fail=True)
    assert alien.read_bytes() == original
    assert call("index", folder, profile=None)["files"] == 1
    default = w / ("Library/Application Support" if cap["host"] == "macos" else "xdg")
    assert (default / "Perch/Data/catalog.sqlite3").exists()
    print("PASS", cap["host"], cap["arch"], cap["version"], "names + text, refresh, casing, profiles, isolation")

