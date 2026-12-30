//! QQ Music visitor session. Only use the requested song's own permission
//! decision and the media hosts supplied in the same successful reply.
use super::{net, rows, Value};
use anyhow::{bail, ensure, Context, Result};
use rand::Rng;
use reqwest::{
    blocking::Client,
    header::{ACCEPT_ENCODING, REFERER},
};
use serde_json::json;
use std::{
    io::Read,
    sync::OnceLock,
    time::Duration,
};

pub(super) const MEDIA_HOSTS: &[&str] = &["qq.com", "gtimg.cn", "qqmusic.com", "gtimg.com"];

/// Fast HTTPS QQ Music resolver backed by Tencent EdgeOne CDN (returns
/// genuine QQ Music CDN M4A streams at 128k / 320k).
const XUNHUISI: &str = "https://api.xunhuisi.store/API/QQMusic/Song.php";

/// The legacy QQ resolver kept in the project history. It returns JSON with a
/// signed media address, but streams a long lyric field slowly after `url`.
const THIRD_PARTY: &str = "http://175.27.166.236/kgqq1/qq.php";

fn parse_xunhuisi(reply: &Value, id: &str) -> Result<Value> {
    ensure!(
        matches!(reply["code"].as_i64(), Some(200))
            || matches!(reply["code"].as_str(), Some("200")),
        "平台暂未返回可用的音源"
    );
    if let Some(link) = reply["link"].as_str().filter(|s| !s.trim().is_empty()) {
        ensure!(link.contains(id), "QQ 音乐返回的曲目与所选版本不符");
    }
    let music_url = reply["music_url"]
        .as_str()
        .or_else(|| reply["url"].as_str())
        .map(str::trim)
        .unwrap_or_default();
    ensure!(!music_url.is_empty(), "平台暂未返回可用的音源");
    Ok(json!({
        "rid": id,
        "url": music_url,
        "quality": reply["quality"].as_str().unwrap_or_default(),
    }))
}

pub(super) fn xunhuisi(
    client: &Client,
    id: &str,
    bitrate: &str,
    timeout: Duration,
) -> Result<Value> {
    let response = net::send(
        client
            .get(XUNHUISI)
            .query(&[("mid", id), ("type", "json"), ("br", bitrate)])
            .header(REFERER, "https://y.qq.com/")
            .header("Accept", "application/json")
            .timeout(timeout),
    )?;
    let bytes = net::read_response(response, 512 * 1024)?;
    let reply: Value = serde_json::from_slice(&bytes)
        .context("平台返回的数据格式有误，请检查网络或登录状态")?;
    parse_xunhuisi(&reply, id)
}

fn brace_depth(text: &str) -> usize {
    let mut depth = 0usize;
    let mut string = false;
    let mut escape = false;
    for ch in text.chars() {
        if string {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                string = false;
            }
            continue;
        }
        match ch {
            '"' => string = true,
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    depth
}

/// Parse a complete JSON reply, or the prefix ending at the first complete
/// `"url"` string. The resolver sends the address before the lyric and can
/// stall on the rest of the body.
fn prefix_reply(bytes: &[u8]) -> Option<Value> {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => std::str::from_utf8(&bytes[..err.valid_up_to()]).ok()?,
    };
    if let Ok(reply) = serde_json::from_str::<Value>(text) {
        return Some(reply);
    }
    let raw = text.as_bytes();
    let mut from = 0;
    while let Some(offset) = text[from..].find("\"url\"") {
        let key = from + offset;
        let mut i = key + 5;
        while i < raw.len() && raw[i].is_ascii_whitespace() {
            i += 1;
        }
        if raw.get(i) != Some(&b':') {
            from = key + 5;
            continue;
        }
        i += 1;
        while i < raw.len() && raw[i].is_ascii_whitespace() {
            i += 1;
        }
        if raw.get(i) != Some(&b'"') {
            from = key + 5;
            continue;
        }
        i += 1;
        let mut escape = false;
        while i < raw.len() {
            let byte = raw[i];
            i += 1;
            if escape {
                escape = false;
            } else if byte == b'\\' {
                escape = true;
            } else if byte == b'"' {
                let prefix = &text[..i];
                let depth = brace_depth(prefix);
                if depth > 0 {
                    let mut closed = prefix.to_owned();
                    closed.extend(std::iter::repeat_n('}', depth));
                    if let Ok(reply) = serde_json::from_str::<Value>(&closed) {
                        return Some(reply);
                    }
                }
                break;
            }
        }
        from = key + 5;
    }
    None
}

