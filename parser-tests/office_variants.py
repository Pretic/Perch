"""Developer-only regression for Office parts and row locations in synthetic files.

Run python parser-tests/office_variants.py. Same optional tools as legacy.py.
No user document or existing desktop profile is touched.
"""
from pathlib import Path
import subprocess
import tempfile
from zipfile import ZIP_DEFLATED, ZipFile

from openpyxl import Workbook
from pptx import Presentation

REL = b"http://schemas.openxmlformats.org/officeDocument/2006/relationships"
EXPORT = """<?xml version="1.0" encoding="UTF-8"?>
<?mso-application progid="Excel.Sheet"?>
<Workbook xmlns="urn:schemas-microsoft-com:office:spreadsheet"
 xmlns:ss="urn:schemas-microsoft-com:office:spreadsheet"
 xmlns:x="urn:schemas-microsoft-com:office:excel">
 <Worksheet ss:Name="审查记录">
  <Table>
   <Row ss:Index="20"><Cell><Data ss:Type="String">复查甲</Data></Cell><Cell ss:Index="3"><Data ss:Type="String">核准</Data></Cell></Row>
   <Row><Cell ss:Index="3"><Data ss:Type="String">财务费用</Data></Cell></Row>
  </Table>
 </Worksheet>
 <Worksheet ss:Name="第二表">
  <Table>
   <Row ss:Index="72"><Cell ss:Index="4"><Data ss:Type="String">承载力</Data></Cell><Cell><Data ss:Type="String">合格</Data></Cell></Row>
  </Table>
 </Worksheet>
</Workbook>
"""


def sparse(root):
    book = Workbook()
    s = book.active
    s.title = "审查记录"
    s["A20"], s["C20"], s["C21"] = "复查甲", "核准", "财务费用"
    s = book.create_sheet("第二表")
    s["D72"], s["E72"] = "承载力", "合格"
    book.save(root / "reference.xlsx")
    (root / "export.xls").write_text(EXPORT, encoding="utf-8")
    subprocess.run([
        "soffice", "-env:UserInstallation=" + (root / "profile").as_uri(),
        "--headless", "--convert-to", "xlsx", "export.xls"
    ], cwd=root, check=True, timeout=90)
    assert (root / "export.xlsx").is_file()


def variants(root):
    book = Workbook(write_only=True)
    for number in range(16):
        sheet = book.create_sheet(f"工作表{number+1}")
        for i in range(1, 2001):
            sheet.append([f"安全审查事项{number:02}{i:04}", None, "验收合格"])
    book.save(root / "original.xlsx")
    deck = Presentation()
    for i in range(160):
        slide = deck.slides.add_slide(deck.slide_layouts[1])
        slide.shapes.title.text = f"演示页审查{i:04}"
    deck.save(root / "original.pptx")
    for ext, member, tag, count in [
        ("xlsx", "xl/workbook.xml", b"<sheet ", 16),
        ("pptx", "ppt/presentation.xml", b"<p:sldId ", 160),
    ]:
        with ZipFile(root/f"original.{ext}") as archive, ZipFile(
                root/f"alias.{ext}", "w", compression=ZIP_DEFLATED) as changed:
            for name in archive.namelist():
                text = archive.read(name)
                if name == member:
                    # Same namespace and target ID. Rename the prefix on
                    # alternating sheets/slides, without reserializing the rest.
                    parts = text.split(tag)
                    assert len(parts) == count + 1
                    for idx in range(2, len(parts), 2):
                        start, delim, tail = parts[idx].partition(b"/>")
                        assert b" r:id=" in start and delim
                        parts[idx] = (b'xmlns:local="' + REL + b'" '
                                      + start.replace(b" r:id=", b" local:id=") + delim + tail)
                    text = tag.join(parts)
                changed.writestr(name, text)


if __name__ == "__main__":
    directory = Path(__file__).resolve().parent
    with tempfile.TemporaryDirectory(prefix="perch-variants-") as folder:
        root = Path(folder).resolve()
        variants(root)
        sparse(root)
        subprocess.run([
            "cargo", "run", "--locked", "--manifest-path", str(directory/"Cargo.toml"),
            "--example", "office_variants", "--", str(root),
        ], cwd=directory.parent, check=True, timeout=300)
