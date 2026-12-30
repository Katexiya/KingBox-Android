use super::view::*;
use crate::{
    deeplink,
    net::{int, rows, string},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub enum Site {
    #[default]
    Bili,
    Douyin,
}
impl Site {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "bili" => Ok(Self::Bili),
            "douyin" => Ok(Self::Douyin),
            _ => bail!("仅支持 B 站和抖音视频"),
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Self::Bili => "bili",
            Self::Douyin => "douyin",
        }
    }
    fn popup(self) -> &'static str {
        match self {
            Self::Bili => "biliSheet",
            Self::Douyin => "dySheet",
        }
    }
}
#[derive(Default, Copy, Clone, PartialEq, Eq)]
enum Output {
    #[default]
    Video,
    Audio,
}

fn audio_available(site: Site, data: &Value) -> bool {
    match site {
        Site::Bili => data["audio_available"] != false,
        Site::Douyin => {
            data["preview_only"] != true
                && data["can_download"] != false
                && int(&data["images"]) == 0
                && data["kind"] != "图集"
        }
    }
}

#[derive(Default)]
pub struct Video {
    pub active: Site,
    bili: Value,
    douyin: Value,
    link: String,
    sheet: Option<Site>,
    output: Output,
}
impl Video {
    pub fn select(&mut self, v: &mut View, site: Site) {
        self.active = site;
        v.attr("videoPreview", "data-site", site.key());
    }
    pub fn dismiss(&mut self, v: &mut View) -> bool {
        v.invalidate("detail");
        self.output = Output::Video;
        if let Some(site) = self.sheet.take() {
            v.on(site.popup(), false);
            return true;
        }
        false
    }
    pub fn clear(&mut self, v: &mut View, site: Site, reset_input: bool) {
        self.dismiss(v);
        if reset_input {
            v.value("videoInput", "");
            v.focus("videoInput");
        }
        v.show("videoPreview", false);
        v.text("videoNote", "");
        v.attr("videoInput", "aria-invalid", "false");
        match site {
            Site::Bili => self.bili = Value::Null,
            Site::Douyin => {
                self.douyin = Value::Null;
                self.link.clear();
            }
        }
    }
    pub fn parse(&mut self, v: &mut View, site: Site, input: &str, page: i64) -> Result<()> {
        let input = input.trim();
        ensure!(!input.is_empty(), "请先粘贴链接");
        ensure!(input.len() <= 16384, "分享内容过长");
        self.clear(v, self.active, false);
        self.select(v, site);
        v.value("videoInput", input);
        match site {
            Site::Bili => v.call(
                "detail",
                "bili_bv_info",
                json!({"text":input,"page":page}),
                "正在解析视频",
            ),
            Site::Douyin => v.call(
                "detail",
                "douyin_detail",
                json!({"link":input}),
                "正在解析作品",
            ),
        }
        Ok(())
    }
    pub fn share(&mut self, v: &mut View, text: &str) -> Result<()> {
        ensure!(!text.trim().is_empty(), "请粘贴视频链接或输入 BV 号");
        ensure!(text.len() <= 16384, "分享内容过长，请只粘贴链接");
        let d = deeplink::classify(text);
        ensure!(d["matched"] == true, "{}", string(&d, "message"));
        let s = Site::parse(string(&d, "kind"))?;
        let u = match string(&d, "url") {
            "" => string(&d, "text"),
            u => u,
        };
        self.parse(v, s, u, int(&d["page"]))
    }
    pub fn resolved(&mut self, v: &mut View, api: &str, params: &Value, data: Value) -> Result<()> {
        match api {
            "bili_bv_info" | "bili_info" => {
                ensure!(!string(&data, "bvid").is_empty(), "没有找到视频编号");
                self.bili = data;
                self.present(v, Site::Bili)
            }
            "douyin_detail" => {
                self.link = string(params, "link").to_owned();
                self.douyin = data;
                self.present(v, Site::Douyin)
            }
            _ => bail!("未知的视频响应"),
        }
    }
    fn render_output(&self, v: &mut View, site: Site) {
        let (d, prefix) = match site {
            Site::Bili => (&self.bili, "bs"),
            Site::Douyin => (&self.douyin, "ds"),
        };
        let audio = self.output == Output::Audio;
        let preview = d["preview_only"] == true;
        let allowed = !preview && d["can_download"] != false;
        let album = int(&d["images"]) > 0;
        let mode = format!("{prefix}Mode");
        v.show(&mode, audio_available(site, d));
        v.select("output", &mode, if audio { "audio" } else { "video" });
        v.show(&format!("{prefix}QualityRow"), allowed && !audio);
        v.show(&format!("{prefix}Format"), audio);
        v.text(
            &format!("{prefix}Action"),
            if audio {
                "仅下载音频"
            } else if album {
                "下载图集"
            } else {
                "下载视频"
            },
        );
        let hint = match site {
            Site::Bili if audio && d["audio_separate"] == true => {
                "直接下载独立音轨，节省流量".to_owned()
            }
            _ if audio => "需先下载视频，提取后只保留音频".to_owned(),
            Site::Bili if d["need_login"] == true => "登录后可能有更多画质".to_owned(),
            Site::Bili if d["audio_available"] == false => "当前分集没有可用音轨".to_owned(),
            Site::Bili => "以当前账号可用的清晰度为准".to_owned(),
            Site::Douyin if preview => "当前只能查看公开资料，登录后可检查下载权限。".to_owned(),
            Site::Douyin if !allowed => "此作品没有开放下载权限".to_owned(),
            Site::Douyin if album => format!("{} 张图片，含可用的实况视频", int(&d["images"])),
            Site::Douyin => "按作品开放的下载权限保存".to_owned(),
        };
        v.text(&format!("{prefix}Hint"), hint);
    }
    fn present(&mut self, v: &mut View, site: Site) -> Result<()> {
        let (d, prefix) = match site {
            Site::Bili => (&self.bili, "bs"),
            Site::Douyin => (&self.douyin, "ds"),
        };
        ensure!(d.is_object(), "请先解析链接");
        if self.sheet != Some(site) || !audio_available(site, d) {
            self.output = Output::Video;
        }
        self.active = site;
        self.sheet = Some(site);
        let title = match string(d, "title") {
            "" => "无标题",
            val => val,
        };
        let meta = join(&[
            string(d, "author"),
            string(d, "duration"),
            string(d, "kind"),
            string(d, "best"),
        ]);
        for (key, part) in [(prefix, "Name"), ("video", "Title")] {
            v.text(&format!("{key}{part}"), title);
            v.text(&format!("{key}Meta"), &meta);
            v.image(&format!("{key}Cover"), string(d, "cover"));
            v.show(
                &format!("{key}Cover"),
                !image_url(string(d, "cover")).is_empty(),
            );
            v.show(&format!("{key}Preview"), true);
        }
        let mut choices = String::new();
        match site {
            Site::Bili => {
                let pages = rows(&d["pages"]);
                let html = pages
                    .iter()
                    .map(|p| {
                        let num = val(&p["index"]);
                        option(
                            &num,
                            &format!(
                                "P{} · {}",
                                num,
                                join(&[string(p, "title"), string(p, "duration")])
                            ),
                        )
                    })
                    .collect::<String>();
                v.html("bsPage", html);
                v.value("bsPage", int(&d["pnum"]).max(1));
                v.show("bsPageRow", pages.len() > 1);
                for q in rows(&d["qualities"]) {
                    choices += &option(
                        &val(&q["id"]),
                        &join(&[string(q, "label"), string(q, "codec"), string(q, "size")]),
                    );
                }
            }
            Site::Douyin => {
                let preview = d["preview_only"] == true;
                v.text(
                    "dySheetHeading",
                    if preview {
                        "公开作品预览"
                    } else {
                        "下载选项"
                    },
                );
                v.show("dsDownload", !preview && d["can_download"] != false);
                v.show("dsGuest", preview);
                for q in rows(&d["options"]) {
                    choices += &option(string(q, "value"), string(q, "label"));
                }
            }
        }
        if choices.is_empty() {
            choices = option("best", "最高可用画质");
        }
        v.html(&format!("{prefix}Quality"), choices);
        self.render_output(v, site);
        v.text("videoNote", "");
        v.on(site.popup(), true);
        Ok(())
    }
    pub fn refresh_guest_sheet(&self, v: &mut View) {
        if self.sheet == Some(Site::Douyin) && self.douyin["preview_only"] == true {
            v.call(
                "detail",
                "douyin_detail",
                json!({"link":self.link}),
                "正在确认作品权限",
            );
        }
    }
    pub fn reset_part(&self, v: &mut View) {
        if self.sheet == Some(Site::Bili) {
            v.value("bsPage", int(&self.bili["pnum"]).max(1));
        }
    }
    pub fn event(&mut self, v: &mut View, name: &str, ev: &Value) -> Result<bool> {
        match name {
            "videoClear" | "videoChanged" => self.clear(v, self.active, name == "videoClear"),
            "reopenVideo" => self.present(v, self.active)?,
            "videoOutput" => {
                let site = self.sheet.context("请先选择视频")?;
                let data = match site {
                    Site::Bili => &self.bili,
                    Site::Douyin => &self.douyin,
                };
                self.output = match string(ev, "arg") {
                    "video" => Output::Video,
                    "audio" if audio_available(site, data) => Output::Audio,
                    _ => bail!("此作品不支持仅下载音频"),
                };
                self.render_output(v, site);
            }
            "changePage" => {
                let page = field(ev, "bsPage")
                    .parse::<i64>()
                    .context("分 P 编号不正确")?;
                ensure!(
                    rows(&self.bili["pages"])
                        .iter()
                        .any(|p| int(&p["index"]) == page),
                    "该分 P 不存在"
                );
                v.call(
                    "detail",
                    "bili_info",
                    json!({"bvid":self.bili["bvid"],"page":page}),
                    "正在更新分集信息",
                );
            }
            "closeDySheet" | "closeBiliSheet" => {
                self.dismiss(v);
            }
            "biliConfirmDownload" => {
                ensure!(self.sheet == Some(Site::Bili), "请先选择视频");
                let page = field(ev, "bsPage").parse::<i64>().unwrap_or(1);
                ensure!(
                    page == int(&self.bili["pnum"]).max(1),
                    "请等待分 P 解析完成"
                );
                let audio = self.output == Output::Audio;
                let quality = if audio {
                    "best"
                } else {
                    field(ev, "bsQuality")
                };
                ensure!(
                    quality == "best"
                        || rows(&self.bili["qualities"])
                            .iter()
                            .any(|q| val(&q["id"]) == quality),
                    "请选择画质"
                );
                v.call(
                    "queue",
                    "bili_download",
                    json!({"page":page,"quality":quality,"bvid":self.bili["bvid"],"audio_only":audio}),
                    "正在加入下载队列",
                );
                self.dismiss(v);
            }
            "dyOriginal" => {
                ensure!(
                    self.sheet == Some(Site::Douyin) && self.douyin["preview_only"] == true,
                    "请先选择作品"
                );
                v.effect(
                    "openDouyin",
                    json!({"id":self.douyin["aweme_id"],"album":int(&self.douyin["images"])>0}),
                );
            }
            "dyConfirmDownload" => {
                ensure!(
                    self.douyin["preview_only"] != true && self.douyin["can_download"] != false,
                    "请在抖音确认作品的下载权限"
                );
                ensure!(
                    self.sheet == Some(Site::Douyin) && !self.link.is_empty(),
                    "请先选择作品"
                );
                let audio = self.output == Output::Audio;
                let quality = if audio {
                    "best"
                } else {
                    field(ev, "dsQuality")
                };
                ensure!(
                    quality == "best"
                        || rows(&self.douyin["options"])
                            .iter()
                            .any(|q| string(q, "value") == quality),
                    "请选择画质"
                );
                v.call(
                    "queue",
                    "douyin_download",
                    json!({"link":self.link,"quality":quality,"audio_only":audio}),
                    "正在加入下载队列",
                );
                self.dismiss(v);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn soundtrack_is_explicit_respects_parts_and_resets_when_dismissed() {
        let mut video = Video::default();
        let mut v = View::default();
        let info = json!({"bvid":"BV1234567890","pages":[{"index":1},{"index":2}],"pnum":1,"audio_separate":true});
        video
            .resolved(&mut v, "bili_bv_info", &json!({}), info.clone())
            .unwrap();
        assert!(v.ops.contains(&json!(["show", "bsMode", true])));
        video
            .event(&mut v, "videoOutput", &json!({"arg":"audio"}))
            .unwrap();
        assert!(v.ops.contains(&json!(["show", "bsQualityRow", false])));
        assert!(v.ops.contains(&json!(["show", "bsFormat", true])));
        assert!(v
            .ops
            .contains(&json!(["text", "bsHint", "直接下载独立音轨，节省流量"])));
        let fields = json!({"fields":{"bsPage":"2"}});
        video.event(&mut v, "changePage", &fields).unwrap();
        assert!(video.event(&mut v, "biliConfirmDownload", &fields).is_err());
        let mut part = info;
        part["pnum"] = json!(2);
        let req = v.requests.pop().unwrap();
        video.resolved(&mut v, req.api, &req.params, part).unwrap();
        video.event(&mut v, "biliConfirmDownload", &fields).unwrap();
        let download = v.requests.pop().unwrap();
        assert_eq!(download.api, "bili_download");
        assert_eq!(download.params["audio_only"], true);
        assert_eq!(download.params["page"], 2);
        video.event(&mut v, "reopenVideo", &json!({})).unwrap();
        video
            .event(
                &mut v,
                "biliConfirmDownload",
                &json!({"fields":{"bsPage":"2","bsQuality":"best"}}),
            )
            .unwrap();
        assert_eq!(v.requests.pop().unwrap().params["audio_only"], false);
    }

    #[test]
    fn douyin_video_audio_does_not_accept_albums_guests_or_revoked_rights() {
        let mut video = Video::default();
        let mut v = View::default();
        let params = json!({"link":"123"});
        let event = json!({"arg":"audio"});
        for data in [
            json!({"preview_only":true}),
            json!({"images":2}),
            json!({"can_download":false}),
        ] {
            video
                .resolved(&mut v, "douyin_detail", &params, data)
                .unwrap();
            assert!(v.ops.contains(&json!(["show", "dsMode", false])));
            assert!(video.event(&mut v, "videoOutput", &event).is_err());
            video.dismiss(&mut v);
            v.ops.clear();
        }
        video
            .resolved(
                &mut v,
                "douyin_detail",
                &params,
                json!({"kind":"视频","images":0}),
            )
            .unwrap();
        video.event(&mut v, "videoOutput", &event).unwrap();
        video
            .event(&mut v, "dyConfirmDownload", &json!({}))
            .unwrap();
        let req = v.requests.pop().unwrap();
        assert_eq!(req.api, "douyin_download");
        assert_eq!(
            req.params,
            json!({"link":"123","quality":"best","audio_only":true})
        );
    }

    #[test]
    fn one_input_handles_both_platforms_and_forgets_an_old_preview() {
        let mut s = Video::default();
        let mut v = View::default();
        s.share(&mut v, "复制链接 https://v.douyin.com/test/ 分享")
            .unwrap();
        assert_eq!(v.requests.pop().unwrap().api, "douyin_detail");
        s.resolved(
            &mut v,
            "douyin_detail",
            &json!({"link":"a"}),
            json!({"images":2,"title":"abc"}),
        )
        .unwrap();
        s.event(&mut v, "videoChanged", &json!({})).unwrap();
        assert!(s.event(&mut v, "reopenVideo", &json!({})).is_err());
        s.share(&mut v, "BV1xx411c7mD").unwrap();
        assert_eq!(v.requests.pop().unwrap().api, "bili_bv_info");
        assert_eq!(s.active, Site::Bili);
        assert!(s.share(&mut v, " ").is_err());
        assert!(v.requests.is_empty());
    }
    #[test]
    fn a_public_card_opens_only_the_original_and_refreshes_after_sign_in() {
        let mut video = Video::default();
        let mut v = View::default();
        let post = json!({"preview_only":true,"aweme_id":"7500000000000000000","title":"公开作品","images":0});
        let link = json!({"link":"https://www.douyin.com/video/7500000000000000000"});
        video
            .resolved(&mut v, "douyin_detail", &link, post)
            .unwrap();
        assert!(v.ops.contains(&json!(["show", "dsGuest", true])));
        assert!(v.ops.contains(&json!(["show", "dsDownload", false])));
        assert!(video
            .event(
                &mut v,
                "dyConfirmDownload",
                &json!({"fields":{"dsQuality":"best"}})
            )
            .is_err());
        assert!(v.requests.is_empty());
        assert!(video.event(&mut v, "dyOriginal", &json!({})).unwrap());
        assert_eq!(v.effects[0].name, "openDouyin");
        assert_eq!(v.effects[0].args["id"], "7500000000000000000");
        video.refresh_guest_sheet(&mut v);
        assert_eq!(v.requests.len(), 1);
        assert_eq!(v.requests[0].api, "douyin_detail");
        assert_eq!(v.requests[0].params, link);
        video.dismiss(&mut v);
        let mut v = View::default();
        video.refresh_guest_sheet(&mut v);
        assert!(v.requests.is_empty());
        assert!(video.event(&mut v, "dyOriginal", &json!({})).is_err());
    }
    #[test]
    fn incoming_video_stops_at_the_picker_before_any_download() {
        let mut s = Video::default();
        let mut v = View::default();
        s.share(&mut v, "https://www.bilibili.com/video/BV1234567890?p=2")
            .unwrap();
        assert_eq!(v.requests.len(), 1);
        let req = v.requests.remove(0);
        assert_eq!(req.api, "bili_bv_info");
        assert_eq!(req.params["page"], 2);
        s.resolved(&mut v,req.api,&req.params,json!({"bvid":"BV1234567890","pnum":2,"pages":[{"index":1},{"index":2}],"qualities":[{"id":"720","label":"720P"}]})).unwrap();
        assert!(v.requests.is_empty());
        assert!(s
            .event(
                &mut v,
                "biliConfirmDownload",
                &json!({"fields":{"bsPage":"1","bsQuality":"720"}})
            )
            .is_err());
        s.event(
            &mut v,
            "biliConfirmDownload",
            &json!({"fields":{"bsPage":"2","bsQuality":"720"}}),
        )
        .unwrap();
        assert_eq!(v.requests[0].params["page"], 2);
        assert_eq!(v.requests[0].api, "bili_download");
        assert!(!s.dismiss(&mut v));
    }
    #[test]
    fn clearing_or_switching_input_cannot_enqueue_the_old_link() {
        let mut s = Video::default();
        let mut v = View::default();
        assert!(s.share(&mut v, "https://example.org/foo").is_err());
        s.resolved(
            &mut v,
            "douyin_detail",
            &json!({"link":"a"}),
            json!({"images":2,"title":"<bad>"}),
        )
        .unwrap();
        s.clear(&mut v, Site::Douyin, false);
        assert!(s
            .event(
                &mut v,
                "dyConfirmDownload",
                &json!({"fields":{"dsQuality":"best"}})
            )
            .is_err());
        assert!(v.requests.is_empty());
    }
}
