//! Cross-provider alternatives. Only a user selection can start playback or a download.

use anyhow::{anyhow, Result};
use reqwest::blocking::Client;
use serde_json::{json, Value};
use std::collections::HashSet;

use super::model::{annotate_rows, is_truthy, name_key, Track};
use super::search::handle_search;
use crate::net::{rows, string};

fn version_keyword(name: &str, artist: &str) -> String {
    let track = {
        let mut t = Track::new("netease");
        t.name = name.to_string();
        if !artist.is_empty() {
            t.artists = vec![artist.to_string()];
        }
        t
    };
    format!("{} {}", track.name, track.artist_text())
        .trim()
        .to_string()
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

pub(crate) fn alternatives(current: &Value, candidates: &[Value], limit: usize) -> Vec<Value> {
    let name = name_key(string(current, "name"));
    let artist = string(current, "artist");
    let mut seen = HashSet::new();
    let mut matches: Vec<_> = candidates
        .iter()
        .filter(|row| {
            let id = string(row, "id");
            let platform = string(row, "platform");
            !name.is_empty()
                && !id.is_empty()
                && !platform.is_empty()
                && row["trial"] != true
                && row["bad_link"] != true
                && (current["id"] != row["id"] || current["platform"] != row["platform"])
                && name_key(string(row, "name")) == name
                && seen.insert((platform.to_owned(), id.to_owned()))
        })
        .collect();
    // Do not choose a cover, live or instrumental performance automatically.
    matches.sort_by_key(|row| {
        (
            !string(row, "artist").eq_ignore_ascii_case(artist),
            !string(row, "name").eq_ignore_ascii_case(string(current, "name")),
            row["full"] != true,
            row["platform"] == current["platform"],
            crate::net::int(&current["duration_ms"]).abs_diff(crate::net::int(&row["duration_ms"])),
        )
    });
    matches.into_iter().take(limit).cloned().collect()
}

/// The playback picker includes named releases grouped under a search hit.
/// The ordinary catalogue and download picker retain their original rows.
pub(crate) fn playback_alternatives(
    current: &Value,
    candidates: &[Value],
    limit: usize,
) -> Vec<Value> {
    let mut releases = Vec::new();
    for row in candidates.iter().chain(std::iter::once(current)) {
        if row["platform"] == "kugou" {
            releases.extend(
                rows(&row["extra"]["editions"])
                    .iter()
                    .filter(|r| {
                        r["platform"] == "kugou"
                            && r["extra"]["listed_free"] == true
                            && !string(r, "artist").is_empty()
                    })
                    .cloned(),
            );
            if row["extra"]["listed_free"] == false {
                continue;
            }
        }
        if row["bad_link"] == true || row["trial"] == true {
            continue;
        }
        let mut item = row.clone();
        if let Some(extra) = item.get_mut("extra").and_then(Value::as_object_mut) {
            extra.remove("editions");
        }
        releases.push(item);
    }
    let normalized = annotate_rows(releases, string(current, "name"), true);
    alternatives(current, rows(&normalized["items"]), limit)
}

pub(crate) fn handle_versions(client: &Client, req: &Value) -> Result<Value> {
    let name = req
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let artist = req
        .get("artist")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if name.is_empty() {
        return Err(anyhow!("缺少歌名"));
    }
    let limit = action_limit(req.get("limit"), 8)?.clamp(1, 30);
    // A title-only search also returns catalogue groups and other artists.
    // Only an explicit selection can change the current recording.
    let play = req["playback"] == true;
    let kw = if play || artist.trim().is_empty() || artist == "未知歌手" {
        name
    } else {
        version_keyword(&name, &artist)
    };
    let result = handle_search(client, &json!({"keyword":kw,"limit":limit}))?;
    let items = if play {
        playback_alternatives(req, rows(&result["items"]), limit as usize)
    } else {
        alternatives(req, rows(&result["items"]), limit as usize)
    };
    Ok(json!({"count":items.len(),"items":items,"errors":result["errors"]}))
}

#[cfg(test)]
mod tests {
    use super::super::model::{annotate_rows, platform_name};
    use super::*;

    #[test]
    fn alternatives_are_ranked_not_substituted_and_exclude_current_and_snippets() {
        let current = json!({"name":"雨爱","artist":"杨丞琳","id":"1","platform":"kugou"});
        let candidates = vec![
            current.clone(),
            json!({"name":"雨爱","artist":"其他","id":"9","platform":"netease"}),
            json!({"name":"雨爱 (Live)","artist":"杨丞琳","id":"2","platform":"kuwo"}),
            json!({"name":"雨爱","artist":"杨丞琳","id":"1","platform":"qq"}),
            json!({"name":"雨爱","artist":"杨丞琳","id":"1","platform":"qq"}),
            json!({"name":"雨爱","artist":"杨丞琳","id":"3","platform":"kuwo","trial":true}),
            json!({"name":"下雨爱听歌","artist":"杨丞琳","id":"4","platform":"qq"}),
        ];
        let items = alternatives(&current, &candidates, 10);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0]["platform"], "qq");
        assert_eq!(items[1]["platform"], "kuwo");
        assert_eq!(items[2]["artist"], "其他");
    }

    #[test]
    fn grouped_choices_filter_snippets_restrictions_and_duplicates_without_changing_downloads() {
        let mut current = json!({"name":"海风","artist":"原唱","id":"lead","platform":"kugou","extra":{"listed_free":false}});
        let entry = |id: &str, title: &str, artist: &str, duration: i64| {
            json!({"name":title,"artist":artist,"id":id,
            "platform":"kugou","duration_ms":duration,"extra":{"listed_free":true}})
        };
        let grouped = entry("v1", "海风", "原唱", 251000);
        current["extra"]["editions"] = json!([
            grouped,
            grouped,
            entry("x", "海风", "原唱", 30000),
            entry("y", "海风 (试听版)", "原唱", 230000),
            entry("z", "别的歌", "原唱", 239000)
        ]);
        let mut restricted = entry("p", "海风", "另一位", 152000);
        restricted["extra"]["listed_free"] = json!(false);
        let items = vec![
            current.clone(),
            entry("v2", "海风 (现场)", "另一位", 149000),
            restricted,
        ];
        let choices = playback_alternatives(&current, &items, 12);
        assert_eq!(choices.len(), 2);
        assert_eq!(choices[0]["id"], "v1");
        assert_eq!(choices[1]["artist"], "另一位");
        assert!(alternatives(&current, &items, 12)
            .iter()
            .all(|i| i["id"] != "v1"));
    }

    #[test]
    fn 版本搜索关键词在缺歌手时使用未知歌手() {
        assert_eq!(version_keyword("晴天", "周杰伦"), "晴天 周杰伦");
        assert_eq!(version_keyword("晴天", ""), "晴天 未知歌手");
        assert_eq!(version_keyword(" 晴天 ", " "), "晴天");
    }

    #[test]
    fn 缺少歌名时明确报错() {
        let client = Client::builder().build().expect("测试客户端构建失败");
        let err = handle_versions(&client, &json!({"name": ""})).unwrap_err();
        assert!(err.to_string().contains("缺少歌名"));
        let err2 = handle_versions(&client, &json!({})).unwrap_err();
        assert!(err2.to_string().contains("缺少歌名"));
    }

    #[test]
    fn 版本结果行保留搜索同构字段() {
        let mut t = Track::new("netease");
        t.track_id = "9".into();
        t.name = "晴天".into();
        t.artists = vec!["周杰伦".into()];
        t.album = "叶惠美".into();
        t.duration_ms = 269_000;
        t.cover_url = "https://img/a.jpg".into();
        t.extra = json!({"fee": 1});
        let row = json!({
            "platform": "netease",
            "platform_name": platform_name("netease"),
            "id": t.track_id,
            "name": t.name,
            "artist": t.artist_text(),
            "album": t.album,
            "duration": t.duration_text(),
            "duration_ms": t.duration_ms,
            "cover": t.cover_url,
            "can_download": t.can_download(),
        });
        let body = annotate_rows(vec![row], "晴天", true);
        assert_eq!(body["count"], 1);
        assert_eq!(body["items"][0]["id"], "9");
        assert_eq!(body["items"][0]["duration"], "4:29");
        // 版本行不携带 extra 字段，与原 bridge 形状一致。
        assert!(body["items"][0].get("extra").is_none());
    }
}
