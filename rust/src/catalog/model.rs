//! 音乐目录模块的统一数据模型与本地列表整理逻辑。
//!
//! 这里只做元数据相关的纯本地计算：字段格式化、封面拼装、时长换算、
//! 列表筛选/排序以及进程内的试听结论缓存（本模块不发起探测请求）。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::{json, Map, Value};

pub(crate) const PLATFORM_KEYS: [&str; 4] = ["netease", "kugou", "kuwo", "qq"];

/// 元数据列表里低于这个秒数的曲目视为片段。
pub(crate) const TRIAL_MIN_SEC: f64 = 60.0;

const TRIAL_TRUE_TTL: f64 = 30.0 * 60.0;
const TRIAL_TTL: f64 = 600.0;
const CACHE_MAX: usize = 1024;

pub(crate) fn platform_name(key: &str) -> String {
    match key {
        "netease" => "网易云".to_string(),
        "kugou" => "酷狗".to_string(),
        "kuwo" => "酷我".to_string(),
        "qq" => "QQ音乐".to_string(),
        other => other.to_string(),
    }
}

pub(crate) fn can_download(key: &str) -> bool {
    matches!(key, "netease" | "kugou" | "kuwo" | "qq")
}

pub(crate) fn platform_summary() -> Vec<Value> {
    PLATFORM_KEYS
        .iter()
        .map(|key| {
            json!({
                "key": key,
                "name": platform_name(key),
                "can_download": can_download(key),
            })
        })
        .collect()
}

/// Python 真值语义（JSON 侧空数组/空对象/0/空串都算假）。
pub(crate) fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i != 0
            } else if let Some(u) = n.as_u64() {
                u != 0
            } else {
                n.as_f64().map(|f| f != 0.0).unwrap_or(false)
            }
        }
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

pub(crate) fn first_truthy<'a>(a: Option<&'a Value>, b: Option<&'a Value>) -> Option<&'a Value> {
    if is_truthy(a) {
        a
    } else if is_truthy(b) {
        b
    } else {
        None
    }
}

/// 近似 Python `str(value or "")` 的字符串化，用于各类平台 ID。
pub(crate) fn py_str(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

/// 近似 Python `str(value)`（保留 None 的字面展示，用于错误信息）。
pub(crate) fn py_repr(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

/// 近似 Python `str(value or "")` 取 ID（0、空串都归为空）。
pub(crate) fn id_string(value: Option<&Value>) -> String {
    if !is_truthy(value) {
        String::new()
    } else {
        py_str(value)
    }
}

pub(crate) fn int_value(value: Option<&Value>) -> i64 {
    if !is_truthy(value) {
        return 0;
    }
    match value {
        Some(Value::Bool(true)) => 1,
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i
            } else if let Some(u) = n.as_u64() {
                u as i64
            } else {
                n.as_f64().unwrap_or(0.0).trunc() as i64
            }
        }
        Some(Value::String(s)) => {
            let t = s.trim();
            if let Ok(i) = t.parse::<i64>() {
                i
            } else {
                t.parse::<f64>().map(|f| f.trunc() as i64).unwrap_or(0)
            }
        }
        _ => 0,
    }
}

/// 把秒/毫秒混合字段统一成毫秒：小于 10000 视为秒。
pub(crate) fn to_ms(value: Option<&Value>) -> i64 {
    let n = match value {
        None | Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::Number(num)) => num.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    };
    if !n.is_finite() {
        return 0;
    }
    if n < 10_000.0 {
        (n * 1000.0) as i64
    } else {
        n as i64
    }
}

pub(crate) fn take_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

#[derive(Debug, Clone)]
pub(crate) struct Track {
    pub platform: String,
    pub track_id: String,
    pub name: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration_ms: i64,
    pub cover_url: String,
    pub trial: bool,
    pub extra: Value,
}

impl Track {
    pub(crate) fn new(platform: &str) -> Self {
        Self {
            platform: platform.to_string(),
            track_id: String::new(),
            name: String::new(),
            artists: Vec::new(),
            album: String::new(),
            duration_ms: 0,
            cover_url: String::new(),
            trial: false,
            extra: Value::Object(Map::new()),
        }
    }

