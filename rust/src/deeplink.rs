//! Offline classification of shared Douyin and Bilibili video links.

use regex::{Regex, RegexBuilder};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::OnceLock;
use url::form_urlencoded;

/// 返回给前端的原始文本上限（按 Unicode 标量截断，与旧 Python `[:400]` 一致）。
const TEXT_KEEP: usize = 400;

struct Patterns {
    zwsp: Regex,
    wsp: Regex,
    origin: Regex,
    bare_host: Regex,
    kingbox: Regex,
    link: Regex,
    dy_short: Vec<Regex>,
    dy_id: Vec<Regex>,
    dy_line_id: Regex,
    bv: Regex,
    av: Regex,
    b23: Regex,
}

fn rx(pattern: &str) -> Regex {
    Regex::new(pattern).expect("内置正则无效")
}

fn rx_ci(pattern: &str) -> Regex {
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .build()
        .expect("内置正则无效")
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| Patterns {
        // 零宽字符要删掉而不是换成空格，否则会把域名切断。
        zwsp: rx("[\u{200b}-\u{200f}\u{2060}\u{feff}]+"),
        // NBSP / 全角空格占位，统一归一成普通空格。
        wsp: rx("[\u{00a0}\u{3000}]+"),
        origin: rx_ci(r"\b(https?)://([A-Za-z0-9.-]+)(:\d+)?"),
        bare_host: rx_ci(concat!(
            r"((?:v\.douyin\.com|b23\.tv|",
            r"(?:www\.|m\.)?bilibili\.com|(?:www\.)?douyin\.com|iesdouyin\.com)/)"
        )),
        kingbox: rx_ci(r"\Akingbox://"),
        link: rx(r#"https?://[^\s，。、；！？"'<>）)】\]]+"#),
        dy_short: vec![
            rx(r"https?://v\.douyin\.com/[A-Za-z0-9_\-]+/?"),
            rx(r"https?://(?:www\.)?iesdouyin\.com/share/[A-Za-z0-9_\-/]+"),
        ],
        dy_id: vec![
            rx(r"/(?:video|note|slides)/(\d{15,25})"),
            rx(r"[?&](?:aweme_id|modal_id|vid)=(\d{15,25})"),
            rx(r"\A(\d{15,25})\z"),
        ],
        dy_line_id: rx(r"\A\d{15,25}\z"),
        bv: rx(r"(BV[0-9A-Za-z]{10})"),
        av: rx_ci(r"av(\d{1,12})"),
        b23: rx(r"https?://b23\.tv/[A-Za-z0-9]+"),
    })
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// 补充裸域名的 scheme；复刻旧脚本 `(?<![/\w.])` 的否定后顾语义。
fn add_scheme(text: &str) -> String {
    let p = patterns();
    let mut out = String::with_capacity(text.len() + 16);
    let mut last = 0;
    for caps in p.bare_host.captures_iter(text) {
        let Some(m) = caps.get(0) else {
            continue;
        };
        let start = m.start();
        out.push_str(&text[last..start]);
        let prev = text[..start].chars().next_back();
        let blocked = matches!(prev, Some('/' | '.' | '@' | '-' | '=' | '?' | '&' | '%'))
            || prev.map(is_word_char).unwrap_or(false);
        if blocked {
            out.push_str(m.as_str());
        } else {
            out.push_str("https://");
            if let Some(host) = caps.get(1) {
                out.push_str(host.as_str());
            }
        }
        last = m.end();
    }
    out.push_str(&text[last..]);
    out
}

/// 只把 scheme + host 小写化，并抹掉与 scheme 对应的默认端口。
fn lower_origin(text: &str) -> String {
    let p = patterns();
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for caps in p.origin.captures_iter(text) {
        let Some(m) = caps.get(0) else {
            continue;
        };
        out.push_str(&text[last..m.start()]);
        let scheme = caps
            .get(1)
            .map(|x| x.as_str().to_ascii_lowercase())
            .unwrap_or_default();
        let host = caps
            .get(2)
            .map(|x| x.as_str().to_ascii_lowercase())
            .unwrap_or_default();
        let mut port = caps.get(3).map(|x| x.as_str()).unwrap_or("");
        if (scheme == "https" && port == ":443") || (scheme == "http" && port == ":80") {
            port = "";
        }
        out.push_str(&scheme);
        out.push_str("://");
        out.push_str(&host);
        out.push_str(port);
        last = m.end();
    }
    out.push_str(&text[last..]);
    out
}

fn normalize(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let p = patterns();
    let cleaned = p.zwsp.replace_all(text, "");
    let trimmed = p.wsp.replace_all(&cleaned, " ").trim().to_string();
    let with_scheme = add_scheme(&trimmed);
    lower_origin(&with_scheme)
}

/// 复刻 Python `urllib.parse.unquote` 的 UTF-8 替换解码（不把 `+` 当空格）。
fn percent_decode(s: &str) -> String {
    fn hex(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut buf = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                buf.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        if !buf.is_empty() {
            out.push_str(&String::from_utf8_lossy(&buf));
            buf.clear();
        }
        let ch = s[i..].chars().next().expect("百分号解码落在字符边界");
        out.push(ch);
        i += ch.len_utf8();
    }
    if !buf.is_empty() {
        out.push_str(&String::from_utf8_lossy(&buf));
    }
    out
}

fn query_of(url: &str) -> Option<&str> {
    let before_fragment = url.split_once('#').map(|(a, _)| a).unwrap_or(url);
    before_fragment.split_once('?').map(|(_, q)| q)
}

/// 拆出 `kingbox://share?text=<urlencoded>` 里的分享文本。
fn unwrap_kingbox(text: &str) -> String {
    if text.is_empty() {
        return text.to_string();
    }
    let stripped = text.trim();
    if !patterns().kingbox.is_match(stripped) {
        return text.to_string();
    }
    if let Some(query) = query_of(stripped) {
        let pairs: Vec<(String, String)> = form_urlencoded::parse(query.as_bytes())
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        for key in ["text", "url", "u"] {
            if let Some((_, value)) = pairs
                .iter()
                .find(|(k, v)| k.as_str() == key && !v.is_empty())
            {
                // 旧脚本先经 parse_qs 解码一次，又调用 unquote 再解码一次。
                return percent_decode(value);
            }
        }
    }
    text.to_string()
}

fn unknown(text: &str, message: &str) -> Value {
    json!({
        "matched": false,
        "kind": "unknown",
        "name": "",
        "url": "",
        "aweme_id": "",
        "bvid": "",
        "aid": "",
        "page": 0,
        "page_hint": "",
        "input_hint": "",
        "run_hint": "",
        "run_args": {},
        "auto": false,
        "need_expand": false,
        "message": message,
        "text": truncate_chars(text, TEXT_KEEP),
    })
}

struct Candidate {
    pos: usize,
    kind: &'static str,
    fields: Map<String, Value>,
}

fn insert_str(map: &mut Map<String, Value>, key: &str, value: &str) {
    map.insert(key.to_string(), Value::String(value.to_string()));
}

fn is_link(s: &str, domains: &[&str]) -> bool {
    url::Url::parse(s).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https")
            && u.username().is_empty()
            && u.password().is_none()
            && u.port().is_none()
            && u.host_str().is_some_and(|h| {
                domains.iter().any(|d| {
                    h == *d
                        || h.strip_suffix(d)
                            .is_some_and(|prefix| prefix.ends_with('.'))
                })
            })
    })
}
fn rstrip_url_punct(s: &str) -> String {
    s.trim_end_matches(['，', '。', '、', ',', '.', ';', '；', '!', '！'])
        .to_string()
}

