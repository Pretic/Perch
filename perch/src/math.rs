//! Bounded expression parser, fixed conversion tables and civil date arithmetic.
//! No scripting engine, subprocess, service, or network requests.
use super::*;
fn fmt(v: f64) -> Option<String> {
    if !v.is_finite() || v.abs() > 9e15 {
        return None;
    }
    if v == 0. {
        return Some("0".into());
    }
    if v.abs() < 1e-9 {
        return Some(format!("{v:e}"));
    }
    Some(
        format!("{v:.10}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned(),
    )
}
struct Parser<'a>(&'a [u8]);
impl Parser<'_> {
    fn eat(&mut self, c: u8) -> bool {
        if self.0.first() == Some(&c) {
            self.0 = &self.0[1..];
            true
        } else {
            false
        }
    }
    fn expr(&mut self, min: u8, depth: u8) -> Option<f64> {
        if depth > 22 {
            return None;
        }
        let mut val = if self.eat(b'(') {
            let x = self.expr(0, depth + 1)?;
            if !self.eat(b')') {
                return None;
            }
            x
        } else if self.eat(b'-') {
            -self.expr(5, depth + 1)?
        } else if self.eat(b'+') {
            self.expr(5, depth + 1)?
        } else {
            let n = self
                .0
                .iter()
                .take_while(|c| c.is_ascii_digit() || **c == b'.')
                .count();
            let (raw, rest) = self.0.split_at(n);
            self.0 = rest;
            std::str::from_utf8(raw).ok()?.parse::<f64>().ok()?
        };
        if self.eat(b'%') {
            val /= 100.
        }
        while let Some(op) = self.0.first().copied() {
            let p = match op {
                b'+' | b'-' => 1,
                b'*' | b'/' => 3,
                b'^' => 5,
                _ => break,
            };
            if p < min {
                break;
            }
            self.0 = &self.0[1..];
            let v = self.expr(if op == b'^' { p } else { p + 1 }, depth + 1)?;
            val = match op {
                b'+' => val + v,
                b'-' => val - v,
                b'*' => val * v,
                b'/' => val / v,
                _ => val.powf(v),
            };
            if !val.is_finite() {
                return None;
            }
        }
        Some(val)
    }
}
fn calc(s: &str) -> Option<String> {
    let t = s.trim_start_matches('=').trim_end_matches('=');
    if !t.contains(['+', '-', '*', '/', '^', '%']) || !t.is_ascii() {
        return None;
    }
    if t.matches('-').count() == 2 && date(t).is_some() {
        return None;
    }
    let mut p = Parser(t.as_bytes());
    let x = p.expr(0, 0)?;
    if !p.0.is_empty() {
        return None;
    }
    fmt(x)
}
fn unit(s: &str) -> Option<(u8, f64, f64)> {
    let (g, m) = match s {
        "m" | "米" => (0, 1.),
        "km" | "公里" | "千米" => (0, 1e3),
        "mm" | "毫米" => (0, 1e-3),
        "cm" | "厘米" => (0, 1e-2),
        "英寸" | "in" => (0, 0.0254),
        "英尺" | "ft" => (0, 0.3048),
        "里" => (0, 500.),
        "英里" | "mi" => (0, 1609.344),
        "kg" | "公斤" | "千克" => (1, 1.),
        "斤" => (1, 0.5),
        "两" => (1, 0.05),
        "g" | "克" => (1, 0.001),
        "t" | "吨" => (1, 1000.),
        "lb" | "磅" => (1, 0.45359237),
        "mg" | "毫克" => (1, 0.000001),
        "平方米" | "㎡" | "m²" | "m2" | "平米" => (2, 1.),
        "公顷" | "ha" => (2, 10000.),
        "亩" => (2, 10000. / 15.),
        "平方公里" | "km2" | "km²" => (2, 1e6),
        "l" | "升" => (3, 1.),
        "ml" | "毫升" => (3, 0.001),
        "m3" | "m³" | "立方米" => (3, 1000.),
        "s" | "秒" => (4, 1.),
        "分钟" | "分" | "min" => (4, 60.),
        "小时" | "h" => (4, 3600.),
        "天" | "日" => (4, 86400.),
        "ms" | "毫秒" => (4, 0.001),
        "mW" | "毫瓦" => (5, 1e-3),
        "w" | "瓦" => (5, 1.),
        "kw" | "千瓦" => (5, 1e3),
        "mw" | "兆瓦" => (5, 1e6),
        "gw" | "吉瓦" => (5, 1e9),
        "度" | "kwh" | "千瓦时" => (6, 1.),
        "mWh" | "毫瓦时" => (6, 1e-6),
        "mwh" | "兆瓦时" => (6, 1e3),
        "wh" | "瓦时" => (6, 0.001),
        "gwh" => (6, 1e6),
        "焦耳" | "j" => (6, 1. / 3600000.),
        "kv" | "千伏" => (7, 1000.),
        "mV" | "毫伏" => (7, 1e-3),
        "mv" | "兆伏" => (7, 1e6),
        "v" | "伏" | "伏特" => (7, 1.),
        "b" | "字节" => (8, 1.),
        "kb" => (8, 1e3),
        "mb" => (8, 1e6),
        "gb" => (8, 1e9),
        "tb" => (8, 1e12),
        "kib" => (8, 1024.),
        "mib" => (8, 1048576.),
        "gib" => (8, 1073741824.),
        "tib" => (8, 1099511627776.),
        "℃" | "°c" | "摄氏度" | "c" => (9, 1.),
        "℉" | "°f" | "华氏度" | "f" => return Some((9, 5. / 9., -32. * 5. / 9.)),
        "k" | "开尔文" => return Some((9, 1., -273.15)),
        "pa" | "帕" => (10, 1.),
        "mPa" | "毫帕" => (10, 1e-3),
        "kpa" | "千帕" => (10, 1e3),
        "mpa" | "兆帕" => (10, 1e6),
        "bar" | "巴" => (10, 1e5),
        "km/h" | "千米/小时" => (11, 1. / 3.6),
        "m/s" | "米/秒" => (11, 1.),
        _ => return None,
    };
    Some((g, m, 0.))
}
// Fold unit spelling only after distinguishing milli from mega. Doing
// this on the entire expression would lose a factor of one billion.
fn unit_key(raw: &str) -> String {
    let key = raw.to_ascii_lowercase();
    if raw.starts_with('m') {
        match key.as_str() {
            "mw" => return "mW".into(),
            "mwh" => return "mWh".into(),
            "mpa" => return "mPa".into(),
            "mv" => return "mV".into(),
            _ => {}
        }
    }
    key
}
fn convert(s: &str) -> Option<String> {
    let (src, to) = s
        .split_once('转')
        .or_else(|| s.split_once("换算成"))
        .or_else(|| s.split_once("到"))
        .or_else(|| {
            let i = s
                .as_bytes()
                .windows(2)
                .position(|w| w.eq_ignore_ascii_case(b"to"))?;
            Some((&s[..i], &s[i + 2..]))
        })
        .or_else(|| s.split_once('='))?;
    let n = src.find(|c: char| !c.is_ascii_digit() && !matches!(c, '-' | '+' | '.'))?;
    let v = src[..n].parse::<f64>().ok()?;
    let (g, m, b) = unit(&unit_key(&src[n..]))?;
    let target = unit_key(to);
    let (h, p, q) = unit(&target)?;
    if g != h {
        return None;
    }
    let name = match target.as_str() {
        "w" => "W",
        "wh" => "Wh",
        "v" => "V",
        "mv" => "MV",
        "gw" => "GW",
        "gwh" => "GWh",
        "pa" => "Pa",
        "kpa" => "kPa",
        "°c" => "°C",
        "°f" => "°F",
        "k" => "K",
        "mw" => "MW",
        "kw" => "kW",
        "kv" => "kV",
        "mwh" => "MWh",
        "kwh" => "kWh",
        "mpa" => "MPa",
        "gb" => "GB",
        "mb" => "MB",
        "mib" => "MiB",
        "gib" => "GiB",
        "tb" => "TB",
        x => x,
    };
    Some(format!("{} {}", fmt((v * m + b - q) / p)?, name))
}
fn days(y: i64, m: i64) -> i64 {
    match m {
        4 | 6 | 9 | 11 => 30,
        2 => 28 + i64::from(y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)),
        _ => 31,
    }
}
fn jan(y: i64) -> i64 {
    let y = y - 1;
    365 * y + y / 4 - y / 100 + y / 400
}
fn serial(y: i64, m: i64, d: i64) -> Option<i64> {
    if !(1..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=days(y, m)).contains(&d) {
        return None;
    }
    Some(jan(y) + (1..m).map(|k| days(y, k)).sum::<i64>() + d - 1)
}
fn today() -> Option<i64> {
    #[cfg(windows)]
    {
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        serial(t.wYear.into(), t.wMonth.into(), t.wDay.into())
    }
    #[cfg(not(windows))]
    {
        Some(
            jan(1970)
                + (std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_secs()
                    / 86400) as i64,
        )
    }
}
pub(super) fn current_month() -> Option<i64> {
    show(today()?)?.get(5..7)?.parse().ok()
}
pub(super) fn current_year() -> Option<i64> {
    show(today()?)?.get(..4)?.parse().ok()
}
fn date(s: &str) -> Option<i64> {
    if s == "今天" || s == "今日" {
        return today();
    }
    let s = s.replace(['年', '月', '/', '.'], "-");
    let mut a = s.trim_end_matches('日').split('-');
    let y = a.next()?;
    if y.len() != 4 {
        return None;
    }
    let n = serial(
        y.parse().ok()?,
        a.next()?.parse().ok()?,
        a.next()?.parse().ok()?,
    )?;
    a.next().is_none().then_some(n)
}
fn show(n: i64) -> Option<String> {
    if !(0..jan(10000)).contains(&n) {
        return None;
    }
    let (mut l, mut h) = (1, 10000);
    while h - l > 1 {
        let m = (l + h) / 2;
        if jan(m) <= n {
            l = m
        } else {
            h = m
        }
    }
    let mut d = n - jan(l);
    let mut m = 1;
    while d >= days(l, m) {
        d -= days(l, m);
        m += 1
    }
    let week = ["一", "二", "三", "四", "五", "六", "日"][(n % 7) as usize];
    Some(format!("{l:04}-{m:02}-{:02} 周{week}", d + 1))
}
fn dates(s: &str) -> Option<String> {
    let s = s.strip_prefix("日期").unwrap_or(s);
    if let Some((x, y)) = s.split_once(['至', '到', '~']) {
        return Some(format!("{} 天", (date(y)? - date(x)?).abs()));
    }
    if let Some(n) = date(s) {
        return show(n);
    }
    let (s, direction) = if let Some(left) = s.strip_suffix("天后") {
        (left, 1)
    } else if let Some(left) = s.strip_suffix("天前") {
        (left, -1)
    } else {
        (s.trim_end_matches('天'), 1)
    };
    if let Some(i) = s.rfind(['+', '-']) {
        let n = date(&s[..i])?;
        let k = s[i..].parse::<i64>().ok()?;
        if !(-3650000..=3650000).contains(&k) {
            return None;
        }
        return show(n + k * direction);
    }
    if let Ok(k) = s.parse::<u32>() {
        if !s.is_empty() {
            return show(today()? + i64::from(k) * direction);
        }
    }
    None
}
pub(super) fn item(q: &str, s: &Settings) -> Option<Value> {
    if q.len() > 180 || q.is_empty() {
        return None;
    }
    // Fold full-width keypad input. Keep the displayed expression unchanged.
    let raw: String = q
        .chars()
        .map(|c| match c {
            '０'..='９' => (b'0' + (c as u32 - '０' as u32) as u8) as char,
            '．' => '.',
            '　' => ' ',
            _ => c,
        })
        .collect();
    let raw = raw
        .replace(['×', '＊'], "*")
        .replace(['÷', '／'], "/")
        .replace('＋', "+")
        .replace(['－', '−'], "-")
        .replace('（', "(")
        .replace('）', ")");
    let raw = raw.trim();
    if raw
        .split_whitespace()
        .zip(raw.split_whitespace().skip(1))
        .any(|(a, b)| {
            a.ends_with(|c: char| c.is_ascii_digit()) && b.starts_with(|c: char| c.is_ascii_digit())
        })
    {
        return None;
    }
    let key = raw.replace(' ', "");
    let (group, name) = if let Some(v) = s.convert.then(|| convert(&key)).flatten() {
        ("单位换算", v)
    } else if let Some(v) = (s.dates
        && (key.contains(['天', '至', '到', '~', '年'])
            || key.starts_with("日期")
            || date(&key).is_some()))
    .then(|| dates(&key))
    .flatten()
    {
        ("日期计算", v)
    } else if let Some(v) = (s.calc
        && !key.contains('年')
        && !(key.len() >= 8
            && key
                .get(0..5)
                .is_some_and(|x| x.ends_with('-') && x[..4].parse::<u16>().is_ok())
            && key.matches('-').count() > 1))
        .then(|| calc(&key))
        .flatten()
    {
        ("计算器", v)
    } else {
        return None;
    };
    Some(
        json!({"id":-5000000000000010i64,"kind":"app","ext":"tool","toolId":"value","iconKey":"calculator","category":group,"name":name,"path":format!("{q} · 按 Enter 复制结果"),"source":group,"canReveal":false,"mt":0,"sz":0}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_arithmetic_input() {
        let cfg = Settings::default();
        for (q, expected) in [
            ("25+31", "56"),
            ("（２５ ＋ ３１）÷ ８", "7"),
            ("7 - 4 * 2", "-1"),
            ("-2 × (1.5 + 3)", "-9"),
            ("(7-2)/10", "0.5"),
            ("0+0", "0"),
        ] {
            assert_eq!(item(q, &cfg).unwrap()["name"], expected);
        }
        for q in ["1/0", "(3+4", "25+", "25+31.pdf", "1  2+3", "1÷(2-2)"] {
            assert!(item(q, &cfg).is_none(), "{q}");
        }
    }
    #[test]
    fn values() {
        let cfg = Settings::default();
        for (q, want) in [
            ("(38+12)×2.5", "125"),
            ("=2^3^2", "512"),
            ("0.1+0.2", "0.3"),
            ("240*15%", "36"),
            ("1.2MW转kW", "1200 kW"),
            ("1mW转W", "0.001 W"),
            ("1MW转W", "1000000 W"),
            ("1MW转mW", "1000000000 mW"),
            ("1mWh转Wh", "0.001 Wh"),
            ("1MWh转Wh", "1000000 Wh"),
            ("1mPa转Pa", "0.001 Pa"),
            ("1MPa转Pa", "1000000 Pa"),
            ("1MV转mV", "1000000000 mV"),
            ("1mV TO V", "0.001 V"),
            ("1千瓦转毫瓦", "1000000 毫瓦"),
            ("1/2", "0.5"),
            ("1m/s转km/h", "3.6 km/h"),
            ("20千伏转伏", "20000 伏"),
            ("1GIB to MiB", "1024 MiB"),
            ("98.6°F转℃", "37 ℃"),
            ("2024-02-28+2天", "2024-03-01 周五"),
            ("2024-02-28至2024-03-01", "2 天"),
            ("2026年12月15日", "2026-12-15 周二"),
        ] {
            assert_eq!(item(q, &cfg).unwrap()["name"], want, "{q}")
        }
        for q in [
            "2/0",
            "1+",
            "2 3+4",
            "1kg转m",
            "关机",
            "2023-02-29",
            "2026-12-15报告",
            "1+(2*3",
            "12abc",
            "今天+999999999999999天",
        ] {
            assert!(item(q, &cfg).is_none(), "{q}")
        }
        assert!(item("1+1", &Settings { calc: false, ..cfg }).is_none());
    }
}