    pub(crate) fn platform_name(&self) -> String {
        platform_name(&self.platform)
    }

    pub(crate) fn artist_text(&self) -> String {
        if self.artists.is_empty() {
            "未知歌手".to_string()
        } else {
            self.artists.join(" / ")
        }
    }

    pub(crate) fn duration_text(&self) -> String {
        track_duration_text(self.duration_ms)
    }

    pub(crate) fn can_download(&self) -> bool {
        can_download(&self.platform)
    }

    pub(crate) fn status_text(&self) -> String {
        if self.can_download() {
            "可下载".to_string()
        } else {
            format!("仅{}", self.platform_name())
        }
    }

    #[allow(dead_code)]
    pub(crate) fn display(&self) -> String {
        let mut bits = vec![self.name.clone(), format!("— {}", self.artist_text())];
        if !self.album.is_empty() {
            bits.push(format!("《{}》", self.album));
        }
        bits.join(" ")
    }

    /// 搜索结果行（bridge `_act_search_music` 的字段形状）。
    pub(crate) fn search_row(&self) -> Value {
        json!({
            "platform": self.platform,
            "platform_name": self.platform_name(),
            "id": self.track_id,
            "name": self.name,
            "artist": self.artist_text(),
            "album": self.album,
            "duration": self.duration_text(),
            "duration_ms": self.duration_ms,
            "cover": self.cover_url,
            "can_download": self.can_download(),
            "extra": self.extra,
            "trial": self.trial,
        })
    }
}

/// 网易云歌单/详情路径使用的旧模型。
#[derive(Debug, Clone, Default)]
pub(crate) struct Song {
    pub song_id: String,
    pub name: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration_ms: i64,
    pub cover_url: String,
    pub trial: bool,
    pub fee: i64,
    pub album_id: String,
    pub platform: String,
}

impl Song {
    pub(crate) fn new() -> Self {
        Self {
            platform: "netease".to_string(),
            ..Self::default()
        }
    }

    pub(crate) fn platform_name(&self) -> String {
        platform_name(if self.platform.is_empty() {
            "netease"
        } else {
            &self.platform
        })
    }

    pub(crate) fn artist_text(&self) -> String {
        if self.artists.is_empty() {
            "未知歌手".to_string()
        } else {
            self.artists.join(" / ")
        }
    }

    pub(crate) fn duration_text(&self) -> String {
        song_duration_text(self.duration_ms)
    }

    pub(crate) fn vip_text(&self) -> String {
        if self.fee == 1 || self.fee == 4 {
            "VIP".to_string()
        } else {
            String::new()
        }
    }
}

pub(crate) fn track_duration_text(duration_ms: i64) -> String {
    if duration_ms <= 0 {
        return String::new();
    }
    let s = duration_ms / 1000;
    let mut m = s / 60;
    let sec = s % 60;
    if m >= 60 {
        let h = m / 60;
        m %= 60;
        format!("{}:{:02}:{:02}", h, m, sec)
    } else {
        format!("{}:{:02}", m, sec)
    }
}

pub(crate) fn song_duration_text(duration_ms: i64) -> String {
    if duration_ms <= 0 {
        return String::new();
    }
    let s = duration_ms / 1000;
    let m = s / 60;
    let sec = s % 60;
    format!("{}:{:02}", m, sec)
}

pub(crate) fn extract_artists(value: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let name = obj.get("name");
        if !is_truthy(name) {
            continue;
        }
        let text = py_str(name).trim().to_string();
        if !text.is_empty() {
            out.push(text);
        }
    }
    out
}

pub(crate) fn netease_cover(album: Option<&Value>) -> String {
    let Some(obj) = album.and_then(|a| a.as_object()) else {
        return String::new();
    };
    let raw = py_str(obj.get("picUrl")).trim().to_string();
    if !raw.is_empty() {
        if let Some(rest) = raw.strip_prefix("http://") {
            return format!("https://{}", rest);
        }
        return raw;
    }
    let ps = py_str(obj.get("pic_str")).trim().to_string();
    if !ps.is_empty() {
        return format!("https://p1.music.126.net/{0}/{0}.jpg", ps);
    }
    String::new()
}

