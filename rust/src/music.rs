//! Resolve an explicitly requested track. A preview is never promoted to
//! a download. Use a provider's download response or a separately licensed
//! download URL, and keep temporary signed links out of persisted jobs.
use crate::{
    catalog,
    history::id_text,
    net::{self, int, rows, string},
    transfer,
};
use anyhow::{bail, ensure, Context, Result};
use reqwest::{blocking::Client, header::REFERER, Url};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
mod editions;
mod kugou;
mod kuwo;
mod qq;
pub(crate) use editions::version_choices;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Purpose {
    Preview,
    Download,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Quality {
    Standard,
    High,
    Lossless,
    HiRes,
}
impl Quality {
    fn parse(q: &str) -> Result<Self> {
        Ok(match q.trim().to_ascii_lowercase().as_str() {
            "128" | "standard" | "128k" => Self::Standard,
            "" | "320" | "exhigh" | "320k" => Self::High,
            "lossless" | "flac" => Self::Lossless,
            "hires" | "hi-res" => Self::HiRes,
            _ => bail!("无法识别的音质"),
        })
    }
    fn bitrate(self) -> u32 {
        match self {
            Self::Standard => 128000,
            Self::High => 320000,
            Self::Lossless => 999000,
            Self::HiRes => 1999000,
        }
    }
    pub(super) fn level(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::High => "exhigh",
            Self::Lossless => "lossless",
            Self::HiRes => "hires",
        }
    }
}
#[derive(Debug)]
pub struct Source {
    pub url: String,
    pub ext: String,
    pub label: String,
    pub trial: Option<bool>,
    pub seconds: f64,
    pub referer: &'static str,
}
impl Source {
    pub fn preview_data(&self) -> Value {
        if self.trial == Some(true) {
            return json!({"trial":true,"real_dur":self.seconds});
        }
        json!({"url":self.url,"referer":self.referer,"label":self.label,"trial":self.trial,"real_dur":self.seconds})
    }
}
fn site(platform: &str) -> Result<&'static str> {
    match platform {
        "netease" => Ok("https://music.163.com/"),
        "qq" => Ok("https://y.qq.com/"),
        "kugou" => Ok("https://www.kugou.com/"),
        "kuwo" => Ok("https://www.kuwo.cn/"),
        _ => bail!("不支持该音乐平台"),
    }
}
pub fn platform(req: &Value) -> &str {
    match string(req, "platform") {
        "" => "netease",
        s => s,
    }
}
fn track_id(req: &Value) -> Result<String> {
    let id = id_text(&req["id"]);
    ensure!(
        (1..=96).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
        "歌曲编号格式无效"
    );
    Ok(id)
}
pub fn track_page(req: &Value) -> Result<String> {
    let id = track_id(req)?;
    Ok(match platform(req) {
        "netease" => format!("https://music.163.com/song?id={id}"),
        "qq" => format!("https://y.qq.com/n/ryqq/songDetail/{id}"),
        "kugou" => format!("https://www.kugou.com/song/#hash={id}"),
        "kuwo" => format!("https://www.kuwo.cn/play_detail/{id}"),
        _ => bail!("不支持该音乐平台"),
    })
}
pub fn title(req: &Value) -> String {
    let name = string(req, "name");
    let artist = string(req, "artist");
    let t = format!("{artist} - {name}");
    let t = t.trim_matches([' ', '-']);
    if t.is_empty() {
        format!("音乐 {}", id_text(&req["id"]))
    } else {
        t.to_owned()
    }
}
pub fn filename(req: &Value, ext: &str) -> String {
    let tpl = match string(req, "name_template") {
        "" => "{artist} - {name}",
        s => s,
    };
    let text = tpl
        .replace("{artist}", string(req, "artist"))
        .replace("{name}", string(req, "name"))
        .replace("{album}", string(req, "album"))
        .replace("{id}", &id_text(&req["id"]));
    let base = text.trim_matches([' ', '-', '_']);
    let mut base = if base.is_empty() {
        transfer::filename(&title(req))
    } else {
        transfer::filename(base)
    };
    while base.len() > 170 {
        base.pop();
    }
    format!("{base}.{ext}")
}
fn audio_type(u: &Url, hint: &str, purpose: Purpose) -> Result<String> {
    let token = u
        .path()
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .rsplit_once('.')
        .map(|(_, e)| e)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let hint = hint
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    for ext in [token.as_str(), hint.as_str()] {
        ensure!(
            !matches!(ext, "mflac" | "mgg" | "kwm" | "ncm" | "qmc" | "m3u8"),
            "该音源需要在平台客户端内播放"
        );
    }
    for ext in [token.as_str(), hint.as_str()] {
        match ext {
            "audio/mpeg" | "audio/mp3" => return Ok("mp3".into()),
            "audio/mp4" | "audio/x-m4a" => return Ok("m4a".into()),
            "audio/flac" => return Ok("flac".into()),
            "mp3" | "flac" | "m4a" | "wav" | "ogg" | "aac" | "opus" | "ape" => {
                return Ok(ext.to_owned())
            }
            _ => {}
        }
    }
    // Some signed HTTPS stream paths have no extension. Let the Android
    // extractor determine their container, but never invent a download format.
    if purpose == Purpose::Preview && token.is_empty() && hint.is_empty() {
        return Ok(String::new());
    }
    bail!("平台未提供可识别的音频格式")
}
fn first<'a>(data: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter()
        .map(|k| string(data, k))
        .find(|s| !s.is_empty())
        .unwrap_or("")
}
const STREAM_URLS: &[&str] = &["url", "play_url", "purl"];
const DOWNLOAD_URLS: &[&str] = &["downloadUrl", "download_url", "downloadURL"];
fn denied(flag: &Value) -> bool {
    flag == false || flag == 0 || flag == "0" || flag == "false"
}
pub(super) fn decode(
    platform: &str,
    raw: &Value,
    purpose: Purpose,
    expected: f64,
) -> Result<Source> {
    let referer = site(platform)?;
    // An HTTP 200 can still be a negative playback decision. Never retry
    // through a different protocol or accept a sample on a rejected response.
    if platform == "kuwo" && denied(&raw["success"]) {
        bail!("平台没有接受音源请求");
    }
    if platform == "kugou"
        && raw
            .get("status")
            .is_some_and(|s| s != 1 && s != "1" && s != true)
    {
        if int(&raw["privilege"]) == 10 || int(&raw["pay_type"]) == 3 {
            bail!("平台未授予该版本播放权限");
        }
        bail!("平台暂未返回可用的音源");
    }
    let data = match platform {
        "netease" => rows(&raw["data"]).first().unwrap_or(&raw["data"]),
        "qq" => qq::entry(raw)?,
        "kuwo" => &raw["data"],
        "kugou"
            if !first(&raw["data"], STREAM_URLS).is_empty()
                || !first(&raw["data"], DOWNLOAD_URLS).is_empty() =>
        {
            &raw["data"]
        }
        "kugou" => raw,
        _ => bail!("未知音乐平台"),
    };
    let envelope = match platform {
        "qq" => &raw["req_0"],
        "kugou" => &raw["data"],
        _ => &Value::Null,
    };
    let parts = [raw, envelope, data];
    for part in parts {
        if let Some(code) = part.get("code").filter(|code| !code.is_null()) {
            ensure!(
                !matches!(code.as_i64(), Some(401 | 403)) && code != "401" && code != "403",
                "平台拒绝了该次请求，请在官方页面确认权限"
            );
            ensure!(
                code == 0 || code == 200 || code == "0" || code == "200",
                "平台暂未返回可用的音源"
            );
        }
        if purpose == Purpose::Preview {
            ensure!(
                !["canPlay", "can_play", "playable"]
                    .iter()
                    .any(|key| denied(&part[*key])),
                "平台未授予该版本播放权限"
            );
        }
    }
    ensure!(data.is_object(), "平台暂未返回可用的音源");
    let trial = parts
        .iter()
        .any(|part| part.as_object().is_some_and(catalog::trial_flag));
    let restricted = parts.iter().any(|part| {
        int(&part["privilege"]) == 10
            || int(&part["pay_type"]) == 3
            || denied(&part["canDownload"])
            || denied(&part["can_download"])
    });
    let dedicated = first(data, DOWNLOAD_URLS);
    let mut address = match purpose {
        Purpose::Download => {
            ensure!(
                !trial && !restricted,
                "该版本仅供试听或不可下载，请在平台内查看权限"
            );
            if !dedicated.is_empty() {
                dedicated
            } else if platform == "netease"
                || platform == "kugou"
                || data["canDownload"] == true
                || data["can_download"] == true
                || data["download"] == 1
            {
                first(data, STREAM_URLS)
            } else {
                bail!("平台未授予此版本下载权限，可前往官方页面")
            }
        }
        Purpose::Preview => first(data, STREAM_URLS),
    }
    .to_owned();
    ensure!(
        !address.is_empty(),
        "该版本暂不可用，请查看平台页面或其他版本"
    );
    if platform == "qq" && !address.contains("://") && !address.starts_with("//") {
        address = qq::relative_url(raw, &address)?;
    }
    if address.starts_with("//") {
        address.insert_str(0, "https:");
    }
    if let Some(tail) = address.strip_prefix("http://") {
        address = format!("https://{tail}");
    }
    let hosts: &[&str] = match platform {
        "qq" => qq::MEDIA_HOSTS,
        "netease" => &[
            "music.126.net",
            "music.163.com",
            "music.163.net",
            "music.127.net",
        ],
        "kuwo" => &["kuwo.cn", "kuwo.com"],
        "kugou" => &["kugou.com", "kgimg.com", "kugou.net"],
        _ => bail!("未知音乐平台"),
    };
    let u = net::trusted(&address, hosts)?;
    let ext = audio_type(
        &u,
        first(data, &["format", "extName", "contentType", "type"]),
        purpose,
    )?;
    let seconds = if int(&data["time"]) > 0 && platform == "netease" {
        int(&data["time"]) as f64 / 1000.0
    } else {
        int(&data["timeLength"]).max(0) as f64
    };
    let short = is_short(expected, seconds);
    ensure!(
        purpose == Purpose::Preview || !short,
        "平台只提供试听片段，未保存为完整歌曲"
    );
    let kbps = match int(&data["br"]).max(int(&data["bitRate"])) {
        x if x >= 1000 => x / 1000,
        x => x,
    };
    let format = if ext.is_empty() {
        "在线音频".into()
    } else {
        ext.to_uppercase()
    };
    let label = if kbps > 0 {
        format!("{format} · {kbps} kbps")
    } else {
        format
    };
    Ok(Source {
        url: u.into(),
        ext,
        label,
        trial: if trial || short {
            Some(true)
        } else if seconds > 0.0 {
            Some(false)
        } else {
            None
        },
        seconds,
        referer,
    })
}
const THIRD_PARTY_MEDIA_HOSTS: &[&str] = &[
    "qq.com",
    "gtimg.cn",
    "qqmusic.com",
    "gtimg.com",
    "kuwo.cn",
    "kuwo.com",
    "kugou.com",
    "kgimg.com",
    "kugou.net",
    "music.126.net",
    "music.163.com",
    "music.163.net",
    "music.127.net",
];

