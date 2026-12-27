"""Real browser playback against a mock WebView2 host. Requires ffmpeg on the QA machine only."""
from pathlib import Path
from tempfile import TemporaryDirectory
import secrets, subprocess, sys
from main_protocol import BRIDGE
from main_ui import chromium, find_project

mock = r"""
const basic = chrome.webview.postMessage;
const files = ['mp3','mp4','txt','wav','m3u8','webm'].map((ext,i)=>({
 name:['会议录音','项目演示','会议纪要','损坏文件','播放列表','产品展示'][i]+'.'+ext,
 path:base+'\\本地文件 '+i+'.'+ext,id:202+i,kind:'other',ext,sz:6603000000,mt:1765123456000000000,
}));
chrome.webview.postMessage=msg=>{
 if(!['mediaPlay','panelInit','search'].includes(msg.op))return basic(msg);
 req.push(msg);
 const result = msg.op==='search'?{items:files,total:files.length,note:'',ms:2}:
   msg.op==='panelInit'?{kind:'reader',mode:'file',term:'',item:files[0]}:
   {url:'https://perch-media.invalid/'+String(msg.doc).padStart(32,'0')};
 queueMicrotask(()=>receive({data:{id:msg.id,result}}))
};
"""
errors=[]
calls=[]
def ff(*args):
    subprocess.run(['ffmpeg','-v','error','-y','-nostdin',*args],check=True)
with TemporaryDirectory() as d, chromium() as b:
    out=Path(sys.argv[1]) if len(sys.argv)>1 else None
    if out: out.mkdir(exist_ok=True,parents=True)
    media=Path(d)
    ff('-f','lavfi','-i','sine=duration=10:frequency=440',str(media/'202.mp3'))
    for idx,ext,codec in [(203,'mp4','libx264'),(207,'webm','libvpx')]:
        ff('-f','lavfi','-i','testsrc2=duration=9:size=320x180:rate=8','-threads','1','-c:v',codec,str(media/f'{idx}.{ext}'))
    def route(r):
        url=r.request.url
        if not url.startswith('https://perch-media.invalid/'):
            errors.append(url)
            return r.abort()
        doc=int(url.split('/')[-1])
        calls.append(doc)
        data={202:('audio/mpeg','mp3'),203:('video/mp4','mp4'),205:('audio/wav','wav'),207:('video/webm','webm')}
        mime,ext=data[doc]
        raw=(media/f'{doc}.{ext}').read_bytes() if doc!=205 else b'not playable'
        header=r.request.headers.get('range','')
        h={'Content-Type':mime,'Cache-Control':'no-store','Accept-Ranges':'bytes','X-Content-Type-Options':'nosniff'}
        start=0
        if header:
            start=int(header.split('=')[1].split('-')[0])
            h['Content-Range']=f'bytes {start}-{len(raw)-1}/{len(raw)}'
        return r.fulfill(status=206 if header else 200,headers=h,body=raw[start:])
    template=(find_project()/'ui/index.html').read_text()
    nonce=secrets.token_hex(16)
    template=template.replace("script-src 'unsafe-inline'",f"script-src 'nonce-{nonce}'; base-uri 'none'; form-action 'none'").replace('<script>',f'<script nonce="{nonce}">')
    def window(panel):
        p=b.new_page(viewport=dict(width=640 if panel else 1330,height=780),reduced_motion='reduce')
        p.set_default_timeout(4800)
        p.on('pageerror',lambda e:errors.append(e.stack))
        p.route('https://**/*',route)
        p.evaluate('()=>{'+BRIDGE+mock+'}')
        p.set_content(template.replace('<head>','<head><meta name="perch-panel">') if panel else template)
        return p
    p=window(False)
    def shot(label):
        if out:p.screenshot(path=str(out/(label+'.png')))
    def row(n):
        p.locator('.hit').nth(n).click()
    def play(tag):
        p.click('#localPlayer .listen')
        p.wait_for_function("t=>document.querySelector('#localPlayer '+t)?.currentTime>0",arg=tag)
        player=p.locator('#localPlayer '+tag)
        player.evaluate('e=>{e.pause();e.currentTime=5.5}')
        p.wait_for_function("t=>{const el=document.querySelector('#localPlayer '+t);return el&&!el.seeking&&el.currentTime>=5.49}",arg=tag)
        assert player.evaluate('e=>e.paused')
    p.wait_for_selector('#localPlayer .listen')
    assert not calls and p.evaluate("req.every(x=>x.op!=='mediaPlay')")
    shot('audio-idle')
    play('audio')
    shot('audio-active')
    row(1)
    assert not p.locator('audio').count() and p.evaluate("req.some(x=>x.op==='mediaStop')")
    shot('video-idle')
    if p.evaluate('!!document.createElement("video").canPlayType(\'video/mp4; codecs="avc1.42E01E"\')'):
        play('video')
        shot('mp4')
        print('PASS MP4 H.264')
    else: print('SKIP H.264 decoder not available')
    row(5)
    play('video')
    shot('webm')
    # Playwright provides user activation for this request on Chromium.
    p.locator('#localPlayer video').evaluate('e=>e.requestFullscreen()')
    p.wait_for_function('()=>document.fullscreenElement?.tagName==="VIDEO"')
    assert p.locator('#localPlayer video').evaluate("e=>getComputedStyle(e).maxHeight==='none'")
    assert p.evaluate("()=>document.fullscreenElement.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true}))")
    p.evaluate("()=>document.exitFullscreen()")
    p.wait_for_function("()=>!document.fullscreenElement")
    assert p.locator('#localPlayer video').count()==1
    print('PASS video fullscreen layout and Escape handoff')
    p.click('#localPlayer .mediaState button')
    assert not p.locator('video').count()
    row(2)
    assert not p.locator('#localPlayer').count()
    row(4)
    assert not p.locator('#localPlayer').count()
    row(3)
    p.click('#localPlayer .listen')
    p.wait_for_function("()=>document.querySelector('#localPlayer [role=status]')?.textContent.includes('打开原文件')")
    assert p.locator('#open').is_visible()
    shot('unsupported')
    row(0)
    play('audio')
    p.click('#previewToggle')
    assert not p.locator('audio').count()
    p.click('#previewToggle')
    p.wait_for_selector('#localPlayer .listen')
    # Switch to the next item before the previous request can resolve.
    old_calls=len(calls)
    counts=p.evaluate("""()=>{
        const mark=req.length;
        for(let i=0;i<150;i++){
            for (const j of [0,1,2]){
                document.querySelectorAll('.hit')[j].click();
                if(j!==2)document.querySelector('#localPlayer .listen').click();
            }
        }
        return ['mediaPlay','mediaStop'].map(op=>req.slice(mark).filter(m=>m.op===op).length)
    }""")
    p.wait_for_timeout(120)
    assert counts==[300,300] and len(calls)==old_calls, (counts,old_calls,len(calls))
    assert not p.locator('audio,video,#localPlayer').count()
    print('PASS 300 rapid playback requests cancelled before the host responds, zero stale loads')
    p.close()
    p=window(True)
    p.wait_for_selector('#localPlayer .listen')
    play('audio')
    shot('reader')
    p.close()
    assert not errors,errors
    print('PASS MP3/WebM play, pause, seek, stop, selection, 6+ GB catalog entry, unavailable codec, no prefetch, detached window.')

