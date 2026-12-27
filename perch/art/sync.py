"""Sync the toolbar marks and the five theme tiles from the canonical SVGs.
Run after art/rebuild.py. Do not change the independent flying bird scene."""
from pathlib import Path
import re

root = Path(__file__).resolve().parents[1]
for filename, key, svg in [('index','logo','brand.svg'),('quick','brand','art/Perch-small.svg')]:
    page = root / 'ui' / f'{filename}.html'
    src = (root / svg).read_text(encoding='utf8')
    body = ''.join(line.strip() for line in src[src.index('>')+1:src.rindex('</svg>')].splitlines())
    assert "'" not in body
    text, n = re.subn(r"^ "+key+r":'.*?',$",f""" {key}:'<g stroke="none" transform="scale(.09375)">{body}</g>',""",page.read_text(encoding='utf8'), flags=re.M)
    assert n == 1
    if filename == 'index':
        for theme in ('mint','night','neon','cloud','cycle'):
            tile = src if theme == 'mint' else (root/'art'/('sunset.svg' if theme=='cycle' else theme+'.svg')).read_text(encoding='utf8')
            tile = ' '.join(tile.split()).replace('pr-',f'pk-{theme}-').replace('role="img" aria-label="Perch"','aria-hidden="true"')
            pattern = r'<svg [^>]*>\s*<defs>\s*<linearGradient id="pk-'+theme+r'-tile".*?</svg>'
            text, n = re.subn(pattern, lambda _:tile, text, flags=re.S)
            assert n == 1, theme
    page.write_text(text, encoding='utf8')

