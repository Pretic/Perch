use super::*;
fn example(v: &str, installed: bool) -> Value {
    let demo = Offer {
        version: v.into(),
        digest: "a5".repeat(32),
        size: 4_567_890,
    };
    let file = demo.asset(installed);
    json!({"tag_name":format!("v{v}"),"html_url":format!("https://github.com/Pretic/Perch/releases/tag/v{v}"),
 "draft":false,"prerelease":false,"assets":[{"name":file.name,"state":"uploaded","browser_download_url":file.url,
 "size":file.size,"digest":format!("sha256:{}",file.digest)}]})
}
fn check(x: &Value, installed: bool) -> Result<Option<Offer>> {
    parse(&serde_json::to_vec(x)?, installed)
}
#[test]
fn only_canonical_msi_versions_in_numeric_order() {
    assert!(numbers("1.10.0") > numbers("1.9.999"));
    for bad in [
        "",
        "v1.2.3",
        "1.2",
        "01.2.3",
        "1.0.1.4",
        "1.0.3-rc1",
        "1.0.1+dev",
        "256.0.0",
        "1.256.0",
        "1.1.65536",
        "1.0.-1",
        "2.3.4 ",
        "1.2.3\n",
        "/../",
        "1.2.+3",
        "１.２.３",
    ] {
        assert!(numbers(bad).is_none(), "{bad}");
    }
    assert!(check(&example(CURRENT, true), true).unwrap().is_none());
    assert!(check(&example("0.8.9", false), false).unwrap().is_none());
    for i in 0..65536u32 {
        assert_eq!(numbers(&format!("1.9.{i}")), Some((1, 9, i as u16)));
    }
}
#[test]
fn malformed_previews_multiple_assets_and_wrong_package_never_run() {
    let x = example("3.0.5", true);
    assert!(check(&x, false).is_err());
    assert!(check(&example("3.0.5", false), true).is_err());
    for k in ["draft", "prerelease", "tag_name", "html_url", "assets"] {
        let mut z = x.clone();
        z[k] = json!(true);
        assert!(check(&z, true).is_err());
        z[k] = Value::Null;
        assert!(check(&z, true).is_err());
    }
    for (k, bad) in [
        ("name", json!("other.exe")),
        ("state", json!("new")),
        ("size", json!(-1)),
        ("size", json!(0)),
        ("size", json!(MAX_PACKAGE + 1)),
        ("size", json!("123")),
        ("digest", json!("sha256:no")),
        ("digest", json!("sha256:".to_string() + &"ab".repeat(31))),
        ("digest", json!("sha256:".to_string() + &"AA".repeat(32))),
        (
            "browser_download_url",
            json!("https://github.com/another/repo"),
        ),
    ] {
        let mut z = x.clone();
        z["assets"][0][k] = bad;
        assert!(check(&z, true).is_err(), "{k}");
    }
    let mut z = x.clone();
    z["assets"]
        .as_array_mut()
        .unwrap()
        .push(x["assets"][0].clone());
    assert!(check(&z, true).is_err());
    for i in 0..x.to_string().len() {
        assert!(parse(&x.to_string().as_bytes()[..i], true).is_err())
    }
}
#[test]
fn state_requires_confirmation_and_only_downloads_the_selected_version() {
    let mut s = State::Idle;
    assert!(s.start(Some("3.0.5")).is_err());
    assert_eq!(s.start(None).unwrap(), None);
    assert!(s.start(None).is_err());
    let offer = check(&example("3.0.5", true), true).unwrap().unwrap();
    s = State::Ready(offer.clone());
    assert_eq!(s.ui(true)["update"]["version"], "3.0.5");
    assert!(s.start(Some("3.0.6")).is_err());
    let selected = s.start(Some("3.0.5")).unwrap().unwrap();
    assert_eq!(s, State::Downloading);
    for _ in 0..10000 {
        assert!(s.start(Some("3.0.5")).is_err());
        assert!(s.start(None).is_err());
    }
    for alt in [
        None,
        Some(Offer {
            size: 128,
            ..offer.clone()
        }),
        Some(Offer {
            digest: "a6".repeat(32),
            ..offer.clone()
        }),
        Some(Offer {
            version: "3.0.6".into(),
            ..offer.clone()
        }),
    ] {
        assert!(install_checked(&selected, true, alt, |_, _| panic!("changed asset")).is_err());
    }
    let status = install_checked(&selected, true, Some(offer), |asset, installed| {
        assert!(installed);
        assert_eq!(
            asset.url,
            "https://github.com/Pretic/Perch/releases/download/v3.0.5/Perch-3.0.5-Setup-x64.exe"
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(status, State::Launched);
}
#[test]
fn daily_policy_is_opt_in_survives_restart_and_handles_backwards_clocks() {
    let default: crate::Settings = serde_json::from_str("{}").unwrap();
    assert!(!default.auto_update_check);
    let yes: crate::Settings = serde_json::from_str(r#"{"autoUpdateCheck":true}"#).unwrap();
    assert!(yes.auto_update_check);
    assert_eq!(serde_json::to_value(yes).unwrap()["autoUpdateCheck"], true);
    let last = 1_800_000_000;
    let r = || Record {
        checked: last,
        installed: false,
        offer: check(&example("3.0.5", false), false).unwrap(),
    };
    let s = Session::restore(r(), false, last + 1);
    assert!(!s.due(false, last + DAY * 2));
    assert!(matches!(s.state, State::Ready(_)));
    assert!(s.due(true, last - 1));
    assert!(!s.due(true, last + DAY - 1));
    assert!(s.due(true, last + DAY));
    for t in [last - 1, last + DAY] {
        assert_eq!(Session::restore(r(), false, t).state, State::Idle);
    }
    assert!(Session::restore(r(), true, last + 1).due(true, last + 1));
    let mut bad = r();
    bad.offer.as_mut().unwrap().version = "../../abc".into();
    assert_eq!(Session::restore(bad, false, last + 3).state, State::Idle);
}