/// 网易云歌单/详情路径封面：只认 picUrl 原值。
pub(crate) fn netease_song_cover(album: Option<&Value>) -> String {
    let Some(obj) = album.and_then(|a| a.as_object()) else {
        return String::new();
    };
    py_str(obj.get("picUrl"))
}

pub(crate) fn kugou_cover(album_id: Option<&Value>) -> String {
    let aid = py_str(album_id).trim().to_string();
    if aid.is_empty() || aid == "0" {
        return String::new();
    }
    format!("https://imge.kugou.com/stdmusic/480/{}.jpg", aid)
}

pub(crate) fn kugou_track_cover(obj: &Map<String, Value>) -> String {
    let tp = obj.get("trans_param").and_then(|v| v.as_object());
    for candidate in [
        tp.and_then(|t| t.get("union_cover")),
        obj.get("album_img"),
        obj.get("sizable_cover"),
        obj.get("img"),
    ] {
        let mut raw = py_str(candidate).trim().to_string();
        if raw.is_empty() {
            continue;
        }
        if raw.contains("{size}") {
            raw = raw.replace("{size}", "480");
        }
        if raw.starts_with("//") {
            raw.insert_str(0, "https:");
        } else if let Some(rest) = raw.strip_prefix("http://") {
            raw = format!("https://{rest}");
        }
        if raw.starts_with("https://") {
            return raw;
        }
    }
    kugou_cover(obj.get("album_id"))
}

pub(crate) fn kuwo_cover(short: Option<&Value>) -> String {
    let raw = py_str(short).trim().to_string();
    let s = raw.trim_start_matches('/');
    if s.is_empty() {
        return String::new();
    }
    format!("https://img1.kuwo.cn/star/albumcover/{}", s)
}

pub(crate) fn qq_cover(album: Option<&Value>) -> String {
    let Some(obj) = album.and_then(|a| a.as_object()) else {
        return String::new();
    };
    let mid = py_str(obj.get("mid")).trim().to_string();
    if mid.is_empty() {
        return String::new();
    }
    format!(
        "https://y.gtimg.cn/music/photo_new/T002R300x300M000{}.jpg",
        mid
    )
}

// ----------------------------------------------------------------------
// 试听结论缓存（进程内，仅本地整理列表时消费）
// ----------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct CacheEntry {
    probed: bool,
    trial: Option<bool>,
    bad_link: bool,
    real_dur: f64,
    ts: f64,
}

fn cache_map() -> &'static Mutex<HashMap<(String, String), CacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, String), CacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn cache_get(platform: &str, track_id: &str) -> Option<CacheEntry> {
    let guard = cache_map().lock().unwrap_or_else(|p| p.into_inner());
    guard
        .get(&(platform.to_string(), track_id.to_string()))
        .cloned()
}

pub fn record_playback(
    platform: &str,
    id: &str,
    duration: f64,
    trial: Option<bool>,
    bad_link: bool,
) {
    if duration.is_finite() && duration >= 0.0 && !platform.is_empty() && !id.is_empty() {
        cache_put(
            platform,
            id,
            CacheEntry {
                probed: true,
                trial,
                real_dur: duration,
                bad_link,
                ..CacheEntry::default()
            },
        );
    }
}
fn cache_put(platform: &str, track_id: &str, entry: CacheEntry) {
    let mut guard = cache_map().lock().unwrap_or_else(|p| p.into_inner());
    let mut e = entry;
    e.ts = now_secs();
    guard.insert((platform.to_string(), track_id.to_string()), e);
    if guard.len() > CACHE_MAX {
        let mut ages: Vec<((String, String), f64)> =
            guard.iter().map(|(k, v)| (k.clone(), v.ts)).collect();
        ages.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        let drop_n = guard.len() - CACHE_MAX;
        for (k, _) in ages.into_iter().take(drop_n) {
            guard.remove(&k);
        }
    }
}

