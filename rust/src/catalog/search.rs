//! 四平台正常公开接口的关键词搜索与统一结果整理。

use std::collections::HashSet;

use anyhow::{anyhow, Result};
use reqwest::blocking::Client;
use serde_json::{json, Map, Value};

use super::http::{get_text, parse_json_text, percent_encode};
use super::model::{
    annotate_rows, extract_artists, first_truthy, id_string, int_value, is_truthy,
    kugou_track_cover, kuwo_cover, netease_cover, platform_name, py_str, qq_cover, to_ms, Track,
    PLATFORM_KEYS,
};

pub(crate) struct SearchOutcome {
    pub results: Vec<(String, Vec<Track>)>,
    pub errors: Vec<(String, String)>,
}

fn object_or_empty(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(|v| v.as_object())
}

// ----------------------------------------------------------------------
// 响应解析（与网络分离，便于用合成 JSON 做离线测试）
// ----------------------------------------------------------------------

pub(crate) fn parse_netease_tracks(d: &Value) -> Vec<Track> {
    let mut out = Vec::new();
    let Some(songs) = object_or_empty(d.get("result"))
        .and_then(|r| r.get("songs"))
        .and_then(|s| s.as_array())
    else {
        return out;
    };
    for s in songs {
        let Some(obj) = s.as_object() else {
            continue;
        };
        let ar = match obj.get("ar") {
            Some(v) if !v.is_null() => Some(v),
            _ => obj.get("artists"),
        };
        let album = first_truthy(obj.get("al"), obj.get("album"));
        let album_name = object_or_empty(album)
            .map(|a| py_str(a.get("name")).trim().to_string())
            .unwrap_or_default();
        let dt = match obj.get("dt") {
            Some(v) if !v.is_null() => Some(v),
            _ => obj.get("duration"),
        };
        let fee = int_value(obj.get("fee"));
        let mut t = Track::new("netease");
        t.track_id = id_string(obj.get("id"));
        t.name = py_str(obj.get("name")).trim().to_string();
        t.artists = extract_artists(ar);
        t.album = album_name;
        t.duration_ms = if is_truthy(dt) { to_ms(dt) } else { 0 };
        t.cover_url = netease_cover(album);
        t.extra = json!({"fee": fee});
        t.trial = super::trial_flag(obj);
        out.push(t);
    }
    out
}

fn kugou_track(item: &Value) -> Option<Track> {
    let obj = item.as_object()?;
    let h = id_string(obj.get("hash"));
    if h.is_empty() {
        return None;
    }
    let mut t = Track::new("kugou");
    t.track_id = h.clone();
    t.name = py_str(obj.get("songname")).trim().to_string();
    if is_truthy(obj.get("singername")) {
        t.artists
            .push(py_str(obj.get("singername")).trim().to_string());
    }
    t.album = py_str(obj.get("album_name")).trim().to_string();
    t.duration_ms = to_ms(obj.get("duration"));
    t.cover_url = kugou_track_cover(obj);
    t.trial = super::trial_flag(obj);
    t.extra = json!({
        "hash": h,
        "album_id":item["album_id"],
        "audio_id":item["audio_id"]
    });
    // These are hints for the alternate picker, never a playback grant.
    if let (Some(privilege), Some(pay)) = (obj.get("privilege"), obj.get("pay_type")) {
        if !privilege.is_null() && !pay.is_null() {
            t.extra["listed_free"] =
                json!((privilege == 0 || privilege == "0") && (pay == 0 || pay == "0"));
        }
    }
    Some(t)
}
pub(crate) fn parse_kugou_tracks(d: &Value) -> Vec<Track> {
    const GROUP_LIMIT: usize = 6;
    let mut out = Vec::new();
    let Some(items) = object_or_empty(d.get("data"))
        .and_then(|data| data.get("info"))
        .and_then(|info| info.as_array())
    else {
        return out;
    };
    for item in items {
        let Some(mut t) = kugou_track(item) else {
            continue;
        };
        // Keep each recording's own identity. Do not substitute the parent's
        // artist, album or duration for missing fields in the group.
        let group: Vec<_> = crate::net::rows(&item["group"])
            .iter()
            .filter_map(kugou_track)
            .filter(|other| {
                other.track_id != t.track_id
                    && !other.trial
                    && !other.name.is_empty()
                    && !other.artists.is_empty()
                    && other.extra["listed_free"] == true
            })
            .take(GROUP_LIMIT)
            .map(|other| other.search_row())
            .collect();
        if !group.is_empty() {
            t.extra["editions"] = Value::Array(group);
        }
        out.push(t);
    }
    out
}

