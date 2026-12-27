"""Rebuild the exact nine groups used by app.rc. No external images or network."""
import base64, os
from theme_icons import source, art, base, keys
from daylight import swatches
from playwright.sync_api import sync_playwright

sizes = [16,20,24,28,32,36,40,48,56,64,72,80,96,128,256]
def main():
    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=os.getenv("PERCH_TEST_BROWSER"))
        renderer = browser.new_page()
        for key in [*keys, *swatches]:
            stem = base/"brand" if key=="mint" else art/key
            params = {size:source(key,size) for size in ("large","small","mini")}
            data = renderer.evaluate((art/"build_ico.js").read_text(),dict(params,sizes=sizes))
            stem.with_suffix(".ico").write_bytes(base64.b64decode(data))
            if key!="mint":
                stem.with_suffix(".svg").write_text(params["large"])
        browser.close()
if __name__=="__main__":
    main()
