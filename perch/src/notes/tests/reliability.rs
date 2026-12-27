//! Only use the disposable profiles created by tests::tmp.
use super::*;

#[test]
fn staging_failures_preserve_current_and_previous_revisions() -> Result<()> {
    let home = tmp()?;
    let store = Store::at(&home.0);
    let mut note = store.create(false, "第 1 版")?;
    store.save(&mut note, "第 2 版")?;
    let work = store.path().join(format!("{}.saving", note.id));
    for occupied in [work.clone(), store.meta(&note.id, "bak.saving")] {
        fs::create_dir(&occupied)?;
        assert!(store.save(&mut note, "第 3 版").is_err());
        fs::remove_dir(&occupied)?;
        assert_eq!(note.body, "第 2 版");
        let restarted = Store::at(&home.0);
        assert_eq!(restarted.load(&note.id)?.body, "第 2 版");
        assert_eq!(restarted.previous(&note.id)?, "第 1 版");
        assert!(!work.exists() && !store.meta(&note.id, "bak.saving").exists());
    }
    assert!(!store.save(&mut note, "第 3 版")?);
    assert_eq!(store.previous(&note.id)?, "第 2 版");
    Ok(())
}

#[test]
fn read_only_note_keeps_prior_backup_and_no_plaintext_scratch() -> Result<()> {
    let home = tmp()?;
    let store = Store::at(&home.0);
    let mut note = store.create(false, "旧版本")?;
    store.save(&mut note, "当前版本")?;
    let path = store.path().join(&note.id);
    let original = path.metadata()?.permissions();
    let mut locked = original.clone();
    locked.set_readonly(true);
    fs::set_permissions(&path, locked)?;
    let result = store.save(&mut note, "未保存版本");
    fs::set_permissions(&path, original)?;
    assert!(result.is_err());
    assert_eq!(note.body, "当前版本");
    assert!(!store.path().join(format!("{}.saving", note.id)).exists());
    assert_eq!(store.previous(&note.id)?, "旧版本");
    assert_eq!(store.load(&note.id)?.body, "当前版本");
    Ok(())
}

#[test]
fn unavailable_storage_retries_in_place() -> Result<()> {
    let home = tmp()?;
    let store = Store::at(&home.0);
    let mut note = store.create(true, "# 会议")?;
    for directory in [store.path().to_owned(), store.path().join(".state")] {
        let offline = home.0.join("offline");
        fs::rename(&directory, &offline)?;
        fs::write(&directory, "暂不可用")?;
        assert!(store.save(&mut note, "更新").is_err());
        assert!(store.create(false, "新建").is_err());
        assert!(store.list().is_err());
        assert_eq!(note.body, "# 会议");
        assert_eq!(fs::read_to_string(&directory)?, "暂不可用");
        fs::remove_file(&directory)?;
        fs::rename(&offline, directory)?;
        assert_eq!(store.load(&note.id)?.body, "# 会议");
    }
    assert!(!store.save(&mut note, "更新")?);
    assert_eq!(store.previous(&note.id)?, "# 会议");
    assert_eq!(store.list()?.len(), 1);
    Ok(())
}

#[test]
fn external_conflict_retains_new_window_after_restart() -> Result<()> {
    let home = tmp()?;
    let store = Store::at(&home.0);
    let mut local = store.create(true, "草稿")?;
    let original = local.id.clone();
    local.state = State {
        rect: Some([-1220, 100, 320, 280]),
        pin: true,
        visible: true,
        colour: 3,
        ..State::default()
    };
    store.remember(&original, local.state)?;
    fs::write(store.path().join(&original), "外部编辑\n")?;
    assert!(store.save(&mut local, "本地编辑")?);
    assert_ne!(local.id, original);
    assert!(local.id.ends_with(".md"));
    let restarted = Store::at(&home.0);
    assert_eq!(restarted.list()?.len(), 2);
    let old = restarted.load(&original)?;
    assert!(!old.state.visible);
    assert_eq!(old.raw, "外部编辑\n".as_bytes());
    let new = restarted.load(&local.id)?;
    assert_eq!(new.body, "本地编辑");
    assert_eq!(new.state, local.state);
    fs::remove_file(store.path().join(&local.id))?;
    assert!(store.save(&mut local, "本地编辑二")?);
    assert_eq!(store.list()?.len(), 2);
    assert_eq!(store.load(&local.id)?.body, "本地编辑二");
    Ok(())
}