#[cfg(test)]
fn cache_clear() {
    if let Ok(mut guard) = cache_map().lock() {
        guard.clear();
    }
}

fn cache_fresh(c: &CacheEntry) -> bool {
    let age = if c.ts > 0.0 { now_secs() - c.ts } else { 1.0e9 };
    if c.trial == Some(true) {
        return age < TRIAL_TRUE_TTL;
    }
    if c.probed {
        return age < TRIAL_TTL;
    }
    false
}

pub(super) fn recently_checked(platform: &str, id: &str) -> bool {
    cache_get(platform, id).as_ref().is_some_and(cache_fresh)
}

fn parse_time_text(text: &str) -> f64 {
    let t = text.trim();
    if t.is_empty() {
        return 0.0;
    }
    let mut nums = Vec::new();
    for part in t.split(':') {
        match part.parse::<i64>() {
            Ok(n) => nums.push(n),
            Err(_) => return 0.0,
        }
    }
    match nums.len() {
        2 => nums[0] as f64 * 60.0 + nums[1] as f64,
        3 => nums[0] as f64 * 3600.0 + nums[1] as f64 * 60.0 + nums[2] as f64,
        _ => 0.0,
    }
}

fn row_seconds(row: &Value, include_real: bool) -> f64 {
    let Some(obj) = row.as_object() else {
        return 0.0;
    };
    if include_real {
        if let Some(v) = obj.get("real_dur") {
            let n = match v {
                Value::Number(n) => n.as_f64().unwrap_or(0.0),
                Value::String(s) => s.trim().parse::<f64>().unwrap_or(0.0),
                _ => 0.0,
            };
            if n != 0.0 {
                return n;
            }
        }
    }
    if let Some(v) = obj.get("duration_ms") {
        let n = match v {
            Value::Number(n) => n.as_f64().unwrap_or(0.0),
            Value::String(s) => s.trim().parse::<f64>().unwrap_or(0.0),
            _ => 0.0,
        };
        if n != 0.0 {
            return n / 1000.0;
        }
    }
    let txt = match obj.get("duration") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => {
            if *b {
                "True".to_string()
            } else {
                String::new()
            }
        }
        _ => String::new(),
    };
    parse_time_text(&txt)
}

pub(super) fn name_key(text: &str) -> String {
    static BRACKET_RE: OnceLock<Regex> = OnceLock::new();
    static SPACE_RE: OnceLock<Regex> = OnceLock::new();
    let bracket_re = BRACKET_RE.get_or_init(|| {
        Regex::new(r"[\(（\[【][^\(\)（）\[\]【】]*[\)）\]】]").expect("有效的括号正则")
    });
    let space_re = SPACE_RE.get_or_init(|| Regex::new(r"\s+").expect("有效的空白正则"));
    let mut t = text.to_string();
    for _ in 0..3 {
        let next = bracket_re.replace_all(&t, "").into_owned();
        if next == t {
            break;
        }
        t = next;
    }
    space_re.replace_all(&t, "").to_lowercase()
}

/// 只判断明确的试听标记。会员、付费、不可下载不一定代表片段。
pub(crate) fn trial_flag(obj: &Map<String, Value>) -> bool {
    obj.get("freeTrialInfo").is_some_and(|v| !v.is_null())
        || [
            "isTrial",
            "is_trial",
            "trial",
            "is_free_part",
            "isPreviewOnly",
        ]
        .iter()
        .any(|key| {
            int_value(obj.get(*key)) > 0
                || obj
                    .get(*key)
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.eq_ignore_ascii_case("true"))
        })
}

fn trial_title(name: &str) -> bool {
    let name = name.trim();
    ["试听版", "试听片段", "仅供试听", "试听剪辑", "试听截取"]
        .iter()
        .any(|tag| {
            name.ends_with(tag)
                || name.contains(&format!("({tag})"))
                || name.contains(&format!("（{tag}）"))
                || name.contains(&format!("【{tag}】"))
                || name.contains(&format!("[{tag}]"))
        })
        || ["试听", "片段"].iter().any(|tag| {
            name.ends_with(&format!(" {tag}"))
                || name.ends_with(&format!("-{tag}"))
                || name.contains(&format!("({tag})"))
                || name.contains(&format!("（{tag}）"))
                || name.contains(&format!("【{tag}】"))
                || name.contains(&format!("[{tag}]"))
        })
}

