"""Generate a two-sheet BIFF8 file through an independent desktop writer.
Run from the checkout: python parser-tests/sheet52.py (XlsxWriter, LibreOffice,
Rust; optional xlrd cross-check). No user files or installed Office needed.
"""
import tempfile
from datetime import datetime, timedelta
from pathlib import Path
import xlsxwriter, subprocess
def create(path):
    book = xlsxwriter.Workbook(path/'图框.xlsx')
    fmt = [book.add_format(dict(num_format=f)) for f in [14, 'yyyy"年"m"月"d"日"', 'yyyy-mm-dd', 'yyyy/mm/dd hh:mm:ss', '0.00"天"', 0]]
    for s in range(2):
        sh=book.add_worksheet(f"验收清单{s}")
        for i in range(2500):
            dt=datetime(2024,1,1)+timedelta(days=s*2500+i)
            sh.write(i,0, f'设备编号{i+s*2500:05}')
            sh.write_datetime(i,1,dt,fmt[i%4])
            sh.write(i,2,46789,fmt[i%2+4])
            if i%100==0:
                sh.insert_textbox(i,4, f'设备组核验状态{i+s*2500:05}')
                sh.write_comment(i,0,'不应收录的用户批注')
    book.close()
    subprocess.run(['soffice','-env:UserInstallation='+(path/'profile').as_uri(),'--headless','--convert-to','xls', '图框.xlsx'],cwd=path,check=True,timeout=120)
    raw = (path/'图框.xls').read_bytes()
    assert raw.startswith(bytes.fromhex('D0CF11E0A1B11AE1'))
    (path/'图框.et').write_bytes(raw)
    expected = [(datetime(2024,1,1)+timedelta(days=i)).date().isoformat() for i in range(5000)]
    (path/'dates.txt').write_text("\n".join(expected),encoding='utf8')
    try:
        import xlrd
    except ImportError:
        return
    reader = xlrd.open_workbook(path/'图框.xls', formatting_info=True)
    assert sum(len(sheet.cell_note_map) for sheet in reader.sheets()) == 50
    actual = [xlrd.xldate_as_datetime(sheet.cell_value(i,1),reader.datemode).date().isoformat()
              for sheet in reader.sheets() for i in range(sheet.nrows)]
    assert actual == expected
    print("xlrd cross-check: 5,000 dates, 50 notes",flush=True)

if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as directory:
        folder = Path(directory).resolve()
        create(folder)
        subprocess.run(['cargo','run','--locked','--manifest-path','parser-tests/Cargo.toml',
                        '--example','sheet52','--',str(folder)], check=True,timeout=300)
