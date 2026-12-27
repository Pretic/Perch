"""Generate deterministic large parser fixtures. Run from the source root.
Requires the small parser-tests/fixtures files. Writes about 470 MiB under bigtests.
"""
from pathlib import Path
import zipfile

OUT = Path(__file__).parent / 'fixtures'
SOURCE = OUT.parents[1] / 'parser-tests' / 'fixtures'
OUT.mkdir(exist_ok=True)
MiB = 1024**2

with (OUT / "large.txt").open('wb') as f:
    f.write(b'a' * 65535)
    f.write("跨块识别".encode())
    unit = ("常规档案备查" * 4096).encode()
    for _ in range(1500):
        f.write(unit)
    f.write("末尾检索词大文本".encode())
for enc in ['gb18030', 'utf-16']:
    (OUT / (enc+'.txt')).write_text("z"*65535+"跨块识别测试𠀀另一个编码"+"x"*68000+"末尾检索词",encoding=enc)

def large_archive(base, target, members):
    with zipfile.ZipFile(SOURCE / base) as src, zipfile.ZipFile(OUT / target, 'w') as dst:
        for name in src.namelist():
            if name not in members:
                dst.writestr(name,src.read(name))
            else:
                with dst.open(name,'w') as f:
                    members[name](f)
    assert (OUT / target).stat().st_size > 100*MiB

def word(f):
    f.write(b'<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>')
    line = ('<w:p><w:r><w:t>'+'会议资料摘要'*50+'</w:t></w:r></w:p>').encode()
    for _ in range(1200):
        f.write(line*100)
    f.write('<w:p><w:r><w:t>末尾检索词大文档</w:t></w:r></w:p></w:body></w:document>'.encode())

large_archive('长报告.docx','large.docx',{'word/document.xml':word})
n = 500001
xmlns = 'xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"'

def dictionary(f):
    f.write(f'<sst {xmlns} count="{n+3}" uniqueCount="{n}">'.encode())
    for i in range(n-1):
        f.write(f'<si><t>年度会议材料归档检查清单第{i}项</t></si>'.encode())
    f.write('<si><t>末尾检索词大工作簿</t></si></sst>'.encode())

def sheet(f):
    f.write(f'<worksheet {xmlns}><sheetData>'.encode())
    for i in range(n-1):
        j = i+1
        f.write((f'<row r="{j}"><c r="A{j}" t="s"><v>{i}</v></c>'
                 f'<c r="B{j}" t="inlineStr"><is><t>内联单元格数据复核</t></is></c>'
                 f'<c r="C{j}"><v>{j}</v></c></row>').encode())
    f.write((f'<row r="{n}">' + ''.join(f'<c r="{letter}{n}" t="s"><v>{i}</v></c>'
              for letter,i in zip("ABCD",[123,0,77777,n-1])) + '</row></sheetData></worksheet>').encode())

large_archive('工作簿.xlsx','large.xlsx', {'xl/sharedStrings.xml':dictionary,'xl/worksheets/sheet1.xml':sheet})
# Insert an image-sized, non-text stream before the last page's content.
# Rebuild classic xref so the second page's actual text is beyond 100 MiB.
pdf = (SOURCE/'中文页.pdf').read_bytes()
a, tail = pdf.split(b'11 0 obj\n')
content, xref = tail.split(b'\nxref\n')
entries, tail = xref.split(b'\n\ntrailer\n')
trailer, _ = tail.split(b'\nstartxref\n')
with (OUT/'large.pdf').open('wb') as f:
    f.write(a)
    extra = f.tell()
    f.write(f'12 0 obj\n<</Length {101*MiB}>>\nstream\n'.encode())
    for _ in range(101):
        f.write(b'w'*MiB)
    f.write(b'\nendstream\nendobj\n\n')
    last = f.tell()
    f.write(b'11 0 obj\n'+content+b'\n')
    pos = f.tell()
    f.write(b'xref\n0 13\n')
    f.write(b'\n'.join(entries.splitlines()[1:-1])+b'\n')
    f.write(f'{last:010d} 00000 n \n{extra:010d} 00000 n \n\ntrailer\n'.encode())
    f.write(trailer.replace(b'Size 12',b'Size 13'))
    f.write(f'\nstartxref\n{pos}\n%%EOF\n'.encode())

# One exceptionally long XML text node, including entities split across reads.
with zipfile.ZipFile(OUT/'single.docx', 'w', compression=zipfile.ZIP_DEFLATED, compresslevel=1) as z:
    with z.open('word/document.xml','w') as f:
        f.write(b'<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>')
        block = ('多字节&amp;文档数据'*2048).encode()
        for _ in range(2300):
            f.write(block)
        f.write('末尾&amp;单节点标记</w:t></w:r></w:p></w:body></w:document>'.encode())

# Workbook with interleaved common and row-specific dictionary references.
with zipfile.ZipFile(OUT/'large.xlsx') as src, zipfile.ZipFile(OUT/'mixed.xlsx','w') as dst:
    for n in src.namelist():
        if n == 'xl/worksheets/sheet1.xml':
            with dst.open(n,'w') as f:
                f.write(b'<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>')
                for i in range(100000):
                    j=i+1
                    f.write((f'<row r="{j}"><c r="A{j}" t="s"><v>{i}</v></c>'
                         f'<c r="B{j}" t="s"><v>0</v></c>'
                         f'<c r="C{j}" t="s"><v>394578</v></c></row>').encode())
                f.write(b'</sheetData></worksheet>')
        else:
            dst.writestr(n,src.read(n))

for p in sorted(OUT.iterdir()):
    print(f"{p.name} {p.stat().st_size / MiB:7.2f} MiB")
