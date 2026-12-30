//! QQ Music catalogue only. The main search and the public song suggestions
//! have separate schemas. Neither is evidence that a recording is playable.
use super::{
    http::{get_text, percent_encode},
    model::Track,
    search::parse_qq_songs,
};
use anyhow::{anyhow, ensure, Context, Result};
use reqwest::blocking::Client;
use serde_json::{json, Map, Value};
use std::collections::HashSet;

const HOME: &str = "https://y.qq.com/";
const SUGGEST_LIMIT: usize = 6;
// At most one search, one suggestion request, and one *batch* for details.
const STEP_SECS: u64 = 2;

fn query(payload: Value) -> String {
    format!(
        "https://u.y.qq.com/cgi-bin/musicu.fcg?format=json&data={}",
        percent_encode(&payload.to_string(), true)
    )
}

fn success(reply: &Value) -> bool {
    reply["code"] == 0 || reply["code"] == "0"
}

fn primary(reply: &Value) -> Result<Vec<Track>> {
    ensure!(
        success(reply) && success(&reply["req"]),
        "QQ音乐暂未提供完整搜索"
    );
    let rows = &reply["req"]["data"]["body"]["song"]["list"];
    let list = rows.as_array().context("QQ音乐搜索结果格式已变化")?;
    let tracks = parse_qq_songs(Some(rows));
    ensure!(
        list.is_empty() || !tracks.is_empty(),
        "QQ音乐搜索结果缺少曲目编号"
    );
    Ok(tracks)
}

fn suggestions(reply: &Value, limit: usize) -> Result<Vec<Track>> {
    ensure!(success(reply), "QQ音乐未提供搜索联想");
    let rows = reply["data"]["song"]["itemlist"]
        .as_array()
        .context("QQ音乐联想结果格式已变化")?;
    let mut seen = HashSet::new();
    let items: Vec<_> = rows
        .iter()
        .filter_map(|row| {
            let mid = row["mid"].as_str()?;
            let name = row["name"].as_str()?.trim();
            if !(1..=96).contains(&mid.len())
                || !mid.bytes().all(|b| b.is_ascii_alphanumeric())
                || name.is_empty()
                || !seen.insert(mid)
            {
                return None;
            }
            Some(json!({"mid":mid,"name":name,"id":row["id"],"singer":[{"name":row["singer"]}]}))
        })
        .take(limit.min(SUGGEST_LIMIT))
        .collect();
    ensure!(
        rows.is_empty() || !items.is_empty(),
        "QQ音乐联想结果缺少曲目编号"
    );
    Ok(parse_qq_songs(Some(&Value::Array(items))))
}

fn enrich(items: &mut [Track], reply: &Value) {
    for (n, item) in items.iter_mut().enumerate() {
        let part = &reply[format!("song{n}")];
        let track = &part["data"]["track_info"];
        // A partial batch or a stale response must never substitute a different song.
        if success(reply) && success(part) && track["mid"] == item.track_id {
            if let Some(mut detail) = parse_qq_songs(Some(&Value::Array(vec![track.clone()]))).pop()
            {
                if !detail.name.is_empty() {
                    detail.trial |= item.trial;
                    *item = detail;
                }
            }
        }
        item.extra["suggested"] = json!(true);
    }
}