/// Resolve a QQ song through the legacy third-party endpoint. Only the fixed
/// endpoint is contacted; the returned address is validated by the caller.
pub(super) fn third_party(
    client: &Client,
    id: &str,
    level: &str,
    timeout: Duration,
) -> Result<Value> {
    let url = format!("{THIRD_PARTY}?type=json&id={id}&level={level}");
    let mut response = net::send(
        client
            .get(url)
            .header(REFERER, "https://y.qq.com/")
            .header(ACCEPT_ENCODING, "identity")
            .timeout(timeout),
    )?;
    let status = response.status();
    ensure!(status.is_success(), "服务器返回 HTTP {}", status.as_u16());
    let mut body = Vec::with_capacity(2048);
    let mut chunk = [0u8; 1024];
    let reply = loop {
        if let Some(reply) = prefix_reply(&body) {
            break reply;
        }
        let n = response.read(&mut chunk).context("读取服务器响应失败")?;
        if n == 0 {
            return serde_json::from_slice::<Value>(&body)
                .context("平台返回的数据格式有误，请检查网络或登录状态");
        }
        body.extend_from_slice(&chunk[..n]);
        ensure!(body.len() <= 64 * 1024, "服务器响应超出大小限制");
    };
    ensure!(
        matches!(reply["code"].as_i64(), Some(0 | 200))
            || matches!(reply["code"].as_str(), Some("0" | "200")),
        "平台暂未返回可用的音源"
    );
    let data = &reply["data"];
    ensure!(data.is_object(), "平台暂未返回可用的音源");
    if let Some(rid) = data["rid"].as_str().filter(|s| !s.trim().is_empty()) {
        ensure!(rid == id, "QQ 音乐返回的曲目与所选版本不符");
    }
    Ok(data.clone())
}

pub(super) fn request(mid: &str) -> Value {
    // One anonymous session for this process, shared by playback and the
    // version picker. No hardware identifiers, account or persistent cookie.
    static VISITOR: OnceLock<String> = OnceLock::new();
    let guid = VISITOR.get_or_init(|| {
        rand::thread_rng()
            .gen_range(1_000_000_000u64..10_000_000_000)
            .to_string()
    });
    json!({
        "comm":{"format":"json","ct":24},
        "req_0":{"module":"vkey.GetVkeyServer","method":"CgiGetVkey",
            "param":{"guid":guid,"songmid":[mid],"songtype":[0],"loginflag":0,"platform":"20"}}
    })
}

fn success(code: &Value) -> bool {
    code == 0 || code == "0"
}

pub(super) fn entry(raw: &Value) -> Result<&Value> {
    let data = &raw["req_0"]["data"];
    ensure!(
        data.get("retcode").is_none_or(success),
        "平台没有接受音源请求"
    );
    let [track] = rows(&data["midurlinfo"]) else {
        bail!("QQ 音乐未提供可播放版本，请在官方页面查看")
    };
    let result = &track["result"];
    if result == 104003 || result == "104003" {
        bail!("平台未授予该版本播放权限");
    }
    ensure!(
        track.get("result").is_none_or(success),
        "平台暂未返回可用的音源"
    );
    Ok(track)
}

pub(super) fn verify_song(raw: &Value, requested: &str) -> Result<()> {
    let track = entry(raw)?;
    ensure!(
        track["songmid"] == requested,
        "QQ 音乐返回的曲目与所选版本不符"
    );
    Ok(())
}

