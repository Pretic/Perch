"""Small synthetic OPC packages. Does not read or automate any application."""
from io import BytesIO
from xml.sax.saxutils import escape
from zipfile import ZipFile, ZipInfo, ZIP_STORED

REL = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
PACKAGE = "http://schemas.openxmlformats.org/package/2006/relationships"
TYPES = "http://schemas.openxmlformats.org/package/2006/content-types"
CT = "application/vnd.openxmlformats-officedocument."
WORD = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
BOOK = "http://schemas.openxmlformats.org/spreadsheetml/2006/main"
SHOW = "http://schemas.openxmlformats.org/presentationml/2006/main"
ART = "http://schemas.openxmlformats.org/drawingml/2006/main"
MAIN = {"docx":"word/document.xml", "xlsx":"xl/workbook.xml", "pptx":"ppt/presentation.xml"}
MIME = {"docx":"wordprocessingml.document.main", "xlsx":"spreadsheetml.sheet.main", "pptx":"presentationml.presentation.main"}
METADATA = "PERCHMETAEXCLUDE"


def zip_bytes(files):
    out = BytesIO()
    with ZipFile(out, "w", compression=ZIP_STORED) as z:
        for name, body in files.items():
            info = ZipInfo(name, date_time=(2024, 1, 1, 0, 0, 0))
            info.create_system = 0
            z.writestr(info, body.encode("utf-8"))
    return out.getvalue()


def rels(*args):
    links = []
    for i, (kind, target) in enumerate(args, 1):
        base = PACKAGE if kind.startswith('metadata/') else REL
        links.append(f'<Relationship Id="rId{i}" Type="{base}/{kind}" Target="{target}"/>')
    return f'<Relationships xmlns="{PACKAGE}">' + ''.join(links) + '</Relationships>'


def package(kind, parts):
    files = {
        "_rels/.rels":rels(("officeDocument", MAIN[kind]), ("metadata/core-properties","docProps/core.xml")),
        "docProps/core.xml":f'<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:subject>{METADATA}</dc:subject></cp:coreProperties>'
    }
    types = [
        f'<Types xmlns="{TYPES}">',
        '<Default Extension="xml" ContentType="application/xml"/>',
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>',
        '<Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>'
    ]
    for name, (typ, body) in parts.items():
        if typ:
            types.append(f'<Override PartName="/{name}" ContentType="{CT}{typ}+xml"/>')
        files[name] = body
    files["[Content_Types].xml"] = ''.join(types) + '</Types>'
    return files


def word(text, split=False):
    text = escape(text)
    runs = f'<w:r><w:t>{text}</w:t></w:r>'
    if split:
        a, b = text[:7], text[7:]
        runs = f'<w:r><w:t>{a}</w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>{b}</w:t></w:r>'
    body = (f'<w:document xmlns:w="{WORD}"><w:body><w:p>{runs}</w:p>'
            '<w:sectPr><w:pgSz w:w="11906" w:h="16838"/></w:sectPr></w:body></w:document>')
    return package('docx', {MAIN['docx']:(MIME['docx'], body)})


def workbook(text, shared=True):
    opts = f'xmlns="{BOOK}" xmlns:r="{REL}"'
    links = [('worksheet','worksheets/sheet1.xml')]
    if shared:
        links.append(('sharedStrings','sharedStrings.xml'))
        value = '<c r="A1" t="s"><v>0</v></c>'
    else:
        value = f'<c r="A1" t="inlineStr"><is><t>{escape(text)}</t></is></c>'
    parts = {
        MAIN['xlsx']:(MIME['xlsx'],f'<workbook {opts}><sheets><sheet name="清单" sheetId="1" r:id="rId1"/></sheets></workbook>'),
        'xl/_rels/workbook.xml.rels':('',rels(*links)),
        'xl/worksheets/sheet1.xml':('spreadsheetml.worksheet',f'<worksheet {opts}><sheetData><row r="1">{value}<c r="B1"><v>125</v></c></row></sheetData></worksheet>')
    }
    if shared:
        parts['xl/sharedStrings.xml'] = ('spreadsheetml.sharedStrings',f'<sst xmlns="{BOOK}" count="1" uniqueCount="1"><si><t>{escape(text)}</t></si></sst>')
    return package('xlsx',parts)


