//! Video metadata and download selection are shared between the detail
//! screen and worker. Stream URLs are short-lived and never go into history.
use super::*;
use crate::{deeplink, transfer};

use time::{OffsetDateTime, UtcOffset};

#[derive(Clone)]
struct Track {
    urls: Vec<String>,
    width: i64,
    height: i64,
    bps: i64,
    q: i64,
    codec: String,
    size: i64,
}
impl Track {
    fn parse(r: &Value, quality: i64) -> Option<Self> {
        let mut urls = vec![];
        for s in [
            string(r, "baseUrl"),
            string(r, "base_url"),
            string(r, "url"),
        ]
        .into_iter()
        .chain(
            ["backupUrl", "backup_url"]
                .into_iter()
                .flat_map(|k| rows(&r[k]).iter().filter_map(Value::as_str)),
        ) {
            if transfer::valid_url(s).is_ok() && !urls.iter().any(|old| old == s) {
                urls.push(s.to_owned());
            }
        }
        if urls.is_empty() {
            return None;
        }
        let id = int(&r["id"]);
        Some(Self {
            urls,
            width: int(&r["width"]).clamp(0, 65536),
            height: int(&r["height"]).clamp(0, 65536),
            bps: int(&r["bandwidth"]),
            q: if id > 0 { id } else { quality },
            codec: string(r, "codecs").to_owned(),
            size: int(&r["size"]),
        })
    }
    fn side(&self) -> i64 {
        let short = self.width.min(self.height);
        if short > 0 {
            return short;
        }
        match self.q {
            6 => 240,
            16 => 360,
            32 => 480,
            64 | 74 => 720,
            80 | 112 | 116 => 1080,
            120 | 125 | 126 => 2160,
            127 => 4320,
            _ => 0,
        }
    }
    fn rank(&self) -> (i64, i64, i64) {
        (self.side(), self.width * self.height, self.bps)
    }
    fn label(&self) -> String {
        match self.q {
            74 => "720P60".into(),
            112 => "1080P+".into(),
            116 => "1080P60".into(),
            120 => "4K".into(),
            125 => "HDR".into(),
            126 => "杜比视界".into(),
            127 => "8K".into(),
            _ if self.side() > 0 => format!("{}P", self.side()),
            _ => "原画".into(),
        }
    }
    fn option(&self, duration: i64) -> Value {
        let codec = match self.codec.split('.').next().unwrap_or("") {
            "avc1" => "H.264",
            "hev1" | "hvc1" => "H.265",
            "av01" => "AV1",
            x => x,
        };
        let n = if self.size > 0 {
            self.size
        } else {
            self.bps.saturating_mul(duration) / 8
        };
        let size = if n > 0 {
            format!("{:.1} MB", n as f64 / 1048576.0)
        } else {
            String::new()
        };
        json!({"id":self.side().to_string(),"label":self.label(),"size":size,"codec":codec,"width":self.width,"height":self.height})
    }
}
struct Selection {
    videos: Vec<Track>,
    audio: Option<Track>,
    segments: Vec<Vec<String>>,
}
impl Selection {
    fn parse(play: &Value) -> Result<Self> {
        let dash = &play["dash"];
        let mut videos = vec![];
        let mut audio = None;
        let mut segments = vec![];
        if dash.is_object() {
            videos.extend(
                rows(&dash["video"])
                    .iter()
                    .filter_map(|t| Track::parse(t, 0)),
            );
            audio = rows(&dash["audio"])
                .iter()
                .filter_map(|t| Track::parse(t, 0))
                .max_by_key(|a| a.bps);
            ensure!(
                audio.is_some() || rows(&dash["audio"]).is_empty(),
                "音轨地址无效"
            );
        } else {
            let clips = rows(&play["durl"]);
            ensure!(clips.len() <= crate::tasks::MAX_SEGMENTS, "视频分段过多");
            let mut sorted: Vec<_> = clips.iter().collect();
            sorted.sort_by_key(|c| int(&c["order"]));
            let mut size = Some(0_i64);
            for (i, row) in sorted.into_iter().enumerate() {
                if clips.len() > 1 {
                    ensure!(int(&row["order"]) == (i + 1) as i64, "分段序号缺失或重复");
                }
                let t = Track::parse(row, int(&play["quality"])).context("视频分段地址无效")?;
                size = size
                    .filter(|_| t.size > 0)
                    .and_then(|n| n.checked_add(t.size));
                if clips.len() > 1 {
                    segments.push(t.urls.clone());
                }
                if i == 0 {
                    videos.push(t);
                }
            }
            if let Some(first) = videos.first_mut() {
                first.size = size.unwrap_or(0);
            }
        }
        ensure!(
            !videos.is_empty(),
            "没有可用的视频流，请检查登录状态或访问权限"
        );
        videos.sort_by_key(|v| std::cmp::Reverse(v.rank()));
        videos.dedup_by_key(|v| v.side());
        Ok(Self {
            videos,
            audio,
            segments,
        })
    }
    fn pick(&self, quality: &str) -> Result<&Track> {
        let limit = match quality.trim().to_ascii_lowercase().as_str() {
            "best" | "" => i64::MAX,
            "4k" => 2160,
            "8k" => 4320,
            x => x.trim_end_matches('p').parse().context("画质选项无效")?,
        };
        ensure!(limit >= 0, "画质选项无效");
        self.videos
            .iter()
            .find(|s| s.side() <= limit)
            .or_else(|| self.videos.last())
            .context("无可用视频流")
    }
}
fn parse_id(raw: &str) -> Result<(String, i64)> {
    static ID: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let r = ID.get_or_init(|| {
        regex::Regex::new(
            r"(?:^|[^a-zA-Z0-9])(BV[a-zA-Z0-9]{10}|[aA][vV]\d{1,12})(?:$|[^a-zA-Z0-9])",
        )
        .unwrap()
    });
    let value = raw.trim();
    if (1..=12).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_digit()) {
        return Ok((value.into(), 1));
    }
    let cap = r
        .captures(value)
        .context("请粘贴有效 BV 号、AV 号或 B 站视频链接")?;
    let token = &cap[1];
    let id = if token.starts_with("BV") {
        token
    } else {
        &token[2..]
    };
    let page = value
        .split(['?', '&'])
        .find_map(|s| {
            s.strip_prefix("p=")?
                .split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse::<i64>()
                .ok()
        })
        .unwrap_or(1)
        .max(1);
    Ok((id.into(), page))
}
pub fn resolve(c: &Client, raw: &str) -> Result<(String, i64)> {
    if let Ok(pair) = parse_id(raw) {
        return Ok(pair);
    }
    let share = deeplink::classify(raw);
    ensure!(share["kind"] == "bili", "请粘贴 B 站视频链接");
    let mut u = net::trusted(
        &string(&share, "url").replacen("http://", "https://", 1),
        &["b23.tv", "bilibili.com"],
    )?;
    for _ in 0..5 {
        if let Ok(pair) = parse_id(u.as_str()) {
            return Ok(pair);
        }
        let res = net::send(c.get(u.clone()).header(REFERER, SITE))?;
        ensure!(
            res.status().is_redirection(),
            "该地址未指向具体视频，请选择单个视频的链接"
        );
        let target = u.join(
            res.headers()
                .get(reqwest::header::LOCATION)
                .context("短链接没有提供跳转地址")?
                .to_str()?,
        )?;
        u = net::trusted(target.as_str(), &["b23.tv", "bilibili.com"])?;
    }
    bail!("短链接跳转次数过多")
}
fn pages(v: &Value) -> Result<Vec<Value>> {
    let mut pages = vec![];
    for (i, p) in rows(&v["pages"]).iter().enumerate() {
        let cid = int(&p["cid"]);
        ensure!(cid > 0, "分 P 标识无效");
        pages.push(json!({"index":i+1,"cid":cid,"title":string(p,"part"),"duration":display_time(int(&p["duration"]))}));
    }
    if pages.is_empty() && int(&v["cid"]) > 0 {
        pages.push(json!({"index":1,"cid":v["cid"],"title":string(v,"title"),"duration":display_time(int(&v["duration"]))}));
    }
    ensure!(!pages.is_empty(), "这个视频没有可用的分 P");
    Ok(pages)
}
fn file_name(req: &Value, view: &Value, pg: &Value, multi: bool, quality: &str) -> String {
    let title = string(view, "title");
    let author = string(&view["owner"], "name");
    let date = if int(&view["pubdate"]) > 0 {
        OffsetDateTime::from_unix_timestamp(int(&view["pubdate"]))
            .ok()
            .map(|t| {
                let d = t.to_offset(UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC));
                format!("{:04}{:02}{:02}", d.year(), d.month() as u8, d.day())
            })
            .unwrap_or_default()
    } else {
        String::new()
    };
    let tpl = match string(req, "name_template") {
        "" => "{title}",
        t => t,
    };
    let page = int(&pg["index"]);
    let mut name = tpl
        .replace("{title}", if title.is_empty() { "无标题" } else { title })
        .replace(
            "{author}",
            if author.is_empty() {
                "未知作者"
            } else {
                author
            },
        )
        .replace("{bv}", string(view, "bvid"))
        .replace("{p}", &page.to_string())
        .replace("{date}", &date)
        .replace("{quality}", quality);
    if multi && tpl == "{title}" {
        let label = string(pg, "title");
        while name.len() > 110 {
            name.pop();
        }
        name += &format!("_P{page}");
        if !label.is_empty() {
            name.push('_');
            name += label;
        }
    }
    let mut stem = transfer::filename(name.trim_matches([' ', '-', '_']));
    while stem.len() > 175 {
        stem.pop();
    }
    format!("{stem}.mp4")
}
fn load(c: &Client, req: &Value, cookie: &str, is_download: bool) -> Result<Value> {
    let txt = ["text", "bvid", "url"]
        .iter()
        .map(|k| string(req, k))
        .find(|x| !x.is_empty())
        .context("缺少视频 ID")?;
    let (id, default_page) = resolve(c, txt)?;
    let param = if id.starts_with("BV") { "bvid" } else { "aid" };
    let v = data(get(c, "web-interface/view", cookie).query(&[(param, &id)]))?;
    let bv = string(&v, "bvid");
    ensure!(
        bv.starts_with("BV") && bv.len() == 12 && bv.bytes().all(|b| b.is_ascii_alphanumeric()),
        "平台未返回有效的视频编号"
    );
    let pages = pages(&v)?;
    let want = match int(&req["page"]) {
        0 => default_page,
        n => n,
    };
    if is_download {
        ensure!(
            (1..=pages.len() as i64).contains(&want),
            "选择的分 P 已不存在"
        )
    }
    let pnum = want.clamp(1, pages.len() as i64);
    let pg = &pages[pnum as usize - 1];
    let cid = int(&pg["cid"]);
    let referer = format!("{SITE}video/{bv}/?p={pnum}");
    let play = data(
        get(c, "player/playurl", cookie)
            .query(&[("bvid", bv), ("platform", "pc")])
            .query(&[("cid", cid), ("qn", 127), ("fnval", 4048), ("fourk", 1)]),
    )?;
    let sel = Selection::parse(&play)?;
    let title = string(&v, "title");
    let author = string(&v["owner"], "name");
    if is_download {
        let audio_only = req["audio_only"] == true;
        ensure!(
            !audio_only || !play["dash"].is_object() || sel.audio.is_some(),
            "这个视频没有可提取的音轨"
        );
        let video = sel.pick(if audio_only {
            "best"
        } else {
            string(req, "quality")
        })?;
        let label = video.label();
        let file = file_name(
            req,
            &v,
            pg,
            pages.len() > 1,
            if audio_only { "M4A" } else { &label },
        );
        let audio = sel
            .audio
            .as_ref()
            .map(|s| s.urls.as_slice())
            .unwrap_or_default();
        return Ok(
            json!({"title":title,"author":author,"filename":file,"quality":label,"referer":referer,"video":video.urls,"audio":audio,"segments":sel.segments}),
        );
    }
    let duration = int(&v["duration"]);
    let seconds = rows(&v["pages"])
        .get(pnum as usize - 1)
        .map(|x| int(&x["duration"]))
        .filter(|&d| d > 0)
        .unwrap_or(duration);
    let choices: Vec<_> = sel.videos.iter().map(|t| t.option(seconds)).collect();
    let need_login = cookie.is_empty() && sel.videos.iter().all(|t| t.q > 0 && t.q < 80);
    Ok(
        json!({"bvid":bv,"title":title,"author":author,"cover":string(&v,"pic"),"duration":display_time(duration),
        "pnum":pnum,"cid":cid,"pages":pages,"is_multi":pages.len()>1,"qualities":choices,"need_login":need_login,
        "audio_separate":sel.audio.is_some(),"audio_available":!play["dash"].is_object() || sel.audio.is_some()}),
    )
}
pub fn info(c: &Client, req: &Value, cookie: &str) -> Result<Value> {
    load(c, req, cookie, false)
}
pub fn plan(c: &Client, req: &Value, cookie: &str) -> Result<Value> {
    load(c, req, cookie, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids_and_multi_page_names() {
        assert_eq!(
            parse_id("分享 https://www.bilibili.com/video/BV1234567890/?p=4&f=1").unwrap(),
            ("BV1234567890".into(), 4)
        );
        assert_eq!(parse_id("AV1234").unwrap(), ("1234".into(), 1));
        assert!(parse_id("java123").is_err());
        assert!(parse_id("BVxxxxxxxxxxx").is_err());
        let v = json!({"title":"视频","owner":{"name":"作者"},"pages":[{"part":"A","cid":1},{"part":"B","cid":2}]});
        let p = pages(&v).unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(
            file_name(&json!({}), &v, &p[1], true, "4K"),
            "视频_P2_B.mp4"
        );
        assert_eq!(
            file_name(
                &json!({"name_template":"{author}-{title}-{p}-{quality}"}),
                &v,
                &p[0],
                true,
                "4K"
            ),
            "作者-视频-1-4K.mp4"
        );
        assert!(pages(&json!({})).is_err());
    }
    #[test]
    fn rank_tracks_and_preserve_backups() {
        let s=Selection::parse(&json!({"dash":{"video":[
        {"id":80,"width":1080,"height":1920,"baseUrl":"https://example.org/h","bandwidth":23},
        {"id":64,"width":1280,"height":720,"baseUrl":"https://example.org/l","bandwidth":7},
        {"id":80,"width":1080,"height":1920,"base_url":"https://example.org/b","bandwidth":45,"backup_url":["https://example.org/c","file:///no"]}],
        "audio":[{"baseUrl":"https://example.org/lo","bandwidth":10},{"baseUrl":"https://example.org/hi","bandwidth":20}]}})).unwrap();
        assert_eq!(s.videos.len(), 2);
        let h = s.pick("best").unwrap();
        assert_eq!(h.side(), 1080);
        assert_eq!(h.urls, ["https://example.org/b", "https://example.org/c"]);
        assert_eq!(s.pick("720P").unwrap().side(), 720);
        assert_eq!(s.pick("480").unwrap().side(), 720);
        assert_eq!(s.audio.as_ref().unwrap().bps, 20);
    }
    #[test]
    fn single_track_and_no_silent_partial_video() {
        let s = Selection::parse(
            &json!({"quality":64,"durl":[{"url":"https://example.org/v","size":256}]}),
        )
        .unwrap();
        assert!(s.audio.is_none());
        assert_eq!(s.pick("").unwrap().side(), 720);
        assert!(Selection::parse(
            &json!({"durl":[{"url":"https://example.org/1"},{"url":"https://example.org/2"}]})
        )
        .is_err());
        assert!(Selection::parse(&json!({"dash":{"video":[{"baseUrl":"file:///bad"}]}})).is_err());
    }
    #[test]
    fn sequence_requires_all_segments_and_orders_backups() {
        let mut input = json!({"quality":64,"durl":[
           {"url":"https://example.org/b","order":2,"size":23},
           {"url":"https://example.org/a","order":1,"size":16,"backup_url":["https://example.org/other"]}]});
        let s = Selection::parse(&input).unwrap();
        assert_eq!(s.videos.len(), 1);
        assert_eq!(s.videos[0].size, 39);
        assert_eq!(
            s.segments[0],
            ["https://example.org/a", "https://example.org/other"]
        );
        assert_eq!(s.segments[1], ["https://example.org/b"]);
        for order in [0, 1, 3] {
            input["durl"][0]["order"] = json!(order);
            assert!(Selection::parse(&input).is_err());
        }
        input["durl"][0]["order"] = json!(2);
        input["durl"][0]["url"] = json!("file:///invalid");
        assert!(Selection::parse(&input).is_err());
    }
}
