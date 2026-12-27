"""Developer test for real Word 97 CFB export. Only temporary generated text.
Run python parser-tests/word52.py. The optional exporter is LibreOffice.
Use --measure for comparison when back-testing the unmodified older parser.
"""
import argparse
from pathlib import Path
import shutil
import subprocess
import tempfile


def rtf_text(s):
    return ''.join((r"\u%d?" % ((ord(c)+32768) % 65536-32768))
                   if ord(c) > 127 else c for c in s)


def make(root):
    lines = [r"{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0 Arial;}}",
             r"{\header " + rtf_text("检验页首") + r"\par}",
             r"{\footer " + rtf_text("检验页尾") + r"\par}"]
    for j in range(64):
        lines.extend([
            r"\pard " + rtf_text(f"审核项目{j:03}") +
            r"\chftn{\footnote\pard\plain\chftn " +
            rtf_text(f"引用依据{j:03}") + r"\par}\par",
            r"\pard " + rtf_text("专家复核") +
            r"\chftn{\footnote\ftnalt\pard\plain\chftn " +
            rtf_text(f"补充情况{j:03}") + r"\par}\par",
            r"{\shp{\*\shpinst\shpleft700\shptop0\shpright4300\shpbottom1000"
            r"{\sp{\sn shapeType}{\sv 202}}{\shptxt\pard " +
            rtf_text(f"技术批示{j:03}") + r"\par}}}\par"])
    lines.append("}")
    (root / "specimen.rtf").write_text("\n".join(lines), encoding="ascii")
    subprocess.run([
        "soffice", "-env:UserInstallation=" + (root / "profile").as_uri(),
        "--headless", "--convert-to", "doc:MS Word 97", "specimen.rtf"
    ], cwd=root, check=True, timeout=90)
    doc = root / "specimen.doc"
    assert doc.read_bytes()[:8] == bytes.fromhex("D0CF11E0A1B11AE1")
    for ext in ("dot", "wps", "docx"):
        shutil.copyfile(doc, doc.with_suffix("." + ext))


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--measure", action="store_true")
    args = cli.parse_args()
    directory = Path(__file__).resolve().parent
    with tempfile.TemporaryDirectory(prefix="perch-word52-") as d:
        root = Path(d).resolve()
        make(root)
        subprocess.run([
            "cargo", "run", "--locked", "--offline", "--manifest-path",
            str(directory / "Cargo.toml"), "--example", "word52", "--",
            str(root), *(["--measure"] if args.measure else [])
        ], cwd=directory.parent, check=True, timeout=300)