fn push_unique(found: &mut Vec<String>, seen: &mut HashSet<String>, value: String) {
    if seen.insert(value.clone()) {
        found.push(value);
    }
}

fn dy_extract_links(text: &str) -> Vec<String> {
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    let p = patterns();
    let mut found = Vec::new();
    let mut seen = HashSet::new();

    for pat in &p.dy_short {
        for m in pat.find_iter(text) {
            let u = rstrip_url_punct(m.as_str());
            push_unique(&mut found, &mut seen, u);
        }
    }
    for m in p.link.find_iter(text) {
        let u = rstrip_url_punct(m.as_str());
        if is_link(&u, &["douyin.com", "iesdouyin.com"]) {
            push_unique(&mut found, &mut seen, u);
        }
    }
    for line in py_splitlines(text) {
        let s = line.trim();
        if !s.is_empty() && p.dy_line_id.is_match(s) {
            push_unique(&mut found, &mut seen, s.to_string());
        }
    }
    found
}

fn parse_aweme_id(text: &str) -> String {
    let s = text.trim();
    for pat in &patterns().dy_id {
        if let Some(caps) = pat.captures(s) {
            if let Some(m) = caps.get(1) {
                return m.as_str().to_string();
            }
        }
    }
    String::new()
}

fn douyin_cand(raw: &str) -> Option<Candidate> {
    let links = dy_extract_links(raw);
    let (pos, url) = links
        .into_iter()
        .filter_map(|url| raw.find(&url).map(|pos| (pos, url)))
        .min_by_key(|(pos, _)| *pos)?;
    let aweme_id = parse_aweme_id(&url);
    let mut fields = Map::new();
    insert_str(&mut fields, "kind", "douyin");
    insert_str(&mut fields, "name", "抖音");
    insert_str(&mut fields, "url", &url);
    insert_str(&mut fields, "aweme_id", &aweme_id);
    insert_str(&mut fields, "page_hint", "download");
    insert_str(&mut fields, "input_hint", "dyLink");
    insert_str(&mut fields, "run_hint", "douyinDetail");
    fields.insert("auto".to_string(), Value::Bool(true));
    insert_str(&mut fields, "message", "已识别到抖音链接");
    Some(Candidate {
        pos,
        kind: "douyin",
        fields,
    })
}

