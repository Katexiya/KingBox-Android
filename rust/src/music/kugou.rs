//! Kugou playback/download recovery:
//! 1. Official `playInfo` (with `backup_url` promotion on free tracks).
//! 2. Same-artist playable alternate hash recovery (from legacy `KugouProvider`).
//! 3. Exact same-title + same-artist + same-duration Kuwo third-party fallback
//!    (`nxinxz-kw`) when Kugou marks every same-artist hash as paid.
use super::{decode, kuwo, net, rows, string, Quality, Purpose, Source, Value};
use crate::history::id_text;
use anyhow::{anyhow, bail, ensure, Context, Result};
use reqwest::{blocking::Client, header::REFERER};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

const PLAY_INFO: &str = "https://m.kugou.com/app/i/getSongInfo.php";
const KG_SEARCH: &str = "https://mobiles.kugou.com/api/v3/search/song";
const KW_SEARCH: &str = "https://www.kuwo.cn/search/searchMusicBykeyWord";
const ALT_MIN_SEC: f64 = 100.0;
const ALT_PROBE_MAX: usize = 4;

fn norm_text(input: &str) -> String {
    input
        .trim()
        .to_lowercase()
        .replace(['（', '【', '['], "(")
        .replace(['）', '】', ']'], ")")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

fn strip_parens(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut depth = 0usize;
    for ch in input.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

fn has_variant_tag(norm_title: &str) -> bool {
    [
        "dj",
        "live",
        "remix",
        "cover",
        "伴奏",
        "翻唱",
        "纯音乐",
        "钢琴",
        "吉他",
        "片段",
        "铃声",
        "串烧",
        "变速",
        "降调",
        "升调",
    ]
    .iter()
    .any(|tag| norm_title.contains(tag))
}

fn exact_title_matches(candidate: &str, wanted: &str) -> bool {
    let cand = norm_text(candidate);
    let want = norm_text(wanted);
    if cand.is_empty() || want.is_empty() {
        return false;
    }
    if cand == want {
        return true;
    }
    if has_variant_tag(&cand) && !has_variant_tag(&want) {
        return false;
    }
    let cand_base = strip_parens(&cand);
    let want_base = strip_parens(&want);
    !want_base.is_empty() && cand_base == want_base
}

fn artist_tokens(input: &str) -> Vec<String> {
    input
        .split(['/', '、', ',', '，', '&', '+'])
        .map(norm_text)
        .map(|s| strip_parens(&s))
        .filter(|s| !s.is_empty() && s != "未知歌手")
        .collect()
}

fn artist_matches(candidate: &str, wanted: &str) -> bool {
    let want = artist_tokens(wanted);
    let cand = artist_tokens(candidate);
    if want.is_empty() || cand.is_empty() {
        return false;
    }
    want.iter()
        .any(|w| cand.iter().any(|c| c == w || c.contains(w) || w.contains(c)))
}

fn duration_compatible(candidate_sec: f64, expected_sec: f64, tolerance_sec: f64) -> bool {
    if candidate_sec <= 0.0 || expected_sec <= 0.0 {
        return true;
    }
    (candidate_sec - expected_sec).abs() <= tolerance_sec
}

pub(super) fn promote_backup_url(raw: &mut Value) {
    let restricted = net::int(&raw["privilege"]) == 10
        || net::int(&raw["pay_type"]) == 3
        || raw
            .get("status")
            .is_some_and(|s| s != 1 && s != "1" && s != true);
    if restricted || !string(raw, "url").is_empty() {
        return;
    }
    if let Some(backup) = rows(&raw["backup_url"])
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|u| !u.is_empty())
        .map(str::to_owned)
    {
        if let Some(obj) = raw.as_object_mut() {
            obj.insert("url".into(), Value::String(backup));
        }
    }
}

pub(super) fn play_info(client: &Client, hash: &str, timeout: Duration) -> Result<Value> {
    let response = net::send(
        client
            .get(PLAY_INFO)
            .query(&[("cmd", "playInfo"), ("hash", hash)])
            .header(REFERER, "https://www.kugou.com/")
            .header("Accept", "application/json")
            .timeout(timeout),
    )?;
    let mut raw: Value = serde_json::from_slice(&net::read_response(response, 512 * 1024)?)
        .context("平台返回的数据格式有误，请检查网络或登录状态")?;
    promote_backup_url(&mut raw);
    Ok(raw)
}

fn collect_alt_hashes(
    req: &Value,
    search_items: &[Value],
    self_hash: &str,
    name: &str,
    artist: &str,
    expected_sec: f64,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    seen.insert(self_hash.to_ascii_lowercase());

    let mut push_if_valid = |hash: &str,
                             cand_name: &str,
                             cand_artist: &str,
                             cand_sec: f64,
                             priv_val: i64,
                             pay_val: i64| {
        if hash.is_empty()
            || priv_val == 10
            || pay_val == 3
            || !exact_title_matches(cand_name, name)
            || !artist_matches(cand_artist, artist)
        {
            return;
        }
        if cand_sec > 0.0
            && (cand_sec < ALT_MIN_SEC || !duration_compatible(cand_sec, expected_sec, 20.0))
        {
            return;
        }
        if seen.insert(hash.to_ascii_lowercase()) {
            out.push(hash.to_owned());
        }
    };

    for row in rows(&req["extra"]["editions"]) {
        let hash = id_text(&row["id"]);
        let dur = net::int(&row["duration_ms"]) as f64 / 1000.0;
        push_if_valid(
            &hash,
            string(row, "name"),
            string(row, "artist"),
            dur,
            0,
            0,
        );
    }

    for item in search_items {
        let hash = id_text(&item["hash"]);
        let dur = net::int(&item["duration"]) as f64;
        push_if_valid(
            &hash,
            string(item, "songname"),
            string(item, "singername"),
            dur,
            net::int(&item["privilege"]),
            net::int(&item["pay_type"]),
        );
        for g in rows(&item["group"]) {
            let ghash = id_text(&g["hash"]);
            let gdur = net::int(&g["duration"]) as f64;
            push_if_valid(
                &ghash,
                string(g, "songname"),
                string(g, "singername"),
                gdur,
                net::int(&g["privilege"]),
                net::int(&g["pay_type"]),
            );
        }
    }

    out.truncate(ALT_PROBE_MAX);
    out
}

fn select_kuwo_rid(
    items: &[Value],
    wanted_name: &str,
    wanted_artist: &str,
    expected_sec: f64,
) -> Option<String> {
    let mut best: Option<(i32, f64, String)> = None;
    for item in items {
        let rid = id_text(&item["MUSICRID"]).replace("MUSIC_", "");
        if rid.is_empty() {
            continue;
        }
        let cand_name = string(item, "SONGNAME");
        let cand_artist = string(item, "ARTIST");
        if !exact_title_matches(cand_name, wanted_name)
            || !artist_matches(cand_artist, wanted_artist)
        {
            continue;
        }
        let cand_sec = net::int(&item["DURATION"]) as f64;
        if !duration_compatible(cand_sec, expected_sec, 15.0) {
            continue;
        }
        let exact_title_rank = if norm_text(cand_name) == norm_text(wanted_name) {
            0
        } else {
            1
        };
        let diff = if expected_sec > 0.0 && cand_sec > 0.0 {
            (cand_sec - expected_sec).abs()
        } else {
            0.0
        };
        let replace = match &best {
            None => true,
            Some((best_rank, best_diff, _)) => {
                (exact_title_rank, diff) < (*best_rank, *best_diff)
            }
        };
        if replace {
            best = Some((exact_title_rank, diff, rid));
        }
    }
    best.map(|(_, _, rid)| rid)
}

fn search_kugou_alts(client: &Client, name: &str, timeout: Duration) -> Vec<Value> {
    let Ok(resp) = net::send(
        client
            .get(KG_SEARCH)
            .query(&[
                ("format", "json"),
                ("keyword", name),
                ("page", "1"),
                ("pagesize", "20"),
                ("showtype", "1"),
            ])
            .header(REFERER, "https://www.kugou.com/")
            .timeout(timeout),
    ) else {
        return Vec::new();
    };
    let Ok(bytes) = net::read_response(resp, 512 * 1024) else {
        return Vec::new();
    };
    let Ok(json) = serde_json::from_slice::<Value>(&bytes) else {
        return Vec::new();
    };
    rows(&json["data"]["info"]).to_vec()
}

fn search_kuwo_match(
    client: &Client,
    name: &str,
    artist: &str,
    expected_sec: f64,
    timeout: Duration,
) -> Result<String> {
    let keyword = format!("{name} {artist}");
    let resp = net::send(
        client
            .get(KW_SEARCH)
            .query(&[
                ("vipver", "1"),
                ("client", "kt"),
                ("ft", "music"),
                ("cluster", "0"),
                ("strategy", "2012"),
                ("encoding", "utf8"),
                ("rformat", "json"),
                ("mobi", "1"),
                ("issubtitle", "1"),
                ("show_copyright_off", "1"),
                ("pn", "0"),
                ("rn", "8"),
                ("all", keyword.as_str()),
            ])
            .header(REFERER, "https://www.kuwo.cn/")
            .timeout(timeout),
    )?;
    let bytes = net::read_response(resp, 512 * 1024)?;
    let text = String::from_utf8_lossy(&bytes).replace('\'', "\"");
    let json: Value = serde_json::from_slice(&bytes)
        .or_else(|_| serde_json::from_str(&text))
        .context("酷我搜索返回格式异常")?;
    select_kuwo_rid(rows(&json["abslist"]), name, artist, expected_sec)
        .ok_or_else(|| anyhow!("未找到同歌手同名可播版本"))
}

pub(super) fn resolve_via_kuwo(
    client: &Client,
    req: &Value,
    quality: Quality,
    purpose: Purpose,
    expected_sec: f64,
    timeout: Duration,
) -> Result<Source> {
    let name = string(req, "name");
    let artist = string(req, "artist");
    ensure!(
        !name.is_empty() && !artist_tokens(artist).is_empty(),
        "平台未授予该版本播放权限"
    );
    let deadline = Instant::now() + timeout;
    let search_budget = timeout.min(Duration::from_secs(3));
    let rid = search_kuwo_match(client, name, artist, expected_sec, search_budget)?;
    let left = deadline.saturating_duration_since(Instant::now());
    ensure!(!left.is_zero(), "网络请求超时");
    kuwo::resolve_third_party(client, &rid, quality.level(), purpose, left)
}

pub(super) fn recover(
    client: &Client,
    req: &Value,
    quality: Quality,
    purpose: Purpose,
    expected_sec: f64,
    timeout: Duration,
) -> Result<Source> {
    let name = string(req, "name");
    let artist = string(req, "artist");
    ensure!(
        !name.is_empty() && !artist_tokens(artist).is_empty(),
        "平台未授予该版本播放权限"
    );
    let self_hash = id_text(&req["id"]);
    let deadline = Instant::now() + timeout;

    // 1) Try same-artist playable Kugou hashes (bundled editions first, then search).
    let mut alts = collect_alt_hashes(req, &[], &self_hash, name, artist, expected_sec);
    if alts.is_empty() {
        let search_budget = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_secs(2));
        if !search_budget.is_zero() {
            let items = search_kugou_alts(client, name, search_budget);
            alts = collect_alt_hashes(req, &items, &self_hash, name, artist, expected_sec);
        }
    }
    for hash in alts {
        let left = deadline.saturating_duration_since(Instant::now());
        if left <= Duration::from_secs(2) {
            break;
        }
        let step = left.min(Duration::from_secs(2));
        if let Ok(raw) = play_info(client, &hash, step) {
            if let Ok(source) = decode("kugou", &raw, purpose, expected_sec) {
                if source.trial != Some(true)
                    && (source.seconds <= 0.0 || source.seconds >= ALT_MIN_SEC)
                {
                    return Ok(source);
                }
            }
        }
    }

    // 2) Exact same-song fallback through Kuwo third-party resolver (`nxinxz-kw`).
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        bail!("网络请求超时");
    }
    resolve_via_kuwo(client, req, quality, purpose, expected_sec, left)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn backup_url_is_promoted_only_for_unrestricted_kugou_replies() {
        let mut free = json!({
            "status": 1,
            "privilege": 0,
            "pay_type": 0,
            "url": "",
            "backup_url": ["https://sharefs.tx.kugou.com/song.mp3"]
        });
        promote_backup_url(&mut free);
        assert_eq!(free["url"], "https://sharefs.tx.kugou.com/song.mp3");

        let mut paid = json!({
            "status": 0,
            "privilege": 10,
            "pay_type": 3,
            "url": "",
            "backup_url": ["https://sharefs.tx.kugou.com/song.mp3"]
        });
        promote_backup_url(&mut paid);
        assert_eq!(paid["url"], "");
    }

    #[test]
    fn kuwo_cross_match_requires_same_title_artist_and_duration() {
        let items = vec![
            json!({"MUSICRID": "MUSIC_1", "SONGNAME": "晴天 (DJ版)", "ARTIST": "周杰伦", "DURATION": "269"}),
            json!({"MUSICRID": "MUSIC_2", "SONGNAME": "晴天", "ARTIST": "蓝心羽", "DURATION": "176"}),
            json!({"MUSICRID": "MUSIC_3", "SONGNAME": "晴天", "ARTIST": "周杰伦", "DURATION": "120"}),
            json!({"MUSICRID": "MUSIC_228908", "SONGNAME": "晴天", "ARTIST": "周杰伦", "DURATION": "269"}),
            json!({"MUSICRID": "MUSIC_80456317", "SONGNAME": "晴天 (Live)", "ARTIST": "周杰伦", "DURATION": "249"}),
        ];
        assert_eq!(
            select_kuwo_rid(&items, "晴天", "周杰伦", 269.0).as_deref(),
            Some("228908")
        );
        assert_eq!(select_kuwo_rid(&items, "晴天", "未知歌手", 269.0), None);
        assert_eq!(select_kuwo_rid(&items, "七里香", "周杰伦", 299.0), None);
    }

    #[test]
    fn kugou_alt_collector_keeps_only_same_artist_free_candidates() {
        let req = json!({"id": "SELF", "name": "海阔天空", "artist": "BEYOND", "duration_ms": 326000});
        let search = vec![
            json!({"hash": "SELF", "songname": "海阔天空", "singername": "BEYOND", "duration": 326, "privilege": 10, "pay_type": 3, "group": [
                {"hash": "PAID1", "songname": "海阔天空", "singername": "BEYOND", "duration": 326, "privilege": 10, "pay_type": 3},
                {"hash": "FREE_ORIG", "songname": "海阔天空", "singername": "Beyond", "duration": 322, "privilege": 0, "pay_type": 0}
            ]}),
            json!({"hash": "COVER", "songname": "海阔天空", "singername": "翻唱歌手", "duration": 320, "privilege": 0, "pay_type": 0}),
            json!({"hash": "SHORT", "songname": "海阔天空", "singername": "BEYOND", "duration": 45, "privilege": 0, "pay_type": 0}),
        ];
        assert_eq!(
            collect_alt_hashes(&req, &search, "SELF", "海阔天空", "BEYOND", 326.0),
            vec!["FREE_ORIG".to_owned()]
        );
    }
}
