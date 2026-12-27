//! Build an MSI directory property exclusively from a local folder selection.
//! Keep Windows path syntax explicit so these tests can also run on Linux.
use crate::upgrade::Mode;
use anyhow::{ensure, Result};

fn validate(s: &str) -> Result<()> {
    let b = s.as_bytes();
    ensure!(
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1..3] == *b":\\",
        "请选择本地磁盘上的文件夹。"
    );
    ensure!(
        s[3..].split('\\').all(|part| !part.is_empty()
            && !part.ends_with([' ', '.'])
            && !part
                .chars()
                .any(|c| c.is_control()
                    || matches!(c, '"' | '<' | '>' | ':' | '/' | '|' | '?' | '*'))),
        "此路径包含无效字符，请选择其他安装位置。"
    );
    // Leave space for the longest relative names included in the MSI.
    ensure!(
        s.encode_utf16().count() <= 196,
        "安装位置过长，请选择层级更浅的目录。"
    );
    Ok(())
}

pub fn selected(parent: &str) -> Result<String> {
    let folder = parent.trim_end_matches('\\');
    let mut name = folder.to_owned();
    if !folder
        .rsplit('\\')
        .next()
        .is_some_and(|n| n.eq_ignore_ascii_case("Perch"))
    {
        name.push_str(r"\Perch")
    }
    ensure!(parent.len() >= 3, "请选择本地磁盘上的文件夹。");
    validate(&name)?;
    Ok(name)
}

pub fn install_path(path: &str) -> Result<&str> {
    let path = path.trim_end_matches('\\');
    validate(path)?;
    ensure!(
        path.rsplit('\\')
            .next()
            .is_some_and(|n| n.eq_ignore_ascii_case("Perch")),
        "请将 Perch 安装在单独的 Perch 文件夹中。"
    );
    Ok(path)
}

pub fn options(path: &str, desktop: bool, mode: &Mode) -> Result<String> {
    let path = install_path(path)?;
    let mut args = format!(
        r#"REBOOT=ReallySuppress DESKTOPSHORTCUT={} INSTALLFOLDER="{}""#,
        u8::from(desktop),
        path
    );
    match mode {
        Mode::Fresh => (),
        Mode::Repair => args.push_str(" REINSTALL=ALL REINSTALLMODE=vamus"),
        Mode::Upgrade { product, .. } => {
            // Pass a guard only. The removal list must come from FindRelatedProducts.
            ensure!(
                product.len() == 38
                    && product.bytes().enumerate().all(|(i, b)| match i {
                        0 => b == b'{',
                        37 => b == b'}',
                        9 | 14 | 19 | 24 => b == b'-',
                        _ => b.is_ascii_hexdigit(),
                    }),
                "原安装的产品编号无效。"
            );
            args.push_str(&format!(" PERCHEXPECTEDPRODUCT={product}"));
        }
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selected_parents_and_names() -> Result<()> {
        assert_eq!(selected(r"D:\")?, r"D:\Perch");
        assert_eq!(
            selected(r"D:\工作 软件\Tools")?,
            r"D:\工作 软件\Tools\Perch"
        );
        assert_eq!(selected(r"D:\工作 软件\perch\")?, r"D:\工作 软件\perch");
        for item in [
            r"D:",
            r"D:\..\Program Files",
            r".",
            r"\\server\share",
            r"\\?\D:\App",
            r"D:\x:",
            r"D:\test.\app",
            r#"D:\program" bad"#,
        ] {
            assert!(selected(item).is_err(), "{item}");
        }
        assert!(selected(&format!(r"D:\{}", "段".repeat(200))).is_err());
        Ok(())
    }

    #[test]
    fn installation_property_values_are_quoted_and_never_trailing() -> Result<()> {
        let location = r"D:\应用 软件\Perch\";
        assert_eq!(
            options(location, true, &Mode::Fresh)?,
            r#"REBOOT=ReallySuppress DESKTOPSHORTCUT=1 INSTALLFOLDER="D:\应用 软件\Perch""#
        );
        assert!(options(location, false, &Mode::Repair)?
            .ends_with(r#"INSTALLFOLDER="D:\应用 软件\Perch" REINSTALL=ALL REINSTALLMODE=vamus"#));
        assert!(options(r#"D:\A" PROP="2\Perch"#, true, &Mode::Fresh).is_err());
        assert!(options(r"C:\Windows", true, &Mode::Fresh).is_err());
        Ok(())
    }

    #[test]
    fn upgrade_uses_a_guard_and_never_requests_reinstall_or_removal() -> Result<()> {
        let mode = |id: &str| Mode::Upgrade {
            product: id.into(),
            version: "1.0.0".into(),
        };
        let dir = r"D:\应用 软件\Perch\";
        let old = "{2D654854-4870-49CA-851A-31AE0F22338A}";
        assert_eq!(
            options(dir, false, &mode(old))?,
            format!(
                r#"REBOOT=ReallySuppress DESKTOPSHORTCUT=0 INSTALLFOLDER="D:\应用 软件\Perch" PERCHEXPECTEDPRODUCT={old}"#
            )
        );
        assert!(options(dir, true, &mode(&format!("{old} REMOVE=ALL"))).is_err());
        Ok(())
    }
}
