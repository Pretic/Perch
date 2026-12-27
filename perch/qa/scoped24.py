"""Linux qa-stdio. Measure checking a small folder inside a large catalog.
Run with two test binaries as positional arguments, baseline first.
"""
import json
import os
import sqlite3
import statistics
import sys
import tempfile
from contextlib import closing
from pathlib import Path
from pages23 import fixture, launch, scan


def measure(exe, db):
    with launch(exe, db) as (_, ask):
        ask("installation")
        result, first, done = scan(ask, "独有", root="small")
        assert result["planned"] == 0 and result["total"] == 1
        assert result["items"][0]["id"] == 7
        assert scan(ask, "独有", root="demo")[0]["total"] == 0
        return dict(first_ms=first, ready_ms=done)


def main():
    versions = [Path(p).resolve() for p in sys.argv[1:]]
    assert len(versions) == 2
    docs = int(os.getenv("PERCH_PAGE_DOCS", 75000))
    rounds = int(os.getenv("PERCH_PAGE_ROUNDS", 16))
    assert docs >= 255 and rounds > 0
    with tempfile.TemporaryDirectory() as folder:
        db = Path(folder) / "Data"
        fixture(db, versions[0], docs)
        with closing(sqlite3.connect(db / "catalog.sqlite3")) as c:
            c.execute("INSERT INTO roots(path) VALUES('small')")
            c.execute("UPDATE entries SET root='small' WHERE id % 50 = 7")
            c.execute("UPDATE docs SET root='small' WHERE id % 50 = 7")
            count = c.execute("SELECT count(*) FROM entries WHERE root='small'").fetchone()[0]
            c.commit()
        runs = [[], []]
        for i in range(rounds):
            for j in (i % 2, 1 - i % 2):
                runs[j].append(measure(versions[j], db))
        medians = [{k: round(statistics.median(v[k] for v in group), 3)
                    for k in group[0]} for group in runs]
        print(json.dumps(dict(docs=docs, subset=count, rounds=rounds, medians=medians, samples=runs)))


if __name__ == "__main__":
    main()