/// Accept a legacy third-party resolver's media address only on known music CDNs.
pub(super) fn decode_third_party(data: &Value, purpose: Purpose) -> Result<Source> {
    ensure!(data.is_object(), "平台暂未返回可用的音源");
    let mut address = string(data, "url").to_owned();
    ensure!(
        !address.is_empty(),
        "该版本暂不可用，请查看平台页面或其他版本"
    );
    if address.starts_with("//") {
        address.insert_str(0, "https:");
    } else if let Some(tail) = address.strip_prefix("http://") {
        address = format!("https://{tail}");
    }
    let u = net::trusted(&address, THIRD_PARTY_MEDIA_HOSTS)?;
    let quality = string(data, "quality").to_ascii_lowercase();
    let hint = if quality.contains("flac") {
        "flac"
    } else if quality.contains("mp3") {
        "mp3"
    } else if quality.contains("m4a") {
        "m4a"
    } else if quality.contains("aac") {
        "aac"
    } else if quality.contains("ogg") {
        "ogg"
    } else if quality.contains("wav") {
        "wav"
    } else {
        ""
    };
    let ext = audio_type(&u, hint, purpose)?;
    let label = if ext.is_empty() {
        "在线音频".into()
    } else {
        ext.to_uppercase()
    };
    let host = u.host_str().unwrap_or_default();
    let referer = if net::domain(host, &["kuwo.cn", "kuwo.com"]) {
        "https://www.kuwo.cn/"
    } else if net::domain(host, &["kugou.com", "kgimg.com", "kugou.net"]) {
        "https://www.kugou.com/"
    } else if net::domain(
        host,
        &[
            "music.126.net",
            "music.163.com",
            "music.163.net",
            "music.127.net",
        ],
    ) {
        "https://music.163.com/"
    } else {
        site("qq")?
    };
    Ok(Source {
        url: u.into(),
        ext,
        label,
        trial: None,
        seconds: 0.0,
        referer,
    })
}

