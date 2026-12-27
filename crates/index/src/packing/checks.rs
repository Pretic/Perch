use super::*;

fn next(r: &mut u64) -> usize {
    *r = r
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (*r >> 24) as usize
}

fn cases(kind: &str, n: usize) -> Vec<String> {
    let mut r = 5371;
    let words = concat!(
        "社会 调查 条例 财政 核算 资金 利率 审批 居民 统计 实际 同比 附件 上限 ",
        "常见 提高 质量 研究 结果 工作 教育 报告 完成 表明 资料 分析 申请 问题 反馈 ",
        "识别 发票 编号 支付 日期 汇总 图片 归档 预算 增值税 审核 运营 签字 产品 下单 客户 ",
        "路面 交通 站点 高峰 轨道 运行 地铁 风险 项目 执行 采购 改造 方案 相关 设施 提交 ",
        "功能 检测 核验 学生 课程 教材 资源 共享 下载 培训 组织 企业 维护 折旧 税率 ",
        "整顿 投放 计划 电话 联系 经营 劳动 变更 备案 建设 公开 公示 通过 期限 涉及 处理 ",
        "贡献 推荐 设备 退回 结转 终止 理由 表格 电子 版式 模板 审查 原因 注意 事项 经办人"
    )
    .split_whitespace()
    .collect::<Vec<_>>();
    (0..n)
        .map(|i| {
            let mut s = String::new();
            let units = match kind {
                "brief" => 28,
                "mid" => 67,
                "long" => 180,
                _ => 85,
            };
            for j in 0..units {
                let x = next(&mut r);
                match kind {
                    "ascii" => s.push_str(&format!("{:08x} ", x as u32)),
                    "noise" => s.push(char::from_u32(0x4e00 + (x % 20992) as u32).unwrap()),
                    "form" => s.push_str(&format!("年度预算执行情况汇总{j} {i}")),
                    _ => {
                        if x % 11 == 0 {
                            s.push_str(&format!("{}万元", x % 15000));
                        } else {
                            s.push_str(words[x % words.len()]);
                        }
                        if j % 4 == 3 {
                            s.push('，');
                        }
                        if j % 13 == 12 {
                            s.push('。');
                        }
                    }
                }
            }
            s
        })
        .collect()
}

#[test]
fn independent_roundtrips() -> io::Result<()> {
    for mode in ["brief", "mid", "long", "ascii", "noise", "form"] {
        let data = cases(mode, 1024);
        let mut original = Compressor::new(1)?;
        let mut new = Encoder::default();
        let mut bytes = [0usize; 2];
        let mut selected = 0;
        let mut frames = vec![];
        let mut encode = [0u128; 2];
        let mut decode = [0u128; 2];
        for (i, text) in data.iter().enumerate() {
            let mut both = [vec![], vec![]];
            for k in 0..2 {
                let lane = (i + k) % 2;
                let start = std::time::Instant::now();
                let frame = if lane == 0 {
                    original.compress(text.as_bytes())?
                } else {
                    new.compress(text)?
                };
                encode[lane] += start.elapsed().as_nanos();
                bytes[lane] += frame.len().min(text.len());
                both[lane] = frame;
            }
            if encoded(&both[1]) {
                assert!(both[1].len() + 12 <= both[0].len().min(text.len()));
                selected += 1;
            } else {
                assert_eq!(both[0], both[1]);
            }
            frames.push(both);
        }
        let mut rng = 42;
        let mut ids: Vec<usize> = (0..data.len()).collect();
        for i in 1..ids.len() {
            ids.swap(i, next(&mut rng) % (i + 1));
        }
        for i in ids {
            for k in 0..2 {
                let lane = (i + k) % 2;
                let start = std::time::Instant::now();
                let frame = &frames[i][lane];
                let raw = crate::decode(rusqlite::types::ValueRef::Blob(frame)).unwrap();
                decode[lane] += start.elapsed().as_nanos();
                assert_eq!(raw, data[i]);
            }
        }
        eprintln!("{mode} accepted={selected} bytes={bytes:?} saved={:.1}% encode_ns={encode:?} random_ns={decode:?}",
            100.0*(1.0 - bytes[1] as f64/bytes[0] as f64));
        assert!(bytes[1] <= bytes[0]);
        if matches!(mode, "brief" | "mid") {
            assert!(bytes[1] * 100 <= bytes[0] * 94);
        } else if matches!(mode, "long" | "ascii" | "form") {
            assert_eq!(selected, 0);
        }
    }
    Ok(())
}

