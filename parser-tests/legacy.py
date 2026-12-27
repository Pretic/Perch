"""Optional developer test. Requires LibreOffice and python-docx, openpyxl,
python-pptx on the build host only. Always works on new synthetic fixtures.
Run from the checkout with python parser-tests/legacy.py.
"""
from pathlib import Path
import shutil
import subprocess
import tempfile

from docx import Document
from openpyxl import Workbook
from pptx import Presentation


def fixtures(root):
    doc = Document()
    doc.add_heading("历史项目验收资料", 0)
    for i in range(1, 201):
        doc.add_paragraph(f"风险评估第{i}项，专家组依据资料审查现场。")
    table = doc.add_table(rows=4, cols=2)
    table.cell(0, 0).text = "周转物资"
    table.cell(2, 1).text = "定期检验"
    doc.save(root / "word.docx")
    book = Workbook()
    book.active.title = "检查清单"
    for i in range(1, 1001):
        book.active.append([f"第{i}条", "作业承载率", i, i * .02])
    book.create_sheet("点检表").append(["试验项目", "试验单位", "=1+2"])
    book.save(root / "sheet.xlsx")
    deck = Presentation()
    for i in range(1, 4):
        slide = deck.slides.add_slide(deck.slide_layouts[1])
        slide.shapes.title.text = f"第{i}项 会议纪要"
        slide.placeholders[1].text = "项目管理人员"
    deck.save(root / "slides.pptx")


def main():
    directory = Path(__file__).resolve().parent
    with tempfile.TemporaryDirectory(prefix="perch-legacy-") as folder:
        root = Path(folder).resolve()
        fixtures(root)
        for family, ext, legacy, aliases in [
            ("word", "docx", "doc", ["dot", "wps"]),
            ("word", "docx", "rtf", []),
            ("sheet", "xlsx", "xls", ["xlt", "et"]),
            ("slides", "pptx", "ppt", ["pps", "pot", "dps"]),
        ]:
            subprocess.run([
                "soffice", "-env:UserInstallation=" + (root / "profile").as_uri(),
                "--headless", "--convert-to", legacy, f"{family}.{ext}",
            ], cwd=root, check=True, timeout=90)
            old = root / f"{family}.{legacy}"
            if legacy == "rtf":
                assert old.read_bytes().startswith(b"{\\rtf")
                continue
            assert old.read_bytes().startswith(bytes.fromhex("D0CF11E0A1B11AE1"))
            for alias in aliases:
                shutil.copyfile(old, root / f"{family}.{alias}")
        # The same old containers with modern extensions once failed at ZIP open.
        renamed = root / "renamed"
        renamed.mkdir()
        for family, ext, legacy in [("word", "docx", "doc"), ("sheet", "xlsx", "xls"), ("slides", "pptx", "ppt")]:
            shutil.copyfile(root / f"{family}.{legacy}", renamed / f"{family}.{ext}")
        subprocess.run([
            "cargo", "run", "--locked", "--manifest-path", str(directory / "Cargo.toml"),
            "--example", "legacy", "--", str(root),
        ], cwd=directory.parent, check=True, timeout=300)


if __name__ == "__main__":
    main()
