//! Check provider metadata only. No audio request, no URLs kept and no separate
//! worker per result. Missing metadata is still checked by the playback gate.
use super::model::{int_value, recently_checked, record_playback, trial_flag};
use crate::{music, net};
use anyhow::{Context, Result};
use reqwest::{blocking::Client, header::REFERER};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

const BATCH: usize = 50;
const BUDGET: Duration = Duration::from_millis(3500);
const SOURCE: &str = "netease";

fn verdicts(reply: &Value, requested: &BTreeMap<u64, i64>) -> Result<Vec<(u64, bool, f64)>> {
    let items = reply["data"].as_array().context("音源未返回时长信息")?;
    let mut facts = Vec::new();
    for row in items {
        let Some(obj) = row.as_object() else { continue };
        let id = int_value(obj.get("id"));
        let Ok(id) = u64::try_from(id) else { continue };
        let Some(expected) = requested.get(&id) else {
            continue;
        };
        let code = net::int(&row["code"]);
        let seconds = int_value(obj.get("time")).max(0) as f64 / 1000.;
        let trial =
            code == -110 || trial_flag(obj) || music::is_short(*expected as f64 / 1000., seconds);
        if trial || (seconds > 0. && matches!(code, 0 | 200)) {
            facts.push((id, trial, seconds));
        }
    }
    Ok(facts)
}

pub(super) fn check_netease<'a>(client: &Client, tracks: impl Iterator<Item = (&'a str, i64)>) {
    let start = Instant::now();
    let requested: BTreeMap<_, _> = tracks
        .filter_map(|(key, ms)| {
            let id = key.parse::<u64>().ok()?;
            (id > 0 && !recently_checked(SOURCE, key)).then_some((id, ms))
        })
        .collect();
    let ids: Vec<_> = requested.keys().copied().collect();
    for batch in ids.chunks(BATCH) {
        let time = BUDGET.saturating_sub(start.elapsed());
        if time < Duration::from_millis(100) {
            break;
        }
        let params = batch
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let request = client
            .get("https://music.163.com/api/song/enhance/player/url")
            .header(REFERER, "https://music.163.com/")
            .query(&[("ids", format!("[{params}]")), ("br", "320000".into())])
            .timeout(time);
        match net::json(request).and_then(|data| verdicts(&data, &requested)) {
            Ok(facts) => {
                for (id, trial, seconds) in facts {
                    // Only media preparation establishes a confirmed full recording.
                    // A nominally full response must not move a track to the top.
                    record_playback(
                        SOURCE,
                        &id.to_string(),
                        if trial { seconds } else { 0. },
                        trial.then_some(true),
                        false,
                    );
                }
            }
            Err(e) => {
                eprintln!("音源时长预检未完成，将在播放前核实 {e}");
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checks_duration_by_id_without_exposing_addresses_or_using_fee_as_a_proxy() {
        let wanted = BTreeMap::from([(253, 259000), (201, 192000), (303, 217000), (304, 142000)]);
        let facts = verdicts(
            &json!({"data":[
                {"id":"303","time":217000,"code":200,"fee":1,"freeTrialInfo":null},
                {"id":253,"time":30000,"code":200},
                {"id":201,"time":192000,"freeTrialInfo":{"start":45,"end":75}},
                {"id":304,"code":404,"time":0},
                {"id":888,"time":30000,"trial":true}
            ]}),
            &wanted,
        )
        .unwrap();
        assert_eq!(
            facts,
            [(303, false, 217.), (253, true, 30.), (201, true, 192.)]
        );
        assert!(verdicts(&json!({"code":503}), &wanted).is_err());
    }
}