pub(crate) fn parse_kuwo_tracks(d: &Value) -> Vec<Track> {
    let mut out = Vec::new();
    let Some(items) = d.get("abslist").and_then(|v| v.as_array()) else {
        return out;
    };
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let rid = id_string(obj.get("MUSICRID")).replace("MUSIC_", "");
        if rid.is_empty() {
            continue;
        }
        let mut artists = Vec::new();
        let artist = obj.get("ARTIST");
        if is_truthy(artist) {
            artists.push(py_str(artist).trim().to_string());
        }
        let mut t = Track::new("kuwo");
        t.track_id = rid.clone();
        t.name = py_str(obj.get("SONGNAME")).trim().to_string();
        t.artists = artists;
        t.album = py_str(obj.get("ALBUM")).trim().to_string();
        t.duration_ms = to_ms(obj.get("DURATION"));
        t.cover_url = kuwo_cover(obj.get("web_albumpic_short"));
        t.extra = json!({"rid": rid});
        t.trial = super::trial_flag(obj);
        out.push(t);
    }
    out
}

/// 解析 QQ 搜索 / 歌单里的歌曲数组。
pub(crate) fn parse_qq_songs(songs: Option<&Value>) -> Vec<Track> {
    let mut out = Vec::new();
    let Some(items) = songs.and_then(|v| v.as_array()) else {
        return out;
    };
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let mid = id_string(obj.get("mid"));
        if mid.is_empty() {
            continue;
        }
        let singers = extract_artists(obj.get("singer"));
        let album = obj.get("album").filter(|v| is_truthy(Some(*v)));
        let album_name = object_or_empty(album)
            .map(|a| py_str(a.get("name")).trim().to_string())
            .unwrap_or_default();
        let title = first_truthy(obj.get("title"), obj.get("name"));
        let name = py_str(title).trim().to_string();
        let mut t = Track::new("qq");
        t.track_id = mid.clone();
        t.name = name;
        t.artists = singers;
        t.album = album_name;
        t.duration_ms = to_ms(obj.get("interval"));
        t.cover_url = qq_cover(album);
        t.extra = json!({
            "mid": mid,
            "song_id": obj.get("id").cloned().unwrap_or(Value::Null),
        });
        t.trial = super::trial_flag(obj);
        out.push(t);
    }
    out
}

// ----------------------------------------------------------------------
// 各平台公开搜索接口
// ----------------------------------------------------------------------

// Four providers share one result page. Bound each branch independently so
// one unavailable service cannot stall the rest through nested retries.
const SEARCH_TIMEOUT: u64 = 6;
fn search_json(client: &Client, url: &str, referer: &str) -> Result<Value> {
    parse_json_text(&get_text(client, url, Some(referer), SEARCH_TIMEOUT, 0)?)
        .map_err(|_| anyhow!("音乐目录返回格式异常"))
}

// Empty lists are valid. A missing result section or a wholly unusable list
// means a provider changed its contract and should offer a retry.
fn checked_list(list: &Value, mut tracks: Vec<Track>, empty: bool) -> Result<Vec<Track>> {
    if list.is_null() && empty {
        return Ok(Vec::new());
    }
    let rows = list
        .as_array()
        .ok_or_else(|| anyhow!("音乐目录返回格式异常"))?;
    let mut ids = HashSet::new();
    tracks.retain(|track| {
        !track.name.trim().is_empty()
            && !track.track_id.is_empty()
            && ids.insert(track.track_id.clone())
    });
    anyhow::ensure!(
        !tracks.is_empty() || rows.is_empty(),
        "曲目编号或标题格式异常"
    );
    Ok(tracks)
}

fn kugou_result(data: &Value) -> Result<Vec<Track>> {
    anyhow::ensure!(
        int_value(data.get("status")) == 1 && data["data"]["info"].is_array(),
        "酷狗暂时没有返回搜索结果"
    );
    checked_list(&data["data"]["info"], parse_kugou_tracks(data), false)
}