fn parse_video_id(text: &str) -> (String, String) {
    let s = text.trim();
    let p = patterns();
    if let Some(caps) = p.bv.captures(s) {
        if let Some(m) = caps.get(1) {
            return ("bv".to_string(), m.as_str().to_string());
        }
    }
    if let Some(caps) = p.av.captures(s) {
        if let Some(m) = caps.get(1) {
            return ("av".to_string(), m.as_str().to_string());
        }
    }
    (String::new(), String::new())
}

fn bili_extract_links(text: &str) -> Vec<String> {
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    let p = patterns();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |value: &str| {
        let (kind, val) = parse_video_id(value);
        if !kind.is_empty() {
            let key = format!("{kind}:{}", val.to_lowercase());
            if seen.insert(key) {
                out.push(value.to_string());
            }
        } else if seen.insert(value.to_string()) {
            out.push(value.to_string());
        }
    };

    for m in p.b23.find_iter(text) {
        let u = rstrip_url_punct(m.as_str());
        add(&u);
    }
    for m in p.link.find_iter(text) {
        let u = rstrip_url_punct(m.as_str());
        if is_link(&u, &["bilibili.com", "b23.tv"]) {
            add(&u);
        }
    }
    for caps in p.bv.captures_iter(text) {
        if let Some(m) = caps.get(1) {
            add(m.as_str());
        }
    }
    for m in p.av.find_iter(text) {
        let prev = text[..m.start()].chars().next_back();
        let next = text[m.end()..].chars().next();
        // 复刻旧正则 `(?<![A-Za-z0-9])av(\d{1,12})(?![0-9])` 的 ASCII 边界。
        if prev.map(|c| c.is_ascii_alphanumeric()).unwrap_or(false) {
            continue;
        }
        if next.map(|c| c.is_ascii_digit()).unwrap_or(false) {
            continue;
        }
        add(m.as_str());
    }
    out
}

fn parse_python_int(s: &str) -> Option<i64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let (neg, body) = if let Some(rest) = t.strip_prefix('+') {
        (false, rest)
    } else if let Some(rest) = t.strip_prefix('-') {
        (true, rest)
    } else {
        (false, t)
    };
    if body.is_empty() {
        return None;
    }
    let chars: Vec<char> = body.chars().collect();
    let mut value: i64 = 0;
    for (i, ch) in chars.iter().enumerate() {
        if *ch == '_' {
            if i == 0 || i + 1 == chars.len() {
                return None;
            }
            if !chars[i - 1].is_ascii_digit() || !chars[i + 1].is_ascii_digit() {
                return None;
            }
            continue;
        }
        if !ch.is_ascii_digit() {
            return None;
        }
        let digit = ch.to_digit(10)? as i64;
        value = value.checked_mul(10)?.checked_add(digit)?;
    }
    if neg {
        value.checked_neg()
    } else {
        Some(value)
    }
}

