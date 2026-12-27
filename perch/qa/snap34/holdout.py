from scenes import render, scenes, dialog, nested, ppt
templates={**scenes}
templates.update({'dialog-xl':dialog(16,host='#e3e7ec'),'nested-xl':nested(14),'dark-paper':ppt('#272827','0 1px 7px #0008')})
compact={k:v+'<style>header{height:100px}.side{top:101px}.guide{top:100px}</style>' for k,v in templates.items() if k.startswith('ppt') or k=='dark-paper'}
if __name__=='__main__':
    for w,h in [(1366,768),(1920,1080)]:
        render(w,h,templates,f'fixtures-{w}')
    render(1366,768,compact,'fixtures-compact')
