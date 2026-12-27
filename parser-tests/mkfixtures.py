from docx import Document
from openpyxl import Workbook
from pathlib import Path
from pptx import Presentation
import fitz,xlsxwriter
p=Path(__file__).parent/'fixtures'
p.mkdir(exist_ok=True)
d=Document()
d.add_heading('技术方案 2026 电力项目',0)
for i in range(200):d.add_paragraph(f'风险评估第{i+1}项，专家组依据资料审查现场。')
para=d.add_paragraph('分割')
para.add_run('文本').bold=True
para.add_run(' & 承载能力')
t=d.add_table(rows=4,cols=2)
t.cell(0,0).text='周转物资'
t.cell(0,1).text='技术专家'
t.cell(2,0).text='特种设备'
t.cell(2,1).text='定期检验'
d.sections[0].header.paragraphs[0].text='年度评审'
d.sections[0].footer.paragraphs[0].text='责任单位'
d.save(p/'长报告.docx')
w=Workbook()
w.active.title='检查清单'
for i in range(1000):w.active.append([f'第{i+1}条','作业承载率',i, i*.02])
w.create_sheet('点检表').append(['试验项目','试验单位','=A1&B1'])
w.save(p/'检查表.xlsx')
w=xlsxwriter.Workbook(str(p/'工作簿.xlsx'))
s=w.add_worksheet('实验室')
s.write(0,0,'专家组')
s.write_rich_string(0,1,'质量',w.add_format({'bold':True}),'监测')
s.write_formula(4,1,'=1+1',None,2)
w.close()
p2=Presentation()
for i in range(3):
 slide=p2.slides.add_slide(p2.slide_layouts[1])
 slide.shapes.title.text=f'第{i+1}项 会议纪要'
 slide.placeholders[1].text='项目管理人员'
 slide.notes_slide.notes_text_frame.text=f'纪要备注 {i+1}'
p2.save(p/'演示文稿.pptx')
pdf=fitz.open()
for i in range(2):
 page=pdf.new_page()
 page.insert_text((72,72),f'电力安全专家督查 {i+1}',fontname='china-s')
pdf.save(p/'中文页.pdf')
pdf=fitz.open()
pdf.new_page()
pdf.save(p/'扫描页.pdf')
(p/'gbk.txt').write_bytes('检查资料明细'.encode('gbk'))
(p/'long.md').write_text('甲乙丙丁+1234'*50000+'边界结尾')
(p/'broken.docx').write_text('PK')
(p/'excess.txt').write_text('x'*3000500)
from zipfile import ZipFile,ZIP_DEFLATED
with ZipFile(p/'长报告.docx') as src, ZipFile(p/'带BOM.docx','w',ZIP_DEFLATED) as dst:
 for n in src.namelist():
  blob=src.read(n)
  if n=='word/document.xml':blob=b'\xef\xbb\xbf'+blob
  dst.writestr(n,blob)
