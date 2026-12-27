"""Verify release invariants with the real pages and mocked compiler commands. Python 3.11+."""
import re
import sys
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
import build_portable as build

root = build.ROOT


def read(path):
    return (root / path).read_text(encoding="utf-8-sig")


def verify():
    if not __debug__:
        raise SystemExit("Run without -O to enable release checks")
    version = re.search(r'(?m)^version\s*=\s*"([^"]+)"', read("Cargo.toml"))[1]
    assert re.fullmatch(r'\d+\.\d+\.\d+', version)
    full = [*version.split("."), "0"]
    numeric = version
    badge = "v"+version
    assert build.release.prefix == "Perch-" + version
    import tomllib
    author, = tomllib.loads(read("Cargo.toml"))["workspace"]["package"]["authors"]
    for file in ("README.md", "LICENSE", "perch/ui/index.html", "perch/使用说明.txt",
                 "installer/setup.html", "installer/make_msi.py", "docs/CLI.md"):
        assert author in read(file), file
    assert "[LINUX DO](https://linux.do/)" in read("README.md")
    assert read("LICENSE") == read("perch/LICENSE")
    assert "LicenseRef-MITNC-1.0" in read("LICENSE")
    assert "perchVersion:'"+version+"'" in read("perch/ui/index.html")
    for part in ("installer/", "installer/diagnostic/"):
        assert re.search(r'(?m)^version\s*=\s*"([^"]+)"', read(part+"Cargo.toml"))[1] == version
    for part in ("", "installer/", "installer/diagnostic/", "bigtests/", "parser-tests/"):
        locked = re.findall(r'name = "(perch-[^"]+)"\nversion = "([^"]+)"', read(part+"Cargo.lock"))
        assert locked and all(v == version for name, v in locked), (part, locked)
    for part in ("perch/", "installer/"):
        rc = read(part + "app.rc")
        assert f'VALUE "CompanyName", "{author}' in rc
        assert rc.count(version) >= 2 and rc.replace(" ", "").count(",".join(full)) >= 2, part
        assert 'version="' + ".".join(full) + '"' in read(part+"app.manifest")
    assert badge in read("perch/ui/index.html") and badge in read("installer/setup.html")
    setup, upgrade = read("installer/make_msi.py"), read("installer/upgrade.rs")
    assert "VERSION = '" + numeric + "'" in setup
    family = "{E3CDF48D-9DE1-4D8E-A8B4-5B08C4C4EBDF}"
    product = re.search(r"PRODUCT_CODE = '([^']+)'", setup)[1]
    assert "UPGRADE_CODE = '" + family + "'" in setup
    assert f'const FAMILY: &str = "{family}"' in upgrade
    assert f'const PRODUCT: &str = "{product}"' in upgrade
    assert product != family and "const PRODUCT:" in upgrade
    desktop, close = read("perch/src/platform/windows/shell.rs"), read("installer/closing.rs")
    assert 'w!("Perch.Desktop.Host")' in desktop and 'w!("Perch.Desktop.Host")' in close
    assert "const EXIT: u32 = WM_APP + 36;" in desktop and "const HOST_EXIT: u32 = WM_APP + 36;" in close
    assert "sticky::save_all()" in desktop and "receipt::busy()" in desktop
    assert "forceClose" in read("installer/wizard.rs") and "forceClose" in read("installer/setup.html")
    assert "local_line_upgrades_prior_builds_in_place" in upgrade
    assert "Perch.installed" in read("package_release.py")
    # A stale client is allowed to invoke the retired flag only to exit silently.
    main = read("perch/src/main.rs")
    assert main.index('"--mcp-stdio"') < main.index("perch_engine::run_host()")
    assert not list((build.APP / "src").glob("agent*"))
    assert not list((build.APP / "ui").glob("agent-*"))
    assert not (root / "docs/Perch-Agent-Trial.html").exists()
    forbidden = re.compile(r"agent-access|crate::agent\b|\bagent_wire\b|run_mcp_stdio|perchPrepare|agentDesk|agent-review|disclosure-v1|perch_request|perch_collect")
    for p in [build.APP / "Cargo.toml", *sorted((build.APP / "src").rglob("*.rs")),
              *(build.APP / "ui").glob("*.html")]:
        assert not forbidden.search(read(p)), p.relative_to(root)
    pages = {n: (build.APP / "ui" / n).read_bytes() for n in build.PAGES}
    image = b"".join(pages.values())
    for token in ("查原文", "语义增强", "导入模型", "PP-OCRv5", "本机"):
        assert token.encode() in image, token
    assert "智能体接入".encode() not in image
    # Exercise the positive and negative gates using page bytes, not an executable.
    with (mock.patch.object(build, "run") as invoke,
          mock.patch.object(build, "find_rc", return_value=Path("test/rc.exe")),
          mock.patch.object(build.shutil, "which", return_value="test/cargo"),
          mock.patch.object(Path, "read_bytes", lambda p: pages.get(p.name, image))):
        binary = build.compile_program(root / "target/test")
    assert binary.name == "Perch.exe"
    commands = [c.args for c in invoke.call_args_list]
    targets = [c for c in commands if c[:2] == ("cargo", "build")]
    assert len(targets) == 1 and "perch-desktop" in targets[0]
    host = [c for c in commands if "perch-desktop" in c]
    assert all("--no-default-features" in c and "--locked" in c and "--features" not in c for c in host)
    for bad in (b"", image + b"perch_request", image + b"perch_collect", image + b'id="sharePrefs"', image+b'/v1/chat/completions', image+b'pickChat', image+b'id="chatSettings"' ):
        try:
            build.release.check_desktop_image(bad)
        except RuntimeError:
            continue
        raise AssertionError("stale/incomplete resources accepted")
    print("PASS release version, installer family, local features, resource gates and mocked build commands")


if __name__ == "__main__":
    verify()
