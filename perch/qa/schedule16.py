"""Interactive filename queries during full-text ingestion, Linux CLI adapter.

    PERCH_OLD=/path/to/old PERCH_NEW=/path/to/new python -B qa/schedule16.py

Omit PERCH_OLD to test only the new build. PERCH_SCOPED=1 selects a single root. No user data, models or elevated
privileges required. Timings include JSON IPC. The OS file cache is not reset.
The first version is a control, not required to implement foreground scheduling.
"""
import hashlib
import json
import math
import os
import sqlite3
import statistics
import tempfile
import time
from contextlib import closing
from pathlib import Path

import desktop11_e2e as cli

SCOPED = os.getenv('PERCH_SCOPED') == '1'
FILES = 6000
INTERVAL = .09
REQUESTS = 57
clock = time.perf_counter


def fixture(root):
    root.mkdir()
    size = 0
    for i in range(FILES):
        name = f'技术评审-{i % 100:02}-{i:04}.txt'
        text = ''.join(
            f'评审文号{i:04}，第{j}条。方案预算和实施计划按月复核，技术人员整理核查记录。\n'
            for j in range(72)
        )
        payload = (text + f'验收校验码X{i:04}Q\n').encode()
        size += (root / name).write_bytes(payload)
    print('fixture files', FILES, 'bytes', size, flush=True)


def emit(**data):
    print(json.dumps(data, ensure_ascii=False), flush=True)


def verify(exe, catalog, root, require_progress):
    cli.exe = exe.resolve()
    emit(sha256=hashlib.sha256(cli.exe.read_bytes()).hexdigest(), scoped=SCOPED)
    query_root = str(root) if SCOPED else ''
    with cli.adapter(catalog) as call:
        version = call('installation')['version']
        settings = call('status')['settings']
        call('settings', settings={**settings, 'launcher': False})
        started = clock()
        call('add', path=str(root))
        call('semantic', path=str(root), full=True, enabled=False)
        uri = (catalog / 'catalog.sqlite3').as_uri() + '?mode=ro'
        with closing(sqlite3.connect(uri, uri=True, isolation_level=None)) as db:
            def committed():
                # Observe complete transactions, independent of UI status caching.
                return db.execute('SELECT count(*) FROM docs WHERE n>0').fetchone()[0]

            while not committed():
                assert clock() - started < 60, call('status')
                time.sleep(.01)
            before = committed()
            assert 0 < before < FILES
            samples, launches, counts = [], [], [before]
            start = clock()
            for i in range(REQUESTS):
                time.sleep(max(0, start + INTERVAL*i - clock()))
                query = f'技术评审-{(i * 17) % 100:02}'
                launches.append(clock())
                result = call('search', mode='file', q=query, root=query_root, limit=12)
                samples.append(1000 * (clock() - launches[-1]))
                assert result['total'] == FILES // 100, (query, result['total'])
                assert len(result['items']) == 12
                assert all(item['name'].startswith(query) for item in result['items'])
                if i and i % 10 == 0:
                    counts.append(committed())
            elapsed = clock() - start
            after = committed()
            counts.append(after)
            max_gap = 1000 * max(b-a for a, b in zip(launches, launches[1:]))
            emit(version=version, seconds=round(elapsed, 3), requests=len(samples),
                 interval_ms=INTERVAL*1000, max_gap_ms=round(max_gap, 3),
                 p50_ms=round(statistics.median(samples), 3),
                 p95_ms=round(sorted(samples)[math.ceil(.95 * len(samples)) - 1], 3),
                 max_ms=round(max(samples), 3), committed=counts,
                 docs_per_second=round((after-before)/elapsed, 2))
            assert elapsed > 4 and sorted(counts) == counts
            if require_progress:
                # First in-flight batch is not evidence of ongoing progress.
                assert max_gap < 170, 'Interrupted input stream. Retry on an unloaded machine.'
                assert counts[-1] > counts[2] > before and after < FILES, counts
            quiet = clock()
            next_commit = None
            while True:
                n = committed()
                if next_commit is None and n > after:
                    next_commit = clock() - quiet
                if n == FILES:
                    break
                assert clock() - quiet < 180, call('status')
                time.sleep(.03)
            drained = clock()
            if require_progress:
                assert next_commit is not None and n > after
            emit(version=version, quiet_seconds=round(drained - quiet, 3),
                 first_new_commit_ms=round(next_commit * 1000, 2) if next_commit else None,
                 quiet_docs_per_second=round((FILES-after)/(drained-quiet), 2),
                 final_docs=n, wall_seconds=round(drained - started, 3))
            assert db.execute('PRAGMA quick_check').fetchone() == ('ok',)
        for i in (0, FILES-1):
            page = cli.search(call, 'keyword', f'验收校验码X{i:04}Q', root=str(root), limit=12)
            assert [x['name'] for x in page['items']] == [f'技术评审-{i % 100:02}-{i:04}.txt']
        print('PASS', version, 'filename hits, full-text commits and integrity', flush=True)


if __name__ == '__main__':
    new = Path(os.getenv('PERCH_NEW', cli.exe))
    with tempfile.TemporaryDirectory() as tmp:
        base = Path(tmp)
        docs = base / '资料'
        fixture(docs)
        if os.getenv('PERCH_OLD'):
            verify(Path(os.environ['PERCH_OLD']), base / 'control', docs, False)
        verify(new, base / 'current', docs, True)
