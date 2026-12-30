//! Verify each offer for the requested use. The chooser gets catalogue rows
//! and format labels only. Media URLs are never cached or queued here.
use super::{catalog, metadata, net, Client, Duration, Purpose, Result, Value};
use anyhow::{anyhow, ensure};
use serde_json::json;
use std::time::Instant;

const CHECK_WINDOW: Duration = Duration::from_secs(8);
const PER_PROVIDER: usize = 2;

#[derive(Clone, Debug, PartialEq)]
enum Offer {
    Offered(String),
    Clip,
    Unavailable,
    Rejected,
    Interrupted,
}

fn check(client: &Client, row: &Value, purpose: Purpose, timeout: Duration) -> Offer {
    // Android determines the actual duration before starting any selected song.
    match metadata(client, row, purpose, timeout) {
        Ok(source) if source.trial == Some(true) => Offer::Clip,
        Ok(source) => Offer::Offered(source.label),
        Err(error) => match error.to_string().as_str() {
            "平台只提供试听片段，未保存为完整歌曲" => Offer::Clip,
            "该版本暂不可用，请查看平台页面或其他版本"
            | "平台暂未返回可用的音源"
            | "平台未授予该版本播放权限"
            | "平台未授予此版本下载权限，可前往官方页面"
            | "该版本仅供试听或不可下载，请在平台内查看权限"
            | "平台未提供可识别的音频格式"
            | "QQ 音乐未提供可播放版本，请在官方页面查看"
            | "该音源需要在平台客户端内播放" => Offer::Unavailable,
            "平台没有接受音源请求"
            | "平台拒绝了该次请求，请在官方页面确认权限"
            | "服务器返回 HTTP 401"
            | "服务器返回 HTTP 403" => Offer::Rejected,
            _ => Offer::Interrupted,
        },
    }
}

fn checked(
    rows: &[Value],
    purpose: Purpose,
    quality: &str,
    inspect: impl Fn(&Value, Duration) -> Offer + Sync,
) -> Result<Vec<Value>> {
    let deadline = Instant::now() + CHECK_WINDOW;
    let inspect = &inspect;
    let mut selected = Vec::new();
    std::thread::scope(|scope| -> Result<()> {
        let mut workers = Vec::new();
        for provider in catalog::PLATFORM_KEYS {
            let entries: Vec<_> = rows
                .iter()
                .enumerate()
                .filter(|(_, r)| {
                    r["platform"] == provider
                        && r["trial"] != true
                        && r["bad_link"] != true
                        && (purpose != Purpose::Download || r["can_download"] != false)
                        && (provider != "kugou" || r["extra"]["listed_free"] != false)
                })
                .take(PER_PROVIDER)
                .collect();
            if entries.is_empty() {
                continue;
            }
            workers.push(std::thread::Builder::new().spawn_scoped(scope, move || {
                let mut keep = Vec::new();
                for (index, item) in entries {
                    let timeout = deadline.saturating_duration_since(Instant::now());
                    if timeout.is_zero() {
                        break;
                    }
                    let mut candidate = item.clone();
                    candidate["quality"] = json!(quality);
                    match inspect(&candidate, timeout) {
                        Offer::Offered(label) => keep.push((index, label)),
                        Offer::Rejected | Offer::Interrupted => break,
                        Offer::Unavailable | Offer::Clip => continue,
                    }
                }
                keep
            })?);
        }
        for worker in workers {
            selected.extend(worker.join().map_err(|_| anyhow!("检查版本时发生错误"))?);
        }
        Ok(())
    })?;
    selected.sort_unstable_by_key(|(i, _)| *i);
    Ok(selected
        .into_iter()
        .map(|(i, label)| {
            let mut row = rows[i].clone();
            row["source_label"] = json!(label);
            row
        })
        .collect())
}

