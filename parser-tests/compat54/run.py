"""Run a bounded synthetic corpus through the Rust document library."""
import argparse
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--sets', type=int, default=3)
    parser.add_argument('--rounds', type=int, default=1)
    args = parser.parse_args()
    if not 1 <= args.sets <= 50 or not 1 <= args.rounds <= 256:
        parser.error('sets 1–50, rounds 1–256')
    here = Path(__file__).resolve().parent
    manifest = here.parent / 'Cargo.toml'
    if not manifest.is_file() or not (here.parent / 'examples/compat54.rs').is_file():
        parser.error('please use the copy in parser-tests/compat54 inside the source tree')
    with TemporaryDirectory(prefix='perch-compat54-') as work:
        subprocess.run([sys.executable, '-B', str(here / 'lab.py'), 'emit', 'suite',
                        '--sets', str(args.sets)], cwd=work, check=True)
        subprocess.run(['cargo', 'run', '--manifest-path', str(manifest), '--locked', '--offline',
                        '--example', 'compat54', '--', str(Path(work) / 'suite'),
                        str(args.sets), str(args.rounds)], cwd=here.parent.parent, check=True)


if __name__ == '__main__':
    main()
