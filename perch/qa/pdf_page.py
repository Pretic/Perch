"""Exercise PDFium page rendering via the Linux Rust adapter.
After cargo build --release --locked, run with Python, PyMuPDF and Pillow.
The adapter must have runtime/libpdfium.so alongside its executable.
"""
from pathlib import Path
import base64
import io
import json
import subprocess
import tempfile
import time

import fitz
from PIL import Image


def verify(value, number, wh, color):
    assert value['page'] == number and value['total'] == 2
    prefix, data = value['image'].split(',', 1)
    assert prefix == 'data:image/png;base64'
    raw = base64.b64decode(data, validate=True)
    with Image.open(io.BytesIO(raw)) as img:
        assert img.format == 'PNG' and img.size == wh and img.mode == 'RGB'
        img.verify()  # Validate chunk checksums.
    with Image.open(io.BytesIO(raw)) as img:
        assert img.getpixel((img.width//2, img.height//2)) == color
        assert img.getpixel((img.width-2, 2)) == (255, 255, 255)


def check():
    exe = Path(__file__).resolve().parents[2] / 'target/release/Perch'
    with tempfile.TemporaryDirectory() as scratch:
        docs = Path(scratch).resolve() / 'PDF 样本'
        docs.mkdir()
        pdf = docs / '原始页面.PDF'
        with fitz.open() as source:
            portrait = source.new_page(width=400, height=600)
            portrait.draw_rect((120, 190, 300, 410), fill=(1, 0, 0))
            portrait.insert_text((30, 55), "PDF first page marker", fontsize=16)
            landscape = source.new_page(width=800, height=400)
            landscape.draw_rect((200, 160, 600, 280), fill=(0, 0, 1))
            # No text at all on page two. Rendering must not depend on OCR.
            source.save(pdf)
        (docs / 'other.txt').write_text('plain text')
        (docs / 'broken.pdf').write_bytes(b'not a pdf')
        with subprocess.Popen([exe, docs.parent / 'index'], stdin=-1, stdout=-1, text=True) as proc:
            def call(op, *, reject=False, **params):
                proc.stdin.write(json.dumps(dict(op=op, **params)) + '\n')
                proc.stdin.flush()
                response = json.loads(proc.stdout.readline())
                assert ('error' in response) == reject, str(response)[:150]
                return response.get('result')

            def wait_for(cond):
                for _ in range(160):
                    if cond(call('status')):
                        return
                    time.sleep(.05)
                raise TimeoutError(call('status'))

            try:
                call('add', path=str(docs))
                wait_for(lambda s: s['files'] == 3)
                files = {x['name']: x for x in call('search', mode='file', q='', root=str(docs))['items']}
                def entry_args(path):
                    return dict(entry=True, doc=abs(files[path.name]['id']), expectedPath=str(path))

                ref = entry_args(pdf)
                verify(call('pdfPage', **ref, page=2), 2, (1100, 550), (0, 0, 255))
                verify(call('pdfPage', **ref, page=1), 1, (1000, 1500), (255, 0, 0))
                for invalid in [0, -1, 3, 1.5, 2**33]:
                    call('pdfPage', **ref, page=invalid, reject=True)
                for path in (docs / 'other.txt', docs / 'broken.pdf'):
                    call('pdfPage', **entry_args(path), page=1, reject=True)
                call('pdfPage', **dict(ref, expectedPath=str(docs/'elsewhere.pdf')), page=1, reject=True)
                call('pdfPage', **dict(ref, doc=999999999), page=1, reject=True)

                call('semantic', path=str(docs), enabled=False, full=True)
                wait_for(lambda s: s['indexed'] >= 2)
                results = call('search', mode='keyword', persistent=True, q='page marker')
                match = next(x for x in results['items'] if x['name'] == pdf.name)
                assert 'page marker' in match['text']
                stored = dict(entry=False, doc=match['id'], expectedPath=str(pdf))
                verify(call('pdfPage', **stored, page=2), 2, (1100, 550), (0, 0, 255))
                assert 'page marker' in call('chunk', doc=match['id'], pos=0)['text']

                call('pause', enabled=True)
                with pdf.open('ab') as f:
                    f.write(b'\n')
                call('pdfPage', **ref, page=1, reject=True)
                call('pdfPage', **stored, page=1, reject=True)
                print('PASS PDF paths, page bounds, dimensions, RGB, PNG checksum, textless page, indexed and stale files')
            finally:
                proc.stdin.close()
                assert proc.wait(timeout=30) == 0


if __name__ == '__main__':
    check()
