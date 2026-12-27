"""Structural checks on known synthetic fixtures only. Never unpacks ZIP members."""
from html.parser import HTMLParser
from io import BytesIO
from struct import unpack_from
from xml.etree.ElementTree import fromstring, ParseError
from zipfile import ZipFile, BadZipFile, ZIP_STORED, ZIP_DEFLATED
import re
from corpus import BOOK_XML
from office import MAIN, MIME, WORD, ART, BOOK, REL, PACKAGE, TYPES, CT


def inspect_compound(data):
    # Closed fixture grammar: v3 CFB, FAT sector ids stored in the header.
    bad = ('ole','malformed','')
    if len(data)<1536 or len(data)%512 or data[26:32]!=b'\x03\0\xfe\xff\x09\0':
        return bad
    ndir=unpack_from('<I',data,48)[0]
    count=unpack_from('<I',data,44)[0]
    if not 1<=count<=109: return bad
    nsec=len(data)//512-1
    def sector(i):
        return data[512*(i+1):512*(i+2)]
    fat=[]
    for i in unpack_from(f'<{count}I',data,76):
        if i>=nsec:return bad
        fat.extend(unpack_from('<128I',sector(i)))
    names=set()
    seen=set()
    while ndir!=0xfffffffe:
        if ndir>=min(nsec,len(fat)) or ndir in seen or len(seen)>=32:return bad
        seen.add(ndir)
        raw=sector(ndir)
        for offset in range(0,512,128):
            if raw[offset+66]!=2: continue
            ln=unpack_from('<H',raw,offset+64)[0]
            if not 2<=ln<=64 or ln%2:return bad
            names.add(raw[offset:offset+ln-2].decode('utf-16-le'))
        ndir=fat[ndir]
    kinds={kind for name,kind in [('WordDocument','doc'),('Workbook','xls'),('Book','xls'),('PowerPoint Document','ppt')] if name in names}
    if len(kinds)!=1:return ('ole','unsupported','')
    # No text parser for OLE here. 'routed' checks dispatch only.
    return (kinds.pop(),'routed','')


def parse_safe(text):
    if re.search(r'<!\s*(?:DOCTYPE|ENTITY)',text,re.I):
        raise ValueError('blocked declaration')
    return fromstring(text)


def inspect_zip(data):
    bad=('zip','malformed','')
    blocked=('zip','blocked','')
    with ZipFile(BytesIO(data)) as z:
        members=z.infolist()
        if len(members)>64 or sum(x.file_size for x in members)>1024*1024:return blocked
        seen=set()
        for e in members:
            key=e.filename.casefold()
            if (e.flag_bits&1 or e.compress_type not in {ZIP_STORED,ZIP_DEFLATED}
                or key in seen or ':' in key or '\\' in key or len(key)>160
                or any(p in ('.','..','') for p in key.split('/'))): return blocked
            seen.add(key)
        names=set(z.namelist())
        kinds=[k for k,n in MAIN.items() if n in names]
        if len(kinds)>1:return blocked
        if '[Content_Types].xml' not in names:return ('zip','unsupported','')
        if not kinds or '_rels/.rels' not in names:return bad
        kind=kinds[0]
        parts={name:parse_safe(z.read(name).decode('utf-8-sig')) for name in names if name.endswith(('.rels','.xml'))}
        decl=parts['[Content_Types].xml'].findall('{'+TYPES+'}Override')
        if not any(d.get('PartName')=='/'+MAIN[kind] and d.get('ContentType')==CT+MIME[kind]+'+xml' for d in decl):return bad
        if any(el.get('TargetMode')=='External' for p,root in parts.items() if p.endswith('.rels') for el in root):return blocked
        links=parts['_rels/.rels'].findall('{'+PACKAGE+'}Relationship')
        if not any(el.get('Target')==MAIN[kind] and el.get('Type')==REL+'/officeDocument' for el in links):return bad
        if kind=='docx':
            source,tag=MAIN[kind],WORD
        elif kind=='xlsx':
            source,tag=('xl/sharedStrings.xml' if 'xl/sharedStrings.xml' in parts else 'xl/worksheets/sheet1.xml'),BOOK
        else:
            source,tag='ppt/slides/slide1.xml',ART
        if source not in parts:return bad
        text=''.join(x.text or '' for x in parts[source].iter('{'+tag+'}t'))
        return kind,'text' if text.strip() else 'empty',text


class CellText(HTMLParser):
    def __init__(self):
        super().__init__()
        self.in_cell=False
        self.out=[]
    def handle_starttag(self,tag,attrs):
        if tag in ('td','th'):self.in_cell=True
    def handle_endtag(self,tag):
        if tag in ('td','th'):self.in_cell=False
    def handle_data(self,text):
        if self.in_cell:self.out.append(text)


def inspect(data):
    if len(data)>1024*1024:return 'unknown','blocked',''
    if not data:return 'empty','empty',''
    kind='unknown'
    try:
        if data.startswith(b'\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1'):
            kind='ole'
            return inspect_compound(data)
        if data.startswith(b'PK\x03\x04'):
            kind='zip'
            return inspect_zip(data)
        if data.startswith(b'{\\rtf1'):
            kind='rtf'
            body=data.decode('ascii').split(' ',1)[1].split(r'\par',1)[0]
            return 'rtf','text',re.sub(r'\\u(-?\d+)\?',lambda m:chr(int(m[1])%65536),body)
        if data.startswith(b'MIME-Version:'):
            from email.parser import BytesParser
            msg=BytesParser().parsebytes(data)
            root=msg.get_payload(0)
            if (root.get_content_disposition()=='attachment' or msg.get_param('start')!=root.get('content-id')):
                return 'mhtml','blocked',''
            tag,status,body=inspect(root.get_payload(decode=True))
            if tag!='html':return 'mhtml','unsupported',''
            return 'mhtml',status,body
        if data.startswith(b'<!doctype html>'):
            kind='html'
            parser=CellText()
            parser.feed(data.decode('gb18030' if b'charset="gb18030"' in data[:100] else 'utf-8'))
            parser.close()
            return 'html','text',''.join(parser.out)
        if data.startswith((b'<?xml',b'<!DOCTYPE',b'\xff\xfe',b'\xfe\xff',b'<\x00?',b'\x00<\x00?')):
            kind='xml'
            enc=('utf-16-le' if data.startswith(b'<\x00') else 'utf-16-be' if data.startswith(b'\x00<') else 'utf-16' if data.startswith((b'\xff\xfe',b'\xfe\xff')) else 'utf-8')
            root=parse_safe(data.decode(enc))
            if root.tag=='{'+BOOK_XML+'}Workbook':
                return 'xmlsheet','text',''.join(x.text or '' for x in root.iter('{'+BOOK_XML+'}Data'))
        return 'unknown','unsupported',''
    except (UnicodeError,ParseError,BadZipFile,KeyError,IndexError):
        return kind,'malformed',''
    except ValueError:
        return kind,'blocked',''