pub(crate) fn version_choices(api: &Client, search: &Client, req: &Value) -> Result<Value> {
    let purpose = if req["playback"] == true {
        Purpose::Preview
    } else {
        Purpose::Download
    };
    let quality = net::string(req, "quality");
    super::Quality::parse(quality)?;
    let mut options = net::rows(&req["choices"]).to_vec();
    ensure!(
        options.len() <= 24 && !net::string(req, "name").is_empty(),
        "曲目已更新"
    );
    // A direct request may continue only with the selected recording. Other
    // providers always require a choice, even for matching artist and title.
    if purpose == Purpose::Download
        && req["prefer_selected"] == true
        && req["trial"] != true
        && req["can_download"] != false
        && matches!(check(api, req, purpose, CHECK_WINDOW), Offer::Offered(_))
    {
        return Ok(json!({"selected":true}));
    }
    if !options.iter().any(|r| r["platform"] != req["platform"]) {
        // Imported lists can lack the grouped recordings in a normal search.
        let other = catalog::request(
            search,
            "search_music",
            &json!({"keyword":req["name"],"limit":15}),
        )?;
        options.extend_from_slice(net::rows(&other["items"]));
    }
    let options = catalog::playback_alternatives(req, &options, 24);
    let items = checked(&options, purpose, quality, |item, timeout| {
        check(api, item, purpose, timeout)
    })?;
    Ok(json!({"count":items.len(),"items":items}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    #[test]
    #[ignore = "Opt-in public metadata check only. Never contacts any media address."]
    fn live_playback_info() -> Result<()> {
        let search = net::redirects()?;
        let api = net::client()?;
        let query = "雨爱";
        let page = catalog::request(
            &search,
            "search_music",
            &json!({"keyword":query,"limit":15}),
        )?;
        let rows = net::rows(&page["items"]);
        let mut inspected = 0;
        for provider in catalog::PLATFORM_KEYS {
            if let Some(row) = rows
                .iter()
                .find(|row| row["platform"] == provider && row["name"] == query)
            {
                let verdict = check(&api, row, Purpose::Preview, CHECK_WINDOW);
                println!(
                    "{provider} · {}s · {verdict:?}",
                    net::int(&row["duration_ms"]) / 1000
                );
                inspected += 1;
            } else {
                println!("{provider} · no matching row");
            }
        }
        ensure!(
            inspected == catalog::PLATFORM_KEYS.len(),
            "缺少匹配曲目，无法检查全部平台"
        );
        let current = rows
            .iter()
            .find(|r| r["platform"] == "kugou" && r["name"] == query)
            .unwrap();
        let choices = catalog::playback_alternatives(current, rows, 24);
        let req = json!({"platform":current["platform"],"name":current["name"],"id":current["id"],
            "artist":current["artist"],"duration_ms":current["duration_ms"],"playback":true,"choices":choices});
        let results = version_choices(&api, &search, &req)?;
        println!(
            "{} alternate(s) offered in metadata, no playback attempted",
            results["count"]
        );
        for item in net::rows(&results["items"]) {
            assert_ne!(
                (item["platform"].clone(), item["id"].clone()),
                (current["platform"].clone(), current["id"].clone())
            );
            assert_ne!(item["trial"], true);
            println!(
                "alternate {:?} · title_match={} artist_match={} seconds={}",
                item["platform"],
                item["name"] == current["name"],
                item["artist"] == current["artist"],
                net::int(&item["duration_ms"]) / 1000
            );
        }
        let qq = rows
            .iter()
            .find(|r| r["platform"] == "qq" && r["name"] == query && r["artist"] == "杨丞琳")
            .ok_or_else(|| anyhow!("本次目录没有返回指定的 QQ 音乐原唱曲目"))?;
        let mut download = qq.clone();
        download["quality"] = json!("320");
        download["choices"] = json!(catalog::playback_alternatives(qq, rows, 24));
        for purpose in [Purpose::Preview, Purpose::Download] {
            println!(
                "QQ exact artist and title · {purpose:?} · {:?}",
                check(&api, &download, purpose, CHECK_WINDOW)
            );
            download["playback"] = json!(purpose == Purpose::Preview);
            let checked = version_choices(&api, &search, &download)?;
            let list = net::rows(&checked["items"]);
            println!(
                "QQ picker · {purpose:?} · {} offer(s) · no audio requested",
                list.len()
            );
            for r in list {
                assert!(r.get("url").is_none() && r["trial"] != true);
                assert!(r["platform"] != qq["platform"] || r["id"] != qq["id"]);
                println!(
                    "  {} · title_match={} artist_match={} album_match={} {}ms {}",
                    net::string(r, "platform"),
                    r["name"] == qq["name"],
                    r["artist"] == qq["artist"],
                    r["album"] == qq["album"],
                    net::int(&r["duration_ms"]),
                    net::string(r, "source_label")
                );
            }
        }
        Ok(())
    }
    #[test]
    fn only_offers_stay_in_order_and_a_refusal_stops_one_provider() {
        let row = |p: &str, id: &str| json!({"platform":p,"id":id,"name":"海风"});
        let fixtures = vec![
            row("kugou", "denied"),
            row("kuwo", "rejected"),
            row("qq", "clip"),
            row("kugou", "offered"),
            row("kuwo", "do-not-retry"),
            row("qq", "other"),
            row("kugou", "over-budget"),
            row("netease", "interrupted"),
            row("netease", "no-retry"),
            row("invalid", "unknown"),
        ];
        let log = Mutex::new(Vec::<String>::new());
        let results = checked(&fixtures, Purpose::Preview, "320", |t, budget| {
            assert!(budget <= CHECK_WINDOW);
            let id = net::string(t, "id");
            log.lock().unwrap().push(id.into());
            match id {
                "offered" | "other" => Offer::Offered("M4A".into()),
                "denied" => Offer::Unavailable,
                "rejected" => Offer::Rejected,
                "clip" => Offer::Clip,
                "interrupted" => Offer::Interrupted,
                _ => panic!("unexpected choice {id}"),
            }
        })
        .unwrap();
        let mut expected = vec![fixtures[3].clone(), fixtures[5].clone()];
        for row in &mut expected {
            row["source_label"] = json!("M4A");
        }
        assert_eq!(results, expected);
        assert_eq!(log.into_inner().unwrap().len(), 6);
    }
    #[test]
    fn download_picker_checks_quality_and_does_not_convert_playback_into_permission() {
        let input = vec![
            json!({"id":"stream-only","platform":"qq","can_download":false}),
            json!({"id":"no-grant","platform":"qq","can_download":true}),
            json!({"id":"permitted","platform":"qq","can_download":true}),
            json!({"id":"sample","platform":"kuwo","trial":true}),
        ];
        let out = checked(&input, Purpose::Download, "lossless", |row, _| {
            assert_eq!(row["quality"], "lossless");
            match net::string(row, "id") {
                "no-grant" => Offer::Unavailable,
                "permitted" => Offer::Offered("FLAC".into()),
                _ => panic!("restricted row"),
            }
        })
        .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["id"], "permitted");
        assert_eq!(out[0]["source_label"], "FLAC");
        assert!(out[0].get("url").is_none());
        assert!(input[2].get("quality").is_none());
    }
}
