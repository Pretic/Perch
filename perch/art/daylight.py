"""The five timed icon groups use the original robin paths in three optical sizes."""
from theme_icons import art,base,pal,source,keys
import os,base64
from playwright.sync_api import sync_playwright

# Phase key, original palette, four tile stops, four breast stops, two flight-feather accents
swatches={
 'dawn':('mint','ffd9a3 f39264 d6695d a64a5a','f64423 ff6628 ff9c41 ffd48c','00b5ae b0ffdf'),
 'day':('cloud','80edff 269ede 207ac6 195398','fc5c2d ff8041 ffac59 ffd789','31c6ee dbfffe'),
 'breeze':('mint','a4e6af 48ae95 208477 165e6b','ff5d24 ff7b31 ffa758 ffda90','46d4af eeffe0'),
 'sunset':('neon','ffbfc1 ed8196 c25583 863d85','ff522a ff7859 ffa97a ffe193','7fb5ff c4fff9'),
 'dusk':('neon','c1ccff 8d84df 7065c0 554c9c','ff806e ff9170 ffb78c ffe1b2','77baff c2fff9')
}
for name,(src,t,b,w) in swatches.items():
 colors=pal[name]=pal[src].copy()
 for mapping,stops in [('30c9b4 099792 087c7e 065d65',t),('11a89b 068986 045e65',' '.join(t.split()[1:])),('fc5928 ff7440 ffa655 ffcf89',b),('ff6936 ff8340 ffc365',' '.join(b.split()[1:])),('15c6b9 90f8d6',w),('04b5ad 91e4c9',w)]:
  colors.update({'#'+x:'#'+y for x,y in zip(mapping.split(),stops.split())})
if __name__=='__main__':
 with sync_playwright() as pw:
  b=pw.chromium.launch(executable_path=os.getenv('PERCH_TEST_BROWSER'))
  p=b.new_page(viewport={'width':840,'height':180})
  for k in swatches:
   raw=p.evaluate((art/'build_ico.js').read_text(),dict(large=source(k),small=source(k,'small'),mini=source(k,'mini'),sizes=[16,20,24,28,32,36,40,48,56,64,72,80,96,128,256]))
   (art/(k+'.ico')).write_bytes(base64.b64decode(raw))
   (art/(k+'.svg')).write_text(source(k))
  p.set_content('<body style="margin:15px;display:flex;gap:15px;background:#f2f3f8">'+''.join('<div>'+source(k).replace('pr-',k+'-').replace('256" height="256"','147" height="147"')+'</div>' for k in swatches))
  p.screenshot(path=art/'cycles.png')
  b.close()