/// 列表落地：合并试听缓存、剔除元数据过短/实测片段、标记字段并稳定排序。
///
/// 返回字段与旧实现一致：`items / count / hidden / hidden_short /
/// hidden_trial / hidden_items / empty_note`。
pub(crate) fn annotate_rows(rows: Vec<Value>, keyword: &str, drop_short: bool) -> Value {
    let mut items: Vec<(Value, i32, i32)> = Vec::new();
    let mut short_names: Vec<String> = Vec::new();
    let mut trial_names: Vec<String> = Vec::new();
    let total_in = rows.len();
    let kw_key = if keyword.is_empty() {
        String::new()
    } else {
        name_key(keyword)
    };

    for r in rows {
        let Some(src_obj) = r.as_object() else {
            items.push((r.clone(), 1, 1));
            continue;
        };
        let plat = py_str(src_obj.get("platform"));
        let tid = py_str(src_obj.get("id"));
        let cached = if !plat.is_empty() && !tid.is_empty() {
            cache_get(&plat, &tid).filter(cache_fresh)
        } else {
            None
        };
        let real = cached.as_ref().map(|c| c.real_dur).unwrap_or(0.0);
        let trial = if trial_flag(src_obj)
            || src_obj
                .get("extra")
                .and_then(Value::as_object)
                .is_some_and(trial_flag)
            || src_obj
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(trial_title)
        {
            Some(true)
        } else {
            cached.as_ref().and_then(|c| c.trial)
        };
        let bad_link = cached.as_ref().map(|c| c.bad_link).unwrap_or(false);

        let meta_sec = row_seconds(&r, false);

        if meta_sec > 0.0 && meta_sec < TRIAL_MIN_SEC {
            let name = py_str(src_obj.get("name"));
            short_names.push(name);
            if drop_short {
                continue;
            }
        }
        if trial == Some(true) || (real > 0.0 && real < TRIAL_MIN_SEC) {
            let name = py_str(src_obj.get("name"));
            trial_names.push(name);
            continue;
        }

        let mut item_map: Map<String, Value> = src_obj.clone();
        let rounded = if real > 0.0 {
            (real * 10.0).round() / 10.0
        } else {
            0.0
        };
        item_map.insert("real_dur".to_string(), json!(rounded));
        item_map.insert(
            "trial".to_string(),
            match trial {
                Some(v) => Value::Bool(v),
                None => Value::Null,
            },
        );
        item_map.insert("bad_link".to_string(), Value::Bool(bad_link));
        let full = trial == Some(false) && real >= TRIAL_MIN_SEC;
        item_map.insert("full".to_string(), Value::Bool(full));
        let item = Value::Object(item_map);

        let tier = if full {
            0
        } else if trial == Some(true) {
            2
        } else {
            1
        };
        let name = py_str(src_obj.get("name"));
        let same =
            if kw_key.is_empty() || name.trim().to_lowercase() == keyword.trim().to_lowercase() {
                0
            } else if name_key(&name) == kw_key {
                1
            } else {
                2
            };
        items.push((item, tier, same));
    }

    items.sort_by_key(|a| (a.1, a.2));

    let mut hidden_items: Vec<Value> = Vec::new();
    for n in short_names.iter().chain(trial_names.iter()) {
        if !n.is_empty() {
            hidden_items.push(Value::String(n.clone()));
            if hidden_items.len() >= 6 {
                break;
            }
        }
    }

    let hidden_short = if drop_short { short_names.len() } else { 0 };
    let hidden_trial = trial_names.len();
    let hidden_total = hidden_short + hidden_trial;
    let count = items.len();

    let empty_note = if count == 0 && total_in > 0 && hidden_total > 0 {
        let mut parts = Vec::new();
        if hidden_short > 0 {
            parts.push(format!("{} 条不到 1 分钟", hidden_short));
        }
        if hidden_trial > 0 {
            parts.push(format!("{} 条仅提供试听片段", hidden_trial));
        }
        format!(
            "搜到 {} 条，但都不是完整版（{}），已全部不显示。",
            total_in,
            parts.join("、")
        )
    } else {
        String::new()
    };

    let item_values: Vec<Value> = items.into_iter().map(|(v, _, _)| v).collect();
    json!({
        "items": item_values,
        "count": count,
        "hidden": hidden_total,
        "hidden_short": hidden_short,
        "hidden_trial": hidden_trial,
        "hidden_items": hidden_items,
        "empty_note": empty_note,
    })
}

