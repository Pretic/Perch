//! Explicit web aliases. Search strings never become shell syntax.
use super::*;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Site {
    alias: String,
    name: String,
    url: String,
    #[serde(default)]
    browser: String,
    enabled: bool,
}
pub(crate) fn defaults() -> Vec<Site> {
    [
        ("bing", "必应", "https://www.bing.com/search?q={query}"),
        ("bd", "百度", "https://www.baidu.com/s?wd={query}"),
    ]
    .into_iter()
    .map(|(a, n, u)| Site {
        alias: a.into(),
        name: n.into(),
        url: u.into(),
        enabled: true,
        browser: String::new(),
    })
    .collect()
}
fn browser(path: &str) -> Result<()> {
    if path.is_empty() {
        return Ok(());
    }
    let name = path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    ensure!(
        path.as_bytes().get(1) == Some(&b':')
            && path.as_bytes().get(2) == Some(&b'\\')
            && path.len() < 512
            && !path.contains(['"', '\0', '\n', '\r'])
            && matches!(
                name.as_str(),
                "msedge.exe"
                    | "chrome.exe"
                    | "firefox.exe"
                    | "vivaldi.exe"
                    | "brave.exe"
                    | "opera.exe"
                    | "360chrome.exe"
                    | "360se.exe"
                    | "360chromex.exe"
                    | "qqbrowser.exe"
                    | "waterfox.exe"
                    | "librewolf.exe"
                    | "zen.exe"
                    | "thorium.exe"
                    | "chromium.exe"
                    | "floorp.exe"
                    | "browser.exe"
            ),
        "请指定本机浏览器的完整 exe 路径，或使用系统默认浏览器"
    );
    Ok(())
}
pub(super) fn validate(s: &Settings) -> Result<()> {
    ensure!(s.websites.len() <= 24, "最多可配置 24 个搜索引擎");
    browser(&s.browser)?;
    let mut names = HashSet::new();
    for item in &s.websites {
        ensure!(
            (1..=16).contains(&item.alias.len())
                && item.alias.as_bytes()[0].is_ascii_lowercase()
                && item
                    .alias
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                && names.insert(&item.alias),
            "网页标签需以小写字母开头，不可重复"
        );
        ensure!(
            !item.name.trim().is_empty() && item.name.chars().count() <= 32,
            "请填写简短的引擎名称"
        );
        let u = &item.url;
        let (domain, rest) = u
            .strip_prefix("https://")
            .and_then(|s| s.split_once('/'))
            .context("仅支持带路径的 https:// 搜索地址")?;
        ensure!(
            domain.contains('.')
                && domain
                    .split('.')
                    .all(|p| !p.is_empty()
                        && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
                && u.len() <= 1500
                && rest.matches("{query}").count() == 1
                && !u.chars().any(|c| c.is_control()
                    || c.is_whitespace()
                    || matches!(c, '\\' | '"' | '<' | '>')),
            "地址需使用固定域名，路径中只放一个 {{query}}"
        );
        browser(&item.browser)?;
    }
    Ok(())
}
fn encode(query: &str) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for b in query.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char)
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}
pub(super) fn open(s: &Settings, v: &Value) -> Result<Value> {
    validate(s)?;
    let item = s
        .websites
        .iter()
        .find(|i| i.enabled && Some(i.alias.as_str()) == v["alias"].as_str())
        .context("此网页搜索已关闭或不存在")?;
    ensure!(
        v["auto"] == false,
        "已关闭自动打开，请按 Enter 搜索"
    );
    ensure!(
        v.get("template")
            .is_none_or(|t| t.as_str() == Some(item.url.as_str())),
        "搜索网址已更新，请重新选择标签"
    );
    let query = string(v, "q")?.trim();
    ensure!(
        !query.is_empty() && query.len() <= 4096,
        "请先填写搜索词，且不要超过 4096 字节"
    );
    let url = item.url.replace("{query}", &encode(query));
    let path = if item.browser.is_empty() {
        &s.browser
    } else {
        &item.browser
    };
    if !path.is_empty() {
        crate::local_models::check(Path::new(path)).context("请重新选择本机浏览器，或使用系统默认浏览器")?;
        ensure!(
            Path::new(path).is_file(),
            "指定浏览器不存在，请在设置中重新选择或恢复默认"
        );
        std::process::Command::new(path)
            .arg(&url)
            .spawn()
            .context("无法打开浏览器")?;
    } else {
        launch(&url)?
    }
    Ok(json!(true))
}
#[cfg(windows)]
pub(crate) fn launch(url: &str) -> Result<()> {
    use windows::{
        core::{w, HSTRING},
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    };
    ensure!(url.starts_with("https://"), "仅可打开 HTTPS 网页");
    // Worker threads have no COM apartment by default. Shell handlers for
    // registered HTTPS browsers may require an STA even for a simple URL.
    let _apt = crate::shell::Apartment::enter().context("无法初始化浏览器服务")?;
    let r = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(url),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    ensure!(r.0 as isize > 32, "系统无法打开网页，请设置默认浏览器");
    Ok(())
}
#[cfg(not(windows))]
pub(crate) fn launch(_: &str) -> Result<()> {
    bail!("请在 Windows 下打开网页")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_settings_and_pending_requests() {
        let mut s: Settings = serde_json::from_str(r#"{"webAuto":true}"#).unwrap();
        assert!(json!(s).get("webAuto").is_none());
        let mut v = json!({"alias":"bd","q":"试验","auto":true,"template":"https://www.baidu.com/s?wd={query}"});
        assert!(open(&s, &v)
            .unwrap_err()
            .to_string()
            .contains("关闭自动打开"));
        v["auto"] = json!(false);
        s.websites[1].url = "https://example.com/{query}".to_owned();
        assert!(open(&s, &v).unwrap_err().to_string().contains("网址已更新"));
        s.websites[1].enabled = false;
        assert!(open(&s, &v)
            .unwrap_err()
            .to_string()
            .contains("已关闭或不存在"));
    }

    #[test]
    fn templates() {
        let mut s = Settings::default();
        validate(&s).unwrap();
        assert_eq!(encode("中 +&#"), "%E4%B8%AD%20%2B%26%23");
        for url in [
            "https://{query}.test/x",
            "file:///x",
            "https://a.com/{query}/{query}",
            "https://user:pass@site.com/{query}",
        ] {
            s.websites[0].url = url.into();
            assert!(validate(&s).is_err());
        }
    }
}
