//! The desktop and installer share a single trusted script per bundled document.
//! Apply this to the final in-memory template, before any data goes over the host bridge.
use anyhow::{ensure, Context, Result};

pub(crate) fn seal(html: &str) -> Result<String> {
    const ORIGINAL: &str = "script-src 'unsafe-inline'";
    const ERROR: &str = "窗口模板的脚本策略与当前版本不一致";
    let (head, rest) = html.split_once(ORIGINAL).context(ERROR)?;
    let (middle, script) = rest.split_once("<script>").context(ERROR)?;
    ensure!(
        head.contains("Content-Security-Policy")
            && !head.contains("<script")
            && !middle.contains("<script")
            && !script.contains("<script")
            && !rest.contains(ORIGINAL)
            && script.contains("</script>"),
        ERROR
    );
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("无法初始化窗口安全策略"))?;
    let token = u128::from_ne_bytes(bytes);
    Ok(format!("{head}script-src 'nonce-{token:032x}'; base-uri 'none'; form-action 'none'{middle}<script nonce=\"{token:032x}\">{script}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_window_gets_its_own_script_permission() -> Result<()> {
        for (name, page) in [
            ("index", include_str!("../ui/index.html")),
            ("quick", include_str!("../ui/quick.html")),
            ("capture", include_str!("../ui/capture.html")),
            ("convert", include_str!("../ui/convert.html")),
            ("setup", include_str!("../../installer/setup.html")),
        ] {
            let output = seal(page)?;
            assert_ne!(output, seal(page)?);
            let token = output
                .split_once("script-src 'nonce-")
                .unwrap()
                .1
                .split('\'')
                .next()
                .unwrap();
            assert_eq!(token.len(), 32);
            assert!(output.contains("connect-src 'none'"));
            assert!(output.contains(&format!("<script nonce=\"{token}\">")));
            assert!(!output.contains("script-src 'unsafe-inline'"));
            assert!(output.contains("base-uri 'none'; form-action 'none'"));
            assert!(seal(&output).is_err());
            assert!(seal(&format!("{page}<script></script>")).is_err());
            if let Some(dir) = std::env::var_os("PERCH_TEST_UI_DIR") {
                std::fs::write(
                    std::path::Path::new(&dir).join(format!("{name}.html")),
                    output,
                )?;
            }
        }
        Ok(())
    }
}
