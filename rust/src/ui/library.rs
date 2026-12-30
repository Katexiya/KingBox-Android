use super::view::*;
use crate::{
    catalog,
    engine::Engine,
    net::{int, rows, string},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const RETRY: &str = r#"<button type="button" class="btn primary" data-action="doMusicAction" data-fields="musicKw">重新搜索</button>"#;

#[derive(Default, PartialEq)]
enum Sheet {
    #[default]
    Closed,
    Batch,
    Check(Delivery, Box<Value>),
    Versions(Delivery),
    PlaybackVersions(String),
}
#[derive(Copy, Clone, PartialEq)]
pub(super) enum Delivery {
    Download,
    Share,
    Selection,
}
impl Delivery {
    fn send(self, v: &mut View, mut item: Value) {
        match self {
            Self::Share => {
                item["save_lyric"] = json!(false);
                v.call("share", "download_music", item, "正在准备分享");
            }
            Self::Download => v.call("queue", "download_music", item, "正在加入下载队列"),
            Self::Selection => v.call(
                "batch",
                "batch",
                json!({"quality":item["quality"],"items":[item]}),
                "正在加入下载队列",
            ),
        }
    }
}
#[derive(Default)]
pub struct Library {
    filter: String,
    showing: bool,
    providers: Vec<Value>,
    pub tracks: Vec<Value>,
    selected: BTreeSet<usize>,
    unavailable: BTreeMap<String, &'static str>,
    keyword: String,
    result_hint: String,
    versions: Vec<Value>,
    sheet: Sheet,
    download_quality: String,
}
pub fn track_key(r: &Value) -> String {
    format!("{}:{}", string(r, "platform"), val(&r["id"]))
}
pub fn track_label(r: &Value) -> String {
    join(&[
        string(r, "artist"),
        string(r, "platform_name"),
        string(r, "duration"),
        if r["trial"] == true { "试听" } else { "" },
    ])
}
fn downloadable(track: &Value) -> bool {
    track["can_download"] != false && track["trial"] != true
}
fn search_problem(code: &Value) -> &'static str {
    match code.as_str() {
        Some("timeout") => "搜索超时，请稍后重试",
        Some("network") => "连接失败，请检查网络",
        Some("busy") => "平台繁忙，请稍后重试",
        Some("format") => "平台返回的曲目信息不完整",
        _ => "平台暂未提供搜索结果",
    }
}
pub fn download_value(track: &Value, quality: &str) -> Result<Value> {
    ensure!(downloadable(track), "这个版本暂未开放完整下载");
    let mut req = json!({"quality":quality});
    for key in [
        "id",
        "platform",
        "name",
        "artist",
        "album",
        "cover",
        "duration_ms",
    ] {
        req[key] = track[key].clone();
    }
    Ok(req)
}
impl Library {
    pub fn init(&mut self, core: &Engine, v: &mut View) -> Result<()> {
        self.providers = rows(&core.request("music_platforms", &json!({}))?["items"]).to_vec();
        self.download_quality = match string(&core.settings.public()?, "music_quality") {
            "128" => "128",
            "320" => "320",
            "hires" => "hires",
            _ => "lossless",
        }
        .into();
        v.value("dlQuality", &self.download_quality);
        v.value("pDlQuality", &self.download_quality);
        self.chips(v);
        if self.showing {
            self.reset(v);
        }
        Ok(())
    }
    fn chips(&self, v: &mut View) {
        let chip = |key: &str, label: &str| {
            button(
                "musicPlatform",
                key,
                label,
                if key == self.filter {
                    "chip on"
                } else {
                    "chip"
                },
            )
        };
        let mut html = chip("", "全部");
        for row in &self.providers {
            html += &chip(string(row, "key"), string(row, "name"));
        }
        v.html("platChips", html);
        v.select("arg", "platChips", &self.filter);
    }
    fn include(&self, r: &Value) -> bool {
        self.filter.is_empty() || r["platform"] == self.filter
    }
    pub fn queue_for(&self, index: &str) -> Result<(Vec<Value>, usize)> {
        let track = idx(&self.tracks, index)?;
        ensure!(track["trial"] != true, "这个版本仅提供试听");
        ensure!(self.include(track), "请选择当前平台的歌曲");
        let items: Vec<_> = self
            .tracks
            .iter()
            .filter(|r| self.include(r) && r["trial"] != true)
            .cloned()
            .collect();
        let key = track_key(track);
        let pos = items
            .iter()
            .position(|r| track_key(r) == key)
            .context("曲目已更新")?;
        Ok((items, pos))
    }
    pub fn discard_clip(&mut self, v: &mut View, page: &str, key: &str) {
        // A search may have replaced this list during buffering. Match by
        // provider and id, preserving the user's other batch selections.
        let mut selected = BTreeSet::new();
        let mut kept = 0;
        let mut old = 0;
        self.tracks.retain(|track| {
            let keep = track_key(track) != key;
            if keep {
                if self.selected.contains(&old) {
                    selected.insert(kept);
                }
                kept += 1;
            }
            old += 1;
            keep
        });
        if old != kept {
            self.selected = selected;
            if self.sheet == Sheet::Batch {
                self.dismiss(v);
            }
            self.render_tracks(v);
            self.paint(v, page);
        }
        if self.versions.iter().any(|track| track_key(track) == key) {
            self.versions.retain(|track| track_key(track) != key);
            if matches!(self.sheet, Sheet::Versions(_) | Sheet::PlaybackVersions(_)) {
                self.render_versions(v);
            }
        }
    }
    pub fn fab(&self, v: &mut View, page: &str) {
        v.on("fabDl", !self.selected.is_empty() && page == "music");
        v.text("fabN", self.selected.len());
    }
    // Changing a selection must not recreate every album thumbnail and button.
    fn update_picks(&self, v: &mut View, page: &str) {
        let mut visible = self
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, row)| self.include(row) && downloadable(row))
            .peekable();
        let all = visible.peek().is_some() && visible.all(|(i, _)| self.selected.contains(&i));
        v.checked("musicAll", all);
        v.ops.push(json!(["picks", "musicList", self.selected]));
        self.fab(v, page);
    }
    // Keep the same row indices, images and input focus while filtering.
    fn render_tracks(&self, v: &mut View) {
        let mut list = String::new();
        for (i, row) in self.tracks.iter().enumerate() {
            let provider = esc(string(row, "platform"));
            let checked = self.selected.contains(&i);
            let title = esc(string(row, "name"));
            let meta = esc(&track_label(row));
            let can = downloadable(row);
            let mark = if can {
                format!(
                    r#"<button class="choose" aria-label="选择 {title}" aria-pressed="{checked}" data-action="musicPick" data-arg="{i}"><span class="pick">{}</span></button>"#,
                    check(true)
                )
            } else {
                r#"<span class="trial">仅听</span>"#.to_owned()
            };
            list += &format!(
                r#"<div class="item song" data-row="{i}" data-provider="{provider}"><button class="song-play" data-action="openPlayer" data-arg="{i}"><span class="type-icon">{}{}</span><span class="main"><strong>{title}</strong><small>{meta}</small></span></button>{mark}</div>"#,
                icon("play"),
                cover(row)
            );
        }
        v.html("musicList", list);
    }
    fn paint(&self, v: &mut View, page: &str) {
        let mut count = 0;
        let mut all = true;
        let mut available = 0;
        for (i, row) in self
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, r)| self.include(r))
        {
            if downloadable(row) {
                available += 1;
                all &= self.selected.contains(&i);
            }
            count += 1;
        }
        v.ops.push(json!(["filterRows", "musicList", self.filter]));
        v.show("musicList", count > 0);
        v.show("musicEmpty", count == 0);
        v.show("musicAllWrap", available > 0);
        v.checked("musicAll", available > 0 && all);
        v.text("musicCount", format!("{count} 首"));
        // Whether an adapter used its secondary endpoint is a test diagnostic.
        v.text(
            "musicTip",
            if self.filter.is_empty() {
                self.result_hint.as_str()
            } else {
                ""
            },
        );
        if count == 0 {
            let offline = if self.filter.is_empty() {
                !self.unavailable.is_empty()
            } else {
                self.unavailable.contains_key(&self.filter)
            };
            if offline {
                let other = if self.filter.is_empty() || self.tracks.is_empty() {
                    String::new()
                } else {
                    button("musicPlatform", "", "查看全部", "btn ghost")
                };
                let message = self
                    .unavailable
                    .get(&self.filter)
                    .copied()
                    .unwrap_or("暂时没有收到搜索结果");
                let retry = if !self.filter.is_empty() && !self.keyword.is_empty() {
                    r#"<button type="button" class="btn primary" data-action="retryProvider" data-fields="musicKw">重新搜索此平台</button>"#
                } else {
                    RETRY
                };
                v.html("musicEmpty",format!(r#"<div class="empty">{message}<div class="actions">{retry}{other}</div></div>"#));
            } else if self.filter.is_empty() {
                v.empty("musicEmpty", "没找到歌曲，试试其他关键词")
            } else {
                v.html(
                    "musicEmpty",
                    format!(
                        r#"<div class="empty">该平台没有匹配结果{}</div>"#,
                        button("musicPlatform", "", "查看全部", "btn ghost")
                    ),
                );
            }
        }
        self.fab(v, page);
    }
    pub fn catalog_result(&mut self, v: &mut View, page: &str, params: &Value, data: &Value) {
        self.keyword = string(params, "keyword").to_owned();
        self.results(v, page, data);
    }
    pub fn retry_result(&mut self, v: &mut View, page: &str, params: &Value, data: &Value) {
        let key = params["platforms"][0].as_str().unwrap_or_default();
        if !self.showing || params["keyword"] != self.keyword || !self.unavailable.contains_key(key)
        {
            return;
        }
        if let Some(code) = data["errors"].get(key) {
            self.unavailable
                .insert(key.to_owned(), search_problem(code));
        } else {
            self.unavailable.remove(key);
            // Only a missing provider is retried. Appending preserves every
            // selected index and the playback queue of the original search.
            self.tracks.extend(
                rows(&data["items"])
                    .iter()
                    .filter(|r| r["platform"] == key && r["trial"] != true)
                    .cloned(),
            );
            self.render_tracks(v);
        }
        self.paint(v, page);
    }
    pub fn results(&mut self, v: &mut View, page: &str, data: &Value) {
        self.tracks = rows(&data["items"])
            .iter()
            .filter(|r| r["trial"] != true)
            .cloned()
            .collect();
        self.selected.clear();
        let playlist = &data["playlist"];
        let title = if !string(playlist, "name").is_empty() {
            string(playlist, "name")
        } else {
            "搜索结果"
        };
        if playlist.is_object() {
            self.filter.clear();
            v.select("arg", "platChips", &self.filter);
        }
        v.text("musicTitle", title);
        let mut hints = vec![];
        if int(&data["hidden"]) > 0 {
            hints.push(format!(
                "已隐藏 {} 条短片段或试听结果",
                int(&data["hidden"])
            ));
        }
        if data["truncated"] == true {
            hints.push(format!(
                "歌单共 {} 首，已导入部分曲目",
                int(&playlist["total"])
            ));
        }
        if !string(data, "empty_note").is_empty() {
            hints.push(string(data, "empty_note").into());
        }
        // Only provider IDs and fixed local labels are retained.
        self.unavailable = data["errors"]
            .as_object()
            .map(|map| {
                map.iter()
                    .map(|(key, code)| (key.clone(), search_problem(code)))
                    .collect()
            })
            .unwrap_or_default();
        self.result_hint = hints.join(" · ");
        self.showing = true;
        v.class("$body", "catalog-open", true);
        v.show("musicHome", false);
        v.show("musicListCard", true);
        if page == "music" {
            v.ops.push(json!(["scroll", "pages", 0]));
        }
        self.render_tracks(v);
        self.paint(v, page);
    }
    pub fn dismiss(&mut self, v: &mut View) -> bool {
        if self.sheet == Sheet::Closed {
            return false;
        }
        v.invalidate("versions");
        v.on("dlSheet", false);
        v.on("verSheet", false);
        self.sheet = Sheet::Closed;
        true
    }
    pub fn versions(&mut self, v: &mut View, track: &Value) {
        if matches!(
            string(track, "quality"),
            "128" | "320" | "lossless" | "hires"
        ) {
            self.download_quality = string(track, "quality").into();
        }
        self.open_versions(v, track, Sheet::Versions(Delivery::Download));
    }
    pub(super) fn export(
        &mut self,
        v: &mut View,
        track: &Value,
        quality: &str,
        delivery: Delivery,
    ) -> Result<()> {
        let item = download_value(track, quality)?;
        if track["platform"] == "qq" {
            self.download_quality = quality.to_owned();
            self.open_versions(v, track, Sheet::Check(delivery, Box::new(item)));
        } else {
            delivery.send(v, item);
        }
        Ok(())
    }
    pub fn playback_versions(&mut self, v: &mut View, track: &Value) {
        self.open_versions(v, track, Sheet::PlaybackVersions(track_key(track)));
    }
    pub fn offer_playback_versions(&mut self, v: &mut View, track: &Value) {
        if self.sheet == Sheet::Closed {
            self.playback_versions(v, track);
            v.text("verNote", "QQ 音乐未提供当前版本，点选下方版本在这里播放。");
        }
    }
    fn open_versions(&mut self, v: &mut View, track: &Value, sheet: Sheet) {
        let play = matches!(sheet, Sheet::PlaybackVersions(_));
        let direct = matches!(sheet, Sheet::Check(_, _));
        self.sheet = sheet;
        self.versions.clear();
        v.text(
            "verSheetHeading",
            if play {
                "换版本播放"
            } else if direct {
                "检查下载权限"
            } else {
                "选择下载版本"
            },
        );
        v.text(
            "verNote",
            if play {
                "请确认歌手和时长，点选后播放。"
            } else if direct {
                "优先检查已选曲目，不会自动换歌。"
            } else {
                "请确认歌手和时长，点选后下载。"
            },
        );
        v.on("verSheet", true);
        let quality = if play { "320" } else { &self.download_quality };
        let choices = catalog::playback_alternatives(track, &self.tracks, 24);
        let request = json!({"id":track["id"],"platform":track["platform"],"name":track["name"],"artist":track["artist"],"duration_ms":track["duration_ms"],
            "quality":quality,"choices":choices,"playback":play,"prefer_selected":direct});
        // Keep the local picker immediate for saved lists that already
        // contain other sources. Searches may have contradictory rights.
        if play
            && track["platform"] != "qq"
            && self.keyword.is_empty()
            && !choices.iter().any(|r| r["extra"]["listed_free"] == true)
            && choices
                .iter()
                .any(|row| row["platform"] != track["platform"])
        {
            self.versions = choices;
            self.render_versions(v);
            return;
        }
        v.empty(
            "verList",
            if play {
                "正在检查可播版本…"
            } else {
                "正在检查可下载版本…"
            },
        );
        v.call("versions", "music_versions", request, "");
    }
    pub fn versions_result(&mut self, v: &mut View, data: &Value) {
        match &self.sheet {
            Sheet::Check(delivery, item) if data["selected"] == true => {
                let (target, request) = (*delivery, item.as_ref().clone());
                self.dismiss(v);
                target.send(v, request);
                return;
            }
            Sheet::Check(delivery, _) => {
                v.text(
                    "verSheetHeading",
                    if *delivery == Delivery::Share {
                        "选择分享版本"
                    } else {
                        "选择下载版本"
                    },
                );
                v.text(
                    "verNote",
                    if *delivery == Delivery::Share {
                        "原版本暂不可下载。点选其他版本后下载并分享。"
                    } else {
                        "原版本暂不可下载。请确认歌手、专辑和音质。"
                    },
                );
                self.sheet = Sheet::Versions(*delivery);
            }
            Sheet::Versions(_) | Sheet::PlaybackVersions(_) => {}
            Sheet::Closed | Sheet::Batch => return,
        }
        let play = matches!(self.sheet, Sheet::PlaybackVersions(_));
        let mut seen: BTreeSet<_> = self.versions.iter().map(track_key).collect();
        self.versions.extend(
            rows(&data["items"])
                .iter()
                .filter(|row| {
                    row["trial"] != true
                        && (play || downloadable(row))
                        && seen.insert(track_key(row))
                })
                .cloned(),
        );
        self.render_versions(v);
    }
    pub fn take_playback_version(
        &mut self,
        v: &mut View,
        current: &Value,
        arg: &str,
    ) -> Result<Value> {
        ensure!(
            self.sheet == Sheet::PlaybackVersions(track_key(current)),
            "播放曲目已更新"
        );
        let track = idx(&self.versions, arg)?.clone();
        ensure!(track["trial"] != true, "这个版本仅提供试听");
        self.dismiss(v);
        Ok(track)
    }
    fn render_versions(&self, v: &mut View) {
        if self.versions.is_empty() {
            v.empty(
                "verList",
                if matches!(self.sheet, Sheet::PlaybackVersions(_)) {
                    "暂时没有其他可播版本"
                } else {
                    "暂未找到可下载版本"
                },
            );
            return;
        }
        let (action, glyph) = if matches!(self.sheet, Sheet::Versions(_)) {
            ("pickVersion", "download")
        } else {
            ("playVersion", "play")
        };
        let html = self.versions.iter().enumerate().map(|(i,row)| {
            let detail = join(&[string(row, "source_label"), string(row, "album")]);
            let detail = if detail.is_empty() { String::new() } else { format!("<small>{}</small>", esc(&detail)) };
            format!(r#"<button class="item" data-action="{action}" data-arg="{i}"><span class="main"><strong>{}</strong><small>{}</small>{detail}</span>{}</button>"#,
                esc(string(row,"name")),esc(&track_label(row)),icon(glyph))
        }).collect::<String>();
        v.html("verList", html);
    }
    pub fn batch_result(&mut self, v: &mut View, page: &str, data: &Value) {
        let added = rows(&data["added"]);
        self.selected
            .retain(|i| !added.iter().any(|k| k == &track_key(&self.tracks[*i])));
        self.update_picks(v, page);
        let errors = rows(&data["errors"]);
        let mut msg = format!("已加入 {} 个下载任务", added.len());
        if !errors.is_empty() {
            msg += &format!("，{} 首可重新尝试", errors.len());
        }
        v.toast(msg);
    }
    pub fn back(&mut self, v: &mut View) -> bool {
        if !self.selected.is_empty() {
            self.selected.clear();
            self.update_picks(v, "music");
            return true;
        }
        self.showing && self.reset(v)
    }
    pub fn reset(&mut self, v: &mut View) -> bool {
        let was_showing = std::mem::take(&mut self.showing);
        v.invalidate("catalog");
        v.invalidate("catalogRetry");
        self.keyword.clear();
        self.result_hint.clear();
        self.selected.clear();
        self.tracks.clear();
        self.unavailable.clear();
        v.class("$body", "catalog-open", false);
        v.value("musicKw", "");
        v.text("musicActionLabel", "搜索音乐");
        v.show("musicHome", true);
        v.show("musicListCard", false);
        v.html("musicList", "");
        v.html("musicEmpty", "");
        v.on("fabDl", false);
        if was_showing {
            v.ops.push(json!(["scroll", "pages", 0]));
        }
        was_showing
    }
    pub fn failed(&mut self, v: &mut View, msg: &str) {
        self.keyword.clear();
        self.result_hint = msg.into();
        self.showing = true;
        v.class("$body", "catalog-open", true);
        self.selected.clear();
        self.tracks.clear();
        self.unavailable.clear();
        v.on("fabDl", false);
        v.show("musicHome", false);
        v.show("musicListCard", true);
        v.show("musicAllWrap", false);
        v.text("musicTitle", "暂时无法获取结果");
        v.text("musicTip", msg);
        v.text("musicCount", "");
        self.unavailable.extend(
            self.providers
                .iter()
                .map(|row| (string(row, "key").to_owned(), "暂时无法获取结果")),
        );
        v.html("musicList", "");
        v.show("musicList", false);
        v.show("musicEmpty", true);
        v.html("musicEmpty", RETRY);
    }
    fn action_label(v: &mut View, query: &str) -> bool {
        let playlist = !catalog::detect_platform(query).is_empty();
        v.text(
            "musicActionLabel",
            if playlist {
                "导入歌单"
            } else {
                "搜索音乐"
            },
        );
        playlist
    }
    pub fn search(&mut self, v: &mut View, query: &str) -> Result<()> {
        v.invalidate("catalogRetry");
        let query = query.trim();
        ensure!(!query.is_empty(), "请输入歌名、歌手或歌单链接");
        ensure!(query.len() <= 16384, "内容太长，请只粘贴链接");
        if Self::action_label(v, query) {
            v.call(
                "catalog",
                "music_playlist",
                json!({"text":query}),
                "正在读取歌单",
            );
        } else {
            ensure!(
                !query.contains("://"),
                "没有识别到歌单，请粘贴平台的歌单分享链接"
            );
            v.call(
                "catalog",
                "search_music",
                json!({"keyword":query,"limit":15}),
                "正在搜索音乐",
            );
        }
        Ok(())
    }
    pub fn event(
        &mut self,
        v: &mut View,
        page: &str,
        name: &str,
        arg: &str,
        ev: &Value,
    ) -> Result<bool> {
        match name {
            "closeResults" => {
                self.reset(v);
            }
            "musicKwClear" => {
                self.reset(v);
                v.focus("musicKw");
            }
            "musicChanged" => {
                let text = field(ev, "musicKw");
                if text.is_empty() {
                    self.reset(v);
                } else {
                    v.invalidate("catalog");
                    v.invalidate("catalogRetry");
                    Self::action_label(v, text);
                }
            }
            "musicPlatform" => {
                ensure!(
                    arg.is_empty() || self.providers.iter().any(|r| r["key"] == arg),
                    "音乐平台不可用"
                );
                if self.filter == arg {
                    return Ok(true);
                }
                self.filter = arg.into();
                v.select("arg", "platChips", &self.filter);
                if self.showing {
                    self.paint(v, page);
                }
            }
            "retryProvider" => {
                let query = field(ev, "musicKw").trim();
                if query != self.keyword {
                    self.search(v, query)?;
                } else {
                    ensure!(
                        self.showing
                            && !query.is_empty()
                            && self.unavailable.contains_key(&self.filter),
                        "请重新选择音乐平台"
                    );
                    v.call(
                        "catalogRetry",
                        "search_music",
                        json!({"keyword":query,"platforms":[self.filter],"limit":15}),
                        "正在重新搜索",
                    );
                }
            }
            "doMusicAction" => self.search(v, field(ev, "musicKw"))?,
            "musicPick" => {
                let track = idx(&self.tracks, arg)?;
                ensure!(self.include(track), "请选择当前平台的歌曲");
                ensure!(downloadable(track), "这个版本暂未开放完整下载");
                let i = arg.parse::<usize>()?;
                if !self.selected.remove(&i) {
                    self.selected.insert(i);
                }
                self.update_picks(v, page);
            }
            "toggleAllMusic" | "selectAllMusic" | "clearMusicSel" => {
                let select = name == "selectAllMusic"
                    || (name == "toggleAllMusic" && ev["fields"]["musicAll"] == true);
                for (i, r) in self.tracks.iter().enumerate() {
                    if name == "clearMusicSel" || (self.include(r) && downloadable(r)) {
                        if select {
                            self.selected.insert(i);
                        } else {
                            self.selected.remove(&i);
                        }
                    }
                }
                self.update_picks(v, page);
            }
            "openDlSheet" => {
                ensure!(!self.selected.is_empty(), "请先选择要下载的歌曲");
                self.sheet = Sheet::Batch;
                let hidden = self
                    .selected
                    .iter()
                    .filter(|i| !self.include(&self.tracks[**i]))
                    .count();
                let total = self.selected.len();
                v.text(
                    "dlNote",
                    if hidden == 0 {
                        format!("已选 {total} 首")
                    } else {
                        format!("共 {total} 首，包含其他平台已选的 {hidden} 首")
                    },
                );
                v.on("dlSheet", true);
            }
            "closeDlSheet" | "closeVersions" => {
                self.dismiss(v);
            }
            "confirmBatchDownload" => {
                ensure!(
                    self.sheet == Sheet::Batch && !self.selected.is_empty(),
                    "请选择歌曲"
                );
                let quality = field(ev, "dlQuality");
                ensure!(
                    matches!(quality, "128" | "320" | "lossless" | "hires"),
                    "请选择下载音质"
                );
                self.download_quality = quality.into();
                v.value("pDlQuality", quality);
                let items: Vec<_> = self
                    .selected
                    .iter()
                    .map(|i| self.tracks[*i].clone())
                    .collect();
                self.dismiss(v);
                if let [single] = items.as_slice() {
                    self.export(v, single, quality, Delivery::Selection)?;
                    return Ok(true);
                }
                v.call(
                    "batch",
                    "batch",
                    json!({"items":items,"quality":quality}),
                    "正在加入下载队列",
                );
            }
            "pickVersion" => {
                let Sheet::Versions(delivery) = self.sheet else {
                    bail!("请先选择版本")
                };
                let req = download_value(idx(&self.versions, arg)?, &self.download_quality)?;
                self.dismiss(v);
                delivery.send(v, req);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
pub fn batch(core: &Engine, req: &Value) -> Result<Value> {
    let tracks = rows(&req["items"]);
    if tracks.is_empty() {
        bail!("未选中歌曲")
    }
    let mut accepted = vec![];
    let mut errors = vec![];
    for track in tracks {
        let result = download_value(track, string(req, "quality"))
            .and_then(|r| core.request("download_music", &r));
        match result {
            Ok(_) => accepted.push(track_key(track)),
            Err(e) => errors.push(e.to_string()),
        }
    }
    Ok(json!({"added":accepted,"errors":errors}))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn qq_export_only_continues_for_a_current_grant_and_keeps_share_intent() {
        let mut lib = Library::default();
        let mut view = View::default();
        let song =
            json!({"id":"s1","platform":"qq","name":"样本","artist":"甲","duration_ms":211000});
        lib.export(&mut view, &song, "lossless", Delivery::Share)
            .unwrap();
        let check = view.requests.pop().unwrap();
        assert_eq!(check.api, "music_versions");
        assert_eq!(check.params["quality"], "lossless");
        assert_eq!(check.params["prefer_selected"], true);
        assert_eq!(check.params["playback"], false);
        lib.dismiss(&mut view);
        lib.versions_result(&mut view, &json!({"selected":true}));
        assert!(view.requests.is_empty());
        lib.export(&mut view, &song, "128", Delivery::Share)
            .unwrap();
        view.requests.clear();
        lib.versions_result(
            &mut view,
            &json!({"selected":true,"id":"wrong","url":"https://example.invalid"}),
        );
        let granted = view.requests.pop().unwrap();
        assert_eq!(granted.slot, "share");
        assert_eq!(granted.params["id"], "s1");
        assert_eq!(granted.params["quality"], "128");
        assert_eq!(granted.params["save_lyric"], false);
        assert!(granted.params.get("url").is_none());
        lib.versions_result(&mut view, &json!({"selected":true}));
        assert!(view.requests.is_empty());
    }
    #[test]
    fn qq_download_alternative_needs_an_explicit_choice_and_never_queues_a_denied_item() {
        let mut lib = Library::default();
        let mut v = View::default();
        let song = json!({"id":"A","platform":"qq","name":"夜","artist":"甲","duration_ms":211000});
        let alternate = json!({"id":"B","platform":"netease","name":"夜","artist":"甲","album":"合辑","source_label":"FLAC","duration_ms":211111});
        lib.tracks = vec![song.clone(), alternate.clone()];
        lib.export(&mut v, &song, "lossless", Delivery::Download)
            .unwrap();
        assert_eq!(v.requests.pop().unwrap().params["choices"][0]["id"], "B");
        lib.versions_result(
            &mut v,
            &json!({"items":[{"trial":true},{"can_download":false},alternate]}),
        );
        assert!(v.requests.is_empty());
        assert_eq!(lib.versions.len(), 1);
        assert!(json!(&v.ops).to_string().contains("合辑"));
        assert!(json!(&v.ops).to_string().contains("FLAC"));
        lib.event(&mut v, "music", "pickVersion", "0", &json!({}))
            .unwrap();
        let req = v.requests.pop().unwrap();
        assert_eq!(req.slot, "queue");
        assert_eq!(req.params["platform"], "netease");
        assert_eq!(req.params["id"], "B");
        assert_eq!(req.params["quality"], "lossless");
        assert!(lib
            .event(&mut v, "music", "pickVersion", "0", &json!({}))
            .is_err());
        lib.selected.insert(0);
        lib.event(&mut v, "music", "openDlSheet", "", &json!({}))
            .unwrap();
        lib.event(
            &mut v,
            "music",
            "confirmBatchDownload",
            "",
            &json!({"fields":{"dlQuality":"320"}}),
        )
        .unwrap();
        assert_eq!(v.requests.pop().unwrap().api, "music_versions");
        lib.versions_result(&mut v, &json!({"items":[]}));
        assert!(v.requests.is_empty());
        assert_eq!(lib.selected, BTreeSet::from([0]));
    }
    #[test]
    fn partial_outage_never_renders_raw_transport_details_and_has_a_retry() {
        let mut s = Library::default();
        let mut v = View::default();
        let data = json!({"items":[{"platform":"qq","name":"雨爱"}],"errors":{"kugou":"ConnectError https://example.org/?keyword=private"}});
        s.results(&mut v, "music", &data);
        assert!(!json!(v.ops).to_string().contains("ConnectError"));
        assert!(!json!(v.ops).to_string().contains("private"));
        assert!(json!(v.ops).to_string().contains("雨爱"));
        assert!(!json!(v.ops).to_string().contains("重新搜索"));
        s.filter = "kugou".into();
        s.paint(&mut v, "music");
        assert!(json!(v.ops).to_string().contains("重新搜索"));
        assert!(json!(v.ops).to_string().contains("查看全部"));
        assert!(v.ops.iter().any(|op| op[2]
            .as_str()
            .is_some_and(|s| s.contains(r#"data-fields="musicKw""#))));
        let mut v = View::default();
        s.results(&mut v, "music", &json!({"items":[],"errors":{}}));
        assert!(!json!(v.ops).to_string().contains("重新搜索"));
        assert!(json!(v.ops).to_string().contains("没有匹配结果"));
        let mut v = View::default();
        s.results(&mut v, "music", &data);
        s.filter.clear();
        s.selected.insert(0);
        v.ops.clear();
        s.update_picks(&mut v, "music");
        assert!(v.ops.contains(&json!(["picks", "musicList", [0]])));
        assert!(!v.ops.iter().any(|op| op[0] == "html"));
    }
    #[test]
    fn search_alternates_wait_for_metadata_and_do_not_replace_a_selected_download() {
        let mut lib = Library::default();
        let mut v = View::default();
        let a = json!({"platform":"kuwo","id":"source","name":"风","artist":"示例歌手"});
        let b = json!({"platform":"kugou","id":"alt","name":"风 (Live)","artist":"示例歌手","duration_ms":246000});
        lib.catalog_result(
            &mut v,
            "music",
            &json!({"keyword":"风"}),
            &json!({"items":[a,b]}),
        );
        lib.selected.insert(0);
        lib.playback_versions(&mut v, &a);
        let req = v.requests.pop().unwrap();
        assert_eq!(req.params["playback"], true);
        assert_eq!(req.params["choices"][0]["id"], "alt");
        assert!(lib.versions.is_empty());
        lib.versions_result(&mut v, &json!({"items":[b,b]}));
        assert_eq!(lib.versions.len(), 1);
        assert!(lib.take_playback_version(&mut v, &b, "0").is_err());
        assert_eq!(
            lib.take_playback_version(&mut v, &a, "0").unwrap()["id"],
            "alt"
        );
        assert_eq!(lib.selected, BTreeSet::from([0]));
        assert!(v.cancel.contains(&"versions"));
        assert!(v.requests.is_empty());
    }
    #[test]
    fn platform_retry_preserves_other_rows_and_selection_and_ignores_late_results() {
        let mut s = Library::default();
        let mut v = View::default();
        s.catalog_result(
            &mut v,
            "music",
            &json!({"keyword":"风"}),
            &json!({
                "items":[{"name":"风","id":"k","platform":"kugou"}],"errors":{"qq":"timeout"}
            }),
        );
        s.selected.insert(0);
        s.filter = "qq".into();
        s.paint(&mut v, "music");
        assert!(json!(v.ops).to_string().contains("搜索超时"));
        s.event(
            &mut v,
            "music",
            "retryProvider",
            "",
            &json!({"fields":{"musicKw":"风"}}),
        )
        .unwrap();
        let request = v.requests.pop().unwrap();
        assert_eq!(request.slot, "catalogRetry");
        assert_eq!(request.params["platforms"], json!(["qq"]));
        let result =
            json!({"items":[{"platform":"qq","id":"q","name":"风","extra":{"suggested":true}}]});
        s.retry_result(&mut v, "music", &request.params, &result);
        assert!(s.unavailable.is_empty());
        assert_eq!(s.selected, BTreeSet::from([0]));
        assert_eq!(s.tracks[0]["id"], "k");
        assert_eq!(s.tracks[1]["id"], "q");
        assert!(v.ops.contains(&json!(["text", "musicTip", ""])));
        assert!(v.ops.iter().any(|op| op[1] == "musicList"
            && op[2]
                .as_str()
                .is_some_and(|s| s.contains("data-provider=\"qq\""))));
        let shown = json!(&v.ops).to_string();
        for diagnostic in [
            "搜索联想",
            "结果可能不全",
            "部分平台未响应",
            "备用路径",
            "suggested",
        ] {
            assert!(!shown.contains(diagnostic));
        }
        s.reset(&mut v);
        s.retry_result(&mut v, "music", &request.params, &result);
        assert!(s.tracks.is_empty());
    }
    #[test]
    fn late_clip_removal_preserves_selection_across_providers() {
        let mut s = Library::default();
        let mut v = View::default();
        s.results(&mut v,"music",&json!({"items":[{"id":"5","platform":"netease"},{"id":"5","platform":"qq"},{"id":"7","platform":"kuwo"}]}));
        s.selected.extend([0, 2]);
        s.discard_clip(&mut v, "music", "netease:5");
        assert_eq!(s.selected, BTreeSet::from([1]));
        assert_eq!(s.tracks[0]["platform"], "qq");
        assert_eq!(s.queue_for("0").unwrap().0.len(), 2);
        assert!(v.ops.contains(&json!(["text", "musicCount", "2 首"])));
    }
    #[test]
    fn filtering_reuses_rows_and_keeps_the_same_batch_indices() {
        let mut s = Library::default();
        let mut v = View::default();
        s.results(
            &mut v,
            "music",
            &json!({"items":[
                {"name":"A", "platform":"qq"},
                {"name":"B", "platform":"kugou"},
                {"name":"C", "platform":"kugou","trial":true}
            ]}),
        );
        assert!(v.ops.iter().any(|op| op[1] == "musicList"
            && op[2]
                .as_str()
                .is_some_and(|html| html.contains(r#"data-row="1" data-provider="kugou""#))));
        v.ops.clear();
        s.filter = "kugou".into();
        s.selected.extend([0, 1]);
        s.paint(&mut v, "music");
        assert!(v.ops.contains(&json!(["filterRows", "musicList", "kugou"])));
        assert!(v.ops.contains(&json!(["text", "musicCount", "1 首"])));
        assert!(v.ops.contains(&json!(["checked", "musicAll", true])));
        assert!(!v.ops.iter().any(|op| op[0] == "html"));
        assert_eq!(s.tracks.len(), 2);
        assert_eq!(s.selected, BTreeSet::from([0, 1]));
    }
    #[test]
    fn switching_providers_keeps_other_selections_and_reports_partial_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let core = Engine::open(
            tmp.path(),
            tmp.path().to_owned(),
            tmp.path().join("none"),
            std::sync::Arc::new(crate::platform::test::Offline),
        )
        .unwrap();
        let mut s = Library::default();
        let mut v = View::default();
        s.init(&core, &mut v).unwrap();
        s.results(&mut v,"music",&json!({"items":[{"platform":"qq","id":"11","name":"A"},{"platform":"netease","id":11,"name":"B"}]}));
        for (cmd, arg) in [
            ("musicPick", "0"),
            ("musicPlatform", "netease"),
            ("selectAllMusic", ""),
            ("openDlSheet", ""),
            ("confirmBatchDownload", ""),
        ] {
            s.event(
                &mut v,
                "music",
                cmd,
                arg,
                &json!({"fields":{"dlQuality":"128"}}),
            )
            .unwrap();
        }
        assert_eq!(rows(&v.requests[0].params["items"]).len(), 2);
        assert!(s.queue_for("0").is_err());
        assert_eq!(s.queue_for("1").unwrap().1, 0);
        s.batch_result(
            &mut v,
            "music",
            &json!({"added":["qq:11"],"errors":["failed"]}),
        );
        assert_eq!(s.selected, BTreeSet::from([1]));
        assert!(download_value(&json!({"trial":true}), "320").is_err());
    }
    #[test]
    fn resetting_a_search_drops_stale_results_and_trials_are_not_batch_selected() {
        let tmp = tempfile::tempdir().unwrap();
        let core = Engine::open(
            tmp.path(),
            tmp.path().to_owned(),
            tmp.path().join("none"),
            std::sync::Arc::new(crate::platform::test::Offline),
        )
        .unwrap();
        let mut s = Library::default();
        let mut v = View::default();
        s.init(&core, &mut v).unwrap();
        s.results(
            &mut v,
            "music",
            &json!({"items":[{"trial":true},{"can_download":false},{"name":"ok"}]}),
        );
        assert_eq!(s.tracks.len(), 2);
        s.event(&mut v, "music", "selectAllMusic", "", &json!({}))
            .unwrap();
        assert_eq!(s.selected, BTreeSet::from([1]));
        assert!(s.reset(&mut v));
        assert!(!s.reset(&mut v));
        assert!(s.selected.is_empty() && s.tracks.is_empty());
        assert!(v.cancel.contains(&"catalog"));
    }
    #[test]
    fn playlist_and_search_have_separate_requests() {
        let tmp = tempfile::tempdir().unwrap();
        let core = Engine::open(
            tmp.path(),
            tmp.path().to_owned(),
            tmp.path().join("none"),
            std::sync::Arc::new(crate::platform::test::Offline),
        )
        .unwrap();
        let mut s = Library::default();
        let mut v = View::default();
        s.init(&core, &mut v).unwrap();
        for text in ["https://music.163.com/playlist?id=12345", "示例"] {
            s.event(
                &mut v,
                "music",
                "doMusicAction",
                "",
                &json!({"fields":{"musicKw":text}}),
            )
            .unwrap();
        }
        assert_eq!(v.requests[0].api, "music_playlist");
        assert_eq!(v.requests[1].api, "search_music");
    }
}
