"""Generate fresh binary PowerPoint decks with LibreOffice, no user files.
From the checkout run python parser-tests/slide52.py (needs python-pptx and soffice).
Use --measure for aggregate counts with an older reader instead of assertions.
"""
from pathlib import Path
import argparse
import shutil
import subprocess
import tempfile

from pptx import Presentation


def generate(root):
    deck = Presentation()
    for i in range(1, 193):
        slide = deck.slides.add_slide(deck.slide_layouts[1])
        slide.shapes.title.text = f"报告标题{i:04}"
        slide.placeholders[1].text = f"现场正文{i:04}"
        if i % 4:
            slide.notes_slide.notes_text_frame.text = f"发言提纲{i:04}\n复核条目{i:04}"
    deck.save(root / "speaker.pptx")

    pages = []
    for i in range(1, 65):
        pages.append(f"""
<draw:page draw:name="page{i}">
 <draw:custom-shape svg:width="12cm" svg:height="3cm" svg:x="2cm" svg:y="3cm">
  <text:p>艺术标题{i:04}</text:p>
  <draw:enhanced-geometry svg:viewBox="0 0 21600 21600" draw:type="fontwork-plain-text"
    draw:enhanced-path="M 0 0 L 21600 0 N M 0 21600 L 21600 21600 N" draw:text-path="true" />
 </draw:custom-shape>
</draw:page>""")
    (root / "art.fodp").write_text(
        """<?xml version="1.0" encoding="UTF-8"?>
<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
 xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
 xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
 xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0"
 office:version="1.2" office:mimetype="application/vnd.oasis.opendocument.presentation">
 <office:body><office:presentation>"""
        + "".join(pages)
        + "</office:presentation></office:body></office:document>",
        encoding="utf-8",
    )
    subprocess.run(
        ["soffice", "-env:UserInstallation=" + (root / "profile").as_uri(), "--headless",
         "--convert-to", "ppt", "speaker.pptx", "art.fodp"], cwd=root, check=True, timeout=180,
    )
    for family in ("speaker", "art"):
        ppt = root / f"{family}.ppt"
        assert ppt.read_bytes().startswith(bytes.fromhex("d0cf11e0a1b11ae1"))
        for alias in ["dps", "pot", "pps", "pptx"]:
            shutil.copyfile(ppt, root / f"{family}.{alias}")


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("--measure", action="store_true")
    args = cli.parse_args()
    with tempfile.TemporaryDirectory(prefix="perch-slides-") as temp:
        folder = Path(temp).resolve()
        generate(folder)
        subprocess.run(
            ["cargo", "run", "--locked", "--manifest-path", str(Path(__file__).resolve().with_name("Cargo.toml")),
             "--example", "slide52", "--", str(folder)] + (["--measure"] if args.measure else []),
            check=True, timeout=300,
        )