fn search_with(
    kw: &str,
    limit: i64,
    mut read: impl FnMut(&str) -> Result<Value>,
) -> Result<Vec<Track>> {
    let limit = limit.clamp(1, 100) as usize;
    let url = query(json!({"req":{
        "module":"music.search.SearchCgiService","method":"DoSearchForQQMusicDesktop",
        "param":{"query":kw,"num_per_page":limit,"page_num":1,"search_type":0}
    }}));
    let main = read(&url).and_then(|v| primary(&v));
    if main.as_ref().is_ok_and(|items| !items.is_empty()) {
        return main;
    }
    let url = format!(
        "https://c.y.qq.com/splcloud/fcgi-bin/smartbox_new.fcg?format=json&key={}",
        percent_encode(kw, false)
    );
    let mut items = match read(&url).and_then(|v| suggestions(&v, limit)) {
        Ok(rows) if !rows.is_empty() => rows,
        // Keep the difference between a valid empty catalogue and an outage.
        _ => return main,
    };
    let mut batch = Map::new();
    for (n, item) in items.iter().enumerate() {
        batch.insert(
            format!("song{n}"),
            json!({
                "module":"music.pf_song_detail_svr","method":"get_song_detail_yqq",
                "param":{"song_mid":item.track_id,"song_type":0}
            }),
        );
    }
    // The suggestions remain useful even when details cannot be fetched.
    let reply = read(&query(Value::Object(batch))).unwrap_or(Value::Null);
    enrich(&mut items, &reply);
    Ok(items)
}

pub(super) fn search(client: &Client, kw: &str, limit: i64) -> Result<Vec<Track>> {
    search_with(kw, limit, |url| {
        let text = get_text(client, url, Some(HOME), STEP_SECS, 0)?;
        serde_json::from_str(&text).map_err(|_| anyhow!("QQ音乐返回格式异常"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn good_search_needs_one_request() {
        let mut calls = 0;
        let tracks=search_with("演唱者", 15, |_|{
            calls+=1;
            Ok(json!({"code":0,"req":{"code":"0","data":{"body":{"song":{"list":[{"mid":"a","name":"主结果"}]}}}}}))
        }).unwrap();
        assert_eq!(calls, 1);
        assert_eq!(tracks[0].name, "主结果");
        assert!(tracks[0].extra.get("suggested").is_none());
    }
    #[test]
    fn business_failure_uses_distinct_suggestions_and_one_checked_batch() {
        let mut calls = 0;
        let tracks=search_with("A&B + 雨", 15, |url|{
            calls+=1;
            Ok(match calls {
                1=> json!({"code":0,"req":{"code":2001}}),
                2=> {
                    assert!(url.contains("key=A%26B%20%2B%20%E9%9B%A8"));
                    json!({"code":0,"data":{"song":{"itemlist":[
                        {"mid":"one","name":"甲","singer":"歌手甲"},
                        {"mid":"one","name":"甲"},{"mid":"?","name":"坏编号"},
                        {"mid":"two","name":"乙","singer":"歌手乙"}
                    ]}}})
                },
                3=> {
                    assert_eq!(url.matches("get_song_detail_yqq").count(),2);
                    json!({"code":0,
                     "song0":{"code":0,"data":{"track_info":{"mid":"one","title":"甲","interval":260,"album":{"name":"风景"}}}},
                     "song1":{"code":0,"data":{"track_info":{"mid":"wrong","title":"另一首"}}}})
                },
                _=>panic!("unexpected request"),
            })
        }).unwrap();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].duration_text(), "4:20");
        assert_eq!(tracks[0].album, "风景");
        assert_eq!(tracks[1].artist_text(), "歌手乙");
        assert_eq!(tracks[1].track_id, "two");
        assert_eq!(tracks[1].extra["suggested"], true);
    }
    #[test]
    fn distinguishes_empty_from_failure_and_keeps_suggestions_on_detail_timeout() {
        let empty = json!({"code":0,"req":{"code":0,"data":{"body":{"song":{"list":[]}}}}});
        assert!(search_with("词", 5, |_| Ok(empty.clone()))
            .unwrap()
            .is_empty());
        assert!(search_with("词", 5, |_| Err(anyhow!("Timeout"))).is_err());
        let tracks=search_with("词",1,|url| if url.contains("smartbox_new") {
            Ok(json!({"code":0,"data":{"song":{"itemlist":[{"mid":"aa","name":"甲"},{"mid":"bb","name":"乙"}]}}}))
        } else {Err(anyhow!("Timeout"))}).unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].name, "甲");
        assert_eq!(tracks[0].duration_ms, 0);
    }
}