pub(super) fn relative_url(raw: &Value, path: &str) -> Result<String> {
    // Some replies only advertise http origins. Upgrade the scheme before
    // validation. A failed TLS connection must never retry over cleartext.
    let base = rows(&raw["req_0"]["data"]["sip"])
        .iter()
        .filter_map(Value::as_str)
        .filter_map(|s| {
            let mut base = crate::transfer::valid_url(s).ok()?;
            let upgrade = base.scheme() == "http";
            if base.query().is_some() || base.fragment().is_some() || base.port().is_some() {
                return None;
            }
            if upgrade {
                base.set_scheme("https").ok()?;
            }
            net::trusted(base.as_str(), MEDIA_HOSTS)
                .ok()
                .map(|url| (upgrade, url))
        })
        .min_by_key(|(upgrade, _)| *upgrade)
        .context("QQ 音乐未提供安全的播放地址")?
        .1;
    let full = base.join(path)?;
    ensure!(
        full.origin() == base.origin() && full.fragment().is_none(),
        "QQ 音乐未提供安全的播放地址"
    );
    Ok(full.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::music::{decode, Purpose};

    #[test]
    #[ignore = "Public catalogue and playback metadata only. Do not fetch a media file."]
    fn live_playback_info_qq_positive_control() -> Result<()> {
        use crate::{catalog, music::metadata};
        use std::time::Duration;
        let items = catalog::request(
            &net::redirects()?,
            "search_music",
            &json!({"keyword":"义勇军进行曲","platforms":["qq"],"limit":15}),
        )?;
        let track = rows(&items["items"])
            .iter()
            .find(|r| {
                r["platform"] == "qq"
                    && r["trial"] != true
                    && net::string(r, "name").contains("义勇军进行曲")
            })
            .context("QQ 音乐对照曲目未找到")?;
        let src = metadata(
            &net::client()?,
            track,
            Purpose::Preview,
            Duration::from_secs(6),
        )?;
        net::trusted(&src.url, crate::music::THIRD_PARTY_MEDIA_HOSTS)?;
        ensure!(src.trial != Some(true), "QQ 音乐对照曲目仅供试听");
        println!(
            "QQ positive control · matching song · HTTPS · {} · no audio requested",
            src.ext
        );
        Ok(())
    }

    #[test]
    fn guest_session_stays_consistent_and_requests_only_the_selected_song() {
        let a = request("trackA");
        let b = request("trackB");
        let id = a["req_0"]["param"]["guid"].as_str().unwrap();
        assert_eq!(id.len(), 10);
        assert!(id.bytes().all(|c| c.is_ascii_digit()));
        assert_eq!(b["req_0"]["param"]["guid"], id);
        assert_eq!(b["req_0"]["param"]["loginflag"], 0);
        assert_eq!(b["req_0"]["param"]["songmid"], json!(["trackB"]));
    }

    #[test]
    fn upgrade_origin_without_changing_the_path_or_granting_downloads() {
        let mut q = json!({"code":0,"req_0":{"code":0,"data":{"retcode":0,
            "sip":["https://bad.invalid/","http://media.qq.com:80/"],
            "midurlinfo":[{"result":0,"songmid":"A","purl":"song.m4a?x=a%2Bb&y=1"}]}}});
        verify_song(&q, "A").unwrap();
        assert!(verify_song(&q, "B").is_err());
        let src = decode("qq", &q, Purpose::Preview, 260.).unwrap();
        assert_eq!(src.url, "https://media.qq.com/song.m4a?x=a%2Bb&y=1");
        assert!(decode("qq", &q, Purpose::Download, 260.).is_err());
        q["req_0"]["data"]["sip"] = json!(["http://media.qq.com", "https://cdn.qq.com/"]);
        assert_eq!(
            relative_url(&q, "a.m4a").unwrap(),
            "https://cdn.qq.com/a.m4a"
        );
        assert!(relative_url(&q, "//bad.invalid/x").is_err());
        q["req_0"]["data"]["sip"] = json!([
            "http://qq.com.invalid",
            "http://user@media.qq.com",
            "http://media.qq.com:8888/"
        ]);
        assert!(decode("qq", &q, Purpose::Preview, 260.).is_err());
    }

    #[test]
    fn inner_rejection_wins_even_with_a_valid_looking_address() {
        let mut q = json!({"code":0,"req_0":{"code":0,"data":{"retcode":405,"midurlinfo":[{"result":0,"songmid":"A","purl":"https://media.qq.com/test.m4a"}]}}});
        assert_eq!(
            decode("qq", &q, Purpose::Preview, 260.)
                .unwrap_err()
                .to_string(),
            "平台没有接受音源请求"
        );
        q["req_0"]["data"]["retcode"] = json!(0);
        q["req_0"]["data"]["midurlinfo"][0]["result"] = json!(104003);
        assert_eq!(
            decode("qq", &q, Purpose::Preview, 260.)
                .unwrap_err()
                .to_string(),
            "平台未授予该版本播放权限"
        );
        assert!(decode("qq", &q, Purpose::Download, 260.).is_err());
    }

    #[test]
    fn partial_reply_keeps_the_url_and_stops_before_a_slow_lyric() {
        let prefix = r#"{
    "code": 200,
    "msg": "换源成功，换源度100%",
    "data": {
        "rid": "0039MnYb0qxYhV",
        "quality": "无损 FLAC",
        "url": "https://car-er.kuwo.cn/a.flac",
        "lrc": "[00:00.00]晴天
"#;
        let reply = prefix_reply(prefix.as_bytes()).unwrap();
        assert_eq!(reply["code"], 200);
        assert_eq!(reply["data"]["url"], "https://car-er.kuwo.cn/a.flac");
        let mut split_utf8 = prefix.as_bytes().to_vec();
        split_utf8.extend_from_slice(&"歌词".as_bytes()[..2]);
        let split_reply = prefix_reply(&split_utf8).unwrap();
        assert_eq!(split_reply["data"]["url"], "https://car-er.kuwo.cn/a.flac");
        assert!(prefix_reply(b"{\"code\":200,\"data\":{\"url\":\"https://a.b/c.fl").is_none());
    }

    #[test]
    fn xunhuisi_parser_checks_song_mid_and_normalizes_music_url() {
        let ok = json!({
            "code": 200,
            "link": "https://y.qq.com/n/ryqq/songDetail/000rh0dE2TyUic",
            "music_url": "https://isure6.stream.qqmusic.qq.com/C600001eGhxQ2Yl7zo.m4a?vkey=abc",
            "quality": "M4A高品质(320kbps AAC)"
        });
        let data = parse_xunhuisi(&ok, "000rh0dE2TyUic").unwrap();
        assert_eq!(
            data["url"],
            "https://isure6.stream.qqmusic.qq.com/C600001eGhxQ2Yl7zo.m4a?vkey=abc"
        );
        assert!(parse_xunhuisi(&ok, "wrongMid").is_err());
        let empty = json!({"code": 200, "music_url": ""});
        assert!(parse_xunhuisi(&empty, "000rh0dE2TyUic").is_err());
    }

}
