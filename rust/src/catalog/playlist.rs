//! 歌单链接识别、短链白名单展开与四平台歌单列表读取。

use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{anyhow, Result};
use regex::Regex;
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, ACCEPT_LANGUAGE, LOCATION, USER_AGENT};
use serde_json::{json, Map, Value};
use url::Url;

use super::http::{get_json, get_text, percent_encode, UA_WEB};
use super::model::{
    annotate_rows, dedup_rows, extract_artists, first_truthy, id_string, int_value, is_truthy,
    kugou_track_cover, kuwo_cover, platform_name, py_repr, py_str, song_playlist_row, take_chars,
    to_ms,
    track_playlist_row, Song, Track, PLATFORM_KEYS,
};
use super::search::parse_qq_songs;

// ----------------------------------------------------------------------
// 正则表与平台域名白名单
// ----------------------------------------------------------------------

fn playlist_res() -> &'static Vec<(&'static str, Vec<Regex>)> {
    static RES: OnceLock<Vec<(&'static str, Vec<Regex>)>> = OnceLock::new();
    RES.get_or_init(|| {
        vec![
            (
                "netease",
                vec![Regex::new(
                    r"(?i)(?:music|y\.music)\.163\.com[^\s]*?(?:[?&#](?:id|playlistId)=)(\d{5,20})",
                )
                .expect("网易云歌单正则")],
            ),
            (
                "kugou",
                vec![
                    Regex::new(r"(?i)kugou\.com/\S*?special/single/(\d{3,20})")
                        .expect("酷狗歌单正则"),
                    Regex::new(
                        r"(?i)kugou\.com/(?:share/zlist\.html|plist/list)[^\s]*?[?&/](?:listid|id)=(\d{3,20})",
                    )
                    .expect("酷狗歌单正则"),
                    Regex::new(r"(?i)kugou\.com/\S*?single/(\d{3,20})\.html")
                        .expect("酷狗歌单正则"),
                ],
            ),
            (
                "kuwo",
                vec![
                    Regex::new(
                        r"(?i)kuwo\.cn/\S*?(?:playlist_detail|playlist|h5app)[/\S]*?(?:playlist_detail/|playlist/|pid=)(\d{3,20})",
                    )
                    .expect("酷我歌单正则"),
                    Regex::new(r"(?i)kuwo\.cn/\S*?(\d{5,20})").expect("酷我歌单正则"),
                ],
            ),
            (
                "qq",
                vec![
                    Regex::new(r"(?i)y\.qq\.com/\S*?playlist/(\d{5,20})")
                        .expect("QQ歌单正则"),
                    Regex::new(
                        r"(?i)y\.qq\.com/\S*?playlist(?:\.html|/index\.html)\S*?[?&]id=(\d{5,20})",
                    )
                    .expect("QQ歌单正则"),
                    Regex::new(
                        r"(?i)y\.qq\.com/\S*?(?:taoge|diss|album|songlist)\.html\S*?[?&]id=(\d{5,20})",
                    )
                    .expect("QQ歌单正则"),
                    Regex::new(r"(?i)y\.qq\.com/\S*?[?&]id=(\d{5,20})")
                        .expect("QQ歌单正则"),
                ],
            ),
        ]
    })
}

fn short_res() -> &'static Vec<(&'static str, Regex)> {
    static RES: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    RES.get_or_init(|| {
        vec![
            (
                "netease",
                Regex::new(r"https?://163cn\.tv/[A-Za-z0-9]+").expect("网易云短链正则"),
            ),
            (
                "qq",
                Regex::new(r"https?://c\d?\.y\.qq\.com/base/fcgi-bin/u\?[^\s]+")
                    .expect("QQ短链正则"),
            ),
            (
                "kugou",
                Regex::new(r"https?://t\d?\.kugou\.com/[^\s]+").expect("酷狗短链正则"),
            ),
        ]
    })
}

fn expanded_res() -> &'static Vec<(&'static str, Regex)> {
    static RES: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    RES.get_or_init(|| {
        vec![
            (
                "qq",
                Regex::new(r"(?i)y\.qq\.com/\S*?(?:playlist|taoge)\S*?(?:/|[?&]id=)(\d{5,20})")
                    .expect("短链落地正则"),
            ),
            (
                "qq",
                Regex::new(r"(?i)y\.qq\.com/\S*?[?&]id=(\d{5,20})").expect("短链落地正则"),
            ),
            (
                "netease",
                Regex::new(r"(?i)163\.com/\S*?(?:[?&#](?:id|playlistId)=)(\d{5,20})")
                    .expect("短链落地正则"),
            ),
            (
                "kugou",
                Regex::new(r"(?i)kugou\.com/\S*?special/single/(\d{3,20})").expect("短链落地正则"),
            ),
            (
                "kugou",
                Regex::new(r"(?i)kugou\.com/\S*?[?&](?:listid|specialid)=([A-Za-z0-9_]+)")
                    .expect("短链落地正则"),
            ),
            (
                "kuwo",
                Regex::new(r"(?i)kuwo\.cn/\S*?(?:playlist_detail/|playlist/|pid=)(\d{3,20})")
                    .expect("短链落地正则"),
            ),
            (
                "kuwo",
                Regex::new(r"(?i)kuwo\.cn/\S*?(\d{5,20})").expect("短链落地正则"),
            ),
        ]
    })
}

fn kg_data_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"global\.data = (\[.+\]);").expect("酷狗歌单数据正则"))
}

fn kg_info_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"global = \{[\s\S]+?name: "(.+?)"[\s\S]+?pic: "(.+?)"[\s\S]+?\};"#)
            .expect("酷狗歌单信息正则")
    })
}

fn bare_id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:id=|/)(\d{6,20})").expect("裸 ID 正则"))
}

