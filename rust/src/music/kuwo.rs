//! Kuwo third-party resolver restored from the legacy Python client
//! (`nxinxz-kw`), with automatic quality fallback when a tier returns an
//! encrypted container (`.mflac` / `.mgg` / `.kwm`).
use super::{decode_third_party, net, Purpose, Source, Value};
use anyhow::{anyhow, ensure, Context, Result};
use reqwest::{blocking::Client, header::REFERER};
use std::time::{Duration, Instant};

const THIRD_PARTY: &str = "http://music.nxinxz.com/kw.php";

// Matches the legacy `resolve_kuwo` fallback order: keep `hires` last because
// some Kuwo tracks return a different remix/3D recording on the `hires` tier.
const FALLBACK_LEVELS: [&str; 4] = ["exhigh", "standard", "lossless", "hires"];

enum FetchOutcome {
    Reply(Value),
    Unavailable(anyhow::Error),
}

fn level_order(requested: &str) -> Vec<&str> {
    let mut order = Vec::with_capacity(FALLBACK_LEVELS.len() + 1);
    if !requested.is_empty() {
        order.push(requested);
    }
    for level in FALLBACK_LEVELS {
        if level != requested {
            order.push(level);
        }
    }
    order
}

fn extract_reply(reply: &Value) -> Result<Value> {
    if let Some(code) = reply.get("code").filter(|c| !c.is_null()) {
        ensure!(
            matches!(code.as_i64(), Some(0 | 200))
                || matches!(code.as_str(), Some("0" | "200")),
            "平台暂未返回可用的音源"
        );
    }
    if reply["data"].is_object() {
        Ok(reply["data"].clone())
    } else if reply.is_object() {
        Ok(reply.clone())
    } else {
        Err(anyhow!("平台暂未返回可用的音源"))
    }
}

fn fetch_level(client: &Client, id: &str, level: &str, timeout: Duration) -> FetchOutcome {
    let response = match net::send(
        client
            .get(THIRD_PARTY)
            .query(&[("id", id), ("level", level), ("type", "json")])
            .header(REFERER, "https://www.kuwo.cn/")
            .header("Accept", "application/json")
            .timeout(timeout),
    ) {
        Ok(resp) => resp,
        Err(err) => return FetchOutcome::Unavailable(err),
    };
    let status = response.status();
    if status.is_server_error() {
        return FetchOutcome::Unavailable(anyhow!("服务器返回 HTTP {}", status.as_u16()));
    }
    let bytes = match net::read_response(response, 64 * 1024) {
        Ok(bytes) => bytes,
        Err(err) => return FetchOutcome::Unavailable(err),
    };
    match serde_json::from_slice::<Value>(&bytes)
        .context("平台返回的数据格式有误，请检查网络或登录状态")
    {
        Ok(reply) => FetchOutcome::Reply(reply),
        Err(err) => FetchOutcome::Unavailable(err),
    }
}

fn resolve_with(
    requested: &str,
    purpose: Purpose,
    timeout: Duration,
    mut fetch: impl FnMut(&str, Duration) -> FetchOutcome,
) -> Result<Source> {
    let deadline = Instant::now() + timeout;
    let mut last_error = anyhow!("平台暂未返回可用的音源");
    for level in level_order(requested) {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(anyhow!("网络请求超时"));
        }
        match fetch(level, left) {
            FetchOutcome::Unavailable(err) => return Err(err),
            FetchOutcome::Reply(reply) => match extract_reply(&reply)
                .and_then(|data| decode_third_party(&data, purpose))
            {
                Ok(source) => return Ok(source),
                Err(err) => last_error = err,
            },
        }
    }
    Err(last_error)
}

pub(super) fn resolve_third_party(
    client: &Client,
    id: &str,
    requested_level: &str,
    purpose: Purpose,
    timeout: Duration,
) -> Result<Source> {
    resolve_with(requested_level, purpose, timeout, |level, budget| {
        fetch_level(client, id, level, budget)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requested_tier_runs_first_and_hires_stays_last() {
        assert_eq!(
            level_order("lossless"),
            vec!["lossless", "exhigh", "standard", "hires"]
        );
        assert_eq!(
            level_order("exhigh"),
            vec!["exhigh", "standard", "lossless", "hires"]
        );
    }

    #[test]
    fn encrypted_lossless_falls_back_to_playable_tier() {
        let mut seen = Vec::new();
        let src = resolve_with("lossless", Purpose::Download, Duration::from_secs(5), |lv, _| {
            seen.push(lv.to_owned());
            match lv {
                "lossless" => FetchOutcome::Reply(json!({
                    "code": 200,
                    "data": {"url": "https://car-er.kuwo.cn/track.mflac"}
                })),
                "exhigh" => FetchOutcome::Reply(json!({
                    "code": 200,
                    "data": {"url": "http://car-er.kuwo.cn/track.mp3"}
                })),
                _ => panic!("unexpected fallback tier {lv}"),
            }
        })
        .unwrap();
        assert_eq!(seen, vec!["lossless", "exhigh"]);
        assert_eq!(src.url, "https://car-er.kuwo.cn/track.mp3");
        assert_eq!(src.ext, "mp3");
        assert_eq!(src.referer, "https://www.kuwo.cn/");
    }

    #[test]
    fn server_outage_stops_immediately_without_retrying_other_tiers() {
        let mut calls = 0;
        let err = resolve_with("exhigh", Purpose::Preview, Duration::from_secs(5), |_, _| {
            calls += 1;
            FetchOutcome::Unavailable(anyhow!("timeout"))
        })
        .unwrap_err();
        assert_eq!(calls, 1);
        assert!(err.to_string().contains("timeout"));
    }
}
