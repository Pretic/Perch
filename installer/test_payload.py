"""Dry-run notice and runtime file checks. No MSI, build tool or user profile required."""
from pathlib import Path
from tempfile import TemporaryDirectory

from make_msi import verify_payload


def check():
    root = Path(__file__).resolve().parent
    fixture = {
        'LICENSE': root.parent / 'LICENSE',
        **{
            'licenses/' + n: root.parent / 'perch' / 'licenses' / n
            for n in ('Original-MIT.txt', 'Perch-MIT.txt', 'WebView2-LICENSE.txt',
                      'WebView2-NOTICE.txt', 'Rust-Dependencies.txt')
        },
    }
    sample = fixture['LICENSE']
    for name in ['Perch.exe', 'Perch.installed', 'SHA256SUMS.txt', 'WebView2Loader.dll',
                 'runtime/pdfium.dll', 'runtime/pdfium-licenses/LICENSE',
                 'Icons/Mint.ico', 'Icons/Night.ico', 'Icons/Neon.ico', 'Icons/Cloud.ico']:
        fixture[name] = sample

    def reject(files, reason):
        try:
            verify_payload(files, root)
        except RuntimeError:
            return
        raise AssertionError('Accepted ' + reason)

    verify_payload(fixture, root)
    for item in fixture:
        reject({k: v for k, v in fixture.items() if k != item}, 'missing ' + item)
    for name in ('runtime/MSVCP140.dll', 'runtime/vcruntime140_1.dll', 'runtime/tesseract/VCRUNTIME140.DLL',
                 'runtime/llama-server.exe', 'runtime/tesseract/tesseract.exe',
                 'extra.exe', 'runtime/Perch.exe', 'runtime/extra.dll', 'tools/setup.ps1', 'tools/test.cmd'):
        reject({**fixture, name: sample}, name)
    with TemporaryDirectory() as work:
        stale = Path(work) / 'LICENSE'
        stale.write_bytes(b'not the current notice')
        for name in ('LICENSE', 'licenses/Perch-MIT.txt', 'licenses/Original-MIT.txt'):
            reject({**fixture, name: stale}, 'mismatched ' + name)
    print('PASS required notices and files, stale notices, optional components, excluded DLLs and scripts')


if __name__ == '__main__':
    check()