pub(crate) fn search_provider(
    client: &Client,
    key: &str,
    keyword: &str,
    limit: i64,
) -> Result<Vec<Track>> {
    let kw = keyword.trim();
    if kw.is_empty() {
        return Ok(Vec::new());
    }
    let q = percent_encode(kw, true);
    match key {
        "netease" => {
            let url = format!(
                "https://music.163.com/api/cloudsearch/pc?s={}&type=1&limit={}&offset=0",
                q, limit
            );
            let d = search_json(client, &url, "https://music.163.com/")?;
            anyhow::ensure!(
                d["code"] == 200 || d["code"] == "200",
                "网易云未返回搜索结果"
            );
            let tracks = checked_list(
                &d["result"]["songs"],
                parse_netease_tracks(&d),
                d["result"]["songCount"] == 0,
            )?;
            // Runs in this provider's worker, in parallel with the other sources.
            super::trials::check_netease(
                client,
                tracks
                    .iter()
                    .filter(|t| !t.trial)
                    .map(|t| (t.track_id.as_str(), t.duration_ms)),
            );
            Ok(tracks)
        }
        "kugou" => {
            let url = format!(
                "https://mobiles.kugou.com/api/v3/search/song?format=json&keyword={}&page=1&pagesize={}&showtype=1",
                q, limit
            );
            let d = search_json(client, &url, "https://www.kugou.com/")?;
            kugou_result(&d)
        }
        "kuwo" => {
            let url = format!(
                "https://www.kuwo.cn/search/searchMusicBykeyWord?vipver=1&client=kt&ft=music&cluster=0&strategy=2012&encoding=utf8&rformat=json&mobi=1&issubtitle=1&show_copyright_off=1&pn=0&rn={}&all={}",
                limit, q
            );
            let d = search_json(client, &url, "https://www.kuwo.cn/")?;
            checked_list(
                &d["abslist"],
                parse_kuwo_tracks(&d),
                d["TOTAL"] == "0" || d["TOTAL"] == 0,
            )
        }
        "qq" => super::qq::search(client, kw, limit),
        other => Err(anyhow!("不支持的平台：{}", other)),
    }
}

// ----------------------------------------------------------------------
// 多平台并行搜索
// ----------------------------------------------------------------------

pub(crate) fn search_all(
    client: &Client,
    keyword: &str,
    platforms: &[String],
    limit: i64,
) -> SearchOutcome {
    search_all_with(platforms, |key| {
        search_provider(client, key, keyword, limit).map_err(|e| e.to_string())
    })
}

fn search_all_with<F>(platforms: &[String], worker: F) -> SearchOutcome
where
    F: Fn(&str) -> std::result::Result<Vec<Track>, String> + Sync,
{
    let mut seen = HashSet::new();
    let mut keys = Vec::new();
    for p in platforms {
        if seen.insert(p.clone()) {
            keys.push(p.clone());
        }
    }
    if keys.is_empty() {
        return SearchOutcome {
            results: Vec::new(),
            errors: Vec::new(),
        };
    }

    let worker_ref = &worker;
    std::thread::scope(|scope| {
        let handles = keys
            .iter()
            .map(|k| {
                let kk = k.clone();
                let key_for_task = kk.clone();
                let handle = scope.spawn(move || worker_ref(&key_for_task));
                (kk, handle)
            })
            .collect::<Vec<_>>();
        let mut results = Vec::new();
        let mut errors = Vec::new();
        for (key, handle) in handles {
            match handle.join() {
                Ok(Ok(tracks)) => results.push((key, tracks)),
                Ok(Err(msg)) => errors.push((key, msg)),
                Err(_) => errors.push((key, "搜索线程异常".to_string())),
            }
        }
        SearchOutcome { results, errors }
    })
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
        Some(Value::Bool(_)) => Ok(if is_truthy(value) { 1 } else { default }),
        _ => Err(anyhow!("limit 参数无效")),
    }
}