fn extract_pnum(url: &str) -> i64 {
    let Some(query) = query_of(url) else {
        return 1;
    };
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        if key.as_ref() == "p" && !value.is_empty() {
            return match parse_python_int(&value) {
                Some(n) if n >= 1 => n,
                _ => 1,
            };
        }
    }
    1
}

fn bili_cand(raw: &str) -> Option<Candidate> {
    let links = bili_extract_links(raw);
    let (pos, url) = links
        .into_iter()
        .filter_map(|url| raw.find(&url).map(|pos| (pos, url)))
        .min_by_key(|(pos, _)| *pos)?;
    let (kind, value) = parse_video_id(&url);
    let page = extract_pnum(&url);
    let bvid = if kind == "bv" {
        value.clone()
    } else {
        String::new()
    };
    let aid = if kind == "av" {
        value.clone()
    } else {
        String::new()
    };
    let need_expand = bvid.is_empty() && aid.is_empty();
    let run_args = if !bvid.is_empty() || !aid.is_empty() {
        let chosen = if !bvid.is_empty() { &bvid } else { &aid };
        json!({ "bvid": chosen.as_str() })
    } else if !url.is_empty() {
        json!({ "url": url.as_str() })
    } else {
        json!({})
    };
    let message = if need_expand {
        "已识别到 B 站短链，需要联网展开"
    } else {
        "已识别到 B 站视频"
    };
    let mut fields = Map::new();
    insert_str(&mut fields, "kind", "bili");
    insert_str(&mut fields, "name", "B站");
    insert_str(&mut fields, "url", &url);
    insert_str(&mut fields, "bvid", &bvid);
    insert_str(&mut fields, "aid", &aid);
    fields.insert("page".to_string(), json!(page));
    insert_str(&mut fields, "page_hint", "download");
    insert_str(&mut fields, "input_hint", "");
    insert_str(&mut fields, "run_hint", "biliPick");
    fields.insert("run_args".to_string(), run_args);
    fields.insert("auto".to_string(), Value::Bool(!need_expand));
    fields.insert("need_expand".to_string(), Value::Bool(need_expand));
    insert_str(&mut fields, "message", message);
    Some(Candidate {
        pos,
        kind: "bili",
        fields,
    })
}

fn kind_order(kind: &str) -> u8 {
    match kind {
        "douyin" => 1,
        "bili" => 2,
        _ => 9,
    }
}