/// 歌单行：网易云走 `Song` 的 VIP 文案，其余平台走 `Track` 的下载状态文案。
pub(crate) fn song_playlist_row(song: &Song) -> Value {
    let plat = if song.platform.is_empty() {
        "netease"
    } else {
        song.platform.as_str()
    };
    json!({
        "platform": plat,
        "platform_name": song.platform_name(),
        "id": song.song_id,
        "name": song.name,
        "artist": song.artist_text(),
        "album": song.album,
        "duration": song.duration_text(),
        "duration_ms": song.duration_ms,
        "cover": song.cover_url,
        "can_download": true,
        "extra": song.vip_text(),
        "trial": song.trial,
    })
}

pub(crate) fn track_playlist_row(track: &Track) -> Value {
    let plat = if track.platform.is_empty() {
        "netease"
    } else {
        track.platform.as_str()
    };
    json!({
        "platform": plat,
        "platform_name": platform_name(plat),
        "id": track.track_id,
        "name": track.name,
        "artist": track.artist_text(),
        "album": track.album,
        "duration": track.duration_text(),
        "duration_ms": track.duration_ms,
        "cover": track.cover_url,
        "can_download": true,
        "extra": track.status_text(),
        "trial": track.trial,
    })
}

/// 按 (platform, id) 去重并保持原顺序；空 ID 不参与去重。
pub(crate) fn dedup_rows(rows: Vec<Value>) -> Vec<Value> {
    let mut seen: HashMap<(String, String), ()> = HashMap::new();
    let mut out = Vec::new();
    for row in rows {
        let key = row.as_object().and_then(|obj| {
            let plat = py_str(obj.get("platform"));
            let id = py_str(obj.get("id"));
            if plat.is_empty() || id.is_empty() {
                None
            } else {
                Some((plat, id))
            }
        });
        if let Some(k) = key {
            if seen.contains_key(&k) {
                continue;
            }
            seen.insert(k, ());
        }
        out.push(row);
    }
    out
}

#[cfg(test)]
mod tests {
    static TEST_CACHE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    use super::*;

    #[test]
    fn 时间与显示字段保持旧规则() {
        let mut t = Track::new("netease");
        t.track_id = "1".into();
        t.name = "海阔天空".into();
        t.artists = vec!["Beyond".into(), "客人".into()];
        t.album = "乐与怒".into();
        t.duration_ms = 3_920_000;
        assert_eq!(t.artist_text(), "Beyond / 客人");
        assert_eq!(t.duration_text(), "1:05:20");
        assert_eq!(t.display(), "海阔天空 — Beyond / 客人 《乐与怒》");

        let mut s = Song::new();
        s.name = "晴天".into();
        s.duration_ms = 269_500;
        s.fee = 1;
        assert_eq!(s.artist_text(), "未知歌手");
        assert_eq!(s.duration_text(), "4:29");
        assert_eq!(s.vip_text(), "VIP");

        let mut long_song = Song::new();
        long_song.duration_ms = 3_900_000;
        assert_eq!(long_song.duration_text(), "65:00");
    }

