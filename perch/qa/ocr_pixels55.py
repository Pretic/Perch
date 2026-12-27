"""Optional offline *proxy*, NOT a Windows OCR benchmark.

Compare simple 1.5x Pillow bicubic interpolation with the actual Rust screen
preprocessor on mixed-script 826x61 UI strips. Tesseract is only a controlled
proxy for the pixel transform. No WebView, WinRT, clipboard or postprocessing.
On Linux, install Pillow, rustc, tesseract and Noto Sans CJK. Set
PERCH_TEST_TESSDATA to a directory of local chi_sim + eng traineddata files.
Report case counts and Levenshtein edits, ignoring whitespace. Results vary with
font rasterizer, language files and Tesseract version. Never reads user images.
"""
import concurrent.futures
import io
import os
from pathlib import Path
import subprocess
import tempfile
from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parents[1]
FONT = os.getenv('PERCH_TEST_FONT', '/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc')
MODELS = Path(os.getenv('PERCH_TEST_TESSDATA', '/usr/share/tesseract-ocr/5/tessdata')).resolve()
SAMPLE_GROUPS = [
    ([r"14 分钟前 · D:\Example\Chat Portable-x64.1.20.3",
      "2026年 第 2 次安全评价 小计 3,214.58 元",
      "编号 ABC-017 Qwen-3.0 10:45:28",
      "项目进度 25% 时间 08:30 报告 2026.docx"], [10, 12, 14, 16]),
    (["截至08:30，编号 XY-725 合计 2,390.87 元。",
      "调度室 27% 计划设备检查报告（最终版）",
      r"12 分钟前 · F:\报表\公司指标分析2025.xlsx",
      "E7 OPS-03 阶段一 18:26 12.4 V"], [8, 9, 11, 13, 15, 18]),
]
DRIVER = r'''
#![allow(dead_code)]
use std::io::{Read, Write};
struct Gray { width: usize, height: usize, pixels: Vec<u8> }
struct TextBox { line:u32,x:f32,y:f32,w:f32,h:f32,text:String }
struct Layout(Vec<TextBox>);
mod screen;
fn main(){
    let mut bytes=vec![];
    std::io::stdin().read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes.len(), 826*61);
    let src=Gray{width:826, height:61, pixels:bytes};
    let img=screen::enhance(&src,2400).unwrap_or(src);
    print!("P5\n{} {}\n255\n", img.width,img.height);
    std::io::stdout().write_all(&img.pixels).unwrap()
}
'''

def nonspace(line):
    return ''.join(line.split())

def edits(a, b):
    a, b = nonspace(a), nonspace(b)
    previous = list(range(len(a)+1))
    for i, c in enumerate(b):
        current = [i+1]
        for j, d in enumerate(a):
            current.append(min(previous[j+1]+1, current[j]+1, previous[j]+(c!=d)))
        previous = current
    return previous[-1]

def recognize(pixels):
    cmd = ['tesseract', 'stdin', 'stdout', '--tessdata-dir', str(MODELS),
           '-l', 'chi_sim+eng', '--oem', '1', '--psm', '7', '--dpi', '200']
    return subprocess.run(cmd, input=pixels, capture_output=True, check=True,
                          env={**os.environ, 'OMP_THREAD_LIMIT':'1'}, timeout=20).stdout.decode()

def probe(job):
    exe, text, font_size, fg, bg = job
    font = ImageFont.truetype(FONT, font_size, index=2)
    im = Image.new('L', (826, 61), bg)
    ImageDraw.Draw(im).text((60, 13), text, fill=fg, font=font)
    raw = io.BytesIO()
    im.resize((1239, 92), Image.Resampling.BICUBIC).save(raw, format="PPM")
    preprocessed = subprocess.run([str(exe)], input=im.tobytes(), capture_output=True,
                                  check=True, timeout=10).stdout
    return (len(nonspace(text)), edits(text, recognize(raw.getvalue())),
            edits(text, recognize(preprocessed)))

def summarize(rows):
    total, baseline, enhanced = map(sum, zip(*rows))
    print(dict(samples=len(rows), chars=total, baselineEdits=baseline,
               enhancedEdits=enhanced, better=sum(c<b for _,b,c in rows),
               worse=sum(c>b for _,b,c in rows), ties=sum(c==b for _,b,c in rows)))

if __name__ == '__main__':
    for lang in ('chi_sim', 'eng'):
        if not (MODELS/f'{lang}.traineddata').is_file():
            raise SystemExit(f'PERCH_TEST_TESSDATA needs {lang}.traineddata')
    with tempfile.TemporaryDirectory(prefix='perch-ocr-proxy-') as tmp:
        folder = Path(tmp)
        (folder/'screen.rs').write_bytes((ROOT/'src/ocr/screen.rs').read_bytes())
        (folder/'driver.rs').write_text(DRIVER, encoding='utf8')
        exe = folder/'pixels'
        subprocess.run(['rustc', '--edition=2021', '-O', 'driver.rs', '-o', str(exe)],
                       cwd=folder, check=True)
        samples = []
        with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
            for phrases, sizes in SAMPLE_GROUPS:
                jobs = [(exe, s, n, fg, bg) for s in phrases for n in sizes
                        for fg, bg in [(90,225), (160,223), (198,36)]]
                cases = list(pool.map(probe, jobs))
                summarize(cases)
                samples.extend(cases)
        summarize(samples)