fn py_splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        let is_break = matches!(
            ch,
            '\n' | '\r'
                | '\u{000b}'
                | '\u{000c}'
                | '\u{001c}'
                | '\u{001d}'
                | '\u{001e}'
                | '\u{0085}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if is_break {
            lines.push(&text[start..idx]);
            let mut next_start = idx + ch.len_utf8();
            if ch == '\r' {
                if let Some(&(_, '\n')) = chars.peek() {
                    chars.next();
                    next_start += 1;
                }
            }
            start = next_start;
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// 识别分享文本 / 深链，返回前端 `__onShareIntent` 需要的 JSON 对象。
///
/// Choose the first supported video link in the shared text.
pub fn classify(text: &str) -> Value {
    let raw = normalize(text);
    let raw = normalize(&unwrap_kingbox(&raw));
    if raw.is_empty() {
        return unknown("", "分享内容为空");
    }

    let mut cands = Vec::new();
    if let Some(c) = douyin_cand(&raw) {
        cands.push(c);
    }
    if let Some(c) = bili_cand(&raw) {
        cands.push(c);
    }

    if cands.is_empty() {
        return unknown(&raw, "未识别到抖音或 B 站视频链接");
    }

    cands.sort_by_key(|c| (c.pos, kind_order(c.kind)));
    let best = cands.remove(0);
    let message = best
        .fields
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut out = unknown(&raw, &message);
    if let Some(obj) = out.as_object_mut() {
        for (k, v) in best.fields {
            obj.insert(k, v);
        }
        obj.insert("matched".to_string(), Value::Bool(true));
        obj.insert(
            "text".to_string(),
            Value::String(truncate_chars(&raw, TEXT_KEEP)),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::classify;
    use serde_json::Value;

    fn cls(text: &str) -> Value {
        classify(text)
    }

    fn str_field<'a>(v: &'a Value, key: &str) -> &'a str {
        v.get(key)
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("字段 {key} 缺失或不是字符串"))
    }

    #[test]
    fn platform_matrix_matches_old_selftest() {
        let cases = [
            (
                "复制打开抖音 https://v.douyin.com/iRNBho6u/ fBv:/",
                "douyin",
                "",
                "dyLink",
            ),
            (
                "https://www.douyin.com/video/7300000000000000000",
                "douyin",
                "",
                "dyLink",
            ),
            (
                "https://www.douyin.com/note/7300000000000000001",
                "douyin",
                "",
                "dyLink",
            ),
            ("【标题】好视频 https://b23.tv/AbCd123", "bili", "", ""),
            (
                "https://www.bilibili.com/video/BV1xx411c7mD?p=3",
                "bili",
                "",
                "",
            ),
            ("https://m.bilibili.com/video/BV1xx411c7mD", "bili", "", ""),
        ];
        for (text, kind, _, hint) in cases {
            let r = cls(text);
            assert_eq!(r["matched"].as_bool(), Some(true), "未识别: {text}");
            assert_eq!(str_field(&r, "kind"), kind, "kind 偏离: {text}");
            assert_eq!(str_field(&r, "input_hint"), hint, "input_hint 偏离: {text}");
        }
    }

    #[test]
    fn retired_sites_are_not_classified_or_forwarded() {
        for raw in [
            "https://pan.quark.cn/s/abc123?pwd=xyz9",
            "https://drive.uc.cn/s/abc123",
            "https://pan.baidu.com/s/1AbCdEfGhIjK",
            "https://www.alipan.com/s/xYz123",
            "https://aliyundrive.com/s/xYz123",
            "https://pan.xunlei.com/s/abc123",
            "kingbox://share?text=https%3A%2F%2Fpan.quark.cn%2Fs%2Fabc",
        ] {
            let v = cls(raw);
            assert_eq!(v["matched"], false, "{raw}");
            assert_eq!(v["url"], "");
            assert!(v.get("password").is_none());
            assert!(v.get("share_id").is_none());
        }
    }

    #[test]
    fn normalization_matches_old_behavior() {
        for raw in [
            "https://b23.\u{200b}tv/A\u{200b}bc123",
            "链接\u{00a0}https://b23.tv/Abc123\u{3000}测试",
            "b23.tv/Abc123",
            "HTTPS://B23.TV/Abc123",
            "https://b23.tv:443/Abc123",
        ] {
            let r = cls(raw);
            assert_eq!(r["matched"], true, "{raw}");
            assert_eq!(r["url"], "https://b23.tv/Abc123");
        }
        assert_ne!(
            cls("https://b23.tv/AbC123")["url"],
            cls("https://b23.tv/abc123")["url"]
        );
        assert_eq!(cls("http://b23.tv:80/abc")["url"], "http://b23.tv/abc");
        assert_eq!(cls("https://b23.tv:8443/abc")["matched"], false);
    }

    #[test]
    fn edges_unknown_and_text_limit() {
        for t in ["今晚吃什么", "", "   ", "提取码：ab12"] {
            let r = cls(t);
            assert_eq!(r["matched"].as_bool(), Some(false), "不应误判: {t:?}");
            assert_eq!(str_field(&r, "kind"), "unknown");
        }

        for text in [
            "看这个：https://b23.tv/abc123。",
            "（https://b23.tv/abc123）",
        ] {
            let r = cls(text);
            assert_eq!(r["matched"], true, "{text}");
            assert_eq!(r["url"], "https://b23.tv/abc123");
        }
        let long = cls(&(format!("{}{}", "废话".repeat(2500), " https://b23.tv/abc123")));
        assert_eq!(long["matched"].as_bool(), Some(true));
        assert!(str_field(&long, "text").chars().count() <= 400);

        let unicode_long = cls(&"汉".repeat(1000));
        assert_eq!(unicode_long["matched"].as_bool(), Some(false));
        assert_eq!(str_field(&unicode_long, "text").chars().count(), 400);

        assert_eq!(
            cls("🎉【重要】https://b23.tv/abc123 此处是补充文字")["matched"],
            true
        );
    }

    #[test]
    fn kingbox_entry_and_parameters() {
        let r = cls("kingbox://share?text=https%3A%2F%2Fv.douyin.com%2FiRNBho6u%2F");
        assert_eq!(r["matched"].as_bool(), Some(true));
        assert_eq!(str_field(&r, "kind"), "douyin");

        assert_eq!(
            cls("kingbox://share?url=https%3A%2F%2Fb23.tv%2Fabc123")["kind"],
            "bili"
        );
        assert_eq!(
            cls("KINGBOX://share?u=https%3A%2F%2Fv.douyin.com%2F1AbC")["kind"],
            "douyin"
        );
        // 旧脚本 parse_qs 后再 unquote，等价于双重解码。
        let double = cls("kingbox://share?text=https%253A%252F%252Fv.douyin.com%252FiRNBho6u%252F");
        assert_eq!(double["matched"].as_bool(), Some(true));
        assert_eq!(str_field(&double, "kind"), "douyin");

        let empty = cls("kingbox://share?x=1");
        assert_eq!(empty["matched"].as_bool(), Some(false));
    }

    #[test]
    fn bili_short_link_and_page_contract() {
        let short = cls("【标题】好视频 https://b23.tv/AbCd123");
        assert_eq!(short["matched"].as_bool(), Some(true));
        assert_eq!(str_field(&short, "kind"), "bili");
        assert_eq!(str_field(&short, "bvid"), "");
        assert_eq!(str_field(&short, "aid"), "");
        assert_eq!(short["need_expand"].as_bool(), Some(true));
        assert_eq!(short["auto"].as_bool(), Some(false));
        assert_eq!(short["page"].as_i64(), Some(1));
        assert_eq!(
            str_field(&short, "message"),
            "已识别到 B 站短链，需要联网展开"
        );
        assert_eq!(
            short["run_args"]["url"].as_str(),
            Some("https://b23.tv/AbCd123")
        );

        let full = cls("https://www.bilibili.com/video/BV1xx411c7mD?p=3");
        assert_eq!(full["need_expand"].as_bool(), Some(false));
        assert_eq!(full["auto"].as_bool(), Some(true));
        assert_eq!(str_field(&full, "bvid"), "BV1xx411c7mD");
        assert_eq!(str_field(&full, "aid"), "");
        assert_eq!(full["page"].as_i64(), Some(3));
        assert_eq!(full["run_args"]["bvid"].as_str(), Some("BV1xx411c7mD"));

        let av = cls("看这个 av12345 不错");
        assert_eq!(av["matched"].as_bool(), Some(true));
        assert_eq!(str_field(&av, "aid"), "12345");
        assert_eq!(str_field(&av, "bvid"), "");
        assert_eq!(full["page_hint"].as_str(), Some("download"));
        assert_eq!(str_field(&full, "run_hint"), "biliPick");
        assert_eq!(str_field(&full, "input_hint"), "");

        let invalid_page = cls("https://www.bilibili.com/video/BV1xx411c7mD?p=0");
        assert_eq!(invalid_page["page"].as_i64(), Some(1));
    }

    #[test]
    fn short_douyin_and_pure_ids() {
        let short = cls("复制打开抖音 https://v.douyin.com/iRNBho6u/ fBv:/");
        assert_eq!(short["matched"].as_bool(), Some(true));
        assert_eq!(str_field(&short, "aweme_id"), "");
        assert_eq!(str_field(&short, "page_hint"), "download");
        assert_eq!(str_field(&short, "input_hint"), "dyLink");
        assert_eq!(str_field(&short, "run_hint"), "douyinDetail");

        let video = cls("https://www.douyin.com/video/7300000000000000000");
        assert_eq!(str_field(&video, "aweme_id"), "7300000000000000000");

        let query = cls("https://www.douyin.com/note/x?modal_id=7300000000000000001");
        assert_eq!(str_field(&query, "aweme_id"), "7300000000000000001");

        let pure_dy = cls("123456789012345");
        assert_eq!(pure_dy["matched"].as_bool(), Some(true));
        assert_eq!(str_field(&pure_dy, "kind"), "douyin");
        assert_eq!(str_field(&pure_dy, "aweme_id"), "123456789012345");

        let unrelated = cls("abc123");
        assert_eq!(unrelated["matched"], false);
        assert!(str_field(&unrelated, "message").contains("视频链接"));
    }

    #[test]
    fn multiple_links_choose_earliest_and_tie_priority() {
        let first = cls("https://b23.tv/AbCd123 还有 https://v.douyin.com/AbC123/");
        assert_eq!(first["kind"], "bili");
        let second = cls("https://v.douyin.com/AbC123/ 还有 https://b23.tv/AbCd123");
        assert_eq!(second["kind"], "douyin");
        let mixed = cls("https://pan.quark.cn/s/abc123\n123456789012345");
        assert_eq!(mixed["kind"], "douyin");
    }

    #[test]
    fn malicious_or_confusing_domains_are_rejected() {
        for text in [
            "https://pan.quark.cn.evil.com/s/abc123",
            "https://pan.quark.cn@evil.com/s/abc123",
            "https://pan.quark.cn:443@evil.com/s/abc123",
            "https://pan.quark.cn%2eevil.com/s/abc123",
            "https://evil.com/s/abc123",
            "https://evilpan.quark.cn/s/abc123",
            "https://example.com/pan.quark.cn/s/abc123",
            "https://evil.douyin.com.example.net/video/123456789012345",
            "https://bilibili.com.example.net/nothing",
            "https://pan.baidu.com.evil.com/s/1AbC",
            "https://drive.uc.cn.evil.com/s/abc123",
        ] {
            let r = cls(text);
            assert_eq!(
                r["matched"].as_bool(),
                Some(false),
                "混淆域不应命中: {text}"
            );
            assert_eq!(str_field(&r, "kind"), "unknown");
        }
    }

    #[test]
    fn output_has_all_contract_keys() {
        let keys = [
            "matched",
            "kind",
            "name",
            "url",
            "aweme_id",
            "bvid",
            "aid",
            "page",
            "page_hint",
            "input_hint",
            "run_hint",
            "run_args",
            "auto",
            "need_expand",
            "message",
            "text",
        ];
        for text in [
            "https://pan.quark.cn/s/abc123",
            "https://v.douyin.com/abc/",
            "https://b23.tv/AbCd123",
            "没认出",
        ] {
            let r = cls(text);
            let obj = r.as_object().expect("必须返回 JSON 对象");
            assert_eq!(obj.len(), keys.len(), "字段数偏离: {text}");
            for key in keys {
                assert!(obj.contains_key(key), "缺少字段 {key}: {text}");
            }
        }
    }

    #[test]
    fn unsupported_or_limited_old_cases() {
        // 非白名单平台不做猜测。
        let other = cls("https://www.123pan.com/s/abc123");
        assert_eq!(other["matched"].as_bool(), Some(false));

        // 旧脚本只认普通视频号，番剧/合集没有 BV/av 时会落到短链待展开分支。
        let bangumi = cls("https://www.bilibili.com/bangumi/play/ep123456");
        assert_eq!(bangumi["matched"].as_bool(), Some(true));
        assert_eq!(str_field(&bangumi, "kind"), "bili");
        assert_eq!(str_field(&bangumi, "bvid"), "");
        assert_eq!(bangumi["need_expand"].as_bool(), Some(true));

        // 旧脚本注释明确：B 站页没有链接输入框。
        let bili = cls("https://www.bilibili.com/video/BV1xx411c7mD");
        assert_eq!(str_field(&bili, "input_hint"), "");
    }
}