#[test]
fn normalized_text_is_idempotent_and_preserves_original_backup_bytes() -> Result<()> {
    let home = tmp()?;
    let store = Store::at(&home.0);
    let original = store.create(false, "")?;
    let bytes = "\u{feff}便签\n二\r三\r\n四";
    fs::write(store.path().join(&original.id), bytes.as_bytes())?;
    let mut note = store.load(&original.id)?;
    assert_eq!(note.body, "便签\r\n二\r\n三\r\n四");
    assert!(!store.save(&mut note, "便签\n二\n三\n四")?);
    assert!(!store.meta(&note.id, "bak").exists());
    let full = "📎".repeat(LIMIT / 2);
    assert!(!store.save(&mut note, &full)?);
    for invalid in [
        "\0".to_string(),
        format!("{full}a"),
        "\n".repeat(LIMIT / 2 + 1),
    ] {
        assert!(store.save(&mut note, &invalid).is_err());
    }
    assert_eq!(store.load(&note.id)?.body, full);
    assert_eq!(fs::read(store.meta(&note.id, "bak"))?, bytes.as_bytes());
    Ok(())
}

#[cfg(unix)]
#[test]
fn newly_created_files_and_directories_are_owner_only() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let home = tmp()?;
    let store = Store::at(&home.0);
    let mut note = store.create(true, "# 个人便签")?;
    let file = store.path().join(&note.id);
    assert_eq!(file.metadata()?.permissions().mode() & 0o077, 0);
    store.save(&mut note, "新版")?;
    store.remember(
        &note.id,
        State {
            visible: true,
            ..State::default()
        },
    )?;
    for path in [
        store.path().to_owned(),
        store.path().join(".state"),
        file,
        store.meta(&note.id, "bak"),
        store.meta(&note.id, "json"),
    ] {
        assert_eq!(path.metadata()?.permissions().mode() & 0o077, 0);
    }
    Ok(())
}

#[test]
#[ignore = "I/O stress test with disposable on-disk profiles"]
fn stress_restart_and_autosave() -> Result<()> {
    const COUNT: usize = 1024;
    const ROUNDS: usize = 8;
    let home = tmp()?;
    let mut ids = Vec::with_capacity(COUNT);
    let started = std::time::Instant::now();
    let text = |i: usize, r: usize| format!("本地 {i} 第 {r} 版\r\n{}", "测试📎".repeat(24));
    let state = |i: usize| State {
        rect: Some([i as i32 - 512, 96, 280, 300]),
        colour: (i % 4) as u8,
        visible: i < 32,
        pin: i % 3 == 1,
        archived: i >= 32 && i % 7 == 3,
    };
    let store = Store::at(&home.0);
    for i in 0..COUNT {
        let note = store.create(i % 2 == 1, &text(i, 0))?;
        store.remember(&note.id, state(i))?;
        ids.push(note.id);
    }
    drop(store);
    for round in 0..=ROUNDS {
        let store = Store::at(&home.0);
        let all = store.list()?;
        assert_eq!(all.len(), COUNT);
        assert_eq!(all.iter().filter(|n| n.state.visible).count(), 32);
        for (i, id) in ids.iter().enumerate() {
            let mut note = store.load(id)?;
            assert_eq!(note.state, state(i));
            assert_eq!(note.body, text(i, round));
            if round > 0 {
                assert_eq!(store.previous(id)?, text(i, round - 1));
            }
            if round < ROUNDS {
                let value = text(i, round + 1);
                assert!(!store.save(&mut note, &value)?);
                assert!(!store.save(&mut note, &value)?);
            }
        }
        assert_eq!(fs::read_dir(store.path())?.count(), COUNT + 1);
        assert_eq!(
            fs::read_dir(store.path().join(".state"))?.count(),
            COUNT * 2
        );
    }
    eprintln!(
        "{COUNT} notes, {ROUNDS} revisions each, elapsed {:?}",
        started.elapsed()
    );
    Ok(())
}