pub(crate) fn handle_search(client: &Client, req: &Value) -> Result<Value> {
    let keyword = req
        .get("keyword")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if keyword.is_empty() {
        return Err(anyhow!("请输入歌名"));
    }

    let platforms: Vec<String> = match req.get("platforms") {
        Some(Value::Array(arr)) if !arr.is_empty() => arr
            .iter()
            .map(|v| match v.as_str() {
                Some(s) => s.to_string(),
                None => py_str(Some(v)),
            })
            .collect(),
        _ => PLATFORM_KEYS.iter().map(|s| s.to_string()).collect(),
    };
    anyhow::ensure!(
        platforms.len() <= PLATFORM_KEYS.len() && keyword.len() <= 1024,
        "搜索关键词或平台列表过长"
    );
    let limit = action_limit(req.get("limit"), 15)?.clamp(1, 100);

    let outcome = search_all(client, &keyword, &platforms, limit);
    let mut rows = Vec::new();
    for (plat, tracks) in &outcome.results {
        for t in tracks {
            let mut row = t.search_row();
            if let Some(obj) = row.as_object_mut() {
                obj.insert("platform".to_string(), Value::String(plat.clone()));
                obj.insert(
                    "platform_name".to_string(),
                    Value::String(platform_name(plat)),
                );
            }
            rows.push(row);
        }
    }

    let mut body = annotate_rows(rows, &keyword, true);
    if let Some(obj) = body.as_object_mut() {
        let mut err_map = Map::new();
        for (k, msg) in outcome.errors {
            // Only short, stable categories leave the catalogue adapter.
            let reason = match msg.as_str() {
                _ if !PLATFORM_KEYS.contains(&k.as_str()) => "不支持的平台",
                s if s.contains("Timeout") => "timeout",
                s if s.contains("ConnectError") => "network",
                s if s.contains("HTTP 429") => "busy",
                s if s.contains("格式") || s.contains("缺少曲目") => "format",
                _ => "unavailable",
            };
            err_map.insert(k, Value::String(reason.into()));
        }
        obj.insert("errors".to_string(), Value::Object(err_map));
        obj.insert("prefetching".to_string(), Value::Bool(false));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "opt-in live catalogue check; requests only search metadata and durations"]
    fn live_music_catalog_sanity() {
        let client = crate::net::redirects().unwrap();
        let mut failures = Vec::new();
        for term in ["雨爱", "晴天"] {
            let body = handle_search(&client, &json!({"keyword":term,"limit":15})).unwrap();
            for &platform in &PLATFORM_KEYS {
                let matches: Vec<_> = body["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|row| row["platform"] == platform)
                    .collect();
                let valid = matches.iter().any(|row| {
                    row["name"].as_str().is_some_and(|s| s.contains(term))
                        && row["id"].as_str().is_some_and(|s| !s.is_empty())
                        && row["duration_ms"].as_i64().unwrap_or(0) > 0
                        && row["trial"] != true
                });
                println!(
                    "{term} {platform}: {} rows, {} suggestions, match={valid}",
                    matches.len(),
                    matches
                        .iter()
                        .filter(|r| r["extra"]["suggested"] == true)
                        .count()
                );
                if !valid || !body["errors"][platform].is_null() {
                    failures.push(format!("{term}/{platform}"));
                }
            }
        }
        assert!(
            failures.is_empty(),
            "catalogue unavailable or incomplete {failures:?}"
        );
    }

    #[test]
    fn missing_catalogue_is_not_silently_treated_as_no_matches() {
        assert!(checked_list(&Value::Null, vec![], false).is_err());
        assert!(checked_list(&Value::Null, vec![], true).unwrap().is_empty());
        assert!(checked_list(&json!([{}]), vec![], false).is_err());
        let d = json!({"abslist":[{"MUSICRID":"MUSIC_9","SONGNAME":"风"},{"MUSICRID":"MUSIC_9","SONGNAME":"风"}]});
        assert_eq!(
            checked_list(&d["abslist"], parse_kuwo_tracks(&d), false)
                .unwrap()
                .len(),
            1
        );
    }
    #[test]
    fn kugou_rejects_an_outage_but_accepts_a_valid_empty_search() {
        assert!(kugou_result(&json!({"status":0,"data":{"info":[]}})).is_err());
        assert!(kugou_result(&json!({"status":1,"data":{}})).is_err());
        assert!(kugou_result(&json!({"status":1,"data":{"info":[{}]}})).is_err());
        assert!(kugou_result(&json!({"status":1,"data":{"info":[]}}))
            .unwrap()
            .is_empty());
        let tracks = kugou_result(
            &json!({"status":1,"data":{"info":[{"hash":"test-id","songname":"雨爱"}]}}),
        )
        .unwrap();
        assert_eq!(tracks[0].name, "雨爱");
    }

    #[test]
    #[ignore = "online metadata only, requires Kugou HTTPS access"]
    fn live_kugou_metadata() {
        let client = crate::net::redirects().unwrap();
        let d = handle_search(
            &client,
            &json!({"keyword":"雨爱","platforms":["kugou"],"limit":15}),
        )
        .unwrap();
        let items = d["items"].as_array().unwrap();
        assert!(
            d["errors"].as_object().unwrap().is_empty(),
            "{}",
            d["errors"]
        );
        assert!(items.iter().any(|item| item["platform"] == "kugou"
            && item["name"].as_str().is_some_and(|s| s.contains("雨爱"))));
        println!(
            "Kugou successful, {} full-length metadata rows",
            items.len()
        );
    }

    #[test]
    fn source_trial_markers_survive_normalization() {
        let tracks = parse_netease_tracks(&json!({"result":{"songs":[
            {"id":3401,"name":"片段","dt":259000,"freeTrialInfo":{"start":0,"end":30}},
            {"id":3402,"name":"完整","dt":259000,"fee":1}
        ]}}));
        let body = annotate_rows(tracks.iter().map(Track::search_row).collect(), "", true);
        assert_eq!(body["hidden_trial"], 1);
        assert_eq!(body["items"][0]["id"], "3402");
    }

    #[test]
    fn 网易云搜索兼容新旧异形字段() {
        let d = json!({
            "result": {
                "songs": [
                    {
                        "id": 101,
                        "name": " 雨爱 ",
                        "ar": [{"name": "杨丞琳"}, {"name": ""}, "bad"],
                        "al": {"name": "雨爱", "picUrl": "http://p1.music.126.net/a.jpg"},
                        "dt": 260500,
                        "fee": 1
                    },
                    {
                        "id": "202",
                        "name": "旧格式",
                        "artists": [{"name": "某人"}],
                        "album": {"name": "旧专辑", "pic_str": "abc"},
                        "duration": 180000,
                        "fee": "8"
                    }
                ]
            }
        });
        let tracks = parse_netease_tracks(&d);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].track_id, "101");
        assert_eq!(tracks[0].name, "雨爱");
        assert_eq!(tracks[0].artists, vec!["杨丞琳"]);
        assert_eq!(tracks[0].duration_ms, 260_500);
        assert_eq!(tracks[0].cover_url, "https://p1.music.126.net/a.jpg");
        assert_eq!(tracks[0].extra["fee"], 1);
        assert_eq!(tracks[1].artists, vec!["某人"]);
        assert_eq!(tracks[1].duration_ms, 180_000);
        assert_eq!(tracks[1].cover_url, "https://p1.music.126.net/abc/abc.jpg");
        assert_eq!(tracks[1].extra["fee"], 8);
    }

    #[test]
    fn 酷狗搜索跳过空_hash_并转换秒与封面() {
        let d = json!({
            "data": {"info": [
                {"hash": "", "songname": "无 hash"},
                {
                    "hash": "ABC",
                    "songname": " 海阔天空 ",
                    "singername": "BEYOND",
                    "album_name": " 乐与怒 ",
                    "duration": 326,
                    "album_id": 88
                },
                {
                    "hash": "DEF",
                    "songname": "雨爱",
                    "singername": "杨丞琳",
                    "album_name": "雨爱",
                    "duration": 260,
                    "album_id": "2694607",
                    "trans_param": {
                        "union_cover": "http://imge.kugou.com/stdmusic/{size}/20250716/20250716140851912935.jpg"
                    }
                }
            ]}
        });
        let tracks = parse_kugou_tracks(&d);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].track_id, "ABC");
        assert_eq!(tracks[0].artist_text(), "BEYOND");
        assert_eq!(tracks[0].duration_ms, 326_000);
        assert_eq!(
            tracks[0].cover_url,
            "https://imge.kugou.com/stdmusic/480/88.jpg"
        );
        assert_eq!(tracks[0].extra["hash"], "ABC");
        assert!(tracks[0].extra["audio_id"].is_null());
        assert_eq!(
            tracks[1].cover_url,
            "https://imge.kugou.com/stdmusic/480/20250716/20250716140851912935.jpg"
        );
    }

    #[test]
    fn grouped_recordings_are_separate_and_do_not_overwrite_the_current_track() {
        let data = json!({"status":1,"data":{"info":[
            {"hash":"one","songname":"海风","singername":"原唱","duration":258,"privilege":10,"pay_type":3,
              "group":[
                {"hash":"one","songname":"海风","singername":"原唱","privilege":0,"pay_type":0},
                {"hash":"other","songname":"海风 (现场)","singername":"合唱团","duration":160,"privilege":"0","pay_type":"0","url":"https://example.invalid/never-store"},
                {"hash":"clip","songname":"海风","singername":"原唱","isTrial":1,"privilege":0,"pay_type":0},
                {"hash":"restricted","songname":"海风","singername":"原唱","privilege":10,"pay_type":3},
                {"hash":"unknown","songname":"海风","privilege":0,"pay_type":0}
              ]}
        ]}});
        let tracks = kugou_result(&data).unwrap();
        assert_eq!(tracks.len(), 1);
        let row = tracks[0].search_row();
        assert_eq!(row["id"], "one");
        assert_eq!(row["extra"]["listed_free"], false);
        let extra = crate::net::rows(&row["extra"]["editions"]);
        assert_eq!(extra.len(), 1);
        assert_eq!(extra[0]["artist"], "合唱团");
        assert_eq!(extra[0]["duration_ms"], 160000);
        assert!(!row.to_string().contains("never-store"));
    }

    #[test]
    fn 酷我搜索去掉_music_前缀并用短封面() {
        let d = json!({
            "abslist": [
                {"MUSICRID": "MUSIC_347230", "SONGNAME": "海阔天空",
                 "ARTIST": "Beyond", "ALBUM": "乐与怒", "DURATION": "326",
                 "web_albumpic_short": "120/64/a.jpg"},
                {"MUSICRID": "", "SONGNAME": "无效"}
            ]
        });
        let tracks = parse_kuwo_tracks(&d);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].track_id, "347230");
        assert_eq!(tracks[0].duration_ms, 326_000);
        assert_eq!(
            tracks[0].cover_url,
            "https://img1.kuwo.cn/star/albumcover/120/64/a.jpg"
        );
        assert_eq!(tracks[0].extra["rid"], "347230");
    }

    #[test]
    fn qq_搜索兼容_title_缺失与歌手异形() {
        let d = json!({
            "req": {
                "code": 0,
                "data": {
                    "body": {
                        "song": {
                            "list": [
                                {
                                    "mid": "M1",
                                    "title": " 告白气球 ",
                                    "singer": [{"name": "周杰伦"}, null, {"name": ""}],
                                    "album": {"name": "周杰伦的床边故事", "mid": "A1"},
                                    "interval": 215,
                                    "id": 999
                                },
                                {
                                    "mid": "M2",
                                    "name": "备用歌名",
                                    "singer": [],
                                    "interval": "180"
                                },
                                {"title": "缺 mid"},
                                "bad"
                            ]
                        }
                    }
                }
            }
        });
        let songs = object_or_empty(d.get("req"))
            .and_then(|r| r.get("data"))
            .and_then(|v| v.as_object())
            .and_then(|b| b.get("body"))
            .and_then(|v| v.as_object())
            .and_then(|b| b.get("song"))
            .and_then(|v| v.as_object())
            .and_then(|s| s.get("list"));
        let tracks = parse_qq_songs(songs);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].track_id, "M1");
        assert_eq!(tracks[0].name, "告白气球");
        assert_eq!(tracks[0].artists, vec!["周杰伦"]);
        assert_eq!(tracks[0].duration_ms, 215_000);
        assert_eq!(
            tracks[0].cover_url,
            "https://y.gtimg.cn/music/photo_new/T002R300x300M000A1.jpg"
        );
        assert_eq!(tracks[0].extra["song_id"], 999);
        assert_eq!(tracks[1].name, "备用歌名");
        assert_eq!(tracks[1].artist_text(), "未知歌手");
        assert_eq!(tracks[1].cover_url, "");
    }

    #[test]
    fn 平台失败时保留成功结果并给出_errors() {
        let outcome = search_all_with(&["netease".to_string(), "kugou".to_string()], |key| {
            if key == "netease" {
                let mut t = Track::new("netease");
                t.track_id = "1".into();
                t.name = "晴天".into();
                Ok(vec![t])
            } else {
                Err("模拟失败".to_string())
            }
        });
        assert_eq!(outcome.results.len(), 1);
        assert_eq!(outcome.results[0].0, "netease");
        assert_eq!(
            outcome.errors,
            vec![("kugou".to_string(), "模拟失败".to_string())]
        );
    }

    #[test]
    fn 空关键词与未知平台给出明确失败() {
        let empty = json!({"keyword": "   "});
        // 不触发网络：空关键词在请求前就被拒绝。
        let client = Client::builder().build().expect("测试客户端构建失败");
        let err = handle_search(&client, &empty).unwrap_err();
        assert!(err.to_string().contains("请输入歌名"));

        let err2 = search_provider(&client, "migu", "晴天", 5).unwrap_err();
        assert!(err2.to_string().contains("不支持的平台"));

        let outcome = search_all_with(&["nope".to_string()], |key| {
            Err(format!("不支持的平台：{}", key))
        });
        assert!(outcome.results.is_empty());
        assert_eq!(outcome.errors.len(), 1);
        assert!(outcome.errors[0].1.contains("不支持的平台"));
    }
}
