"""Two-column/row controls, stripes, equal widths, low contrast, partial forms."""
from scenes import render
def grid(space,radius,dark,thin):
    back, face, ink, border, field = ('#242733','#282c37','#ccc','#555960','#343846') if dark else ('#fffafa','#fffcfa','#282828','#ded8d1','#f9eee7')
    css=f"""<style>body{{background:{back};color:{ink}}}
    .base{{position:absolute;left:3%;top:13%;width:94%;border:1px solid {border};background:{face};border-radius:12px;padding:15px 20px 0}}
    .cells{{display:grid;gap:{space}px;grid-template-columns:repeat(3,1fr)}}
    .cell{{background:{face if thin else field};border:1px solid {border};border-radius:{radius}px;padding-left:18px;height:62px;line-height:62px}}
    .wide{{grid-column:1/-1}}
    .row{{border-top:1px solid {border};margin:0 -20px;padding:15px 20px;height:74px}}
    .other{{border:1px solid {border};background:{face};left:3%;width:94%;top:77%;height:19%;border-radius:12px;padding:12px}}
    .check{{float:right;width:16px;height:16px;margin:21px 17px;border:1px solid #828282}}</style>"""
    return css+'<section class="base" data-id="group" data-xy=".4,.76"><div class="cells">'+''.join('<div data-id="item'+str(i)+'" class="cell'+(' wide' if i==6 else '')+'"><b class="check"></b>Sample file '+str(i)+'</div>' for i in range(7))+'</div><div style="height:18px"></div>'+''.join('<div class="row">Common setting</div>' for _ in range(3))+'</section><section class="other" data-id="other">Next panel</section>'
forms={f'grid-{space}-{radius}-{d}-{t}':grid(space,radius,d,t) for space,radius in [(8,6),(14,10),(5,0)] for d,t in [(False,True),(False,False),(True,False)]}
forms["rules"]='<style>body{background:white}</style>'+''.join(f'<section style="height:1px;top:{i*72}px;left:5%;width:90%;background:#bbb"></section>' for i in range(1,12))
if __name__=='__main__':render(1310,820,forms,'fixtures-grid')
