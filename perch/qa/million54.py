"""One million synthetic filenames. Uses Linux qa-stdio to initialize a local
temporary catalog. Pass PERCH_OLD=/path/to/Perch (baseline test adapter)
and PERCH_TESTS=/path/to/perch_engine-xxx (release --lib test binary).
A successful run never needs access to an installed Perch or personal files.
"""
import os
from pathlib import Path
from tempfile import TemporaryDirectory
import subprocess
import names16

if __name__ == "__main__":
    if names16.ROWS != 1_000_000:
        raise SystemExit("Please unset PERCH_ROWS.")
    binary = Path(os.environ["PERCH_TESTS"]).resolve(strict=True)
    with TemporaryDirectory(prefix="perch-names54-") as work:
        base = Path(work)
        names16.make(base)
        names16.size(base)
        (base / "synthetic36").write_text("synthetic")
        reply = subprocess.run([binary, "rapid36::typeahead36", "--exact",
                                "--ignored", "--nocapture"],
                               check=True, text=True, stdout=subprocess.PIPE,
                               env=dict(os.environ,PERCH_FIXTURE36=work,PERCH_EXPECT_CANCEL="1"))
        print(reply.stdout)
        assert "1 passed" in reply.stdout

