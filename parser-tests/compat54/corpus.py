"""Closed, generated fixture set. Does not open any user or index directory."""
from dataclasses import dataclass
from functools import lru_cache
from hashlib import sha256
from pathlib import Path
import zlib, base64
from office import MAIN, METADATA, word, workbook, slides, zip_bytes

SEEDS = {
    "doc": "47006bb9976a0cc5746bf83ea64b1b91896a12d8e0605b8b4d70f8778b1bfc23",
    "xls": "c3ed5cb0a1b8712ff2dc2a070c42ed9e1dea9af7ea902abb69dac25749da3c7b",
    "ppt": "7b0882d7b44bc1c94b192efbf3ebb57b17ecb7eafdd5f848c6da7e508005b927",
}
CHECK = "风险复查"
OLD = "PERCH00000000".encode("utf-16-le")
BOOK_XML = 'urn:schemas-microsoft-com:office:spreadsheet'


@lru_cache(maxsize=3)
def seed(kind):
    path = Path(__file__).resolve().parent / 'seeds' / ('seed.' + kind + '.zlib.txt')
    if path.is_symlink() or path.stat().st_size > 16000:
        raise ValueError('Unexpected seed location or size')
    compressed = base64.b64decode(path.read_bytes())
    if sha256(compressed).hexdigest() != SEEDS[kind]:
        raise ValueError('Seed checksum mismatch')
    raw = zlib.decompress(compressed)
    if raw.count(OLD) != 1 or raw.count(CHECK.encode('utf-16-le')) != 1:
        raise ValueError('Unexpected seed content')
    return raw


@dataclass(frozen=True)
class Fixture:
    key: str
    label: str
    ext: str
    status: str
    kind: str
    content: bytes
    marker: str

    @property
    def relative(self):
        group = '正文' if self.status == 'text' else '边界'
        return f'{group}/第{self.key[:5]}组 资料/{self.key[5:]}_{self.label}.{self.ext}'

    def expectation(self):
        return dict(id=self.key, relative=self.relative, ext=self.ext, kind=self.kind,
                    status=self.status, bytes=len(self.content), sha256=sha256(self.content).hexdigest(),
                    required=[self.marker, CHECK] if self.marker else [], forbidden=[METADATA])


def html_book(text, charset):
    s = (f'<!doctype html><html><head><meta charset="{charset}"><title>{METADATA}</title></head>'
         f'<body><table><tr><td>{text}</td></tr></table></body></html>')
    return s.encode(charset)


def xml_book(text, codec):
    return (f'<?xml version="1.0" encoding="{codec}"?><Workbook xmlns="{BOOK_XML}" xmlns:ss="{BOOK_XML}">'
            '<Worksheet ss:Name="清单"><Table><Row><Cell>'
            f'<Data ss:Type="String">{text}</Data></Cell></Row></Table></Worksheet></Workbook>').encode(codec)


def rtf(text):
    values = ''.join(ch if ord(ch) < 128 else r'\u%d?' % (ord(ch) if ord(ch)<32768 else ord(ch)-65536) for ch in text)
    return (r'{\rtf1\ansi\ansicpg936\uc1 ' + values + r'\par}').encode('ascii')


def cases(num):
    if not 1 <= num <= 99999:
        raise ValueError('invalid set number')
    i = 0

    def make(label, ext, kind, generator, status='text'):
        nonlocal i
        i += 1
        key = f'{num:05d}{i:03d}'
        marker = 'PERCH' + key if status == 'text' else ''
        return Fixture(key, label, ext, status, kind, generator(marker), marker)

    for kind, exts in [('doc', ['doc','wps','docx']), ('xls',['xls','et','xlsx']), ('ppt',['ppt','dps','pptx'])]:
        for e in exts:
            yield make('传统容器',e,kind,lambda m:seed(kind).replace(OLD,m.encode('utf-16-le')))
    for kind, gen, exts in [('docx',word,['docx','doc','wps']),('xlsx',workbook,['xlsx','xls','et']),
                            ('pptx',slides,['pptx','ppt','dps'])]:
        for e in exts:
            yield make('开放封装',e,kind,lambda m:zip_bytes(gen(m+' '+CHECK)))
    yield make('分段加粗','DOCX','docx',lambda m:zip_bytes(word(m+' '+CHECK,split=True)))
    yield make('内联单元格','xlsx','xlsx',lambda m:zip_bytes(workbook(m+' '+CHECK,shared=False)))
    for ext in ['rtf','doc','wps']:
        yield make('富文本',ext,'rtf',lambda m:rtf(m+' '+CHECK))
    for codec in ['utf-8','gb18030']:
        yield make('网页表格'+codec,'xls','html',lambda m:html_book(m+' '+CHECK,codec))
    for codec in ['utf-8','utf-16']:
        yield make('电子表格'+codec,'xls','xmlsheet',lambda m:xml_book(m+' '+CHECK,codec))
    yield make('空段落','docx','docx',lambda _:zip_bytes(word('')),'empty')
    yield make('空字节','doc','empty',lambda _:b'','empty')
    yield make('封装截断','docx','zip',lambda _:zip_bytes(word(METADATA))[:-30],'malformed')
    yield make('容器截断','xls','ole',lambda _:seed('xls')[:256],'malformed')
    yield make('无主部件','docx','zip',lambda _:zip_bytes({p:s for p,s in word(METADATA).items() if p!=MAIN['docx']}),'malformed')
    yield make('无关压缩包','xlsx','zip',lambda _:zip_bytes({'info.txt':METADATA}),'unsupported')
    yield make('混合主部件','docx','zip',lambda _:zip_bytes({**word(METADATA),**workbook(METADATA)}),'blocked')
    yield make('禁止实体声明','xls','xml',lambda _:b'<!DOCTYPE Workbook [<!ENTITY sample "sample">]><Workbook/>','blocked')
    yield make('大小写冲突','docx','zip',lambda _:zip_bytes({**word(METADATA),'WORD/document.xml':word(METADATA)[MAIN['docx']]}),'blocked')
    yield make('格式错位','xls','unknown',lambda _:b'not an office file\x00\x01\xff','unsupported')
    for codec in ['utf-16-le','utf-16-be']:
        yield make('无标记'+codec,'xls','xmlsheet',lambda m:xml_book(m+' '+CHECK,codec))
    for ext,codec,enc in [('doc','utf-8','base64'),('wps','gb18030','quoted-printable'),('xls','utf-8','8bit')]:
        yield make('网页归档',ext,'mhtml',lambda m:mhtml(m+' '+CHECK,codec,enc))
    yield make('附件根','doc','mhtml',lambda _:mhtml('abc','utf-8','8bit',disposition='attachment'),'blocked')
    yield make('根标识冲突','wps','mhtml',lambda _:mhtml('abc','utf-8','8bit',primary='other'),'blocked')


def mhtml(text,codec,transfer,disposition='inline',primary='root'):
    import base64,quopri
    body=html_book(text,codec)
    if transfer=='base64':body=base64.b64encode(body)
    if transfer=='quoted-printable':body=quopri.encodestring(body)
    prefix=(f'MIME-Version: 1.0\r\nContent-Type: multipart/related; boundary="part";\r\n\tstart="<{primary}>"\r\n\r\n'
            f'--part\r\nContent-ID: <root>\r\nContent-Type: text/html; charset={codec}\r\n'
            f'Content-Transfer-Encoding: {transfer}\r\nContent-Disposition: {disposition}\r\n\r\n').encode()
    return prefix+body+b'\r\n--part\r\nContent-Type: text/html\r\n\r\n<p>PERCHMETAEXCLUDE</p>\r\n--part--\r\n'
