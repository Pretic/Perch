"""Linux CLI smoke test. Run python perch/qa/wps_smoke.py after a release build.
Optional: --samples DIRECTORY adds local WPS documents from that directory only.
Only copies of those files are indexed in a temporary directory. Python stdlib only.
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import zipfile
from pathlib import Path
from struct import pack, pack_into

KINDS = {'wps':'word', 'et':'excel', 'dps':'ppt',
         'wpt':'word', 'ett':'excel', 'dpt':'ppt'}


def wide(s):
    return s.encode('utf-16le')


def compound(path, parts):
    """A minimal MS-CFB v3 writer for one or two test streams, one FAT sector."""
    eof, free = 0xfffffffe, 0xffffffff
    assert 1 <= len(parts) <= 2
    head = bytearray(512)
    head[:8] = bytes.fromhex('d0cf11e0a1b11ae1')
    pack_into('<HHHHH', head, 24, 0x3e, 3, 0xfffe, 9, 6)
    pack_into('<9I', head, 40, 0, 1, 1, 0, 4096, eof, 0, eof, 0)
    head[76:] = pack('<I', 0) + b'\xff' * 432
    fat = [0xfffffffd, eof]
    directory = bytearray(512)
    def node(i, name, first, n, left=free, child=free):
        entry = bytearray(128)
        raw = wide(name+'\0')
        entry[:len(raw)] = raw
        pack_into('<HBBIII', entry, 64, len(raw), 2 if i else 5, 0 if i==1 and len(parts)==2 else 1, left, free, child)
        pack_into('<IQ', entry, 116, first, n)
        directory[128*i:128*i+128] = entry
    node(0, 'Root Entry', eof, 0, child=len(parts))
    payload = b''
    for i,(name,raw) in enumerate(sorted(parts.items(), key=lambda pair:(len(pair[0]),pair[0].upper())), 1):
        b = raw.ljust(max(4096, (len(raw)+511)//512*512), b'\0')
        start = len(fat)
        node(i, name, start, len(b), left=1 if i==2 else free)
        fat.extend(range(start+1, start+len(b)//512))
        fat.append(eof)
        payload += b
    assert len(fat)<=128
    path.write_bytes(head+pack('<128I',*(fat+[free]*(128-len(fat))))+directory+payload)


def fixtures(folder):
    """OOXML, FIB/CLX, BIFF8 and PPT persist-directory records."""
    fragments = {
        'wps': {'word/document.xml':'<w:document><w:body><w:p><w:r><w:t>云杉方案</w:t></w:r></w:p></w:body></w:document>'},
        'et': {'xl/workbook.xml':'<workbook/>',
               'xl/worksheets/sheet1.xml':'<worksheet><sheetData><row r="5"><c r="A5" t="inlineStr"><is><t>石榴指标</t></is></c></row></sheetData></worksheet>'},
        'dps': {'ppt/presentation.xml':'<presentation/>',
                'ppt/slides/slide1.xml':'<p:sld><a:p><a:r><a:t>银杏汇报</a:t></a:r></a:p></p:sld>'},
    }
    cases = {}
    for ext,term in zip(fragments, ('云杉方案','石榴指标','银杏汇报')):
        name = 'A.'+ext
        cases[name] = term
        with zipfile.ZipFile(folder/name, 'w', zipfile.ZIP_DEFLATED) as z:
            for path,xml in fragments[ext].items():
                z.writestr(path,xml)
    cases['B.wps'] = '青松报告'
    body = wide('青松报告\r')
    doc = bytearray(512)
    pack_into('<HH', doc, 0, 0xa5ec, 0xc1)
    pack_into('<I', doc, 76, len(body)//2)
    pack_into('<II', doc, 418, 0, 21)
    clx = pack('<BIIIHIH', 2, 16, 0, len(body)//2, 0, 512, 0)
    compound(folder/'B.wps', {'WordDocument':doc+body+wide('不是正文'), '0Table':clx})
    cases['B.et'] = '玉兰清单'
    def record(t,d=b''):
        return pack('<HH',t,len(d))+d
    b = record(0x809,pack('<HH',0x600,5))
    bounds = len(b)+4
    b += record(0x85,pack('<IHBB',0,0,2,1)+wide('汇总'))
    b += record(0xfc,pack('<IIHB',1,1,4,1)+wide('玉兰')) + record(0x3c,b'\x01'+wide('清单')) + record(0x0a)
    b = b[:bounds]+pack('<I',len(b))+b[bounds+4:]
    b += record(0x809,pack('<HH',0x600,0x10))+record(0xfd,pack('<HHHI',2,0,0,0))+record(0x0a)
    compound(folder/'B.et',{'Workbook':b})
    cases['B.dps'] = '海棠宣讲'
    def atom(t,d,group=False):
        return pack('<HHI',15 if group else 0,t,len(d))+d
    f = atom(1000,atom(4080,atom(1011,pack('<I',2)),True),True)
    f += atom(1006,atom(4000,wide('不是正文')),True)
    slide = len(f)
    f += atom(1006,atom(0xf00d,atom(4000,wide('海棠宣讲'))),True)
    offset = len(f)
    f += atom(6002,pack('<III',0x200001,0,slide))
    current = atom(4086,pack('<III',20,0xe391c05f,len(f)))
    f += atom(4085,pack('<7I',0,0,0,offset,1,3,0))
    compound(folder/'B.dps',{'PowerPoint Document':f,'Current User':current})
    return cases


def run(exe,samples):
    with tempfile.TemporaryDirectory(prefix='perch-wps-') as tmp:
        root = Path(tmp).resolve()
        docs = root/'资料'
        docs.mkdir()
        cases = fixtures(docs)
        if samples:
            for src in sorted(samples.iterdir()):
                ext = src.suffix[1:].lower()
                if ext in KINDS and not src.is_symlink() and src.is_file():
                    name = f'实测{len(cases):03d}.{ext}'
                    shutil.copyfile(src,docs/name)
                    cases[name] = None
        proc = subprocess.Popen([exe,root/'数据'],stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True,encoding='utf8')
        def call(op,**args):
            proc.stdin.write(json.dumps(dict(op=op,**args))+'\n')
            proc.stdin.flush()
            reply=json.loads(proc.stdout.readline())
            if 'error' in reply:
                raise ValueError((op,reply['error']))
            return reply['result']
        def wait(full):
            deadline=time.monotonic()+90
            while time.monotonic()<deadline:
                s=call('status')
                if s['error'] or s['issues']:
                    raise AssertionError((s['error'],call('issues')))
                if s['files']==len(cases) and s['phase']=='就绪' and s['indexed']==len(cases)*int(full):
                    return
                time.sleep(.08)
            raise AssertionError((s['phase'],s['files'],s['indexed']))
        def matches(term,kind,mode='keyword'):
            deadline=time.monotonic()+45
            result=call('search',mode=mode,q=term,kind=kind,limit=36)
            while result.get('scan') and not result['finished']:
                assert time.monotonic()<deadline
                time.sleep(.02)
                result=call('scanResults',scan=result['scan'],limit=36)
            assert not result.get('errors')
            return result['items']
        try:
            # Each compatibility sample must yield its own chunk even if it is
            # a renamed copy of a generated WPS document. Only in the QA profile.
            call('settings',settings={**call('status')['settings'],'squashDuplicates':False})
            call('add',path=str(docs))
            for full in [False,True]:
                if full:
                    call('semantic',path=str(docs),enabled=False,full=True)
                wait(full)
                for name,term in cases.items():
                    kind=KINDS[name.split('.')[-1]]
                    row=next(x for x in matches(name,kind,'file') if x['name']==name)
                    preview=call('preview',entry=row['id'],pos=0)
                    if not term:
                        m=re.search(r'[\u3400-\u9fff]{2,10}|[a-zA-Z0-9]{3,16}',preview['text'])
                        assert m,('no usable keyword',name)
                        term=cases[name]=m.group()
                    assert term in preview['text'] and preview['loc'],name
                    item=next(x for x in matches(term,kind) if x['name']==name)
                    assert (item['id']>0)==full and term in item['text'],name
                    if full:
                        chunk=call('chunk',doc=item['id'],pos=item['pos'])
                        assert term in chunk['text'] and chunk['loc'],name
                assert not matches('不是正文','')
                assert not call('status')['loaded']
                print('PASS',len(cases),'names, keyword, preview','indexed' if full else 'on demand')
        finally:
            proc.stdin.close()
            proc.wait(15)


if __name__=='__main__':
    if not sys.platform.startswith('linux'):
        raise SystemExit('Requires the Linux stdin adapter.')
    ap=argparse.ArgumentParser()
    ap.add_argument('--samples',type=Path)
    ap.add_argument('--exe',type=Path,default=Path(__file__).resolve().parents[2]/'target/release/Perch')
    args=ap.parse_args()
    run(args.exe,args.samples)

