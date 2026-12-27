"""Render plain and fixed-bar pages at four scales and compare the stitched output byte for byte.
Requires Python Playwright, Pillow and Cargo."""
import io
import os
from pathlib import Path
import subprocess
import json

from PIL import Image
from playwright.sync_api import sync_playwright

root = Path(__file__).resolve().parent.parent


def check():
    manifest = root.parent / "crates/capture/Cargo.toml"
    build = subprocess.run(
        ["cargo", "build", "--locked", "--manifest-path", str(manifest),
         "--example", "scroll_fixture", "--message-format=json"],
        stdout=subprocess.PIPE, text=True, encoding="utf-8", check=True,
    )
    events = (json.loads(line) for line in build.stdout.splitlines())
    exe = next(e["executable"] for e in events
               if e.get("target", {}).get("name") == "scroll_fixture" and e.get("executable"))
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(executable_path=os.environ.get("PERCH_TEST_BROWSER"))
        for scale in [1, 1.25, 1.5, 2]:
            page = browser.new_page(viewport={"width":800,"height":640}, device_scale_factor=scale)
            page.goto((root/"qa/scroll_fixture.html").as_uri())
            page.evaluate("document.fonts.ready")
            end = page.evaluate("document.documentElement.scrollHeight-innerHeight")
            reference = Image.open(io.BytesIO(page.screenshot(full_page=True))).convert("RGBA")
            frames = []
            for y in [*range(0,end,280),end]:
                page.evaluate("y => scrollTo(0,y)",y)
                img = Image.open(io.BytesIO(page.screenshot())).convert("RGBA")
                frames.append(img.tobytes("raw","BGRA"))
            output = subprocess.run([str(exe), str(img.width), str(img.height), str(len(frames))],
                                    input=b"".join(frames), stdout=subprocess.PIPE, check=True).stdout
            assert output == reference.tobytes("raw","BGRA"), (scale, len(output),reference.size)
            print("PASS",scale,len(frames),"frames",reference.size)
            # Fixed, opaque controls over a page. The first shift is tiny
            # (smooth-scroll ramp), subsequent shifts are not evenly spaced.
            # The complete reference has one top and one bottom band only.
            page.evaluate("""() => {
              scrollTo(0,0);
              const style=document.createElement('style');
              style.textContent="body:before,body:after{display:block;position:fixed;left:0;right:0;z-index:4;background:white;color:#195d50;font:600 16px/28px sans-serif;padding-left:40px}body:before{top:0;content:'Perch  /  Reading';height:64px}body:after{bottom:0;content:'Status';height:40px}";
              document.head.append(style);
            }""")
            frames=[]
            for y in [0, 4, 36, *range(144,end,240),end]:
                page.evaluate("y => scrollTo(0,y)",y)
                frame=Image.open(io.BytesIO(page.screenshot())).convert("RGBA")
                frames.append(frame.tobytes("raw","BGRA"))
            stride=img.width*4
            top,bottom=int(64*scale)*stride,int(40*scale)*stride
            expected=frames[0][:top]+reference.tobytes("raw","BGRA")[top:-bottom]+frames[-1][-bottom:]
            output = subprocess.run([str(exe),str(img.width),str(img.height),str(len(frames))],
                                    input=b"".join(frames),stdout=subprocess.PIPE,check=True).stdout
            assert output==expected,(scale,"fixed",len(output),len(expected))
            print("PASS fixed",scale,len(frames),"frames",reference.size)
            if scale == 1.25 and os.environ.get("PERCH_SCROLL_STRESS") == "1":
                subprocess.run(["cargo", "run", "--quiet", "--release", "--locked",
                                "--manifest-path", str(manifest), "--example", "scroll_stress"],
                               input=expected, check=True)
                subprocess.run(["cargo", "run", "--quiet", "--release", "--locked",
                                "--manifest-path", str(manifest), "--example", "scroll_fast"],
                               input=reference.tobytes("raw", "BGRA"), check=True)
            # Model an overlay scrollbar appearing after the first scroll.
            # Mix a fast jump, a small reversal, and uneven wheel increments.
            # Every pixel outside the transient control must match the
            # reference document, with exactly one pinned header and footer.
            frames = []
            width = int(8 * scale)
            for i, y in enumerate([0, 4, 36, 460, *range(332, end, 312), end]):
                page.evaluate("y => scrollTo(0,y)", y)
                frame = Image.open(io.BytesIO(page.screenshot())).convert("RGBA")
                if i:
                    offset = int((frame.height - 75) * y / end)
                    frame.paste("#45536e", (frame.width - width, offset, frame.width, offset + 75))
                frames.append(frame.tobytes("raw", "BGRA"))
            output = subprocess.run([str(exe), str(img.width), str(img.height), str(len(frames))],
                                    input=b"".join(frames), stdout=subprocess.PIPE, check=True).stdout
            assert len(output) == len(expected)
            for y in range(reference.height):
                band = slice(y * stride, (y+1) * stride - width * 4)
                assert output[band] == expected[band], (scale, "live", y)
            print("PASS live", scale, len(frames), "frames", reference.size)
            # The same card template with completely different rows must
            # not become a false join even if the fixed controls match.
            gap = subprocess.run([str(exe), str(img.width), str(img.height), "2"],
                                 input=frames[4] + frames[7],
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)
            assert gap.returncode != 0 and b"step 1 at" in gap.stderr and not gap.stdout, scale
            print("PASS gap rejected", scale)
            page.close()
        browser.close()


if __name__ == "__main__":
    check()
