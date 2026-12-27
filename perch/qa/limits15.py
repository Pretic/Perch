"""Linux release adapter QA for Word / Excel size policy. Standard library only.

Run python -B qa/limits15.py on a sparse-file capable local file system.
Tiny synthetic Office archives contain a sparse gap before the ZIP directory.
The data is disposable. No fixtures, application settings or models required.
"""
import io
import sqlite3
import struct
import tempfile
import zipfile
from contextlib import closing
from pathlib import Path
from desktop11_e2e import adapter, wait, search

MB = 1024 * 1024
MARKER = '正文核对码'
CASES = {
    '样本1.docx': ('word', 300 * MB),
    '样本2.DOCX': ('word', 300 * MB + 1),
    '样本3.xlsx': ('excel', 100 * MB),
    '样本4.XLSX': ('excel', 100 * MB + 1),
    '样本5.wps': ('word', 500 * MB),
    '样本6.et': ('excel', 500 * MB + 1),
    '样本7.docm': ('word', 50 * MB),
    '样本8.xlsm': ('excel', 50 * MB + 1),
}


def archive(path, family, length):
    text = MARKER + path.stem[-1]
    raw = io.BytesIO()
    with zipfile.ZipFile(raw, 'w', zipfile.ZIP_DEFLATED) as z:
        if family == 'word':
            z.writestr('word/document.xml', '<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">'
                       f'<w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body></w:document>')
        elif family == 'ppt':
            z.writestr('ppt/presentation.xml', '<presentation/>')
            z.writestr('ppt/slides/slide1.xml', f'<p><t>{text}</t></p>')
        else:
            z.writestr('xl/workbook.xml', '<workbook/>')
            z.writestr('xl/worksheets/sheet1.xml', '<worksheet><sheetData><row r="1">'
                       f'<c r="A1" t="inlineStr"><is><t>{text}</t></is></c></row></sheetData></worksheet>')
    data = bytearray(raw.getvalue())
    assert data[-22:-18] == b'PK\x05\x06'
    old, = struct.unpack_from('<I', data, len(data) - 6)
    start = old + length - len(data)
    struct.pack_into('<I', data, len(data) - 6, start)
    with path.open('xb') as output:
        output.write(data[:old])
        output.seek(start)
        output.write(data[old:])
    assert path.stat().st_size == length
    with zipfile.ZipFile(path) as z:
        assert z.testzip() is None


def verify(call, word, excel, *, indexed):
    expected = {name for name, (kind, size) in CASES.items()
                if size <= MB * (word if kind == 'word' else excel)}
    state = wait(call, lambda s: s['files'] == len(CASES) and
                 s['indexed'] == (len(expected) if indexed else 0), timeout=18)
    assert state['settings']['wordMaxMb'] == word and state['settings']['excelMaxMb'] == excel
    rows = {x['name']: x for x in search(call, 'file', '样本')['items']}
    assert rows.keys() == CASES.keys(), rows.keys()
    got = search(call, 'keyword', MARKER)
    assert not got['errors'] and got['planned'] == (0 if indexed else len(expected)), got
    assert {x['name'] for x in got['items']} == expected, got
    if indexed:
        for mode in ('keyword', 'hybrid'):
            results = search(call, mode, MARKER, persistent=True)
            assert {x['name'] for x in results['items']} == expected, (mode, results)
    for name, row in rows.items():
        if name in expected:
            assert MARKER in call('preview', entry=row['id'], pos=0)['text'], name
        else:
            msg = call('preview', entry=row['id'], pos=0, reject=True)
            cap = word if CASES[name][0] == 'word' else excel
            assert f'{cap} MB' in msg and '文件名' in msg, (name, msg)
    print('PASS', 'indexed' if indexed else 'on-demand', word, excel,
          'names', len(rows), 'bodies', len(expected), 'pending', got['planned'], flush=True)
    return got


def exercise(root):
    docs = root / '资料'
    store = root / '索引'
    docs.mkdir()
    for name, (kind, size) in CASES.items():
        archive(docs / name, kind, size)
    with adapter(store) as call:
        print('version', call('installation')['version'])
        prefs = call('status')['settings']
        assert prefs['wordMaxMb'] == 300 and prefs['excelMaxMb'] == 100
        for k in ('wordMaxMb', 'excelMaxMb'):
            for value in (49, 501, -1, 123.5):
                assert call('settings', settings={**prefs, k: value}, reject=True)
        assert call('status')['settings'] == prefs
        call('add', path=str(docs))
        verify(call, 300, 100, indexed=False)
        call('semantic', path=str(docs), enabled=False, full=True)
        verify(call, 300, 100, indexed=True)

        def limits(word, excel):
            call('settings', settings={**prefs, 'wordMaxMb': word, 'excelMaxMb': excel})
            return verify(call, word, excel, indexed=True)

        limits(301, 100)
        limits(301, 101)
        full = limits(500, 500)
        hit = next(x for x in full['items'] if x['name'] == '样本5.wps')
        call('pause', enabled=True)
        limits(50, 50)
        assert not call('scanResults', scan=full['scan'])['items']
        assert call('chunk', doc=hit['id'], pos=0, reject=True)
        limits(300, 100)
    with adapter(store) as call:
        verify(call, 300, 100, indexed=True)
        assert call('status')['paused']
        with closing(sqlite3.connect(store / 'catalog.sqlite3')) as db:
            assert db.execute('PRAGMA integrity_check').fetchone() == ('ok',)
            assert db.execute("SELECT count(*) FROM selected_docs").fetchone() == (4,)
    assert all((docs / n).stat().st_size == size for n, (_, size) in CASES.items())
    print('PASS bounds, equality, cache invalidation, paused restore, original sizes, integrity')


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(tmp))
