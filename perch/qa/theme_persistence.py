"""Synthetic contention on the real Perch database; Linux test adapter only.
Run with PERCH_EXE=... python -B qa/theme_persistence.py.  --baseline
reproduces the previous release's 1.7 second busy timeout and checks rollback.
"""
import json
import sqlite3
import sys
import tempfile
import time
from contextlib import closing
from pathlib import Path
from desktop11_e2e import adapter

def exercise(baseline):
    with tempfile.TemporaryDirectory() as d:
        data = Path(d) / '主题测试'
        file = data / 'catalog.sqlite3'
        pending = data / 'catalog.sqlite3.theme-pending'
        with adapter(data) as run:
            print('version', run('installation')['version'])
            run('pause', enabled=True)
            assert run('appearance', theme='cloud')['theme'] == 'cloud'
            with closing(sqlite3.connect(file)) as db:
                db.execute('BEGIN IMMEDIATE')
                start = time.monotonic()
                if baseline:
                    issue = run('appearance', theme='auto', reject=True)
                    assert 'database is locked' in issue, issue
                    assert run('appearance')['theme'] == 'cloud'
                    print('reproduced in %.1f ms' % ((time.monotonic()-start)*1000), issue)
                    db.rollback()
                    return
                ids = ['night','auto','mint','cloud','neon']*4
                for key in ids:
                    assert run('appearance', theme=key)['theme'] == key
                    assert run('appearance')['theme'] == key
                elapsed = time.monotonic()-start
                print('%d writes under lock in %.1f ms' % (len(ids),elapsed*1000))
                assert elapsed < 1.7
                assert pending.read_text() == ids[-1]
                assert json.loads(db.execute("SELECT v FROM prefs WHERE k='theme'").fetchone()[0]) == 'cloud'
                db.rollback()
            draft = run('status')['settings']
            draft.update(threads=4, theme='mint')
            run('settings', settings=draft)
            assert run('appearance')['theme'] == ids[-1]
            # Settings or scanner signal must eventually drain a pending update.
            limit = time.monotonic()+10
            while pending.exists() and time.monotonic()<limit:
                time.sleep(.1)
            assert not pending.exists()
            with closing(sqlite3.connect(file)) as db:
                assert json.loads(db.execute("SELECT v FROM prefs WHERE k='theme'").fetchone()[0]) == ids[-1]
        with adapter(data) as run:
            assert run('appearance')['theme'] == ids[-1]
            assert run('status')['settings']['threads'] == 4
            db = sqlite3.connect(file)
            db.execute('BEGIN IMMEDIATE')
            assert run('appearance', theme='auto')['theme'] == 'auto'
            # Keep the catalog busy even while closing the adapter.
        db.rollback()
        db.close()
        assert pending.read_text() == 'auto'
        with adapter(data) as run:
            assert run('appearance')['theme'] == 'auto'
        assert not pending.exists()
        with closing(sqlite3.connect(file)) as db:
            assert json.loads(db.execute("SELECT v FROM prefs WHERE k='theme'").fetchone()[0]) == 'auto'
            assert db.execute('pragma integrity_check').fetchone() == ('ok',)
        print('PASS rapid switching, settings isolation, background drain and replay after restart')

if __name__ == '__main__':
    exercise('--baseline' in sys.argv)
