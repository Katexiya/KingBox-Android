//! Douyin shared works. A user opens the site's official login page when
//! needed. No account information is sent when following a short URL.
pub mod account;
mod public;
use crate::{
    deeplink,
    history::{fmt_size, id_text},
    net::{self, display_time, int, rows, string},
    platform::{self, Host},
    transfer,
};
use anyhow::{bail, ensure, Context, Result};
use reqwest::{
    blocking::{Client, RequestBuilder},
    header::{LOCATION, REFERER, USER_AGENT},
};
use serde_json::{json, Value};
use std::collections::HashSet;
pub const SITE: &str = "https://www.douyin.com/";
const SITES: &[&str] = &["douyin.com", "iesdouyin.com"];
fn api_request(c: &Client, path: &str) -> RequestBuilder {
    c.get(format!("{SITE}aweme/v1/web/{path}/"))
        .header(USER_AGENT, net::UA_WEB)
        .header(REFERER, SITE)
        .query(&[
            ("aid", "6383"),
            ("device_platform", "webapp"),
            ("channel", "channel_pc_web"),
        ])
}
fn api(c: &Client, h: &dyn Host, path: &str) -> Result<RequestBuilder> {
    let url = format!("{SITE}aweme/v1/web/{path}/");
    platform::signed_in_request(h, &url, api_request(c, path))
}
fn reply(r: RequestBuilder) -> Result<Value> {
    let v = net::json(r)?;
    match v["status_code"].as_i64() {
        Some(0) => Ok(v),
        Some(8) => bail!("请先登录抖音，或在登录页重新确认"),
        Some(code) => bail!("抖音返回 {code}，请在官方页面确认访问权限"),
        None => bail!("抖音返回内容无法识别，请在官方页面确认登录状态"),
    }
}
fn parse_id(text: &str) -> Option<String> {
    let v = deeplink::classify(text);
    let id = string(&v, "aweme_id");
    (v["kind"] == "douyin"
        && (15..=25).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_digit()))
    .then(|| id.to_owned())
}
pub fn resolve(c: &Client, raw: &str) -> Result<String> {
    if let Some(id) = parse_id(raw) {
        return Ok(id);
    }
    let v = deeplink::classify(raw);
    ensure!(v["kind"] == "douyin", "请粘贴正确的抖音分享链接或作品编号");
    let mut url = net::trusted(&string(&v, "url").replacen("http://", "https://", 1), SITES)?;
    for _ in 0..6 {
        let resp = net::send(c.get(url.clone()))?;
        ensure!(
            resp.status().is_redirection(),
            "分享链接没有指向具体作品，请重新复制链接"
        );
        let to = url.join(
            resp.headers()
                .get(LOCATION)
                .context("短链跳转地址为空")?
                .to_str()?,
        )?;
        url = net::trusted(to.as_str(), SITES)?;
        if let Some(id) = parse_id(url.as_str()) {
            return Ok(id);
        }
    }
    bail!("分享链接跳转次数过多")
}
fn urls(v: &Value) -> Vec<String> {
    let mut result = vec![];
    for item in rows(v).iter().filter_map(Value::as_str) {
        if let Ok(u) = transfer::valid_url(item) {
            if u.host_str().is_some_and(|h| {
                net::domain(
                    h,
                    &[
                        "douyin.com",
                        "douyinvod.com",
                        "douyinpic.com",
                        "byteimg.com",
                        "bytecdn.cn",
                        "bytegoofy.com",
                        "bytedance.com",
                        "douyincdn.com",
                        "snssdk.com",
                        "amemv.com",
                        "pstatp.com",
                        "iesdouyin.com",
                        "toutiao.com",
                        "toutiaovod.com",
                        "douyincdn.cn",
                        "douyinstatic.com",
                        "idouyinvod.com",
                        "zjcdn.com",
                        "bytedance.net",
                        "bytetos.com",
                        "byteicdn.com",
                        "douyinliving.com",
                    ],
                )
            }) {
                let s = item.replacen("http://", "https://", 1);
                if !result.contains(&s) {
                    result.push(s)
                }
            }
        }
    }
    result
}
fn cover(d: &Value) -> String {
    ["cover", "origin_cover", "dynamic_cover"]
        .iter()
        .find_map(|k| urls(&d["video"][k]["url_list"]).into_iter().next())
        .or_else(|| urls(&d["images"][0]["url_list"]).into_iter().next())
        .unwrap_or_default()
}
#[derive(Debug)]
struct Stream {
    w: i64,
    h: i64,
    bps: i64,
    size: u64,
    urls: Vec<String>,
}
impl Stream {
    fn read(video: &Value, gear: &Value, pa: &Value) -> Option<Self> {
        let mut sources = urls(&pa["url_list"]);
        if sources.is_empty() {
            sources = urls(&gear["url_list"]);
        }
        if sources.is_empty() {
            return None;
        }
        let mut dim = [pa, gear, video]
            .iter()
            .map(|s| (int(&s["width"]), int(&s["height"])))
            .find(|&(w, h)| (1..=65536).contains(&w) && (1..=65536).contains(&h));
        if dim.is_none() {
            let label = string(gear, "gear_name");
            dim = [2160, 1440, 1080, 720, 540, 480, 360]
                .iter()
                .find(|n| label.contains(&n.to_string()))
                .map(|&w| (w, w * 16 / 9));
        }
        let (w, h) = dim.unwrap_or_default();
        Some(Self {
            w,
            h,
            bps: int(&gear["bit_rate"]),
            size: int(&pa["data_size"]).max(0) as u64,
            urls: sources,
        })
    }
    fn side(&self) -> i64 {
        self.w.min(self.h)
    }
    fn label(&self) -> String {
        let mut s = if self.side() > 0 {
            format!("{}P", self.side())
        } else {
            "默认画质".to_owned()
        };
        if self.size > 0 {
            s += &format!(" · {}", fmt_size(self.size));
        }
        s
    }
}
#[derive(Debug)]
pub struct Asset {
    pub name: String,
    pub urls: Vec<String>,
}
#[derive(Debug)]
pub struct Plan {
    pub title: String,
    pub quality: String,
    pub files: Vec<Asset>,
}
pub struct Work {
    raw: Value,
    streams: Vec<Stream>,
}
fn image_ext(source: &str) -> &'static str {
    let path = source.split('?').next().unwrap_or("").to_lowercase();
    ["webp", "png", "jpeg", "gif", "avif", "heic"]
        .into_iter()
        .find(|e| path.ends_with(&format!(".{e}")) || path.ends_with(&format!(":{e}")))
        .unwrap_or("jpg")
}
impl Work {
    fn new(raw: Value) -> Result<Self> {
        ensure!(
            !id_text(&raw["aweme_id"]).is_empty(),
            "没有获取到该作品，请检查登录状态及访问权限"
        );
        let v = &raw["video"];
        let mut streams: Vec<_> = rows(&v["bit_rate"])
            .iter()
            .filter_map(|s| Stream::read(v, s, &s["play_addr"]))
            .collect();
        for key in ["play_addr", "download_addr"] {
            if let Some(s) = Stream::read(v, &Value::Null, &v[key]) {
                streams.push(s);
            }
        }
        streams.sort_by_key(|s| std::cmp::Reverse((s.w * s.h, s.bps)));
        let mut seen = HashSet::new();
        streams.retain(|s| seen.insert(s.urls[0].split('?').next().unwrap_or_default().to_owned()));
        Ok(Self { raw, streams })
    }
    pub fn fetch(c: &Client, h: &dyn Host, req: &Value) -> Result<Self> {
        let id = resolve(c, string(req, "link"))?;
        Self::fetch_id(c, h, &id)
    }
    fn fetch_id(c: &Client, h: &dyn Host, id: &str) -> Result<Self> {
        let mut data = reply(api(c, h, "aweme/detail")?.query(&[("aweme_id", id)]))?;
        let detail = data["aweme_detail"].take();
        ensure!(
            id_text(&detail["aweme_id"]) == id,
            "作品已不可用或需要在抖音内确认"
        );
        Self::new(detail)
    }
    pub fn summary(&self) -> Value {
        let d = &self.raw;
        let best = self.streams.first();
        let images = rows(&d["images"]);
        let mut options =
            vec![json!({"value":"best","label":if images.is_empty(){"最高画质"}else{"全部图片"}})];
        let mut seen = HashSet::new();
        if images.is_empty() {
            for s in &self.streams {
                if s.side() > 0 && seen.insert(s.side()) {
                    options.push(json!({"value":s.side().to_string(),"label":s.label()}));
                }
            }
        }
        json!({"author":string(&d["author"],"nickname"),"title":string(d,"desc"),
          "can_download":self.can_download(),
          "kind":if images.is_empty(){"视频"}else{"图集"},"aweme_id":id_text(&d["aweme_id"]),
          "best":best.map(Stream::label).unwrap_or_default(),"width":best.map(|b|b.w).unwrap_or(0),"height":best.map(|b|b.h).unwrap_or(0),
          "qualities":self.streams.len(),"cover":cover(d),"duration":display_time(int(&d["duration"])/1000),"options":options,"images":images.len()})
    }
    fn can_download(&self) -> bool {
        self.raw["video_control"]["allow_download"] != false
            && self.raw["status"]["allow_share"] != false
    }
    pub fn plan(&self, req: &Value) -> Result<Plan> {
        let d = &self.raw;
        ensure!(self.can_download(), "此作品没有开放下载权限");
        let audio_only = req["audio_only"] == true;
        let id = id_text(&d["aweme_id"]);
        let author = string(&d["author"], "nickname");
        let desc = string(d, "desc");
        let title = format!("{author} - {desc}");
        let title = title.trim_matches([' ', '-']);
        let title = if title.is_empty() { id.as_str() } else { title }.to_owned();
        let mut base = transfer::filename(&title);
        while base.len() > 144 {
            base.pop();
        }
        let mut files = vec![];
        let quality;
        let images = rows(&d["images"]);
        if !images.is_empty() {
            ensure!(!audio_only, "图集不支持仅下载音频");
            for (idx, pic) in images.iter().enumerate() {
                let mut still = urls(&pic["url_list"]);
                if still.is_empty() {
                    still = urls(&pic["download_url_list"]);
                }
                let mut anim = vec![];
                for key in [
                    "play_addr",
                    "play_addr_h264",
                    "play_addr_265",
                    "download_addr",
                ] {
                    anim = urls(&pic["video"][key]["url_list"]);
                    if !anim.is_empty() {
                        break;
                    }
                }
                let n = idx + 1;
                ensure!(
                    !still.is_empty() || !anim.is_empty(),
                    "第 {n} 张图片暂时无法获取"
                );
                if let Some(url) = still.first() {
                    files.push(Asset {
                        name: format!("{base}_{n:03}.{}", image_ext(url)),
                        urls: still,
                    });
                }
                if !anim.is_empty() {
                    files.push(Asset {
                        name: format!("{base}_{n:03}_实况.mp4"),
                        urls: anim,
                    });
                }
            }
            quality = format!("图集 · {} 张", images.len());
        } else {
            let max = match string(req, "quality") {
                "" | "best" => i64::MAX,
                q => q.trim_end_matches(['p', 'P']).parse().context("画质无效")?,
            };
            let selected = self
                .streams
                .iter()
                .find(|s| s.side() > 0 && s.side() <= max)
                .or_else(|| self.streams.last())
                .context("平台没有返回可下载的视频")?;
            quality = selected.label();
            files.push(Asset {
                name: format!("{base}.mp4"),
                urls: selected.urls.clone(),
            });
        }
        if !audio_only && req["save_cover"] == true {
            let cover = cover(d);
            if !cover.is_empty() {
                files.push(Asset {
                    name: format!("{base}_封面.{}", image_ext(&cover)),
                    urls: vec![cover],
                });
            }
        }
        Ok(Plan {
            title,
            quality,
            files,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn article_and_clip_id() {
        assert_eq!(
            parse_id("分享 https://www.douyin.com/note/1234567890123456789 后面").as_deref(),
            Some("1234567890123456789")
        );
        assert_eq!(
            parse_id("1234567890123456789").as_deref(),
            Some("1234567890123456789")
        );
        assert_eq!(
            parse_id("https://notdouyin.com/video/1234567890123456789"),
            None
        );
    }
    #[test]
    fn quality_orders_vertical_video_and_rejects_revoked_download() {
        let raw = json!({"aweme_id":"123456789123456","author":{"nickname":"用户"},"desc":"剪辑","duration":90001,"video":{
        "bit_rate":[{"bit_rate":25,"play_addr":{"url_list":["https://a.douyinvod.com/hd"],"width":1080,"height":1920,"data_size":1024}},
        {"bit_rate":20,"play_addr":{"url_list":["https://a.douyinvod.com/sd"],"width":720,"height":1280}}],
        "cover":{"url_list":["https://a.douyinpic.com/a.png"]}}});
        let mut work = Work::new(raw).unwrap();
        let info = work.summary();
        assert_eq!(info["options"][1]["value"], "1080");
        assert_eq!(info["duration"], "01:30");
        let plan = work
            .plan(&json!({"quality":"720P","save_cover":true}))
            .unwrap();
        assert_eq!(plan.files.len(), 2);
        assert!(plan.files[0].urls[0].ends_with("sd"));
        assert!(plan.files[1].name.ends_with(".png"));
        let audio = work
            .plan(&json!({"audio_only":true,"save_cover":true}))
            .unwrap();
        assert_eq!(audio.files.len(), 1);
        assert!(audio.files[0].urls[0].ends_with("hd"));
        work.raw["video_control"] = json!({"allow_download":false});
        assert_eq!(work.summary()["can_download"], false);
        assert!(work.plan(&json!({"audio_only":true})).is_err());
        assert!(work.plan(&json!({})).is_err());
    }
    #[test]
    fn preserve_all_album_stills_and_motion_photos() {
        let raw = json!({"aweme_id":"123456789123456","images":[{"url_list":["https://a.douyinpic.com/x.webp?e=1"],
       "video":{"play_addr_h264":{"url_list":["https://a.douyinvod.com/d"]}}},{"download_url_list":["https://x.douyinpic.com/y.jpg"]}]});
        let work = Work::new(raw).unwrap();
        assert!(work.plan(&json!({"audio_only":true})).is_err());
        let plan = work.plan(&json!({})).unwrap();
        assert_eq!(plan.files.len(), 3);
        assert!(plan.files[0].name.ends_with("_001.webp"));
        assert!(plan.files[1].name.ends_with(".mp4"));
        assert!(plan.files[2].name.ends_with("_002.jpg"));
        assert!(urls(&json!(["file:///fake", "https://douyin.com.example.net/"])).is_empty());
    }
}
