"""Use only synthetic temporary databases. No registry, desktop or profile reads."""
from contextlib import closing, redirect_stdout, redirect_stderr
from io import StringIO
from pathlib import Path
import sqlite3
import json
import tempfile
import unittest
from unittest import mock

import preserve_profile as guard


class ProfileTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.base = Path(scratch.name).resolve() / "保密示例 # ?".replace("?", "号")
        self.root = self.base / "Perch-Index"
        self.profile = self.base / "Local"
        self.home = self.profile / "Data"
        self.pointer = self.profile / guard.POINTER
        self.marker = {"id": "0123456789abcdef", "path": str(self.root)}
        self.args = self.root, "--profile-root", self.profile
        self.backup = self.base / "before"
        self.root.mkdir(parents=True)
        self.home.mkdir(parents=True)
        self.pointer.write_text(json.dumps(self.marker), encoding="utf8")
        (self.home / "保密转移.json").write_bytes(b'{"key":"fixture"}')
        self.db = self.root / guard.CATALOG
        with closing(sqlite3.connect(self.db)) as c:
            c.executescript("""
            PRAGMA journal_mode=WAL;
            PRAGMA user_version=24;
            PRAGMA application_id=0x50455243;
            CREATE TABLE prefs(k TEXT, v TEXT);
            CREATE TABLE roots(path TEXT);
            CREATE TABLE docs(id INTEGER);
            INSERT INTO prefs VALUES('model','保密模型.gguf');
            INSERT INTO prefs VALUES('index-location-id','"0123456789abcdef"');
            INSERT INTO roots VALUES('保密资料');
            INSERT INTO docs VALUES(1);
            """)
        stop = mock.patch.object(guard, 'idle', return_value=None)
        stop.start()
        self.addCleanup(stop.stop)

    def invoke(self, ok, *args):
        text = StringIO()
        with redirect_stdout(text), redirect_stderr(text):
            result = guard.main([str(x) for x in args])
        self.assertNotIn("保密", text.getvalue())
        self.assertEqual(result, 0 if ok else 1, text.getvalue())
        return text.getvalue()

    def snap(self):
        return {p: (p.stat().st_mtime_ns, p.read_bytes())
                for folder in (self.home, self.root) for p in folder.iterdir()}

    def test_migrated(self):
        original = self.snap()
        args = self.root, "--home", self.home
        self.assertIn("'prefs': 2", self.invoke(True, *args, "--quick-check"))
        self.invoke(True, *args, "--backup", self.backup, "--quick-check")
        self.assertEqual(self.snap(), original)
        self.assertNotIn("保密", (self.backup / guard.MANIFEST).read_text())
        self.invoke(False, *args, "--backup", self.backup)
        self.invoke(True, *args, "--compare", self.backup)
        self.assertEqual(self.snap(), original)
        self.invoke(False, self.root, "--compare", self.backup)
        self.assertEqual((self.backup / "profile" / guard.POINTER).read_bytes(), self.pointer.read_bytes())
        self.pointer.write_text(json.dumps(self.marker, indent=2), encoding="utf8")
        self.invoke(False, *args, "--compare", self.backup)

    def test_manifest_sync_failure_is_not_committed(self):
        original = self.snap()
        # Only the last sync fails. The complete JSON has already been flushed.
        n = len(guard.inventory({"index": self.root, "profile": self.profile}))
        with mock.patch.object(guard.os, "fsync", side_effect=[None] * n + [OSError("sync")]):
            self.invoke(False, *self.args, "--backup", self.backup)
        self.assertFalse((self.backup / guard.MANIFEST).exists())
        self.assertFalse(list(self.backup.glob("*.tmp")))
        self.invoke(False, *self.args, "--compare", self.backup)
        self.assertEqual(self.snap(), original)

    def test_manifest_late_conflict_does_not_replace(self):
        manifest = self.backup / guard.MANIFEST
        write = json.dump

        def concurrent_write(obj, stream):
            write(obj, stream)
            manifest.write_bytes(b"other")

        with mock.patch.object(guard.json, "dump", concurrent_write):
            self.invoke(False, *self.args, "--backup", self.backup)
        self.assertEqual(manifest.read_bytes(), b"other")
        self.assertFalse(list(self.backup.glob("*.tmp")))

    def test_ambiguous_manifest_rejected(self):
        self.invoke(True, *self.args, "--backup", self.backup)
        manifest = self.backup / guard.MANIFEST
        data = manifest.read_text(encoding="utf-8")
        manifest.write_text('{"files": {}, ' + data[1:], encoding="utf-8")
        self.invoke(False, *self.args, "--compare", self.backup)

    def test_default_and_backup_tamper(self):
        self.pointer.unlink()
        with closing(sqlite3.connect(self.db)) as db:
            db.execute("DELETE FROM prefs WHERE k='index-location-id'")
            db.commit()
        self.db.rename(self.home / self.db.name)
        self.invoke(True, self.home, "--backup", self.backup)
        self.invoke(True, self.home, "--compare", self.backup)
        (self.backup / "index" / self.db.name).write_bytes(b"broken")
        self.invoke(False, self.home, "--compare", self.backup)

    def test_gone_home_and_returned_default(self):
        (self.home / "保密转移.json").unlink()
        self.home.rmdir()
        self.invoke(True, *self.args, "--backup", self.backup)
        self.invoke(True, *self.args, "--compare", self.backup)
        self.assertFalse(self.home.exists())
        self.home.mkdir()
        self.marker["path"] = None
        self.pointer.write_text(json.dumps(self.marker), encoding="utf8")
        self.db.rename(self.home / self.db.name)
        self.invoke(True, self.home)
        self.invoke(True, self.home, "--profile-root", self.profile)
        self.pointer.unlink()
        self.invoke(False, self.home)

    def test_missing_wrong_and_malformed_pointer(self):
        self.invoke(False, self.root)
        self.pointer.unlink()
        self.invoke(False, *self.args)
        for value in ({"id": "0011223344556677", "path": str(self.root)},
                      {"id": self.marker["id"], "path": str(self.home)},
                      {"id": self.marker["id"], "path": None},
                      {"id": self.marker["id"], "path": "../Perch-Index"},
                      {"id": 5, "path": str(self.root)}, [], None):
            self.pointer.write_text(json.dumps(value), encoding="utf8")
            self.invoke(False, *self.args, "--backup", self.backup)
        for data in (b"bad", b" " * 65536, b'{"path":null,"path":null}'):
            self.pointer.write_bytes(data)
            self.invoke(False, *self.args)
        self.assertFalse(self.backup.exists())

    def test_pending_relocation(self):
        for marker in [self.profile / n for n in guard.MIGRATION] + [
                self.root / ".perch-0123456789abcdef.tmp"]:
            marker.write_bytes(b"pending")
            self.invoke(False, *self.args, "--backup", self.backup)
            self.assertEqual(marker.read_bytes(), b"pending")
            marker.unlink()
        self.assertFalse(self.backup.exists())

    def test_skip_models_and_unrelated_documents(self):
        models = self.root / "Models"
        models.mkdir()
        model = models / "保密.gguf"
        model.write_bytes(b"demo")
        note = self.root / "保密.docx"
        note.write_bytes(b"private")
        extra = self.profile / "保密生成报告.txt"
        extra.write_bytes(b"private")
        pending = guard.CATALOG + ".settings-pending"
        (self.root / pending).write_bytes(b"settings")
        original = Path.open
        def block_other(path, *args, **kwargs):
            if path in (model, note, extra):
                self.fail("unrelated file read")
            return original(path, *args, **kwargs)
        with mock.patch.object(Path, "open", block_other):
            output = self.invoke(True, *self.args, "--backup", self.backup)
            self.assertIn("Models", output)
            self.invoke(True, *self.args, "--compare", self.backup)
        self.assertEqual({f.name for f in (self.backup / "index").iterdir()}, {guard.CATALOG, pending})
        self.assertEqual({f.name for f in (self.backup / "profile").iterdir()}, {guard.POINTER})
        (self.root / pending).write_bytes(b"changed")
        self.invoke(False, *self.args, "--compare", self.backup)

    def test_pointer_hardlink_and_backup_tamper(self):
        extra = self.profile / "duplicate"
        extra.hardlink_to(self.pointer)
        self.invoke(False, *self.args)
        extra.unlink()
        self.invoke(True, *self.args, "--backup", self.backup)
        (self.backup / "profile" / guard.POINTER).write_bytes(b"changed")
        self.invoke(False, *self.args, "--compare", self.backup)

    def test_modified_user_data(self):
        self.invoke(True, *self.args, "--backup", self.backup)
        with closing(sqlite3.connect(self.db)) as db:
            db.execute("UPDATE prefs SET v='test'")
            db.commit()
        self.invoke(False, *self.args, "--compare", self.backup)

    def test_mismatch(self):
        with closing(sqlite3.connect(self.db)) as db:
            db.execute("PRAGMA application_id=1")
        self.invoke(False, *self.args, "--backup", self.backup)
        self.assertFalse(self.backup.exists())

    def test_unavailable(self):
        self.invoke(False, self.base / 'absent' / 'Data')
        self.invoke(False, self.home)
        self.invoke(False, *self.args, "--backup", self.root / 'sub')
        self.invoke(False, *self.args, "--backup", self.backup, "--limit-gib", 0)
        with mock.patch.object(guard.shutil, 'disk_usage', return_value=mock.Mock(free=0)):
            self.invoke(False, *self.args, "--backup", self.backup)
        self.assertFalse(self.backup.exists())

    def test_pending_logs(self):
        for ext in ("-wal", "-journal"):
            sidecar = self.root / (self.db.name + ext)
            sidecar.write_bytes(b'pending')
            original = self.snap()
            self.invoke(False, *self.args, "--backup", self.backup)
            self.assertEqual(self.snap(), original)
            sidecar.unlink()
        self.assertFalse(self.backup.exists())

    def test_link(self):
        try:
            (self.root / "Models").symlink_to(self.home)
        except OSError:
            self.skipTest("requires symlink support")
        self.invoke(False, *self.args)

    def test_detect_change_while_copying(self):
        fn = guard.copy_hash

        def changing(source, target, size):
            value = fn(source, target, size)
            if target:
                (self.root / (guard.CATALOG + ".theme-pending")).write_bytes(b"1")
            return value

        with mock.patch.object(guard, "copy_hash", changing):
            self.invoke(False, *self.args, "--backup", self.backup)
        self.assertFalse((self.backup / guard.MANIFEST).exists())


if __name__ == "__main__":
    unittest.main()
