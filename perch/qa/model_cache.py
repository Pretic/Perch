"""PP-OCRv5 import checks. No HTTP, package manager, or user profile.

Run without arguments to check the bundled character table. Optionally supply
PERCH_TEST_PADDLE (Linux model fixture directory with libonnxruntime.so) and
PERCH_EXE (qa-stdio build) for inference and tamper tests.
"""
from pathlib import Path
from tempfile import TemporaryDirectory
import hashlib
import os
import shutil

from desktop11_e2e import adapter


def main():
    source = Path(__file__).resolve().parents[1] / "src" / "ocr"
    keys = (source / "ppkeys.txt").read_bytes()
    assert len(keys) == 74012
    assert hashlib.sha256(keys).hexdigest() == "d1979e9f794c464c0d2e0b70a7fe14dd978e9dc644c0e71f14158cdf8342af1b"
    assert keys.decode("utf-8").splitlines()
    print("PASS PP-OCRv5 character table SHA-256")
    if "PERCH_TEST_PADDLE" not in os.environ:
        print("SKIP inference and tamper checks: PERCH_TEST_PADDLE fixture not supplied")
        return
    assert os.name == "posix", "Use the Linux QA adapter"
    fixture = Path(os.environ["PERCH_TEST_PADDLE"]).resolve(strict=True)
    with TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        folder = root / "本地识别"
        folder.mkdir()
        names = ("det.onnx", "rec.onnx", "libonnxruntime.so")
        for name in names:
            shutil.copyfile(fixture / name, folder / name)
        with adapter(root / "library") as call:
            def probe(reject=False):
                return call("ocrProbe", engine="paddle", data=str(folder), reject=reject)
            assert probe()["engine"] == "paddle"
            assert set(p.name for p in folder.iterdir()) == set(names)
            (folder / "keys.txt").write_bytes(keys)
            assert probe()["engine"] == "paddle"
            (folder / "keys.txt").write_bytes(b"X" + keys[1:])
            probe(reject=True)
            (folder / "keys.txt").unlink()
            for name in names:
                with (folder / name).open("r+b") as f:
                    first = f.read(1)[0]
                    f.seek(0)
                    f.write(bytes([first ^ 1]))
                probe(reject=True)
                shutil.copyfile(fixture / name, folder / name)
            assert probe()["engine"] == "paddle"
        print("PASS local OCR with and without keys.txt, modified weights/charset/runtime rejected")


if __name__ == "__main__":
    main()
