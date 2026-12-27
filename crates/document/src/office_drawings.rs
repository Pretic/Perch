//! Extra text is read from live in-package references, never from a directory
//! sweep. A worksheet drawing can reference a chart or a diagram, not another
//! drawing. Embedded files, links, formulas and cached data points stay opaque.
use super::*;
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Chart,
    Diagram,
    Drawing,
    Header,
    Footer,
}

#[derive(Default)]
pub(super) struct Parts {
    refs: Vec<(Kind, String, String)>,
    bytes: usize,
}

impl Parts {
    pub(super) fn observe(
        &mut self,
        e: &BytesStart<'_>,
        owner: &str,
        location: impl FnOnce() -> String,
    ) -> Result<()> {
        let kind = match e.local_name().as_ref() {
            b"chart" => Kind::Chart,
            b"relIds" => Kind::Diagram,
            b"drawing" if owner == "xl" => Kind::Drawing,
            b"headerReference" if owner == "word" => Kind::Header,
            b"footerReference" if owner == "word" => Kind::Footer,
            _ => return Ok(()),
        };
        let id = if kind == Kind::Diagram {
            let mut dm = None;
            for attr in e.attributes().with_checks(false) {
                let a = attr?;
                if a.key.as_ref().ends_with(b":dm") && !a.key.as_ref().starts_with(b"xmlns:") {
                    ensure!(a.value.len() <= 8192, "Office 属性值过长");
                    dm = Some(a.unescape_value()?.into_owned());
                    break;
                }
            }
            dm
        } else {
            office_parts::relationship_id(e)?
        };
        if let Some(id) = id {
            let loc = location();
            self.bytes += id.len() + loc.len();
            ensure!(
                self.bytes <= 8 * MIB as usize && self.refs.len() < 30000,
                "Office 图文引用过多"
            );
            self.refs.push((kind, id, loc));
        }
        Ok(())
    }

    pub(super) fn resolve(
        self,
        z: &mut Package,
        source: &str,
        out: &mut Collector<'_>,
    ) -> Result<Vec<(String, &'static str)>> {
        if self.refs.is_empty() {
            return Ok(Vec::new());
        }
        let Some((base, name)) = source.rsplit_once('/') else {
            return Ok(Vec::new());
        };
        let root = base
            .split('/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let relfile = format!("{base}/_rels/{name}.rels");
        let rels = match relationships(z, &relfile, base) {
            Ok(rels) => rels,
            Err(error) => {
                optional_xml(error)?;
                return Ok(Vec::new());
            }
        };
        self.resolve_with(z, &root, &rels, out)
    }

    pub(super) fn resolve_with(
        self,
        z: &mut Package,
        root: &str,
        rels: &HashMap<String, String>,
        out: &mut Collector<'_>,
    ) -> Result<Vec<(String, &'static str)>> {
        let mut headers = Vec::new();
        let mut seen = HashSet::new();
        for (kind, id, loc) in self.refs {
            let Some(target) = rels.get(&id) else {
                continue;
            };
            if !target
                .get(target.len().saturating_sub(4)..)
                .is_some_and(|s| s.eq_ignore_ascii_case(".xml"))
                || !z.has(target)
            {
                continue;
            }
            let dir = match kind {
                Kind::Chart => "charts/",
                Kind::Diagram => "diagrams/",
                Kind::Drawing => "drawings/",
                Kind::Header | Kind::Footer => "",
            };
            let prefix = format!("{root}/{dir}");
            if !office_part(target, &prefix)
                || target[prefix.len()..].contains('/')
                || !seen.insert(target)
            {
                continue;
            }
            if matches!(kind, Kind::Header | Kind::Footer) {
                headers.push((
                    target.clone(),
                    if kind == Kind::Header {
                        "页眉"
                    } else {
                        "页脚"
                    },
                ));
                continue;
            }
            let tag = match kind {
                Kind::Chart => "图表",
                Kind::Diagram => "图示",
                _ => "文本框",
            };
            let label = format!("{loc} · {tag}");
            let mut nested = Self::default();
            let mut text = String::new();
            let mut para = false;
            let mut title = false;
            let mut active = false;
            let mut skipped = 0;
            let expected = match kind {
                Kind::Chart => "chartSpace",
                Kind::Diagram => "dataModel",
                _ => "wsDr",
            };
            let mut first = true;
            // An optional graphic must never invalidate the main text simply
            // because a producer left a malformed drawing. Stage only its
            // extracted labels and commit after the whole part validates.
            let result = z.xml(target, |event| {
                match event {
                    Event::Start(e) => {
                        let name = e.local_name();
                        let key = name.as_ref();
                        if first {
                            first = false;
                            ensure!(key == expected.as_bytes(), "图文部件类型不匹配");
                        }
                        if skipped != 0
                            || matches!(
                                key,
                                b"extLst" | b"del" | b"moveFrom" | b"fallback" | b"Fallback"
                            )
                        {
                            skipped += 1;
                            return Ok(());
                        }
                        if kind == Kind::Drawing {
                            nested.observe(&e, "drawing", || loc.clone())?;
                        }
                        match key {
                            b"p" => para = true,
                            b"tx" if kind == Kind::Chart => title = true,
                            b"t" if para && (kind != Kind::Chart || title) => active = true,
                            b"v" if title => active = true,
                            b"br" | b"tab" if para => text.push(' '),
                            _ => {}
                        }
                    }
                    Event::End(_) if skipped != 0 => skipped -= 1,
                    Event::End(e) => match e.local_name().as_ref() {
                        b"t" | b"v" => active = false,
                        b"p" | b"tx" => {
                            if e.local_name().as_ref() == b"p" {
                                para = false
                            } else {
                                title = false
                            }
                            if !text.is_empty() && !text.ends_with('\n') {
                                text.push('\n')
                            }
                        }
                        _ => {}
                    },
                    Event::Text(t) if active && skipped == 0 => text.push_str(&t.unescape()?),
                    Event::CData(t) if active && skipped == 0 => {
                        text.push_str(std::str::from_utf8(t.as_ref())?)
                    }
                    _ => {}
                }
                ensure!(
                    text.len() <= 4 * MIB as usize,
                    "{EXPANSION_LIMIT}。单个图形文字过大"
                );
                Ok(())
            });
            if let Err(error) = result {
                optional_xml(error)?;
                continue;
            }
            if !text.is_empty() {
                out.flush()?;
                for line in text.lines() {
                    out.add(&label, line)?;
                }
                out.flush()?;
            }
            if kind == Kind::Drawing {
                nested.resolve(z, target, out)?;
            }
        }
        Ok(headers)
    }
}

// A malformed optional shape can be ignored in isolation. A real I/O error,
// cancellation or exhaustion of the package budget must still stop reading.
pub(super) fn optional_xml(error: anyhow::Error) -> Result<()> {
    sample_checkpoint()?;
    if error.is::<std::io::Error>() || error.to_string().contains(EXPANSION_LIMIT) {
        return Err(error);
    }
    Ok(())
}