fn pure_id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*(\d{5,20})\s*$").expect("纯 ID 正则"))
}

fn is_landing_host(platform: &str, host: &str) -> bool {
    match platform {
        "netease" => host == "163.com" || host.ends_with(".163.com"),
        "qq" => host == "y.qq.com" || host.ends_with(".y.qq.com"),
        "kugou" => host == "kugou.com" || host.ends_with(".kugou.com"),
        "kuwo" => host == "kuwo.cn" || host.ends_with(".kuwo.cn"),
        _ => false,
    }
}

fn is_short_host(platform: &str, host: &str) -> bool {
    match platform {
        "netease" => host == "163cn.tv",
        "qq" => {
            if let Some(rest) = host.strip_suffix(".y.qq.com") {
                if let Some(mid) = rest.strip_prefix('c') {
                    return mid.is_empty()
                        || (mid.len() == 1 && mid.as_bytes()[0].is_ascii_digit());
                }
            }
            false
        }
        "kugou" => {
            if let Some(rest) = host.strip_suffix(".kugou.com") {
                if let Some(mid) = rest.strip_prefix('t') {
                    return mid.is_empty()
                        || (mid.len() == 1 && mid.as_bytes()[0].is_ascii_digit());
                }
            }
            false
        }
        _ => false,
    }
}

fn url_allowed_redirect(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return false;
    }
    let Some(host) = url.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    PLATFORM_KEYS.iter().any(|p| is_landing_host(p, &host))
        || PLATFORM_KEYS.iter().any(|p| is_short_host(p, &host))
}

fn is_allowed_short_url(platform: &str, raw: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return false;
    }
    let Some(host) = url.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    is_short_host(platform, &host)
}

fn resolve_redirect_target(current: &Url, location: &str) -> Result<Url> {
    let next = current
        .join(location.trim())
        .map_err(|e| anyhow!("短链跳转地址无效：{}", e))?;
    if !url_allowed_redirect(&next) {
        return Err(anyhow!("短链跳转目标不在白名单内：{}", next));
    }
    Ok(next)
}

fn expand_short(client: &Client, raw: &str) -> Result<String> {
    let Ok(mut current) = Url::parse(raw) else {
        return Err(anyhow!("短链地址无效"));
    };
    if !url_allowed_redirect(&current) {
        return Err(anyhow!("短链域名不在白名单内：{}", current));
    }
    let initial_is_short = current
        .host_str()
        .map(|h| {
            let host = h.to_ascii_lowercase();
            PLATFORM_KEYS.iter().any(|p| is_short_host(p, &host))
        })
        .unwrap_or(false);
    if !initial_is_short {
        return Err(anyhow!("不是受支持的分享短链：{}", current));
    }

    for _ in 0..5 {
        let resp = client
            .get(current.as_str())
            .header(USER_AGENT, UA_WEB)
            .header(ACCEPT, "*/*")
            .header(ACCEPT_LANGUAGE, "zh-CN,zh;q=0.9")
            .timeout(Duration::from_secs(15))
            .send()
            .map_err(|e| anyhow!("短链展开请求失败：{}", e))?;
        let status = resp.status();
        let final_url = resp.url().clone();
        if !url_allowed_redirect(&final_url) {
            return Err(anyhow!("短链落地地址不在白名单内：{}", final_url));
        }
        if status.is_redirection() {
            let loc = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| anyhow!("短链跳转缺少 Location"))?;
            current = resolve_redirect_target(&current, loc)?;
            continue;
        }
        if status.is_success() {
            return Ok(final_url.to_string());
        }
        return Err(anyhow!("短链展开失败：HTTP {}", status.as_u16()));
    }
    Err(anyhow!("短链跳转次数过多"))
}

fn boundary_ok(text: &str, start: usize) -> bool {
    if start == 0 {
        return true;
    }
    match text[..start].chars().next_back() {
        // 允许前面是子域名分隔点（www.kugou.com / m.kuwo.cn），但拒绝
        // `noty.qq.com` 这类把合法域名拼在其它域名末尾的情况。
        Some(c) => !(c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        None => true,
    }
}

fn host_of_snippet(snippet: &str) -> Option<String> {
    let s = if snippet.starts_with("http://") || snippet.starts_with("https://") {
        snippet.to_string()
    } else {
        format!("https://{}", snippet)
    };
    Url::parse(&s)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
}

fn find_valid_capture(text: &str, rx: &Regex, platform: &str) -> Option<String> {
    for caps in rx.captures_iter(text) {
        let Some(m) = caps.get(0) else {
            continue;
        };
        let Some(g1) = caps.get(1) else {
            continue;
        };
        if !boundary_ok(text, m.start()) {
            continue;
        }
        let Some(host) = host_of_snippet(m.as_str()) else {
            continue;
        };
        if !is_landing_host(platform, &host) {
            continue;
        }
        return Some(g1.as_str().to_string());
    }
    None
}

/// 只看链接判断平台，不发起网络请求。
pub fn detect_platform(text: &str) -> String {
    let s = text.trim();
    if s.is_empty() {
        return String::new();
    }
    for (key, rx) in short_res() {
        if let Some(m) = rx.find(s) {
            if boundary_ok(s, m.start()) && is_allowed_short_url(key, m.as_str()) {
                return (*key).to_string();
            }
        }
    }
    for (key, rxs) in playlist_res() {
        for rx in rxs {
            if find_valid_capture(s, rx, key).is_some() {
                return (*key).to_string();
            }
        }
    }
    String::new()
}

fn split_known_ref(ref_text: &str) -> (String, String) {
    if let Some((head, tail)) = ref_text.split_once(':') {
        if PLATFORM_KEYS.contains(&head) && !tail.trim().is_empty() {
            return (head.to_string(), tail.trim().to_string());
        }
    }
    (String::new(), ref_text.trim().to_string())
}

fn parse_playlist_ref_with(client: Option<&Client>, text: &str, expand: bool) -> String {
    let s = text.trim();
    if s.is_empty() {
        return String::new();
    }
    if let Some((head, tail)) = s.split_once(':') {
        if PLATFORM_KEYS.contains(&head) && !tail.trim().is_empty() {
            return format!("{}:{}", head, tail.trim());
        }
    }
    if expand {
        for (key, rx) in short_res() {
            if let Some(m) = rx.find(s) {
                if !boundary_ok(s, m.start()) || !is_allowed_short_url(key, m.as_str()) {
                    continue;
                }
                let Some(cli) = client else {
                    return String::new();
                };
                match expand_short(cli, m.as_str()) {
                    Ok(landed) => {
                        for (k2, rx2) in expanded_res() {
                            if let Some(pid) = find_valid_capture(&landed, rx2, k2) {
                                return format!("{}:{}", k2, pid);
                            }
                        }
                        return String::new();
                    }
                    Err(_) => return String::new(),
                }
            }
        }
    }
    for (key, rxs) in playlist_res() {
        for rx in rxs {
            if let Some(pid) = find_valid_capture(s, rx, key) {
                return format!("{}:{}", key, pid);
            }
        }
    }
    if let Some(caps) = bare_id_regex().captures(s) {
        if let Some(g1) = caps.get(1) {
            return format!("netease:{}", g1.as_str());
        }
    }
    if let Some(caps) = pure_id_regex().captures(s) {
        if let Some(g1) = caps.get(1) {
            return format!("netease:{}", g1.as_str());
        }
    }
    String::new()
}

// ----------------------------------------------------------------------
// 网易云歌单与歌曲详情
// ----------------------------------------------------------------------

fn obj_get<'a>(obj: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a Value> {
    obj.and_then(|o| o.get(key))
}

