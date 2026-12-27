//! Decide what a setup session can do before changing any files.
use anyhow::{bail, ensure, Context, Result};
use std::path::Path;

pub const PRODUCT: &str = "{AC555D9F-E794-4767-9CAE-BC1BF9A182FE}";
#[cfg(windows)]
pub const FAMILY: &str = "{E3CDF48D-9DE1-4D8E-A8B4-5B08C4C4EBDF}";
pub const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR"),
    ".",
    env!("CARGO_PKG_VERSION_PATCH")
);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Mode {
    Fresh,
    Repair,
    Upgrade { product: String, version: String },
}

pub struct Related {
    pub product: String,
    pub version: String,
    pub location: String,
    pub per_user: bool,
}

// Mirror the three numeric fields used by the Upgrade table. Never order
// version strings lexicographically or accept a fourth field.
fn version(value: &str) -> Result<(u8, u8, u16)> {
    let mut fields = value.split('.');
    let mut field = || {
        fields
            .next()
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .context("无法识别已安装的 Perch 版本。")
    };
    let v = (field()?.parse()?, field()?.parse()?, field()?.parse()?);
    ensure!(fields.next().is_none(), "已安装的版本格式不兼容。");
    Ok(v)
}

pub fn decide(related: &[Related], registered: Option<&Path>) -> Result<Mode> {
    let old = match related {
        [] if registered.is_none() => return Ok(Mode::Fresh),
        [] => bail!("找到了 Perch 安装位置，但 Windows Installer 未确认对应产品。请先用原版本安装包修复，现有文件未改动。"),
        [old] => old,
        _ => bail!("检测到多个 Perch 安装，无法确定要升级的版本。请在 Windows 的“已安装的应用”中检查重复记录。"),
    };
    ensure!(
        old.per_user,
        "已安装的 Perch 面向所有用户。请使用与原安装范围一致的安装包。"
    );
    let dir = registered.context("缺少 Perch 安装位置记录，请先用原安装包修复。")?;
    ensure!(
        dir.as_os_str()
            .eq_ignore_ascii_case(Path::new(old.location.trim_end_matches('\\')).as_os_str()),
        "Perch 的安装位置与 Windows Installer 记录不一致。请先用原版本安装包修复。"
    );
    let installed = version(&old.version)?;
    let target = version(VERSION)?;
    ensure!(
        installed <= target,
        "已安装 Perch {}，无法直接降级到 {VERSION}。请使用与已安装版本相同或更高版本的安装程序。",
        old.version
    );
    if old.product.eq_ignore_ascii_case(PRODUCT) {
        ensure!(
            installed == target,
            "Perch 产品编号与版本记录不一致，已停止安装。"
        );
        return Ok(Mode::Repair);
    }
    ensure!(
        installed < target,
        "已安装相同版本的其他 Perch 安装包。请使用原安装包修复。"
    );
    Ok(Mode::Upgrade {
        product: old.product.clone(),
        version: old.version.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const OLD: &str = "{00000000-0000-4000-8000-000000000001}";
    const DIR: &str = r"D:\应用 软件\Perch";
    fn record(product: &str, version: &str) -> Related {
        Related {
            product: product.into(),
            version: version.into(),
            location: format!("{DIR}\\"),
            per_user: true,
        }
    }
    #[test]
    fn clean_install_or_repair_own_product() -> Result<()> {
        let dir = Some(Path::new(DIR));
        assert_eq!(decide(&[], None)?, Mode::Fresh);
        assert_eq!(decide(&[record(PRODUCT, VERSION)], dir)?, Mode::Repair);
        assert!(decide(&[record(PRODUCT, "1.0.0")], dir).is_err());
        Ok(())
    }
    #[test]
    fn local_line_upgrades_prior_builds_in_place() -> Result<()> {
        let dir = Some(Path::new(r"d:\应用 软件\perch"));
        for version in ["0.99.99", "1.0.0"] {
            let mode = decide(&[record(OLD, version)], dir)?;
            assert_eq!(
                mode,
                Mode::Upgrade {
                    product: OLD.into(),
                    version: version.into(),
                }
            );
            let args = crate::destination::options(DIR, false, &mode)?;
            assert!(args.contains(&format!("PERCHEXPECTEDPRODUCT={OLD}")));
            assert!(!args.contains("REINSTALL") && !args.contains("REMOVE="));
        }
        Ok(())
    }
    #[test]
    fn higher_versions_stop_before_maintenance() {
        let dir = Some(Path::new(DIR));
        for major in 2..=u8::MAX {
            for tail in ["0.0", "9.10", "255.65535"] {
                let v = format!("{major}.{tail}");
                for id in [OLD, PRODUCT] {
                    let error = decide(&[record(id, &v)], dir).unwrap_err();
                    assert!(error.to_string().contains("无法直接降级"));
                }
            }
        }
    }
    #[test]
    fn never_downgrade_or_replace_an_unknown_product() {
        let dir = Some(Path::new(DIR));
        let (major, minor, patch) = version(VERSION).unwrap();
        let next = format!("{major}.{minor}.{}", u32::from(patch) + 1);
        for v in [
            VERSION,
            next.as_str(),
            "1.100.0",
            "3.0.0",
            "",
            "1.0",
            "1.0.-1",
            "1.0.0.1",
            "1.0.65536",
        ] {
            assert!(decide(&[record(OLD, v)], dir).is_err(), "{v}");
        }
        let old = || record(OLD, "1.0.0");
        assert!(decide(&[], dir).is_err());
        assert!(decide(&[old()], None).is_err());
        assert!(decide(&[old()], Some(Path::new(r"E:\Perch"))).is_err());
        assert!(decide(&[old(), old()], dir).is_err());
        assert!(decide(
            &[Related {
                per_user: false,
                ..old()
            }],
            dir
        )
        .is_err());
    }
}
