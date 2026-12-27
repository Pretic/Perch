"""Run from a checkout with openpyxl, python-docx and python-pptx installed.

Generates disposable OOXML packages with real chart relationships and a Word
header with a non-numbered path. No Office installation or user files needed.
"""
from pathlib import Path
from subprocess import run
from tempfile import TemporaryDirectory
from zipfile import ZipFile, ZIP_DEFLATED

from docx import Document
from openpyxl import Workbook
from openpyxl.chart import BarChart, Reference
from pptx import Presentation
from pptx.chart.data import ChartData
from pptx.enum.chart import XL_CHART_TYPE
from pptx.util import Inches


def create(folder):
    report = Document()
    report.add_paragraph("复核正文")
    report.sections[0].header.paragraphs[0].text = "示例项目页眉"
    report.sections[0].footer.paragraphs[0].text = "示例项目页脚"
    report.save(folder/"reference.docx")
    with ZipFile(folder/"reference.docx") as original, ZipFile(
            folder/"variant.wps", "w", compression=ZIP_DEFLATED) as variant:
        for path in original.namelist():
            data = original.read(path)
            for kind in ("header", "footer"):
                old = f"{kind}1.xml"
                new = f"{kind}-section.xml"
                path = path.replace(old, new)
                if path in ("[Content_Types].xml", "word/_rels/document.xml.rels"):
                    data = data.replace(old.encode(), new.encode())
            variant.writestr(path, data)
        variant.writestr("word/header2.xml", "<w:hdr><w:p><w:t>过期页眉</w:t></w:p></w:hdr>")

    book = Workbook()
    book.remove(book.active)
    for i in range(64):
        sheet = book.create_sheet(f"分项{i:02}")
        sheet.append(["项目", "收益"])
        sheet.append(["示例", i])
        chart = BarChart()
        chart.title = f"考核图标题{i:02}"
        chart.add_data(Reference(sheet, min_col=2, min_row=1, max_row=2), titles_from_data=True)
        sheet.add_chart(chart, "D1")
    book.save(folder/"charts.et")

    presentation = Presentation()
    for i in range(96):
        slide = presentation.slides.add_slide(presentation.slide_layouts[5])
        slide.shapes.title.text = "复核进展"
        data = ChartData()
        data.categories = ["甲类", "乙类"]
        data.add_series(f"投产系列{i:02}", (i+1, i+2))
        chart = slide.shapes.add_chart(XL_CHART_TYPE.COLUMN_CLUSTERED,
            Inches(1), Inches(2), Inches(6), Inches(4), data).chart
        chart.has_title = True
        chart.chart_title.text_frame.text = f"投产图标题{i:02}"
    presentation.save(folder/"slides.dps")


if __name__ == "__main__":
    directory = Path(__file__).resolve().parent
    with TemporaryDirectory(prefix="perch-drawings-") as tmp:
        create(Path(tmp))
        run(["cargo", "run", "--locked", "--manifest-path", str(directory/"Cargo.toml"),
             "--example", "drawings", "--", tmp], cwd=directory.parent, check=True, timeout=300)