fn value_eq_int(value: Option<&Value>, expected: i64) -> bool {
    match value {
        Some(Value::Number(n)) => n.as_f64().map(|f| f == expected as f64).unwrap_or(false),
        _ => false,
    }
}

fn value_eq_zero(value: Option<&Value>) -> bool {
    value_eq_int(value, 0)
}

fn parse_netease_cloud_song(obj: &Map<String, Value>) -> Song {
    let ar = match obj.get("ar") {
        Some(v) if !v.is_null() => Some(v),
        _ => obj.get("artists"),
    };
    let al = first_truthy(obj.get("al"), obj.get("album"));
    let al_obj = al.and_then(|v| v.as_object());
    let album_name = al_obj
        .map(|a| py_str(a.get("name")).trim().to_string())
        .unwrap_or_default();
    let album_id = al_obj.map(|a| id_string(a.get("id"))).unwrap_or_default();
    let dt = match obj.get("dt") {
        Some(v) if !v.is_null() => Some(v),
        _ => obj.get("duration"),
    };
    let mut song = Song::new();
    song.song_id = id_string(obj.get("id"));
    song.name = py_str(obj.get("name")).trim().to_string();
    song.artists = extract_artists(ar);
    song.album = album_name;
    song.album_id = album_id;
    song.duration_ms = if is_truthy(dt) { int_value(dt) } else { 0 };
    song.cover_url = super::model::netease_song_cover(al);
    song.fee = int_value(obj.get("fee"));
    song.trial = super::trial_flag(obj);
    song
}

fn parse_netease_old_song(obj: &Map<String, Value>) -> Song {
    let artists_val = first_truthy(obj.get("artists"), obj.get("ar"));
    let album = first_truthy(obj.get("album"), obj.get("al"));
    let album_obj = album.and_then(|v| v.as_object());
    let dur = match obj.get("duration") {
        Some(v) if !v.is_null() => Some(v),
        _ => obj.get("dt").filter(|v| is_truthy(Some(*v))),
    };
    let mut song = Song::new();
    song.song_id = id_string(obj.get("id"));
    song.name = py_str(obj.get("name")).trim().to_string();
    song.artists = extract_artists(artists_val);
    song.album = album_obj
        .map(|a| py_str(a.get("name")).trim().to_string())
        .unwrap_or_default();
    song.album_id = album_obj
        .map(|a| id_string(a.get("id")))
        .unwrap_or_default();
    song.duration_ms = int_value(dur);
    song.cover_url = super::model::netease_song_cover(album);
    song.fee = int_value(obj.get("fee"));
    song.trial = super::trial_flag(obj);
    song
}

pub(crate) struct PlaylistData {
    pub platform: String,
    pub playlist_id: String,
    pub name: String,
    pub cover_url: String,
    pub track_count: i64,
    pub creator: String,
    #[allow(dead_code)]
    pub description: String,
    pub track_ids: Vec<String>,
    pub netease_songs: Vec<Song>,
    pub tracks: Vec<Track>,
    #[allow(dead_code)]
    pub partial: bool,
}