def theme():
    palette = ("20273B", "FFFFFF", "384B60", "D6E1F2", "147C6B", "2688A6", "CDCB7F",
               "AB7BA2", "8C7D58", "7B85C2", "0347E3", "971CA0")
    names = ['dk1','lt1','dk2','lt2'] + [f'accent{i}' for i in range(1,7)] + ['hlink','folHlink']
    colors=''.join(f'<a:{n}><a:srgbClr val="{v}"/></a:{n}>' for n,v in zip(names,palette))
    fonts=''.join(f'<a:{n}Font><a:latin typeface="Arial"/><a:ea typeface="Microsoft YaHei"/><a:cs typeface="Arial"/></a:{n}Font>' for n in ['major','minor'])
    fill='<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>'
    line=f'<a:ln w="12700">{fill}<a:prstDash val="solid"/></a:ln>'
    effect='<a:effectStyle><a:effectLst/></a:effectStyle>'
    return (f'<a:theme xmlns:a="{ART}" name="Perch"><a:themeElements>'
            f'<a:clrScheme name="Perch">{colors}</a:clrScheme><a:fontScheme name="Perch">{fonts}</a:fontScheme>'
            f'<a:fmtScheme name="Perch"><a:fillStyleLst>{fill*3}</a:fillStyleLst><a:lnStyleLst>{line*3}</a:lnStyleLst>'
            f'<a:effectStyleLst>{effect*3}</a:effectStyleLst><a:bgFillStyleLst>{fill*3}</a:bgFillStyleLst>'
            '</a:fmtScheme></a:themeElements></a:theme>')


def slides(text):
    opts = f'xmlns:p="{SHOW}" xmlns:a="{ART}" xmlns:r="{REL}"'
    pre = ('<p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/>'
           '<p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>')
    post = '</p:spTree></p:cSld>'
    shape = ('<p:sp><p:nvSpPr><p:cNvPr id="2" name="内容"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr>'
             '<p:spPr><a:xfrm><a:off x="300000" y="400000"/><a:ext cx="8300000" cy="3000000"/></a:xfrm>'
             '<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/>'
             f'<a:p><a:r><a:rPr lang="zh-CN" sz="2200"/><a:t>{escape(text)}</a:t></a:r></a:p></p:txBody></p:sp>')
    master = (f'<p:sldMaster {opts}>{pre}{post}<p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" '
              'accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" '
              'hlink="hlink" folHlink="folHlink"/><p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/>'
              '</p:sldLayoutIdLst></p:sldMaster>')
    pres = (f'<p:presentation {opts}><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/>'
            '</p:sldMasterIdLst><p:sldIdLst><p:sldId id="256" r:id="rId2"/></p:sldIdLst>'
            '<p:sldSz cx="9144000" cy="6858000"/><p:notesSz cx="6858000" cy="9144000"/></p:presentation>')
    parts = {
        MAIN['pptx']:(MIME['pptx'],pres),
        'ppt/_rels/presentation.xml.rels':('',rels(('slideMaster','slideMasters/slideMaster1.xml'), ('slide','slides/slide1.xml'))),
        'ppt/slideMasters/slideMaster1.xml':('presentationml.slideMaster',master),
        'ppt/slideMasters/_rels/slideMaster1.xml.rels':('',rels(('slideLayout','../slideLayouts/slideLayout1.xml'), ('theme','../theme/theme1.xml'))),
        'ppt/slideLayouts/slideLayout1.xml':('presentationml.slideLayout',f'<p:sldLayout {opts} type="blank">{pre}{post}</p:sldLayout>'),
        'ppt/slideLayouts/_rels/slideLayout1.xml.rels':('',rels(('slideMaster','../slideMasters/slideMaster1.xml'))),
        'ppt/slides/slide1.xml':('presentationml.slide',f'<p:sld {opts}>{pre}{shape}{post}</p:sld>'),
        'ppt/slides/_rels/slide1.xml.rels':('',rels(('slideLayout','../slideLayouts/slideLayout1.xml'))),
        'ppt/theme/theme1.xml':('theme',theme())
    }
    return package('pptx',parts)