#[test]
fn malformed_frames_and_boundaries() -> io::Result<()> {
    let mut enc = Encoder::default();
    for n in [0, 1, 127, 128, 65535, LIMIT, LIMIT + 1] {
        let s = "a".repeat(n);
        let frame = enc.compress(&s)?;
        assert_eq!(frame.is_empty(), !(128..=LIMIT).contains(&n));
        if !frame.is_empty() {
            assert_eq!(zstd::bulk::decompress(&frame, LIMIT)?, s.as_bytes());
        }
        assert!(!encoded(&frame));
        assert!(restore(&frame).is_none());
    }
    let mut z = Compressor::with_dictionary(1, V1)?;
    z.set_parameter(zstd_safe::CParameter::ChecksumFlag(true))?;
    for n in [127, 128, LIMIT, LIMIT + 1] {
        let data = vec![b'q'; n];
        let frame = z.compress(&data)?;
        assert!(encoded(&frame));
        assert_eq!(restore(&frame).is_some(), (128..=LIMIT).contains(&n));
    }
    assert!(restore(&z.compress(&[255; 256])?).is_none());
    let s = cases("brief", 1).pop().unwrap();
    let frame = enc.compress(&s)?;
    assert!(encoded(&frame));
    assert!(!crate::templates::encoded(&frame));
    assert!(!encoded(b"PCT1"));
    let mut scratch = vec![0; 65536];
    assert_eq!(restore_into(&frame, &mut scratch), Some(s.len()));
    assert_eq!(&scratch[..s.len()], s.as_bytes());
    assert!(restore_into(&frame, &mut scratch[..s.len() - 1]).is_none());
    for n in 0..frame.len() {
        assert!(restore(&frame[..n]).is_none());
    }
    for i in 0..frame.len() {
        let mut corrupt = frame.clone();
        corrupt[i] ^= 1;
        if let Some(raw) = restore(&corrupt) {
            // A padding bit can vary without changing the decoded bytes.
            assert_eq!(raw, s);
        }
    }
    let mut chained = frame.clone();
    chained.extend(&frame);
    assert!(restore(&chained).is_none());
    assert!(restore_into(&chained, &mut scratch).is_none());
    z.set_parameter(zstd_safe::CParameter::ChecksumFlag(false))?;
    assert!(restore(&z.compress(s.as_bytes())?).is_none());
    assert_eq!(restore(&frame).unwrap(), s);
    Ok(())
}

#[test]
fn worker_local_contexts_are_independent() {
    let input = cases("mid", 64);
    let mut enc = Encoder::default();
    let frames: Vec<_> = input.iter().map(|s| enc.compress(s).unwrap()).collect();
    assert!(frames.iter().any(|b| encoded(b)));
    std::thread::scope(|scope| {
        for i in 0..4 {
            let input = &input;
            let frames = &frames;
            scope.spawn(move || {
                for j in 0..256 {
                    let k = (j * 7 + i * 13) % frames.len();
                    let frame = &frames[k];
                    if encoded(frame) {
                        assert_eq!(restore(frame).unwrap(), input[k]);
                    }
                }
            });
        }
    });
}

// Keep page-packing effects separate from the codec payload measurements.
// This fixture models the c table and its two indexes, not FTS or embeddings.
#[test]
fn sqlite_rows_and_random_reads() -> anyhow::Result<()> {
    let input = ["brief", "mid"]
        .into_iter()
        .flat_map(|k| cases(k, 2048))
        .collect::<Vec<_>>();
    let mut r = 37;
    let mut order = (0..input.len()).collect::<Vec<_>>();
    for i in 1..order.len() {
        order.swap(i, next(&mut r) % (i + 1));
    }
    let mut bytes = [0usize; 2];
    for lane in 0..2 {
        use sha2::{Digest, Sha256};
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(
            "PRAGMA page_size=4096;
            CREATE TABLE c(id INTEGER PRIMARY KEY AUTOINCREMENT, d INTEGER NOT NULL,
                pos INTEGER, loc TEXT, body TEXT, h BLOB, UNIQUE(d,pos));
            CREATE INDEX ch ON c(h); BEGIN;",
        )?;
        let mut write = db.prepare("INSERT INTO c(d,pos,loc,body,h) VALUES(?,?,?,?,?)")?;
        let mut original = Compressor::new(1)?;
        let mut new = Encoder::default();
        let start = std::time::Instant::now();
        for (i, s) in input.iter().enumerate() {
            let h = Sha256::digest(s.as_bytes());
            let frame = if lane == 0 {
                original.compress(s.as_bytes())?
            } else {
                new.compress(s)?
            };
            let loc = format!("第{}段", i % 32 + 1);
            let val = if frame.len() < s.len() {
                rusqlite::types::ValueRef::Blob(&frame)
            } else {
                rusqlite::types::ValueRef::Text(s.as_bytes())
            };
            write.execute(rusqlite::params![
                i / 32,
                i % 32,
                loc,
                rusqlite::types::ToSqlOutput::Borrowed(val),
                &h[..16]
            ])?;
        }
        db.execute_batch("COMMIT")?;
        let build_us = start.elapsed().as_micros();
        bytes[lane] = db.query_row("SELECT page_count*4096 FROM pragma_page_count", [], |r| {
            r.get(0)
        })?;
        let mut read = db.prepare("SELECT body FROM c WHERE id=?")?;
        let start = std::time::Instant::now();
        for &i in &order {
            let s = read.query_row([i + 1], |r| crate::decode(r.get_ref(0)?))?;
            assert_eq!(s, input[i]);
        }
        eprintln!(
            "sqlite 4096 rows lane={lane} bytes={} build_us={build_us} random_us={}",
            bytes[lane],
            start.elapsed().as_micros()
        );
    }
    assert!(bytes[1] < bytes[0]);
    Ok(())
}

#[test]
fn frozen_v1_is_part_of_the_disk_format() {
    use sha2::{Digest, Sha256};
    assert_eq!(ID, 0xD531);
    assert_eq!(zstd_safe::get_dict_id_from_dict(V1).unwrap().get(), ID);
    assert_eq!(V1.len(), 1344);
    assert_eq!(
        format!("{:x}", Sha256::digest(V1)),
        "45f129d19b0a2a8fd6d96d76468fc0d95ea05cdb4cd20801218dc486ac1fd568"
    );
}