fn fetch_netease_playlist(client: &Client, pid: &str) -> Result<PlaylistData> {
    let url = format!(
        "https://music.163.com/api/v6/playlist/detail?id={}&n=1000",
        pid
    );
    let d = get_json(client, &url, Some("https://music.163.com/"), 15)?;
    let code = d.get("code");
    if !value_eq_int(code, 200) {
        let detail: String = serde_json::to_string(&d)
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect();
        return Err(anyhow!(
            "读取歌单失败（code={}）。可能歌单不存在、已删除，或需要登录才能访问。{}",
            py_repr(code),
            detail
        ));
    }
    let pl = d.get("playlist").and_then(|v| v.as_object());
    let playlist_id = {
        let id = id_string(obj_get(pl, "id"));
        if id.is_empty() {
            pid.to_string()
        } else {
            id
        }
    };
    let creator = obj_get(pl, "creator")
        .and_then(|v| v.as_object())
        .map(|c| py_str(c.get("nickname")).trim().to_string())
        .unwrap_or_default();
    let mut data = PlaylistData {
        platform: "netease".to_string(),
        playlist_id,
        name: py_str(obj_get(pl, "name")).trim().to_string(),
        cover_url: py_str(obj_get(pl, "coverImgUrl")),
        track_count: int_value(obj_get(pl, "trackCount")),
        creator,
        description: take_chars(&py_str(obj_get(pl, "description")), 200),
        track_ids: Vec::new(),
        netease_songs: Vec::new(),
        tracks: Vec::new(),
        partial: false,
    };
    if let Some(ids) = obj_get(pl, "trackIds").and_then(|v| v.as_array()) {
        for t in ids {
            let Some(obj) = t.as_object() else {
                continue;
            };
            let idv = obj.get("id");
            if is_truthy(idv) {
                data.track_ids.push(py_str(idv));
            }
        }
    }
    if let Some(tracks) = obj_get(pl, "tracks").and_then(|v| v.as_array()) {
        for s in tracks {
            if let Some(obj) = s.as_object() {
                data.netease_songs.push(parse_netease_cloud_song(obj));
            }
        }
    }
    Ok(data)
}

fn fetch_songs_by_ids(client: &Client, ids: &[String]) -> (Vec<Song>, Vec<String>) {
    let mut out = Vec::new();
    let mut errors = Vec::new();
    let batch = 100usize;
    let mut start = 0usize;
    while start < ids.len() {
        let end = (start + batch).min(ids.len());
        let mut chunk_literals = Vec::new();
        for id in &ids[start..end] {
            if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let trimmed = id.trim_start_matches('0');
            let literal = if trimmed.is_empty() { "0" } else { trimmed };
            chunk_literals.push(literal.to_string());
        }
        if !chunk_literals.is_empty() {
            let arr = format!("[{}]", chunk_literals.join(","));
            let encoded = percent_encode(&arr, true);
            let url = format!("https://music.163.com/api/song/detail/?ids={}", encoded);
            match get_json(client, &url, Some("https://music.163.com/"), 15) {
                Ok(d) => {
                    if let Some(songs) = d.get("songs").and_then(|v| v.as_array()) {
                        for s in songs {
                            if let Some(obj) = s.as_object() {
                                out.push(parse_netease_old_song(obj));
                            }
                        }
                    }
                }
                Err(e) => errors.push(format!("网易云歌曲详情读取失败：{}", e)),
            }
        }
        start = end;
        if start < ids.len() {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    (out, errors)
}

// ----------------------------------------------------------------------
// 酷狗 / 酷我 / QQ 歌单
// ----------------------------------------------------------------------

#[derive(Debug)]
struct PlaylistInfo {
    playlist_id: String,
    name: String,
    cover_url: String,
    creator: String,
    description: String,
    track_count: i64,
    tracks: Vec<Track>,
    partial: bool,
}

impl PlaylistInfo {
    fn new(pid: &str) -> Self {
        Self {
            playlist_id: pid.to_string(),
            name: String::new(),
            cover_url: String::new(),
            creator: String::new(),
            description: String::new(),
            track_count: 0,
            tracks: Vec::new(),
            partial: false,
        }
    }
}

fn parse_kugou_v9_track(obj: &Map<String, Value>) -> Option<Track> {
    let h = id_string(obj.get("hash"));
    if h.is_empty() {
        return None;
    }
    let cov = kugou_track_cover(obj);
    let mut artists = Vec::new();
    let singer = obj.get("singername");
    if is_truthy(singer) {
        artists.push(py_str(singer).trim().to_string());
    }
    let mut t = Track::new("kugou");
    t.track_id = h.clone();
    t.name = py_str(obj.get("songname")).trim().to_string();
    t.artists = artists;
    t.album = py_str(obj.get("album_name")).trim().to_string();
    t.duration_ms = int_value(obj.get("duration"));
    t.cover_url = cov;
    t.extra = json!({
        "hash": h,
        "hash_320": obj.get("hash_320").cloned().unwrap_or(Value::Null),
        "hash_flac": obj.get("hash_flac").cloned().unwrap_or(Value::Null),
        "album_id": obj.get("album_id").cloned().unwrap_or(Value::Null),
        "audio_id": obj.get("audio_id").cloned().unwrap_or(Value::Null),
        "album_audio_id": obj.get("album_audio_id").cloned().unwrap_or(Value::Null),
        "privilege": obj.get("privilege").cloned().unwrap_or(Value::Null),
    });
    t.trial = super::trial_flag(obj);
    Some(t)
}

fn fetch_playlist_kugou(client: &Client, pid: &str) -> Result<PlaylistInfo> {
    if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
        return Err(anyhow!("酷狗歌单 ID 应为数字"));
    }
    let url = format!(
        "http://www2.kugou.kugou.com/yueku/v9/special/single/{}-5-9999.html",
        pid
    );
    let html = get_text(client, &url, Some("https://www.kugou.com/"), 25, 1)?;
    let Some(caps) = kg_data_regex().captures(&html) else {
        return Err(anyhow!(
            "酷狗歌单页面结构变化，未能解析出曲目（歌单 ID：{}）",
            pid
        ));
    };
    let Some(raw_text) = caps.get(1) else {
        return Err(anyhow!("酷狗歌单页面结构变化，未能解析出曲目"));
    };
    let raw: Value = serde_json::from_str(raw_text.as_str()).map_err(|e| {
        anyhow!(
            "酷狗歌单数据不是合法 JSON：{}",
            take_chars(&e.to_string(), 120)
        )
    })?;
    let mut info = PlaylistInfo::new(pid);
    if let Some(icaps) = kg_info_regex().captures(&html) {
        if let Some(n) = icaps.get(1) {
            info.name = n.as_str().trim().to_string();
        }
        if let Some(pic) = icaps.get(2) {
            info.cover_url = pic.as_str().trim().to_string();
        }
    }
    if let Some(items) = raw.as_array() {
        for item in items {
            if let Some(obj) = item.as_object() {
                if let Some(t) = parse_kugou_v9_track(obj) {
                    info.tracks.push(t);
                }
            }
        }
    }
    info.track_count = info.tracks.len() as i64;
    Ok(info)
}

fn kuwo_wide_cover(obj: &Map<String, Value>) -> String {
    for key in ["albumpic", "web_albumpic", "web_albumpic_short"] {
        let v = py_str(obj.get(key)).trim().to_string();
        if v.is_empty() {
            continue;
        }
        if v.starts_with("http") {
            return v;
        }
        return kuwo_cover(Some(&Value::String(v)));
    }
    String::new()
}

fn parse_kuwo_playlist_song(obj: &Map<String, Value>) -> Option<Track> {
    let rid = py_str(obj.get("id")).trim().to_string();
    if rid.is_empty() {
        return None;
    }
    let mut artists = Vec::new();
    let artist = obj.get("artist");
    if is_truthy(artist) {
        artists.push(py_str(artist).trim().to_string());
    }
    let mut t = Track::new("kuwo");
    t.track_id = rid.clone();
    t.name = py_str(obj.get("name")).trim().to_string();
    t.artists = artists;
    t.album = py_str(obj.get("album")).trim().to_string();
    t.duration_ms = to_ms(obj.get("duration"));
    t.cover_url = kuwo_wide_cover(obj);
    t.extra = json!({
        "rid": rid,
        "albumid": obj.get("albumid").cloned().unwrap_or(Value::Null),
    });
    t.trial = super::trial_flag(obj);
    Some(t)
}

fn fetch_playlist_kuwo(client: &Client, pid: &str, page_size: usize) -> Result<PlaylistInfo> {
    let mut info = PlaylistInfo::new(pid);
    let mut pn = 0usize;
    while pn < 20 {
        let url = format!(
            "http://nplserver.kuwo.cn/pl.svc?op=getlistinfo&pid={}&pn={}&rn={}&encode=utf8&keyset=pl2012&identity=kuwo&pcmp4=1&vipver=MUSIC_9.0.5.0_W1&newver=1",
            pid, pn, page_size
        );
        let d = get_json(client, &url, Some("https://www.kuwo.cn/"), 25)?;
        let result = d.get("result");
        let is_ok = result.and_then(|v| v.as_str()) == Some("ok");
        if !is_ok {
            return Err(anyhow!(
                "酷我歌单接口返回异常（result={}）",
                py_repr(result)
            ));
        }
        if pn == 0 {
            info.name = py_str(d.get("title")).trim().to_string();
            info.cover_url = py_str(d.get("pic")).trim().to_string();
            info.creator = py_str(d.get("uname")).trim().to_string();
            info.description = take_chars(&py_str(d.get("info")), 200);
            info.track_count = int_value(d.get("total"));
        }
        let batch = d
            .get("musiclist")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        for item in &batch {
            if let Some(obj) = item.as_object() {
                if let Some(t) = parse_kuwo_playlist_song(obj) {
                    info.tracks.push(t);
                }
            }
        }
        if batch.len() < page_size {
            break;
        }
        pn += 1;
    }
    if info.track_count != 0 && (info.tracks.len() as i64) < info.track_count {
        info.partial = true;
    }
    Ok(info)
}

fn disstid_value(pid: &str) -> Value {
    if !pid.is_empty() && pid.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(n) = pid.parse::<i64>() {
            return Value::Number(n.into());
        }
        if let Ok(u) = pid.parse::<u64>() {
            return Value::Number(u.into());
        }
    }
    Value::String(pid.to_string())
}