pub fn is_short(expected: f64, actual: f64) -> bool {
    actual > 0.0
        && if expected > 0.0 {
            actual + 5.0 < expected * 0.88
        } else {
            actual < catalog::TRIAL_MIN_SEC
        }
}
pub fn record(req: &Value, seconds: f64, trial: Option<bool>) {
    let id = id_text(&req["id"]);
    let short = is_short(int(&req["duration_ms"]) as f64 / 1000.0, seconds);
    catalog::record_playback(
        platform(req),
        &id,
        seconds,
        if short { Some(true) } else { trial },
        false,
    );
}
pub fn resolve(c: &Client, req: &Value, purpose: Purpose) -> Result<Source> {
    let source = metadata(c, req, purpose, Duration::from_secs(12))?;
    // Only a prepared player can establish that a recording is complete.
    if source.trial == Some(true) {
        record(req, source.seconds, source.trial);
    }
    Ok(source)
}

/// Inspect the official response only. Do not follow its media address.
pub(crate) fn metadata(
    c: &Client,
    req: &Value,
    purpose: Purpose,
    timeout: Duration,
) -> Result<Source> {
    let platform = platform(req);
    let id = track_id(req)?;
    let quality = Quality::parse(string(req, "quality"))?;
    let referer = site(platform)?;
    let expected = int(&req["duration_ms"]) as f64 / 1000.0;
    let deadline = Instant::now() + timeout;
    let third_party_timeout = if timeout >= Duration::from_secs(4) {
        timeout - Duration::from_secs(2)
    } else {
        timeout / 2
    };
    if platform == "qq" {
        let want_lossless = matches!(quality, Quality::Lossless | Quality::HiRes);
        let xh_br = if quality == Quality::Standard {
            "128"
        } else {
            "320"
        };
        if !want_lossless {
            let xh_timeout = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_secs(4));
            if !xh_timeout.is_zero() {
                if let Ok(data) = qq::xunhuisi(c, &id, xh_br, xh_timeout) {
                    if let Ok(source) = decode_third_party(&data, purpose) {
                        return Ok(source);
                    }
                }
            }
        }
        let qq_tp_timeout = deadline
            .saturating_duration_since(Instant::now())
            .min(if timeout >= Duration::from_secs(6) {
                Duration::from_secs(3)
            } else {
                timeout / 2
            });
        if !qq_tp_timeout.is_zero() {
            if let Ok(data) = qq::third_party(c, &id, quality.level(), qq_tp_timeout) {
                if let Ok(source) = decode_third_party(&data, purpose) {
                    return Ok(source);
                }
            }
        }
        if want_lossless {
            let kw_timeout = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_secs(4));
            if !kw_timeout.is_zero() {
                if let Ok(source) =
                    kugou::resolve_via_kuwo(c, req, quality, purpose, expected, kw_timeout)
                {
                    return Ok(source);
                }
            }
            let xh_timeout = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_secs(3));
            if !xh_timeout.is_zero() {
                if let Ok(data) = qq::xunhuisi(c, &id, xh_br, xh_timeout) {
                    if let Ok(source) = decode_third_party(&data, purpose) {
                        return Ok(source);
                    }
                }
            }
        }
    } else if platform == "kuwo" {
        if let Ok(source) =
            kuwo::resolve_third_party(c, &id, quality.level(), purpose, third_party_timeout)
        {
            return Ok(source);
        }
    } else if platform == "kugou" {
        let primary_timeout = timeout.min(Duration::from_secs(4));
        let primary = kugou::play_info(c, &id, primary_timeout)
            .and_then(|raw| decode("kugou", &raw, purpose, expected));
        match primary {
            Ok(source) if source.trial != Some(true) => return Ok(source),
            primary_result => {
                let left = deadline.saturating_duration_since(Instant::now());
                if !left.is_zero() {
                    if let Ok(source) =
                        kugou::recover(c, req, quality, purpose, expected, left)
                    {
                        return Ok(source);
                    }
                }
                return primary_result;
            }
        }
    }
    let timeout = if platform == "qq" {
        let left = deadline.saturating_duration_since(Instant::now());
        ensure!(!left.is_zero(), "网络请求超时");
        left.min(Duration::from_millis(2500))
    } else if platform == "kuwo" {
        let left = deadline.saturating_duration_since(Instant::now());
        ensure!(!left.is_zero(), "网络请求超时");
        left
    } else {
        timeout
    };
    let request = match platform {
        "netease" => {
            let br = quality.bitrate().to_string();
            if purpose == Purpose::Download {
                c.get("https://music.163.com/api/song/enhance/download/url")
                    .query(&[("id", &id), ("br", &br)])
            } else {
                c.get("https://music.163.com/api/song/enhance/player/url")
                    .query(&[("ids", format!("[{id}]")), ("br", br)])
            }
        }
        "kugou" => c
            .get("https://m.kugou.com/app/i/getSongInfo.php")
            .query(&[("cmd", "playInfo"), ("hash", id.as_str())]),
        "kuwo" => c
            .get("https://www.kuwo.cn/api/v1/www/music/playUrl")
            .query(&[
                ("mid", id.as_str()),
                ("type", "music"),
                ("httpsStatus", "1"),
            ]),
        "qq" => c
            .get("https://u.y.qq.com/cgi-bin/musicu.fcg")
            .query(&[("data", qq::request(&id).to_string())]),
        _ => bail!("不支持该音乐平台"),
    };
    let official = (|| -> Result<Source> {
        let response = net::send(
            request
                .header(REFERER, referer)
                .header("Accept", "application/json")
                .timeout(timeout),
        )?;
        if let Some(mime) = response
            .headers()
            .get("Content-Type")
            .and_then(|h| h.to_str().ok())
        {
            let mime = mime
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            ensure!(
                mime == "application/json"
                    || mime.ends_with("+json")
                    || mime == "application/javascript"
                    || mime.starts_with("text/"),
                "平台返回的数据格式有误，请检查网络或登录状态"
            );
        }
        let raw: Value = serde_json::from_slice(&net::read_response(response, 512 * 1024)?)
            .context("平台返回的数据格式有误，请检查网络或登录状态")?;
        if platform == "qq" {
            qq::verify_song(&raw, &id)?;
        }
        decode(platform, &raw, purpose, expected)
    })();
    if platform == "qq" && !official.as_ref().is_ok_and(|s| s.trial != Some(true)) {
        let left = deadline.saturating_duration_since(Instant::now());
        if !left.is_zero() {
            if let Ok(source) = kugou::resolve_via_kuwo(c, req, quality, purpose, expected, left) {
                return Ok(source);
            }
        }
    }
    official
}
pub fn lyric(c: &Client, req: &Value) -> Result<Option<String>> {
    if platform(req) != "netease" {
        return Ok(None);
    }
    let id = track_id(req)?;
    let v = net::json(
        c.get("https://music.163.com/api/song/lyric")
            .header(REFERER, site("netease")?)
            .query(&[("id", id.as_str()), ("lv", "1"), ("kv", "1"), ("tv", "-1")]),
    )?;
    ensure!(v["code"] == 200, "平台未返回歌词");
    let lrc = string(&v["lrc"], "lyric");
    if lrc.is_empty() {
        return Ok(None);
    }
    let translation = string(&v["tlyric"], "lyric");
    if translation.is_empty() {
        Ok(Some(lrc.into()))
    } else {
        Ok(Some(format!("{lrc}\n{translation}\n")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_status_overrides_misleading_catalogue_and_advertised_audio() {
        let denied = json!({"status":0,"privilege":10,"pay_type":3,"timeLength":0,"url":"https://example.kugou.com/sample.mp3"});
        assert_eq!(
            decode("kugou", &denied, Purpose::Preview, 260.)
                .err()
                .unwrap()
                .to_string(),
            "平台未授予该版本播放权限"
        );
        let rejected = json!({"success":false,"message":"untrusted","data":{"url":"https://example.kuwo.cn/wrong.mp3"}});
        assert_eq!(
            decode("kuwo", &rejected, Purpose::Preview, 260.)
                .err()
                .unwrap()
                .to_string(),
            "平台没有接受音源请求"
        );
        let mut q =
            json!({"code":0,"req_0":{"code":0,"data":{"midurlinfo":[{"result":0,"purl":""}]}}});
        assert!(decode("qq", &q, Purpose::Preview, 260.).is_err());
        q["req_0"]["data"]["midurlinfo"][0] =
            json!({"result":-1,"purl":"https://example.qq.com/sample.m4a"});
        assert!(decode("qq", &q, Purpose::Preview, 260.).is_err());
        let allowed = json!({"status":1,"privilege":0,"pay_type":0,"timeLength":134,"url":"https://example.kugou.com/audio.mp3"});
        assert_eq!(
            decode("kugou", &allowed, Purpose::Preview, 134.)
                .unwrap()
                .trial,
            Some(false)
        );
        assert_eq!(
            decode("kugou", &allowed, Purpose::Preview, 260.)
                .unwrap()
                .trial,
            Some(true)
        );
    }
    #[test]
    fn trusted_opaque_streams_can_reach_the_device_without_relaxing_permissions() {
        let mut row =
            json!({"code":"200","data":{"play_url":"https://example.kuwo.cn/a.b/stream?x=1"}});
        let p = decode("kuwo", &row, Purpose::Preview, 220.)
            .unwrap()
            .preview_data();
        assert_eq!(p["referer"], "https://www.kuwo.cn/");
        assert_eq!(p["label"], "在线音频");
        row["data"]["canDownload"] = json!(true);
        assert!(decode("kuwo", &row, Purpose::Download, 220.).is_err());
        row["data"]["contentType"] = json!("audio/mpeg; charset=utf-8");
        assert_eq!(
            decode("kuwo", &row, Purpose::Preview, 220.).unwrap().ext,
            "mp3"
        );
        row["canPlay"] = json!(false);
        assert!(decode("kuwo", &row, Purpose::Preview, 220.).is_err());
        assert!(decode(
            "kuwo",
            &json!({"code":"403","data":{"url":"https://example.kuwo.cn/a.mp3"}}),
            Purpose::Preview,
            0.
        )
        .is_err());
        let nested = json!({"status":1,"data":{"play_url":"https://example.kugou.com/test.aac"}});
        assert_eq!(
            decode("kugou", &nested, Purpose::Preview, 220.)
                .unwrap()
                .ext,
            "aac"
        );
        let mut flat = json!({"url":"https://example.kugou.com/test.aac","data":{"isTrial":true}});
        assert_eq!(
            decode("kugou", &flat, Purpose::Preview, 220.)
                .unwrap()
                .preview_data(),
            json!({"trial":true,"real_dur":0.0})
        );
        flat["data"]["playable"] = json!("0");
        assert!(decode("kugou", &flat, Purpose::Preview, 220.).is_err());
        let denied = json!({"canDownload":false,"data":{"download_url":"https://example.kugou.com/test.aac"}});
        assert!(decode("kugou", &denied, Purpose::Download, 220.).is_err());
        assert!(is_short(0., 30.));
        assert!(!is_short(0., 235.));
    }
    #[test]
    fn clip_or_encrypted_file_is_not_a_download() {
        let demo = json!({"data":[{"code":200,"url":"https://fixture.music.126.net/test.mp3","br":128000,"time":30000,"freeTrialInfo":{"start":0,"end":30}}]});
        let p = decode("netease", &demo, Purpose::Preview, 240.0).unwrap();
        assert_eq!(p.trial, Some(true));
        assert_eq!(p.seconds, 30.0);
        assert!(p.preview_data().get("url").is_none());
        assert_eq!(p.label, "MP3 · 128 kbps");
        assert!(decode("netease", &demo, Purpose::Download, 240.0).is_err());
        let other = json!({"data":{"url":"https://example.kuwo.cn/track.kwm","canDownload":true,"type":"mp3"}});
        assert!(decode("kuwo", &other, Purpose::Download, 120.0).is_err());
        assert!(!is_short(30.0, 30.0));
        assert!(is_short(250.0, 45.0));
    }
    #[test]
    fn stream_and_download_permissions_are_independent() {
        let kg = json!({"status":1,"privilege":0,"pay_type":0,"url":"https://example.kugou.com/audio.flac","timeLength":150,"bitRate":880});
        assert!(decode("kugou", &kg, Purpose::Preview, 150.0).is_ok());
        assert!(decode("kugou", &kg, Purpose::Download, 150.0).is_ok());
        let mut paid = kg.clone();
        paid["privilege"] = json!(10);
        assert!(decode("kugou", &paid, Purpose::Download, 150.0).is_err());
        let mut available = kg.clone();
        available["download_url"] = json!("https://example.kugou.com/download.flac");
        let d = decode("kugou", &available, Purpose::Download, 150.0).unwrap();
        assert!(d.url.ends_with("download.flac"));
        available["download_url"] = json!("https://wrong.example.org/download.flac");
        assert!(decode("kugou", &available, Purpose::Download, 150.0).is_err());
    }
    #[test]
    fn qq_joins_https_base_and_rejects_untrusted_targets() {
        let q = json!({"req_0":{"data":{"sip":["https://example.qq.com/"],"midurlinfo":[{"purl":"media/test.m4a?v=1"}]}}});
        assert_eq!(
            decode("qq", &q, Purpose::Preview, 0.0).unwrap().url,
            "https://example.qq.com/media/test.m4a?v=1"
        );
        assert!(decode("qq", &q, Purpose::Download, 0.0).is_err());
    }
    #[test]
    fn qq_uses_a_separate_download_grant_and_never_an_unapproved_stream() {
        let mut q = json!({"req_0":{"data":{"sip":["https://example.qq.com/"],
            "midurlinfo":[{"songmid":"test","result":0,"purl":"listen.m4a",
            "downloadUrl":"save.flac","canDownload":true}]}}});
        assert_eq!(
            decode("qq", &q, Purpose::Preview, 180.).unwrap().url,
            "https://example.qq.com/listen.m4a"
        );
        assert_eq!(
            decode("qq", &q, Purpose::Download, 180.).unwrap().url,
            "https://example.qq.com/save.flac"
        );
        q["req_0"]["data"]["midurlinfo"][0]["canDownload"] = json!(false);
        assert!(decode("qq", &q, Purpose::Download, 180.).is_err());
        assert!(decode("qq", &q, Purpose::Preview, 180.).is_ok());
        q["req_0"]["data"]["midurlinfo"][0]["canDownload"] = json!(true);
        q["req_0"]["data"]["midurlinfo"][0]["downloadUrl"] =
            json!("https://invalid.example/test.flac");
        assert!(decode("qq", &q, Purpose::Download, 180.).is_err());
    }
    #[test]
    fn third_party_qq_decoder_validates_hosts_and_sets_cdn_referer() {
        let kw = json!({
            "rid": "0039MnYb0qxYhV",
            "quality": "无损 FLAC",
            "url": "http://car-er.kuwo.cn/track.flac"
        });
        for purpose in [Purpose::Preview, Purpose::Download] {
            let src = decode_third_party(&kw, purpose).unwrap();
            assert_eq!(src.url, "https://car-er.kuwo.cn/track.flac");
            assert_eq!(src.ext, "flac");
            assert_eq!(src.label, "FLAC");
            assert_eq!(src.referer, "https://www.kuwo.cn/");
        }
        let qq_cdn = json!({"url": "//dl.stream.qqmusic.qq.com/song.m4a", "quality": "Hi-Res音质 FLAC"});
        let src = decode_third_party(&qq_cdn, Purpose::Download).unwrap();
        assert_eq!(src.url, "https://dl.stream.qqmusic.qq.com/song.m4a");
        assert_eq!(src.ext, "m4a");
        assert_eq!(src.referer, "https://y.qq.com/");
        assert!(decode_third_party(&json!({"url": "https://untrusted.invalid/a.mp3"}), Purpose::Preview).is_err());
        assert!(decode_third_party(&json!({"url": ""}), Purpose::Download).is_err());
    }
    #[test]
    fn preserve_suffix_and_block_path_components() {
        assert!(track_page(&json!({"id":"../x"})).is_err());
        let f = filename(&json!({"name":"长".repeat(400),"artist":"A/B"}), "m4a");
        assert!(f.ends_with(".m4a") && !f.contains('/') && f.len() < 180);
        assert_eq!(
            filename(&json!({"name":"样本","artist":"测试"}), "ogg"),
            "测试 - 样本.ogg"
        );
    }
}
