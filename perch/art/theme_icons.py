"""Rebuild the additional three Windows icon families, using Chromium to rasterize the SVGs."""
from pathlib import Path as P
import sys,os,json,re,base64
from playwright.sync_api import sync_playwright
base=P(__file__).resolve().parent.parent
art=base/'art'
keys=['mint','night','neon','cloud']
# Each column retains the original vector geometry at all three optical sizes.
palette="""30c9b4 547ba7 c3a1ff 93dafe
099792 345780 9c74ef 4496ff
087c7e 274566 775dd2 306cde
065d65 1e3558 5840a1 244fae
9dfce2 c3faff fff2ff ffffff
13c4be 84b7ff e09aff 8ef0ff
a6ffee a4d2ff ffe8ff ffffff
079c99 87a9d5 b1abff aee4ff
075863 25456a 9a86d9 305fa3
f3fffa f4f8ff fffcff ffffff
c1eee3 c0e6fc dbd3ff e1f2ff
fff5e4 fefcfa fff0ff fff8ed
fff1df fff0d5 ffd4ff fff4df
6ce2cd 84effa 8fefff 82d8ff
fc5928 ff7941 ff4c91 ff6024
ff7440 ff9252 ff70b7 ff7840
ffa655 ffc56c ffa1c2 ffab56
ffcf89 ffe5af ffdbbf ffce8c
006c69 157686 422b96 164796
00847e 22a4b6 7057ce 1f60d1
50ceba 9efbe8 a3beff 6cb4ff
04b5ad 38c9c7 42bafa 239ef9
27d2c0 78ece3 72ecff 68ccff
91e4c9 aef6e7 c5faff c6ecff
f7fffa f8ffff fffdff ffffff
b6ffdd bffff4 f3edff e3faff
dbfff0 d3f8ff f7e6ff ffffff
7bd6ba 66cddc a1cdff 9dd6ff
063b3d 152337 361346 15294a
ccffeb dafffd ddfaff e6f4ff
11a89b 537da1 b98aff 66bcff
068986 304e72 9265e5 247dee
045e65 203958 5f45ac 2556b8
ff6936 ff7d44 ff4884 ff6434
ff8340 ff9844 ff75ae ff8f43
ffc365 ffdf8f ffc2c2 ffc674
15c6b9 44d4ca 34bbff 4bbfff
90f8d6 d1fff0 b2faff c6ebff
008079 218eaf 6b3cb6 0b4eb3
f2fff6 f2feff fdf3ff ffffff
003536 0b192e 30194c 112342
c6ffe5 91ecff b6f6ff c0e6ff"""
pal={k:{'#'+l.split()[0]:'#'+l.split()[i] for l in palette.splitlines()} for i,k in enumerate(keys)}
def tint_art(text,key):
 return re.sub(r'#[0-9a-fA-F]{6}\b',lambda m:pal[key].get(m[0].lower(),m[0]),text)
def source(key,variant='large'):
 return tint_art((base/'brand.svg' if variant=='large' else art/f'Perch-{variant}.svg').read_text(),key)
def css(small=False):
 svg=source('mint','small' if small else 'large')
 parts=['/* Perch · shared, theme-aware brand stops */']
 for k in keys[1:]:
  p=f':root[data-theme={k}] '
  for grad,id in re.findall(r'(<(?:radial|linear)Gradient id="([^"]+)".*?</(?:radial|linear)Gradient>)',svg,re.S):
   for i,c in enumerate(re.findall('stop-color="(#[0-9a-f]{6})"',grad)):
    if c not in pal[k]:continue
    name=p+f'#{id} stop:nth-child({i+1})'
    parts.append(name+('' if small else ','+name.replace('#pr-','#scene-'))+'{stop-color:'+pal[k][c]+'}')
  for c in re.findall('fill="(#[0-9a-f]{6})"',svg):
   if c in pal[k]:
    parts.append(p+('' if small else ':is(.logo,.songbird) ')+f'[fill="{c}"]'+'{fill:'+pal[k][c]+'}')
 return '\n'.join(parts)
def brand_card(k):
 return re.sub(r'\s+',' ',source(k).replace('pr-','pk-'+k+'-')).replace('role="img" aria-label="Perch"','aria-hidden="true"')
if __name__=='__main__':
 with sync_playwright() as pw:
  b=pw.chromium.launch(executable_path=os.getenv('PERCH_TEST_BROWSER'))
  p=b.new_page(viewport={'width':1070,'height':241})
  for k in keys[1:]:
   raw=p.evaluate((art/'build_ico.js').read_text(),dict(large=source(k),small=source(k,'small'),mini=source(k,'mini'),sizes=[16,20,24,28,32,36,40,48,56,64,72,80,96,128,256]))
   (art/(k+'.ico')).write_bytes(base64.b64decode(raw))
   (art/(k+'.svg')).write_text(source(k))
  p.set_content('<body style="margin:15px;display:flex;gap:18px;background:#f4f6fb">'+''.join('<div>'+brand_card(k).replace('256" height="256"','150" height="150"')+'<br>'+''.join(source(k,'mini' if s<=20 else 'small').replace('256" height="256"',str(s)+'" height="'+str(s)+'"').replace('prs-',f'pr-{k}-{s}-') for s in [16,20,24,32,40])+'</div>' for k in keys)+'</body>')
  p.screenshot(path=art/"icons.png")
  b.close()