fn fetch_playlist_qq(client: &Client, pid: &str, page_size: usize) -> Result<PlaylistInfo> {
    let mut info = PlaylistInfo::new(pid);
    let disstid = disstid_value(pid);
    let mut begin: i64 = 0;
    let mut ok = false;
    while begin < 20_000 {
        let payload = json!({
            "comm": {"ct": 24, "cv": 0},
            "req": {
                "module": "music.srfDissInfo.DissInfo",
                "method": "CgiGetDiss",
                "param": {
                    "disstid": disstid.clone(),
                    "dirid": 0,
                    "tag": 1,
                    "song_begin": begin,
                    "song_num": page_size,
                    "userinfo": 1,
                    "order": 1,
                    "onlysonglist": 0,
                },
            },
        });
        let data = percent_encode(&serde_json::to_string(&payload)?, true);
        let url = format!(
            "https://u.y.qq.com/cgi-bin/musicu.fcg?format=json&data={}",
            data
        );
        let d = get_json(client, &url, Some("https://y.qq.com/"), 25)?;
        let req = d.get("req");
        let code = req.and_then(|r| r.as_object()).and_then(|r| r.get("code"));
        if !value_eq_zero(code) {
            break;
        }
        let body = req
            .and_then(|r| r.as_object())
            .and_then(|r| r.get("data"))
            .and_then(|v| v.as_object());
        if !ok {
            let di = body
                .and_then(|b| b.get("dirinfo"))
                .and_then(|v| v.as_object());
            info.name = py_str(obj_get(di, "title")).trim().to_string();
            info.cover_url = py_str(obj_get(di, "picurl")).trim().to_string();
            let creator = if is_truthy(obj_get(di, "host_nick")) {
                py_str(obj_get(di, "host_nick"))
            } else {
                obj_get(di, "creator")
                    .and_then(|v| v.as_object())
                    .map(|c| py_str(c.get("nick")))
                    .unwrap_or_default()
            };
            info.creator = creator.trim().to_string();
            info.description = take_chars(&py_str(obj_get(di, "desc")), 200);
            let songnum = obj_get(di, "songnum");
            let total = body.and_then(|b| b.get("total_song_num"));
            info.track_count = if is_truthy(songnum) {
                int_value(songnum)
            } else if is_truthy(total) {
                int_value(total)
            } else {
                0
            };
            ok = true;
        }
        let songs_val = body.and_then(|b| b.get("songlist"));
        let songs = parse_qq_songs(songs_val);
        let parsed_len = songs.len();
        info.tracks.extend(songs);
        let has_more = body
            .and_then(|b| b.get("hasmore"))
            .map(|v| is_truthy(Some(v)))
            .unwrap_or(false);
        if parsed_len < page_size || !has_more {
            break;
        }
        begin += parsed_len as i64;
    }

    if info.tracks.is_empty() {
        let legacy = format!(
            "https://c.y.qq.com/qzone/fcg-bin/fcg_ucc_getcdinfo_byids_cp.fcg?type=1&json=1&utf8=1&onlysong=0&new_format=1&disstid={}&loginUin=0&hostUin=0&format=json&inCharset=utf8&outCharset=utf-8&notice=0&platform=yqq.json&needNewCode=0",
            pid
        );
        let d = get_json(client, &legacy, Some("https://y.qq.com/"), 25)?;
        let subcode = d.get("subcode");
        let code = d.get("code");
        let sub_bad = value_eq_int(subcode, 1);
        let code_bad = match code {
            None | Some(Value::Null) => false,
            Some(v) => !value_eq_zero(Some(v)),
        };
        if sub_bad || code_bad {
            return Err(anyhow!(
                "QQ音乐歌单读取失败（code={}, subcode={}）{}",
                py_repr(code),
                py_repr(subcode),
                take_chars(&py_str(d.get("msg")), 120)
            ));
        }
        let cd = d
            .get("cdlist")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_object());
        if let Some(c) = cd {
            info.name = py_str(c.get("dissname")).trim().to_string();
            info.cover_url = py_str(c.get("logo")).trim().to_string();
            info.creator = py_str(c.get("nickname")).trim().to_string();
            info.description = take_chars(&py_str(c.get("desc")), 200);
            info.track_count = int_value(c.get("songnum"));
        }
        let songs_val = cd.and_then(|c| c.get("songlist"));
        info.tracks = parse_qq_songs(songs_val);
    }

    if info.track_count != 0 && (info.tracks.len() as i64) < info.track_count {
        info.partial = true;
    }
    Ok(info)
}

