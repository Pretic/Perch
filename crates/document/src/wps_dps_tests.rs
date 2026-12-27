//! Minimal CFB fixtures. No installed Office, external files or profiles.
use super::*;
use std::{
    io::Write,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
fn atom(typ: u16, flags: u16, bytes: &[u8]) -> Vec<u8> {
    [
        flags.to_le_bytes().as_slice(),
        &typ.to_le_bytes(),
        &(bytes.len() as u32).to_le_bytes(),
        bytes,
    ]
    .concat()
}
fn words(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}
fn utf(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}
fn body(style: u32, s: &str) -> Vec<u8> {
    atom(
        0xf00d,
        15,
        &[atom(3999, 0, &words(&[style])), atom(4000, 0, &utf(s))].concat(),
    )
}
fn art(text: &str, flags: u32, deleted: bool) -> Vec<u8> {
    let data = utf(text);
    let mut prop = vec![0xc0, 0xc0];
    prop.extend((data.len() as u32).to_le_bytes());
    prop.extend([0xff, 0]);
    prop.extend(flags.to_le_bytes());
    prop.extend(data);
    let mut shape = atom(0xf00a, 2, &words(&[88, if deleted { 8 } else { 0 }]));
    shape.extend(atom(0xf00b, 0x23, &prop));
    if deleted {
        shape.extend(body(4, "已删除文本框"));
    }
    atom(0xf004, 15, &shape)
}
fn foot(flags: u16, mask: u8, s: &str) -> Vec<u8> {
    let mut block = atom(4058, 0, &[0, 0, mask, 0]);
    block.extend(atom(4026, 0, &utf("指定日期")));
    block.extend(atom(4026, 0x20, &utf(s)));
    atom(4057, flags, &block)
}

fn make(note_owner: u32, duplicate: bool, malformed: bool, locked: bool) -> Result<Fixture> {
    // Non-sequential slide ids and persist ids, interleaved notes. First
    // slide uses the global footer, second disables it, third overrides.
    let mut ids = Vec::new();
    let mut pages = Vec::new();
    for (i, slide) in [701, 703, 702, 704].into_iter().enumerate() {
        ids.extend(atom(1011, 0, &words(&[i as u32 + 2, 4, 0, slide, 0])));
        let mut b = atom(
            1007,
            2,
            &words(&[16, 0, 0, 0, if i == 0 { 123 } else { 0 }, 7]),
        );
        if i == 0 {
            b.extend(art("艺术正文\0尾部残留", 0x4000_4000, false));
            b.extend(art("未启用\0", 0x4000_0000, false));
            b.extend(art("已删除\0", 0x4000_4000, true));
            b.extend(art("截断数据", 0x4000_4000, false));
        }
        if i == 1 {
            b.extend(foot(15, 0, "已禁用"));
        }
        if i == 2 {
            b.extend(foot(15, 0x25, "本页特殊"));
        }
        b.extend(body(4, "有效正文"));
        pages.push(atom(1006, 15, &b));
    }
    let mut notes = atom(1011, 0, &words(&[6, 4, 0, 123, 0]));
    if duplicate {
        notes.extend(notes.clone());
    }
    notes.extend(atom(1011, 0, &words(&[7, 4, 0, 456, 0])));
    let doc = atom(
        1000,
        15,
        &[
            foot(0x3f, 0x23, "通用页脚"),
            foot(0x4f, 0x20, "备注页脚"),
            atom(4080, 15, &ids),
            atom(4080, 0x2f, &notes),
        ]
        .concat(),
    );
    let mut n = atom(1009, 1, &words(&[note_owner, 0]));
    n.extend(body(2, "有效发言"));
    n.extend(body(4, "页码占位"));
    if malformed {
        n.extend([1, 2, 3]);
    }
    pages.push(atom(1008, 15, &n));
    pages.push(atom(
        1008,
        15,
        &[atom(1009, 1, &words(&[702, 0])), body(2, "孤立发言")].concat(),
    ));
    let mut f = doc;
    let mut offsets = vec![(7 << 20) + 1, 0];
    for page in pages {
        offsets.push(f.len() as u32);
        f.extend(page);
    }
    let dir = f.len() as u32;
    f.extend(atom(6002, 0, &words(&offsets)));
    let current = atom(
        4086,
        0,
        &words(&[
            20,
            if locked { 0xf3d1c4df } else { 0xe391c05f },
            f.len() as u32,
            0,
            0,
        ]),
    );
    f.extend(atom(4085, 0, &words(&[0, 0, 0, dir, 1, 8, 0])));
    static N: AtomicUsize = AtomicUsize::new(0);
    let name = format!(
        "perch-dps-test-{}-{}.dps",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    );
    let path = std::env::temp_dir().join(name);
    let handle = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)?;
    let fixture = Fixture(path);
    let mut ole = Container::create(handle)?;
    ole.create_stream("Current User")?.write_all(&current)?;
    ole.create_stream("PowerPoint Document")?.write_all(&f)?;
    ole.flush()?;
    Ok(fixture)
}

#[test]
fn live_notes_art_and_footer_rules() -> Result<()> {
    let deck = make(701, false, false, false)?;
    let chunks = parse(&deck.0)?;
    let all = chunks
        .iter()
        .map(|(_, s)| s.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for (where_, expected) in [
        ("幻灯片 1", "艺术正文"),
        ("幻灯片 1 · 备注", "有效发言"),
        ("幻灯片 1 · 页脚", "通用页脚"),
        ("幻灯片 3 · 页脚", "本页特殊"),
        ("幻灯片 3 · 页脚", "指定日期"),
    ] {
        assert!(chunks
            .iter()
            .any(|(loc, s)| loc == where_ && s.contains(expected)));
        assert_eq!(all.matches(expected).count(), 1);
    }
    assert_eq!(all.matches("有效正文").count(), 4);
    for missing in [
        "残留",
        "未启用",
        "已删除",
        "截断数据",
        "已禁用",
        "备注页脚",
        "页码占位",
        "孤立发言",
    ] {
        assert!(!all.contains(missing));
    }
    Ok(())
}

#[test]
fn ambiguous_wrong_or_broken_note_cannot_suppress_slide_or_leak() -> Result<()> {
    for (owner, dup, malformed) in [(703, false, false), (701, true, false), (701, false, true)] {
        let deck = make(owner, dup, malformed, false)?;
        let chunks = parse(&deck.0)?;
        assert!(chunks.iter().all(|(_, s)| !s.contains("发言")));
        assert_eq!(
            chunks
                .iter()
                .filter(|(_, s)| s.contains("有效正文"))
                .count(),
            4
        );
    }
    Ok(())
}

#[test]
fn locked_and_callback_abort_are_propagated() -> Result<()> {
    let locked = make(701, false, false, true)?;
    assert_eq!(sample_failure(&parse(&locked.0).unwrap_err()), "encrypted");
    let deck = make(701, false, false, false)?;
    let mut calls = 0;
    let err = stream(&deck.0, &mut |loc, _| {
        calls += 1;
        ensure!(!loc.ends_with("备注"), "abort");
        Ok(())
    })
    .unwrap_err();
    assert_eq!(err.to_string(), "abort");
    assert_eq!(calls, 3);
    Ok(())
}