    #[test]
    fn 秒与毫秒换算及封面兼容() {
        assert_eq!(to_ms(Some(&json!(269))), 269_000);
        assert_eq!(to_ms(Some(&json!(342_047))), 342_047);
        assert_eq!(to_ms(Some(&json!("180"))), 180_000);

        assert_eq!(
            netease_cover(Some(&json!({"picUrl": "http://p1.music.126.net/a.jpg"}))),
            "https://p1.music.126.net/a.jpg"
        );
        assert_eq!(
            netease_cover(Some(&json!({"pic_str": "abc"}))),
            "https://p1.music.126.net/abc/abc.jpg"
        );
        assert_eq!(
            kugou_cover(Some(&json!("123"))),
            "https://imge.kugou.com/stdmusic/480/123.jpg"
        );
        assert_eq!(kugou_cover(Some(&json!("0"))), "");
        assert_eq!(
            kuwo_cover(Some(&json!("/120/64/a.jpg"))),
            "https://img1.kuwo.cn/star/albumcover/120/64/a.jpg"
        );
        assert_eq!(
            qq_cover(Some(&json!({"mid": "M1"}))),
            "https://y.gtimg.cn/music/photo_new/T002R300x300M000M1.jpg"
        );
    }

    #[test]
    fn 列表整理剔除短曲并保持同名优先排序() {
        let _lock = TEST_CACHE.lock().unwrap();
        cache_clear();
        let rows = vec![
            json!({"platform": "netease", "id": "1", "name": "雨爱 (DJ版)", "duration_ms": 200_000}),
            json!({"platform": "netease", "id": "2", "name": "雨爱", "duration_ms": 35_000}),
            json!({"platform": "netease", "id": "3", "name": "雨爱", "duration_ms": 260_000}),
        ];
        let body = annotate_rows(rows, "雨爱", true);
        assert_eq!(body["count"], 2);
        assert_eq!(body["hidden"], 1);
        assert_eq!(body["hidden_short"], 1);
        assert_eq!(body["items"][0]["id"], "3");
        assert_eq!(body["items"][1]["id"], "1");

        // 歌单不删除短曲，只报数，且不产生虚假 hidden。
        let rows2 =
            vec![json!({"platform": "netease", "id": "2", "name": "间奏", "duration_ms": 35_000})];
        let body2 = annotate_rows(rows2, "", false);
        assert_eq!(body2["count"], 1);
        assert_eq!(body2["hidden"], 0);
        assert_eq!(body2["hidden_short"], 0);
    }

    #[test]
    fn explicit_previews_never_become_full_results() {
        let body = annotate_rows(
            vec![
                json!({"name":"歌曲（试听版）","duration_ms":223000}),
                json!({"name":"别名","trial":true,"duration_ms":222000}),
                json!({"name":"曲目","extra":{"is_free_part":"1"}}),
                json!({"name":"完整","extra":{"fee":1},"can_download":false,"duration_ms":211000}),
                json!({"name":"请试听我的心","freeTrialInfo":null,"isTrial":"false"}),
            ],
            "",
            false,
        );
        assert_eq!(body["hidden_trial"], 3);
        assert_eq!(body["items"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn 试听缓存可置顶完整版并剔除片段() {
        let _lock = TEST_CACHE.lock().unwrap();
        cache_clear();
        cache_put(
            "netease",
            "full",
            CacheEntry {
                probed: true,
                trial: Some(false),
                real_dur: 240.0,
                ..CacheEntry::default()
            },
        );
        cache_put(
            "netease",
            "clip",
            CacheEntry {
                probed: true,
                trial: Some(true),
                real_dur: 35.0,
                ..CacheEntry::default()
            },
        );
        let rows = vec![
            json!({"platform": "netease", "id": "clip", "name": "片段", "duration_ms": 240_000}),
            json!({"platform": "netease", "id": "full", "name": "完整", "duration_ms": 240_000}),
        ];
        let body = annotate_rows(rows, "", true);
        assert_eq!(body["count"], 1);
        assert_eq!(body["hidden_trial"], 1);
        assert_eq!(body["items"][0]["id"], "full");
        assert_eq!(body["items"][0]["full"], true);
        cache_clear();
    }

    #[test]
    fn 行去重保序() {
        let rows = vec![
            json!({"platform": "kugou", "id": "h1", "name": "A"}),
            json!({"platform": "kugou", "id": "h2", "name": "B"}),
            json!({"platform": "kugou", "id": "h1", "name": "A"}),
        ];
        let out = dedup_rows(rows);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1]["id"], "h2");
    }
}