fn fetch_other_playlist(client: &Client, platform: &str, pid: &str) -> Result<PlaylistData> {
    let info = match platform {
        "kugou" => fetch_playlist_kugou(client, pid)?,
        "kuwo" => fetch_playlist_kuwo(client, pid, 1000)?,
        "qq" => fetch_playlist_qq(client, pid, 1000)?,
        other => return Err(anyhow!("该平台暂不支持歌单导入：{}", other)),
    };
    if info.tracks.is_empty() {
        return Err(anyhow!("这个{}歌单里没取到曲目。", platform_name(platform)));
    }
    let pname = platform_name(platform);
    let name = if info.name.is_empty() {
        format!("{}歌单 {}", pname, pid)
    } else {
        info.name.clone()
    };
    let mut description = info.description.clone();
    if info.partial && info.track_count > 0 {
        description = format!(
            "{}　（接口自报共 {} 首，实得 {} 首）",
            description,
            info.track_count,
            info.tracks.len()
        )
        .trim()
        .to_string();
    }
    let track_count = info.tracks.len() as i64;
    let playlist_id = if info.playlist_id.is_empty() {
        pid.to_string()
    } else {
        info.playlist_id
    };
    Ok(PlaylistData {
        platform: platform.to_string(),
        playlist_id,
        name,
        cover_url: info.cover_url,
        track_count,
        creator: info.creator,
        description,
        track_ids: Vec::new(),
        netease_songs: Vec::new(),
        tracks: info.tracks,
        partial: info.partial,
    })
}

fn fetch_playlist_ref(client: &Client, ref_text: &str) -> Result<PlaylistData> {
    let (plat, pid) = split_known_ref(ref_text);
    if !plat.is_empty() {
        if plat == "netease" {
            return fetch_netease_playlist(client, &pid);
        }
        return fetch_other_playlist(client, &plat, &pid);
    }
    let first = fetch_netease_playlist(client, &pid);
    let mut first_err: Option<anyhow::Error> = None;
    let mut empty_p: Option<PlaylistData> = None;
    match first {
        Ok(p) => {
            if !p.netease_songs.is_empty() || !p.track_ids.is_empty() {
                return Ok(p);
            }
            empty_p = Some(p);
        }
        Err(e) => first_err = Some(e),
    }
    for other in ["qq", "kuwo", "kugou"] {
        if let Ok(p) = fetch_other_playlist(client, other, &pid) {
            return Ok(p);
        }
    }
    if let Some(p) = empty_p {
        return Ok(p);
    }
    match first_err {
        Some(e) => Err(e),
        None => Err(anyhow!("歌单读取失败。")),
    }
}

fn action_limit(value: Option<&Value>, default: i64) -> Result<i64> {
    if !is_truthy(value) {
        return Ok(default);
    }
    match value {
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else if let Some(u) = n.as_u64() {
                Ok(u as i64)
            } else {
                Ok(n.as_f64().unwrap_or(default as f64).trunc() as i64)
            }
        }
        Some(Value::String(s)) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| anyhow!("limit 参数无效")),
        _ => Err(anyhow!("limit 参数无效")),
    }
}

