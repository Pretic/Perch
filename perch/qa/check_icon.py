"""Verify Windows PE RT_GROUP_ICON and RT_ICON data against one or more .ico files.

python mingw/check_icon.py original.ico app.exe setup.exe
python mingw/check_icon.py 101=original.ico 102=dark.ico 103=neon.ico 104=light.ico app.exe
"""
from pathlib import Path
from struct import unpack_from
import sys

def icons_from_pe(path):
    data=Path(path).read_bytes()
    def read(fmt,offset):
        return unpack_from('<'+fmt,data,offset)
    assert data[:2]==b'MZ'
    pe,=read('I',60)
    assert data[pe:pe+4]==b'PE\x00\x00'
    arch,num=read('HH',pe+4)
    assert arch==0x8664,'Not x64 PE'
    optlen,=read('H',pe+20)
    opt=pe+24
    assert read('H',opt)==(0x20b,),'Not PE32+'
    resource,=read('I',opt+112+16)
    sections=[read('IIII',opt+optlen+i*40+8) for i in range(num)]
    def convert(va):
        for size,addr,n,offset in sections:
            if addr<=va<addr+n:
                return offset+va-addr
        raise ValueError('Unmapped RVA '+str(va))
    root=convert(resource)
    def directory(ptr):
        p=root+(ptr&0x7fffffff)
        names,ids=read('HH',p+12)
        return dict(read('II',p+16+8*i) for i in range(names,names+ids))
    def blobs(t):
        groups=directory(directory(0)[t])
        for g,langptr in groups.items():
            for lang,ptr in directory(langptr).items():
                assert ptr<0x80000000
                at,size=read('II',root+ptr)
                at=convert(at)
                yield (g,lang),data[at:at+size]
    raw=dict(blobs(3))
    result={}
    for (gid,lang),grp in blobs(14):
        tag,typ,n=unpack_from('<HHH',grp)
        assert tag==0 and typ==1 and n and len(grp)==6+n*14
        frames=[]
        for i in range(n):
            w,h,colors,reserved,planes,bpp,size,ordinal=unpack_from('<BBBBHHIH',grp,6+i*14)
            img=raw[ordinal,lang]
            assert len(img)==size
            frames.append((w or 256,h or 256,img))
        result[gid,lang]=frames
    return result
def from_ico(path):
    data=Path(path).read_bytes()
    tag,typ,n=unpack_from('<HHH',data)
    assert tag==0 and typ==1 and n
    frames=[]
    for i in range(n):
        w,h,colors,reserved,planes,bpp,size,at=unpack_from('<BBBBHHII',data,6+i*16)
        frames.append((w or 256,h or 256,data[at:at+size]))
    return frames
if __name__=='__main__':
    targets=[];expected={}
    for item in sys.argv[1:]:
        if item.lower().endswith('.ico'):
            n,sep,name=item.partition('=')
            expected[int(n) if sep else 101]=from_ico(name if sep else item)
        else:
            targets.append(item)
    assert targets
    for path in targets:
        groups=icons_from_pe(path)
        for gid,frames in expected.items():
            check=[f for (g,l),f in groups.items() if g==gid]
            assert check and all(f==frames for f in check), (gid,path)
        for (gid,lang),frames in groups.items():
            print(path,'OK' if gid in expected else 'unchecked',gid,lang,len(frames),'frames',','.join(str(w) for w,h,img in frames))
