"""Run with PERCH_TEST_BIN and optionally PERCH_OLD_BIN, Linux qa-stdio.
Uses temporary documents generated with openpyxl and python-pptx.
Checks repair against two independent opens of the same database.
"""
import os, tempfile, sqlite3, zipfile
from contextlib import closing
from pathlib import Path
import desktop11_e2e as host
from openpyxl import Workbook
from pptx import Presentation

def create(base):
    book=Workbook(write_only=True)
    for no in range(16):
        s=book.create_sheet(f'工作表{no+1}')
        for i in range(1,2001):
            s.append([f'安全审查事项{no:02}{i:04}',None,"验收合格"])
    book.save(base/'original.xlsx')
    deck=Presentation()
    for i in range(160):
        s=deck.slides.add_slide(deck.slide_layouts[1])
        s.shapes.title.text=f'演示页审查{i:04}'
    deck.save(base/'original.pptx')
    for ext,member,tag in (('xlsx','xl/workbook.xml',b'<sheet '),('pptx','ppt/presentation.xml',b'<p:sldId ')):
        with zipfile.ZipFile(base/f'original.{ext}')as z,zipfile.ZipFile(base/f'alias.{ext}','w',compression=zipfile.ZIP_DEFLATED)as changed:
            for source in z.namelist():
                txt=z.read(source)
                if source==member:
                    parts=txt.split(tag)
                    for idx in range(2,len(parts),2):
                        # Only rename equivalent prefixes on alternating sheets/slides.
                        t,delim,tail=parts[idx].partition(b'/>')
                        t=b'xmlns:local="http://schemas.openxmlformats.org/officeDocument/2006/relationships" '+t.replace(b' r:id=',b' local:id=')
                        parts[idx]=t+delim+tail
                    txt=tag.join(parts)
                changed.writestr(source,txt)

    for x in base.glob("original.*"):
        x.unlink()

def run(tmp):
    base=tmp/"documents"
    base.mkdir()
    data=tmp/"state"
    create(base)
    def read(sql):
        with closing(sqlite3.connect(data/"catalog.sqlite3")) as db:
            return db.execute(sql).fetchall()
    def sizes():
        return dict(read("select ext,n from docs"))
    def check(call):
        for phrase,suf in (("安全审查事项152000","xlsx"),("演示页审查0159","pptx")):
            r=host.search(call,'keyword',phrase,persistent=True)
            assert any(x['path'].endswith('.'+suf) for x in r['items']), str(r)[:350]
    host.exe=Path(os.environ.get('PERCH_OLD_BIN',os.environ['PERCH_TEST_BIN'])).resolve()
    with host.adapter(data) as call:
        call("add",path=str(base))
        host.wait(call,lambda s:s["files"]==2)
        call("semantic",path=str(base),enabled=False,full=True)
        host.wait(call,lambda s:s['indexed']==2)
        print("Before repair",sizes(),flush=True)
        assert sizes()=={"xlsx":800,"pptx":160}
        check(call)
    host.exe=Path(os.environ['PERCH_TEST_BIN']).resolve()
    with host.adapter(data) as call:
        call('recheckOffice',path=str(tmp),reject=True)
        assert call('recheckOffice',path=str(base))['queued']==2
        host.wait(call,lambda s:not read("select d from office_cdata_refresh") and sizes()=={"xlsx":800,"pptx":160},timeout=90)
        print("After repair",sizes(),flush=True)
        check(call)
    with host.adapter(data) as call:
        check(call)
        assert read("pragma integrity_check")==[("ok",)]
        assert not read("select d from office_cdata_refresh")
        print("PASS scoped Office re-read, saved late anchors and clean reopen")
if __name__=="__main__":
    with tempfile.TemporaryDirectory() as t: run(Path(t))