/// 规划网易云歌单里还需按 ID 补取的曲目：去掉已有条目与重复 ID，再按上限截断。
pub(crate) fn plan_netease_todo(
    songs: &[Song],
    track_ids: &[String],
    cap: usize,
) -> (Vec<String>, usize) {
    let mut have: HashSet<String> = HashSet::new();
    for s in songs {
        if !s.song_id.is_empty() {
            have.insert(s.song_id.clone());
        }
    }
    let mut seen_todo: HashSet<String> = HashSet::new();
    let mut todo = Vec::new();
    for id in track_ids {
        if id.is_empty() || have.contains(id) || !seen_todo.insert(id.clone()) {
            continue;
        }
        todo.push(id.clone());
    }
    if todo.len() > cap {
        let truncated = todo.len() - cap;
        todo.truncate(cap);
        (todo, truncated)
    } else {
        (todo, 0)
    }
}

pub(crate) fn handle_playlist(client: &Client, req: &Value) -> Result<Value> {
    let text = req
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if text.is_empty() {
        return Err(anyhow!("请粘贴歌单链接"));
    }
    let ref_text = parse_playlist_ref_with(Some(client), &text, true);
    if ref_text.is_empty() {
        return Err(anyhow!(
            "没法从这个链接里解析出歌单 ID。\n请确认是网易云 / 酷狗 / 酷我 / QQ音乐的歌单分享链接。"
        ));
    }
    let data = fetch_playlist_ref(client, &ref_text)?;

    let mut errors: Vec<String> = Vec::new();
    let mut truncated = 0usize;
    let rows: Vec<Value>;
    let netease_song_count;
    if data.platform == "netease" {
        let mut songs = data.netease_songs.clone();
        let cap = {
            let limit = action_limit(req.get("limit"), 500)?;
            if limit < 0 {
                0usize
            } else {
                limit as usize
            }
        };
        let (todo, trunc) = plan_netease_todo(&songs, &data.track_ids, cap);
        truncated = trunc;
        if !todo.is_empty() {
            let (more, fetch_errs) = fetch_songs_by_ids(client, &todo);
            songs.extend(more);
            errors.extend(fetch_errs);
        }
        netease_song_count = songs.len();
        super::trials::check_netease(
            client,
            songs
                .iter()
                .filter(|s| !s.trial)
                .map(|s| (s.song_id.as_str(), s.duration_ms)),
        );
        let mut seen_ids: HashSet<String> = HashSet::new();
        let mut raw_rows = Vec::new();
        for s in &songs {
            if !s.song_id.is_empty() && !seen_ids.insert(s.song_id.clone()) {
                continue;
            }
            raw_rows.push(song_playlist_row(s));
        }
        rows = dedup_rows(raw_rows);
    } else {
        rows = dedup_rows(data.tracks.iter().map(track_playlist_row).collect());
        netease_song_count = rows.len();
    }

    let mut body = annotate_rows(rows, "", true);
    let total = if !data.track_ids.is_empty() {
        data.track_ids.len() as i64
    } else if data.track_count != 0 {
        data.track_count
    } else if data.platform == "netease" {
        netease_song_count as i64
    } else {
        data.tracks.len() as i64
    };
    if let Some(obj) = body.as_object_mut() {
        obj.insert(
            "playlist".to_string(),
            json!({
                "id": data.playlist_id,
                "name": data.name,
                "creator": data.creator,
                "cover": data.cover_url,
                "total": total,
            }),
        );
        obj.insert("truncated".to_string(), json!(truncated));
        let mut err_map = Map::new();
        if !errors.is_empty() {
            err_map.insert("netease".to_string(), Value::String(errors.join("；")));
        }
        obj.insert("errors".to_string(), Value::Object(err_map));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snippet_host_ok(platform: &str, raw: &str) -> bool {
        host_of_snippet(raw)
            .map(|h| is_landing_host(platform, &h))
            .unwrap_or(false)
    }

    #[test]
    fn 歌单链接识别覆盖四平台与分享文案() {
        assert_eq!(
            detect_platform("https://music.163.com/#/playlist?id=3778678"),
            "netease"
        );
        assert_eq!(
            detect_platform("分享给你 https://www.kugou.com/yy/special/single/6409645.html"),
            "kugou"
        );
        assert_eq!(
            detect_platform("https://www.kuwo.cn/playlist_detail/2849349915"),
            "kuwo"
        );
        assert_eq!(
            detect_platform("https://y.qq.com/n/ryqq/playlist/7011264340?wvr=5"),
            "qq"
        );
        assert_eq!(
            detect_platform("https://c6.y.qq.com/base/fcgi-bin/u?__=abc"),
            "qq"
        );
        assert_eq!(detect_platform("http://163cn.tv/xyz"), "netease");
        assert_eq!(detect_platform("https://t1.kugou.com/abc"), "kugou");
        assert_eq!(detect_platform("https://example.com/no"), "");

        assert_eq!(
            parse_playlist_ref_with(None, "3778678", false),
            "netease:3778678"
        );
        assert_eq!(
            parse_playlist_ref_with(None, "kuwo:2849349915", false),
            "kuwo:2849349915"
        );
        assert_eq!(
            parse_playlist_ref_with(None, "分享文案 id=123456789 打开看看", false),
            "netease:123456789"
        );
        assert_eq!(parse_playlist_ref_with(None, "没有链接", false), "");
        // 非法相似域名不应被当作平台链接。
        assert_eq!(
            detect_platform("https://noty.qq.com/n/ryqq/playlist/7011264340"),
            ""
        );
        assert!(snippet_host_ok("netease", "music.163.com/playlist?id=1"));
        assert!(!snippet_host_ok(
            "netease",
            "music.163.com.evil.test/playlist?id=1"
        ));
    }

    #[test]
    fn 短链跳转白名单只放行受支持域名() {
        assert!(is_allowed_short_url("netease", "https://163cn.tv/abc"));
        assert!(is_allowed_short_url(
            "qq",
            "https://c.y.qq.com/base/fcgi-bin/u?__=a"
        ));
        assert!(is_allowed_short_url(
            "qq",
            "https://c6.y.qq.com/base/fcgi-bin/u?__=a"
        ));
        assert!(is_allowed_short_url("kugou", "https://t.kugou.com/abc"));
        assert!(is_allowed_short_url("kugou", "https://t1.kugou.com/abc"));

        assert!(!is_allowed_short_url(
            "qq",
            "https://c12.y.qq.com/base/fcgi-bin/u?__=a"
        ));
        assert!(!is_allowed_short_url("kugou", "https://t12.kugou.com/abc"));
        assert!(!is_allowed_short_url("netease", "https://evil.test/abc"));
        assert!(!is_allowed_short_url("netease", "ftp://163cn.tv/abc"));

        let base = Url::parse("https://c6.y.qq.com/base/fcgi-bin/u?__=a").unwrap();
        let ok =
            resolve_redirect_target(&base, "https://y.qq.com/n/ryqq/playlist/7538245807?ADTAG=x")
                .unwrap();
        assert_eq!(ok.host_str(), Some("y.qq.com"));
        assert!(resolve_redirect_target(&base, "https://evil.test/landing").is_err());
        assert!(resolve_redirect_target(
            &base,
            "https://y.qq.com.evil.test/n/ryqq/playlist/7538245807"
        )
        .is_err());

        let landing = Url::parse("https://m.kuwo.cn/h5app/playlist/2849349915").unwrap();
        assert!(url_allowed_redirect(&landing));
        let bad = Url::parse("http://127.0.0.1:8080/playlist/123456").unwrap();
        assert!(!url_allowed_redirect(&bad));
    }

    #[test]
    fn 网易云歌单待补取列表去重并保留已有条目() {
        let mut s = Song::new();
        s.song_id = "1".into();
        s.name = "已有".into();
        let songs = vec![s];
        let ids = vec![
            "1".to_string(),
            "2".to_string(),
            "2".to_string(),
            "3".to_string(),
            "4".to_string(),
        ];
        let (todo, truncated) = plan_netease_todo(&songs, &ids, 2);
        assert_eq!(todo, vec!["2".to_string(), "3".to_string()]);
        assert_eq!(truncated, 1);
        let (todo2, truncated2) = plan_netease_todo(&songs, &ids, 10);
        assert_eq!(
            todo2,
            vec!["2".to_string(), "3".to_string(), "4".to_string()]
        );
        assert_eq!(truncated2, 0);
    }

    #[test]
    fn 歌单曲目解析保留字段与封面() {
        let cloud = json!({
            "id": 10,
            "name": " 晴天 ",
            "ar": null,
            "artists": [{"name": "周杰伦"}],
            "al": {"name": "叶惠美", "picUrl": "http://p1.music.126.net/a.jpg", "id": 7},
            "dt": 269000,
            "fee": 4
        });
        let song = parse_netease_cloud_song(cloud.as_object().unwrap());
        assert_eq!(song.song_id, "10");
        assert_eq!(song.name, "晴天");
        assert_eq!(song.artists, vec!["周杰伦"]);
        assert_eq!(song.album, "叶惠美");
        assert_eq!(song.album_id, "7");
        assert_eq!(song.cover_url, "http://p1.music.126.net/a.jpg");
        assert_eq!(song.duration_ms, 269_000);
        assert_eq!(song.vip_text(), "VIP");

        let kg = json!({
            "hash": "H1",
            "songname": "海阔天空",
            "singername": "Beyond",
            "album_name": "乐与怒",
            "duration": 326000,
            "album_id": 12,
            "trans_param": {"union_cover": "https://img/{size}/a.jpg"},
            "privilege": 0
        });
        let t = parse_kugou_v9_track(kg.as_object().unwrap()).unwrap();
        assert_eq!(t.track_id, "H1");
        assert_eq!(t.duration_ms, 326_000);
        assert_eq!(t.cover_url, "https://img/480/a.jpg");
        assert_eq!(t.extra["privilege"], 0);
        assert!(t.extra["hash_flac"].is_null());

        let kw = json!({
            "id": "2849349915",
            "name": "歌单曲",
            "artist": "歌手",
            "album": "专辑",
            "duration": "215",
            "albumpic": "https://img.kuwo.cn/a.jpg",
            "albumid": 99
        });
        let kt = parse_kuwo_playlist_song(kw.as_object().unwrap()).unwrap();
        assert_eq!(kt.track_id, "2849349915");
        assert_eq!(kt.duration_ms, 215_000);
        assert_eq!(kt.cover_url, "https://img.kuwo.cn/a.jpg");
        assert_eq!(kt.extra["albumid"], 99);
    }

    #[test]
    fn 空输入与非法链接明确报错() {
        let client = Client::builder().build().expect("测试客户端构建失败");
        let err = handle_playlist(&client, &json!({"text": "   "})).unwrap_err();
        assert!(err.to_string().contains("请粘贴歌单链接"));

        let err2 = handle_playlist(&client, &json!({"text": "https://example.com/x"})).unwrap_err();
        assert!(err2.to_string().contains("没法从这个链接里解析出歌单 ID"));

        let err3 = fetch_playlist_kugou(&client, "abc").unwrap_err();
        assert!(err3.to_string().contains("酷狗歌单 ID 应为数字"));
    }
}
