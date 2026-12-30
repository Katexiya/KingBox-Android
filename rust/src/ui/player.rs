//! Track identity is independent of the latest search. The Android audio
//! device reports an epoch with every callback, including lock-screen events.
use super::{
    library::{track_key, track_label, Delivery, Library},
    view::*,
};
use crate::{
    music,
    net::{display_time, int, string},
};
use anyhow::{bail, ensure, Context, Result};
use rand::Rng;
use serde_json::{json, Value};
use std::collections::BTreeSet;
const FAVORITES: &str = "kb.music.fav";
const PLAY_HISTORY: &str = "kb.music.recent";
const MAX_PLAY_HISTORY: usize = 100;

#[derive(Default, PartialEq, Debug)]
enum Mode {
    #[default]
    Order,
    Shuffle,
    Single,
}
impl Mode {
    fn next(&self) -> Self {
        match self {
            Self::Order => Self::Shuffle,
            Self::Shuffle => Self::Single,
            Self::Single => Self::Order,
        }
    }
    fn info(&self) -> (&'static str, &'static str) {
        match self {
            Self::Order => ("order", "顺序播放"),
            Self::Shuffle => ("shuffle", "随机播放"),
            Self::Single => ("single", "单曲循环"),
        }
    }
}
#[derive(Default, PartialEq, Debug)]
enum Transport {
    #[default]
    Idle,
    Resolving,
    Buffering,
    Playing,
    Paused,
    Ended,
    Failed,
}
#[derive(Default, PartialEq)]
enum Sheet {
    #[default]
    None,
    List,
    Export(Delivery, Box<Value>),
    Timer,
    Rate,
    Favorites,
    PlayHistory,
}
const RATES: [u16; 6] = [50, 75, 100, 125, 150, 200];
#[derive(Clone, Copy)]
struct Rate(u16);
impl Default for Rate {
    fn default() -> Self {
        Self(100)
    }
}
impl Rate {
    fn speed(self) -> f64 {
        f64::from(self.0) / 100.
    }
    fn label(self) -> String {
        format!("{}×", self.speed())
    }
}
#[derive(Default)]
pub struct Player {
    queue: Vec<Value>,
    index: usize,
    favorites: BTreeSet<String>,
    history: Vec<Value>,
    pub expanded: bool,
    mode: Mode,
    rate: Rate,
    state: Transport,
    sheet: Sheet,
    epoch: u64,
    duration: i64,
    position: i64,
    label: String,
    // Automatic continuation may skip a rejected item. A direct tap must not
    // silently launch a different recording.
    continuation: bool,
}
fn favkey(track: &Value) -> String {
    format!("{}|{}", string(track, "name"), string(track, "artist"))
}
impl Player {
    pub fn init(&mut self, v: &mut View, data: &Value) {
        let raw = string(data, FAVORITES);
        if !raw.is_empty() {
            match serde_json::from_str(raw) {
                Ok(f) => self.favorites = f,
                Err(_) => v.toast("旧收藏数据无法读取，已保留原内容"),
            }
        }
        let raw_recent = string(data, PLAY_HISTORY);
        if !raw_recent.is_empty() {
            if let Ok(items) = serde_json::from_str::<Vec<Value>>(raw_recent) {
                self.history = items
                    .into_iter()
                    .filter(|row| {
                        row.is_object()
                            && !string(row, "id").is_empty()
                            && !string(row, "name").is_empty()
                    })
                    .take(MAX_PLAY_HISTORY)
                    .collect();
            }
        }
        self.mode_view(v);
        self.favorite_count(v);
        self.play_history_count(v);
        self.rate_view(v);
        self.paint(v);
        if self.current().is_ok() {
            self.details(v);
            v.effect("audio", json!({"op":"snapshot"}));
        }
    }
    fn current(&self) -> Result<&Value> {
        self.queue.get(self.index).context("请先选择一首歌")
    }
    fn rate_view(&self, v: &mut View) {
        v.text(
            "pRateText",
            if self.rate.0 == 100 {
                "倍速".into()
            } else {
                self.rate.label()
            },
        );
        v.attr(
            "pRateBtn",
            "aria-label",
            &format!("倍速，当前 {} 倍", self.rate.speed()),
        );
    }
    fn rate_panel(&mut self, v: &mut View) {
        self.sheet = Sheet::Rate;
        let options = RATES
            .iter()
            .map(|&value| {
                button(
                    "setRate",
                    &value.to_string(),
                    &Rate(value).label(),
                    "rate-choice",
                )
            })
            .collect::<String>();
        v.html("rateList", options);
        v.select("arg", "rateList", &self.rate.0.to_string());
        v.on("rateSheet", true);
    }
    fn mode_view(&self, v: &mut View) {
        let (key, label) = self.mode.info();
        v.attr("pModeIco", "data-mode", key);
        v.attr("pModeBtn", "aria-label", label);
    }
    fn favorite_view(&self, v: &mut View, row: &Value) {
        let on = self.favorites.contains(&favkey(row));
        v.attr("pFavBtn", "data-fav", if on { "on" } else { "off" });
        v.attr(
            "pFavBtn",
            "aria-label",
            if on { "取消收藏" } else { "收藏" },
        );
    }
    fn favorite_count(&self, v: &mut View) {
        v.text(
            "favCount",
            if self.favorites.is_empty() {
                "播放时点爱心收藏".to_owned()
            } else {
                format!("{} 首歌曲", self.favorites.len())
            },
        );
    }
    fn play_history_count(&self, v: &mut View) {
        v.text(
            "playHistCount",
            if self.history.is_empty() {
                "播放歌曲后自动记录".to_owned()
            } else {
                format!("{} 首歌曲", self.history.len())
            },
        );
    }
    fn record_play_history(&mut self, v: &mut View) {
        let Ok(track) = self.current() else { return };
        let name = string(track, "name");
        let id = val(&track["id"]);
        if name.is_empty() || id.is_empty() {
            return;
        }
        let mut entry = json!({
            "platform": string(track, "platform"),
            "platform_name": string(track, "platform_name"),
            "id": id,
            "name": name,
            "artist": string(track, "artist"),
            "album": string(track, "album"),
            "cover": image_url(string(track, "cover")),
            "duration": string(track, "duration"),
            "duration_ms": int(&track["duration_ms"]),
        });
        if entry["platform"].as_str().unwrap_or("").is_empty() {
            entry["platform"] = json!("netease");
        }
        let key = track_key(&entry);
        self.history.retain(|row| track_key(row) != key);
        self.history.insert(0, entry);
        self.history.truncate(MAX_PLAY_HISTORY);
        if let Ok(raw) = serde_json::to_string(&self.history) {
            v.store(PLAY_HISTORY, &raw);
        }
        self.play_history_count(v);
    }
    fn play_history_sheet(&mut self, v: &mut View) {
        self.sheet = Sheet::PlayHistory;
        if self.history.is_empty() {
            v.text("playHistHint", "播放过的歌曲会自动记录在这里。");
            v.html(
                "playHistList",
                button("focusMusic", "", "搜索歌曲", "btn primary"),
            );
            v.show("playHistClear", false);
        } else {
            v.text("playHistHint", "点选歌曲直接播放");
            let html = self
                .history
                .iter()
                .enumerate()
                .map(|(i, row)| {
                    format!(
                        r#"<button class="item history-row" data-action="playHistoryAt" data-arg="{i}"><span class="type-icon">{}{}</span><span class="main"><strong>{}</strong><small>{}</small></span>{}</button>"#,
                        icon("music"),
                        cover(row),
                        esc(string(row, "name")),
                        esc(&track_label(row)),
                        icon("play")
                    )
                })
                .collect::<String>();
            v.html("playHistList", html);
            v.show("playHistClear", true);
        }
        v.on("playHistSheet", true);
    }
    fn favorites_sheet(&mut self, v: &mut View) {
        self.sheet = Sheet::Favorites;
        if self.favorites.is_empty() {
            v.text("favHint", "在播放器中点爱心，就能把喜欢的歌曲放在这里。");
            v.html(
                "favList",
                button("focusMusic", "", "搜索歌曲", "btn primary"),
            );
        } else {
            v.text("favHint", "点歌名搜索可播放的版本");
            let html = self.favorites.iter().map(|key| {
                let (song,artist) = key.rsplit_once('|').unwrap_or((key,""));
                format!(r#"<button class="item history-row" data-action="findFavorite" data-arg="{}"><span class="type-icon">{}</span><span class="main"><strong>{}</strong><small>{}</small></span>{}</button>"#,esc(key),icon("heart"),esc(song),esc(artist),icon("search"))
            }).collect::<String>();
            v.html("favList", html);
        }
        v.on("favSheet", true);
    }
    fn details(&self, v: &mut View) {
        if let Ok(t) = self.current() {
            let url = image_url(string(t, "cover"));
            v.image("pCoverImg", &url);
            v.image("pBackdrop", &url);
            for (id, item) in [
                (
                    "pBefore",
                    self.index.checked_sub(1).and_then(|n| self.queue.get(n)),
                ),
                ("pAfter", self.queue.get(self.index + 1)),
            ] {
                v.show(id, item.is_some());
                v.image(
                    &format!("{id}Img"),
                    item.map_or("", |row| string(row, "cover")),
                );
            }
            v.show("pCoverPh", url.is_empty());
            v.image("mbarCover", &url);
            for (id, key) in [
                ("pName", "name"),
                ("pArtist", "artist"),
                ("pAlbum", "album"),
                ("pPlat", "platform_name"),
                ("mbarTitle", "name"),
                ("mbarArtist", "artist"),
            ] {
                v.text(id, string(t, key));
            }
            self.favorite_view(v, t);
        }
    }
    fn paint(&self, v: &mut View) {
        let play = self.state == Transport::Playing;
        let mini = !self.expanded
            && !self.queue.is_empty()
            && !matches!(self.state, Transport::Idle | Transport::Failed);
        v.on("player", self.expanded);
        v.class("player", "unavailable", self.state == Transport::Failed);
        if self.state == Transport::Failed {
            let qq = self.current().is_ok_and(|t| t["platform"] == "qq");
            let (action, label) = if qq {
                ("openPlayerDl", "选择音质下载")
            } else {
                ("openTrackPage", "去原平台")
            };
            v.attr("pRecoveryAction", "data-action", action);
            v.text("pRecoveryAction", label);
        }
        if mini {
            v.attr("mbar", "data-epoch", &self.epoch.to_string());
        }
        v.on("mbar", mini);
        v.class("$body", "mbar-on", mini);
        for id in ["mbarToggle", "pPlayIco"] {
            v.class(id, "is-pause", play);
        }
        for id in ["pPlayBtn", "mbarToggle"] {
            v.attr(id, "aria-label", if play { "暂停" } else { "播放" });
        }
        let status = match self.state {
            Transport::Idle => "播放",
            Transport::Resolving => "正在获取播放地址…",
            Transport::Buffering => "正在缓冲…",
            Transport::Playing => "正在播放",
            Transport::Paused => "已暂停",
            Transport::Ended => "列表已播完",
            Transport::Failed => "播放失败",
        };
        v.text("pStatus", join(&[status, &self.label]));
        self.times(v);
    }
    fn times(&self, v: &mut View) {
        let n = if self.duration > 0 {
            self.position.saturating_mul(1000) / self.duration
        } else {
            0
        }
        .clamp(0, 1000);
        // Expanding and collapsing both call paint(), so the newly visible
        // surface always picks up the exact clock before its first frame.
        if !self.expanded {
            v.style(
                "mbarFill",
                "transform",
                &format!("scaleX({:.3})", n as f64 / 1000.),
            );
            return;
        }
        v.value("pSeek", n);
        v.disabled("pSeek", self.duration <= 0);
        v.text("pCur", display_time(self.position / 1000));
        v.text("pDur", display_time(self.duration / 1000));
        let pct = format!("{:.1}%", n as f64 / 10.);
        v.style("pSeek", "--seek-pct", &pct);
    }
    fn command(&self, v: &mut View, name: &str) {
        v.effect("audio", json!({"op":name,"epoch":self.epoch}));
    }
    fn start(&mut self, v: &mut View, index: usize) -> Result<()> {
        let mut track = self.queue.get(index).context("播放列表已更新")?.clone();
        if index != self.index {
            v.ops.push(json!([
                "slide",
                "pCover",
                if index > self.index { 1 } else { -1 }
            ]));
        }
        self.index = index;
        self.state = Transport::Resolving;
        self.position = 0;
        self.duration = 0;
        self.continuation = false;
        self.label.clear();
        self.epoch = self.epoch.wrapping_add(1);
        self.command(v, "reset");
        self.details(v);
        self.paint(v);
        track["quality"] = json!("320");
        v.call("preview", "preview_music", track, "");
        Ok(())
    }
    fn open(&mut self, v: &mut View, library: &Library, arg: &str) -> Result<()> {
        let (tracks, new) = library.queue_for(arg)?;
        let same = self
            .current()
            .is_ok_and(|t| track_key(t) == track_key(&tracks[new]));
        self.queue = tracks;
        self.index = new;
        self.expanded = true;
        if same
            && matches!(
                self.state,
                Transport::Playing
                    | Transport::Paused
                    | Transport::Buffering
                    | Transport::Resolving
            )
        {
            if self.state == Transport::Paused {
                self.command(v, "resume");
            }
            self.details(v);
            self.paint(v);
            return Ok(());
        }
        self.start(v, new)
    }
    fn discard_clip(&mut self, v: &mut View, seconds: f64) -> Result<Option<String>> {
        let track = self.current()?;
        music::record(track, seconds, Some(true));
        let key = track_key(track);
        let ahead = self.queue[..self.index]
            .iter()
            .filter(|item| track_key(item) != key)
            .count();
        self.queue.retain(|item| track_key(item) != key);
        self.hide_sheet(v);
        if self.continuation && ahead < self.queue.len() {
            // Each rejected identity is removed before the next request. Even
            // a playlist containing only snippets therefore terminates.
            self.start(v, ahead)?;
            self.continuation = true;
        } else {
            self.stop(v);
        }
        v.toast("已跳过试听片段");
        Ok(Some(key))
    }
    pub fn resolved(&mut self, v: &mut View, source: &Value) -> Result<Option<String>> {
        let actual = source["real_dur"].as_f64().unwrap_or_default();
        let expected = int(&self.current()?["duration_ms"]) as f64 / 1000.;
        if source["trial"] == true || music::is_short(expected, actual) {
            return self.discard_clip(v, actual);
        }
        let url = string(source, "url");
        ensure!(
            crate::transfer::valid_url(url)?.scheme() == "https",
            "不支持的播放来源"
        );
        self.state = Transport::Buffering;
        self.label = string(source, "label").into();
        self.record_play_history(v);
        let t = self.current()?;
        v.effect("audio",json!({"op":"load","epoch":self.epoch,"rate":self.rate.speed(),"url":url,"referer":source["referer"],"title":t["name"],"artist":t["artist"],"album":t["album"],"cover":image_url(string(t, "cover"))}));
        self.paint(v);
        Ok(None)
    }
    pub fn fail(&mut self, v: &mut View, reason: &str) {
        self.state = Transport::Failed;
        let qq = self.current().is_ok_and(|t| t["platform"] == "qq");
        self.label = if qq && reason == "平台未授予该版本播放权限" {
            "QQ 音乐未开放这个版本".into()
        } else {
            hint("preview", reason).into()
        };
        self.paint(v);
        if !self.expanded {
            v.toast(&self.label);
        }
        self.command(v, "stop");
    }
    pub fn offer_playback_versions(&self, v: &mut View, library: &mut Library) {
        if self.expanded && self.sheet == Sheet::None && self.state == Transport::Failed {
            if let Ok(track) = self.current() {
                if track["platform"] == "qq" && !string(track, "name").is_empty() {
                    library.offer_playback_versions(v, track);
                }
            }
        }
    }
    fn toggle(&mut self, v: &mut View) -> Result<()> {
        match self.state {
            Transport::Playing => self.command(v, "pause"),
            Transport::Paused => self.command(v, "resume"),
            Transport::Ended => self.command(v, "restart"),
            Transport::Resolving | Transport::Buffering => v.toast("正在加载，请稍候"),
            _ => self.start(v, self.index)?,
        }
        Ok(())
    }
    fn forward(&mut self, v: &mut View, automatic: bool) -> Result<()> {
        self.current()?;
        let n = self.queue.len();
        if automatic && (self.mode == Mode::Single || (self.mode == Mode::Shuffle && n == 1)) {
            self.command(v, "restart");
        } else if self.mode == Mode::Shuffle && n > 1 {
            let next = (self.index + rand::thread_rng().gen_range(1..n)) % n;
            self.start(v, next)?;
            self.continuation = true;
        } else if self.index + 1 < n {
            self.start(v, self.index + 1)?;
            self.continuation = true;
        } else if automatic {
            self.state = Transport::Ended;
            self.position = self.duration;
            self.paint(v);
            self.command(v, "finished");
        } else {
            v.toast("已经是最后一首");
        }
        Ok(())
    }
    fn stop(&mut self, v: &mut View) {
        self.hide_sheet(v);
        v.invalidate("preview");
        self.command(v, "stop");
        self.epoch = self.epoch.wrapping_add(1);
        self.queue.clear();
        self.index = 0;
        self.state = Transport::Idle;
        self.expanded = false;
        self.position = 0;
        self.duration = 0;
        self.label.clear();
        self.continuation = false;
        self.paint(v);
    }
    pub fn audio(&mut self, v: &mut View, ev: &Value) -> Result<Option<String>> {
        if ev["epoch"].as_u64() != Some(self.epoch) || self.queue.is_empty() {
            return Ok(None);
        }
        let state = string(ev, "state");
        if state == "close" {
            self.stop(v);
            return Ok(None);
        }
        if state == "error" {
            self.fail(v, string(ev, "message"));
            return Ok(None);
        }
        if ev["position"].is_number() {
            self.position = int(&ev["position"]).max(0);
        }
        let actual = int(&ev["duration"]);
        if actual > 0 && actual != self.duration {
            self.duration = actual;
            let t = self.current()?;
            let seconds = actual as f64 / 1000.;
            if music::is_short(int(&t["duration_ms"]) as f64 / 1000., seconds) {
                return self.discard_clip(v, seconds);
            }
            music::record(t, seconds, Some(false));
        }
        match state {
            "rateRejected" => {
                let active = ev["rate"].as_f64().unwrap_or(1.);
                self.rate = Rate(
                    RATES
                        .into_iter()
                        .find(|n| Rate(*n).speed() == active)
                        .unwrap_or(100),
                );
                self.rate_view(v);
                v.toast("设备不支持这个倍速，已保留原速");
            }
            "prepared" => {
                if self.state == Transport::Buffering {
                    self.command(v, "resume");
                }
            }
            "ended" => self.forward(v, true)?,
            "tick" => self.times(v),
            "paused" | "playing" | "buffering" => {
                self.state = match state {
                    "playing" => Transport::Playing,
                    "paused" => Transport::Paused,
                    _ => Transport::Buffering,
                };
                self.paint(v);
            }
            _ => bail!("播放事件格式无效"),
        }
        Ok(None)
    }
    fn hide_sheet(&mut self, v: &mut View) -> bool {
        let id = match self.sheet {
            Sheet::None => return false,
            Sheet::List => "plSheet",
            Sheet::Export(_, _) => "pDlSheet",
            Sheet::Timer => "askSheet",
            Sheet::Rate => "rateSheet",
            Sheet::Favorites => "favSheet",
            Sheet::PlayHistory => "playHistSheet",
        };
        v.on(id, false);
        self.sheet = Sheet::None;
        true
    }
    pub fn dismiss(&mut self, v: &mut View) -> bool {
        if self.hide_sheet(v) {
            return true;
        }
        if self.expanded {
            self.expanded = false;
            self.paint(v);
            return true;
        }
        false
    }
    fn list(&mut self, v: &mut View) {
        self.sheet = Sheet::List;
        let mut html = String::new();
        for (i, t) in self.queue.iter().enumerate() {
            html += &format!(
                r#"<button class="pl-row {}" data-action="playAt" data-arg="{i}"><span class="pl-i">{}</span><span class="pl-t"><span class="pl-n">{}</span><span class="pl-s">{}</span></span></button>"#,
                if i == self.index { "on" } else { "" },
                i + 1,
                esc(string(t, "name")),
                esc(&track_label(t))
            );
        }
        v.html("plList", html);
        v.text("plNote", format!("共 {} 首", self.queue.len()));
        v.on("plSheet", true);
        v.ops.push(json!(["reveal", "plList", self.index]));
    }
    pub fn event(
        &mut self,
        v: &mut View,
        library: &mut Library,
        name: &str,
        arg: &str,
        ev: &Value,
    ) -> Result<bool> {
        match name {
            "openPlayer" => self.open(v, library, arg)?,
            "favorites" => self.favorites_sheet(v),
            "playHistory" => self.play_history_sheet(v),
            "playHistoryAt" if self.sheet == Sheet::PlayHistory => {
                let i = arg.parse::<usize>()?;
                ensure!(i < self.history.len(), "播放历史已更新");
                self.queue = self.history.clone();
                self.index = i;
                self.expanded = true;
                self.hide_sheet(v);
                self.start(v, i)?;
            }
            "clearPlayHistory" if self.sheet == Sheet::PlayHistory => {
                self.history.clear();
                v.store(PLAY_HISTORY, "[]");
                self.play_history_count(v);
                self.play_history_sheet(v);
                v.toast("已清空播放历史");
            }
            "focusMusic" if matches!(self.sheet, Sheet::Favorites | Sheet::PlayHistory) => {
                self.hide_sheet(v);
                v.focus("musicKw");
            }
            "findFavorite" if self.sheet == Sheet::Favorites => {
                ensure!(self.favorites.contains(arg), "该收藏已更新");
                let (name, artist) = arg.rsplit_once('|').unwrap_or((arg, ""));
                let query = format!("{name} {artist}");
                self.hide_sheet(v);
                library.reset(v);
                v.value("musicKw", query.trim());
                library.search(v, query.trim())?;
            }
            "closePlayer" => {
                self.dismiss(v);
            }
            "showPlayer" => {
                self.current()?;
                self.expanded = true;
                self.paint(v);
            }
            "stopPlayer" => {
                if arg.is_empty() || arg.parse::<u64>()? == self.epoch {
                    self.stop(v)
                }
            }
            "togglePlay" => self.toggle(v)?,
            "cyclePlayMode" => {
                self.mode = self.mode.next();
                self.mode_view(v);
                v.toast(self.mode.info().1);
            }
            "prevTrack" => {
                if self.index > 0 {
                    self.start(v, self.index - 1)?
                } else {
                    self.command(v, "restart");
                }
            }
            "nextTrack" => self.forward(v, false)?,
            "seek" => {
                let value = field(ev, "pSeek")
                    .parse::<i64>()
                    .context("播放位置无效")?
                    .clamp(0, 1000);
                ensure!(self.duration > 0, "音频仍在加载中");
                self.position = self.duration.saturating_mul(value) / 1000;
                self.times(v);
                v.effect(
                    "audio",
                    json!({"op":"seek","epoch":self.epoch,"position":self.position}),
                );
            }
            "openPlayList" => self.list(v),
            "playAt" => {
                let i = arg.parse::<usize>()?;
                self.hide_sheet(v);
                self.start(v, i)?;
            }
            "closePlayList" | "closePlayerDl" => {
                self.hide_sheet(v);
            }
            "toggleFav" => {
                let key = favkey(self.current()?);
                if self.favorites.remove(&key) {
                    v.toast("已取消收藏");
                } else {
                    self.favorites.insert(key);
                    v.toast("已收藏");
                }
                v.store(FAVORITES, &serde_json::to_string(&self.favorites)?);
                self.favorite_view(v, self.current()?);
                self.favorite_count(v);
            }
            "openPlayerDl" | "openPlayerShare" => {
                let t = self.current()?;
                let share = name == "openPlayerShare";
                ensure!(
                    t["can_download"] != false && t["trial"] != true,
                    "这个版本暂未开放完整下载"
                );
                v.text("pDlNote", music::title(t));
                v.image("pDlArt", &image_url(string(t, "cover")));
                v.text(
                    "pDlSheetHeading",
                    if share {
                        "分享音频"
                    } else {
                        "下载歌曲"
                    },
                );
                v.attr(
                    "pDlSheet",
                    "data-intent",
                    if share { "share" } else { "download" },
                );
                v.on("pDlSheet", true);
                // Freeze the chosen track. A notification skip or natural
                // transition must not change the file the user is sending.
                self.sheet = Sheet::Export(
                    if share {
                        Delivery::Share
                    } else {
                        Delivery::Download
                    },
                    Box::new(t.clone()),
                );
            }
            "downloadOne" => {
                let Sheet::Export(intent, t) = &self.sheet else {
                    bail!("请先选择音质")
                };
                let q = field(ev, "pDlQuality");
                ensure!(
                    matches!(q, "128" | "320" | "lossless" | "hires"),
                    "请选择音质"
                );
                library.export(v, t, q, *intent)?;
                self.hide_sheet(v);
            }
            "openTrackPage" => {
                ensure!(self.state == Transport::Failed, "播放曲目已更新");
                ensure!(self.current()?["platform"] != "qq", "请在应用内选择版本");
                let url = music::track_page(self.current()?)?;
                v.effect("musicPage", json!({"url":url}));
            }
            "findVersions" if self.state == Transport::Failed => {
                library.playback_versions(v, self.current()?);
            }
            "findVersions" => library.versions(v, self.current()?),
            "playVersion" => {
                ensure!(self.state == Transport::Failed, "播放曲目已更新");
                let track = library.take_playback_version(v, self.current()?, arg)?;
                let key = track_key(&track);
                let next = if let Some(pos) = self.queue.iter().position(|r| track_key(r) == key) {
                    pos
                } else {
                    self.queue[self.index] = track;
                    self.index
                };
                self.start(v, next)?;
            }
            "playbackRate" => {
                self.current()?;
                self.rate_panel(v);
            }
            "setRate" => {
                ensure!(self.sheet == Sheet::Rate, "请先选择播放倍速");
                let pct = arg.parse::<u16>()?;
                ensure!(RATES.contains(&pct), "不支持这个倍速");
                self.hide_sheet(v);
                self.rate = Rate(pct);
                self.rate_view(v);
                if matches!(
                    self.state,
                    Transport::Playing
                        | Transport::Paused
                        | Transport::Buffering
                        | Transport::Ended
                ) {
                    v.effect(
                        "audio",
                        json!({"op":"rate","epoch":self.epoch,"rate":self.rate.speed()}),
                    );
                }
            }
            "sleepTimer" => {
                self.current()?;
                self.sheet = Sheet::Timer;
                v.ask(
                    "定时停止播放",
                    "选择多长时间后停止播放",
                    &[
                        ("15", "15 分钟"),
                        ("30", "30 分钟"),
                        ("60", "60 分钟"),
                        ("0", "取消定时"),
                    ],
                );
            }
            "choice" if self.sheet == Sheet::Timer => {
                ensure!(matches!(arg, "15" | "30" | "60" | "0"), "定时选项不可用");
                let minutes = arg.parse::<i64>()?;
                self.hide_sheet(v);
                v.effect(
                    "audio",
                    json!({"op":"timer","epoch":self.epoch,"minutes":minutes}),
                );
                v.toast(if minutes > 0 {
                    format!("{minutes} 分钟后停止播放")
                } else {
                    "已取消定时".into()
                });
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn loaded() -> Player {
        Player {
            queue: vec![
                json!({"name":"a","platform":"netease","id":"1"}),
                json!({"name":"b","platform":"qq","id":"2"}),
            ],
            epoch: 5,
            state: Transport::Playing,
            ..Default::default()
        }
    }
    #[test]
    fn qq_recovery_is_in_app_only_and_keeps_the_selected_mid() {
        let mut p = loaded();
        p.index = 1;
        p.queue[1]["id"] = json!("00aBC9");
        let mut v = View::default();
        p.fail(&mut v, "平台未授予该版本播放权限");
        assert!(v.ops.contains(&json!([
            "attr",
            "pRecoveryAction",
            "data-action",
            "openPlayerDl"
        ])));
        assert!(!json!(&v.ops).to_string().contains("openTrackPage"));
        assert_eq!(v.effects.len(), 1);
        assert_eq!(v.effects[0].args["op"], "stop");
        assert!(p
            .event(
                &mut v,
                &mut Library::default(),
                "openTrackPage",
                "",
                &json!({}),
            )
            .is_err());
        assert_eq!(v.effects.len(), 1);
        assert!(v.requests.is_empty());
        let mut lib = Library::default();
        p.offer_playback_versions(&mut v, &mut lib);
        assert!(v.requests.is_empty());
        p.expanded = true;
        p.offer_playback_versions(&mut v, &mut lib);
        assert_eq!(v.requests.len(), 1);
        assert_eq!(v.requests[0].params["id"], "00aBC9");
        assert_eq!(v.requests[0].params["playback"], true);
        assert_eq!(v.requests[0].api, "music_versions");
        assert!(!v.effects.iter().any(|e| e.name == "musicPage"));
        p.index = 0;
        p.fail(&mut v, "media-network");
        assert!(v.ops.contains(&json!([
            "attr",
            "pRecoveryAction",
            "data-action",
            "openTrackPage"
        ])));
    }
    #[test]
    fn failed_playback_uses_a_matching_alternative_without_downloading_or_discarding_the_queue() {
        let mut p = loaded();
        let mut lib = Library::default();
        lib.tracks = vec![
            p.queue[0].clone(),
            json!({"id":"3","name":"a","platform":"kugou","duration_ms":240000}),
        ];
        let mut v = View::default();
        p.fail(&mut v, "平台暂未返回可用的音源");
        assert!(v
            .ops
            .contains(&json!(["class", "player", "unavailable", true])));
        assert_eq!(p.label, "平台未提供播放地址");
        p.event(&mut v, &mut lib, "openTrackPage", "", &json!({}))
            .unwrap();
        assert_eq!(
            v.effects.last().unwrap().args["url"],
            "https://music.163.com/song?id=1"
        );
        p.event(&mut v, &mut lib, "findVersions", "", &json!({}))
            .unwrap();
        assert!(v.requests.is_empty());
        assert!(json!(&v.ops).to_string().contains("playVersion"));
        assert!(lib
            .event(&mut v, "music", "pickVersion", "0", &json!({}))
            .is_err());
        p.event(&mut v, &mut lib, "playVersion", "0", &json!({}))
            .unwrap();
        assert_eq!(v.requests.len(), 1);
        let request = &v.requests[0];
        assert_eq!(request.api, "preview_music");
        assert_eq!(request.params["id"], "3");
        assert_eq!(request.params["platform"], "kugou");
        assert_eq!(p.queue.len(), 2);
        assert_eq!(p.queue[1]["id"], "2");
        assert_eq!(p.epoch, 6);
        assert_eq!(p.state, Transport::Resolving);
        assert!(p
            .event(&mut v, &mut lib, "openTrackPage", "", &json!({}))
            .is_err());
    }
    #[test]
    fn ticks_only_update_the_visible_clock_and_expansion_is_immediate() {
        let mut p = loaded();
        p.duration = 120_000;
        let mut v = View::default();
        let tick = |pos: u32| json!({"epoch":5,"state":"tick","position":pos});
        p.audio(&mut v, &tick(30_000)).unwrap();
        assert_eq!(
            v.ops,
            [json!(["style", "mbarFill", "transform", "scaleX(0.250)"])]
        );
        v.ops.clear();
        p.event(
            &mut v,
            &mut Library::default(),
            "showPlayer",
            "",
            &json!({}),
        )
        .unwrap();
        assert!(v.ops.contains(&json!(["value", "pSeek", "250"])));
        v.ops.clear();
        p.audio(&mut v, &tick(60_000)).unwrap();
        assert!(v.ops.contains(&json!(["value", "pSeek", "500"])));
        assert!(v.ops.iter().all(|op| op[1] != "mbarFill"));
        v.ops.clear();
        assert!(p.dismiss(&mut v));
        assert!(v
            .ops
            .contains(&json!(["style", "mbarFill", "transform", "scaleX(0.500)"])));
    }
    #[test]
    fn trial_url_and_short_native_duration_never_start_playback() {
        let mut p = loaded();
        let mut v = View::default();
        assert_eq!(
            p.resolved(&mut v, &json!({"trial":true,"real_dur":30}))
                .unwrap()
                .as_deref(),
            Some("netease:1")
        );
        assert!(!v.effects.iter().any(|e| e.args["op"] == "load"));
        let mut p = loaded();
        p.state = Transport::Buffering;
        p.queue[0]["duration_ms"] = json!(259000);
        p.continuation = true;
        let rejected = p
            .audio(
                &mut v,
                &json!({"state":"prepared","epoch":5,"duration":30000}),
            )
            .unwrap();
        assert_eq!(rejected.as_deref(), Some("netease:1"));
        assert_eq!(p.queue.len(), 1);
        assert_eq!(p.current().unwrap()["id"], "2");
        assert!(!v.effects.iter().any(|e| e.args["op"] == "resume"));
        p.resolved(&mut v, &json!({"trial":true})).unwrap();
        assert_eq!(p.state, Transport::Idle);
        assert_eq!(p.queue.len(), 0);
    }
    #[test]
    fn only_the_current_valid_preparation_can_start() {
        let mut p = loaded();
        let mut v = View::default();
        p.state = Transport::Buffering;
        p.queue[0]["duration_ms"] = json!(259000);
        p.audio(
            &mut v,
            &json!({"epoch":4,"state":"prepared","duration":30000}),
        )
        .unwrap();
        assert!(v.effects.is_empty());
        p.audio(
            &mut v,
            &json!({"epoch":5,"state":"prepared","duration":259000}),
        )
        .unwrap();
        assert_eq!(v.effects.last().unwrap().args["op"], "resume");
    }
    #[test]
    fn sharing_snapshots_the_track_and_downloads_only_the_requested_audio() {
        let mut s = loaded();
        let mut v = View::default();
        let mut lib = Library::default();
        s.event(&mut v, &mut lib, "openPlayerShare", "", &json!({}))
            .unwrap();
        s.index = 1;
        s.event(
            &mut v,
            &mut lib,
            "downloadOne",
            "",
            &json!({"fields":{"pDlQuality":"lossless"}}),
        )
        .unwrap();
        let req = v.requests.last().unwrap();
        assert_eq!(req.api, "download_music");
        assert_eq!(req.slot, "share");
        assert_eq!(req.params["id"], "1");
        assert_eq!(req.params["quality"], "lossless");
        assert_eq!(req.params["save_lyric"], false);
        assert!(s
            .event(
                &mut v,
                &mut lib,
                "downloadOne",
                "",
                &json!({"fields":{"pDlQuality":"128"}})
            )
            .is_err());
        assert_eq!(v.requests.len(), 1);
    }
    #[test]
    fn playback_rate_is_validated_retained_across_tracks_and_cannot_resume_a_pause() {
        let mut p = loaded();
        let mut lib = Library::default();
        let mut v = View::default();
        p.state = Transport::Paused;
        p.event(&mut v, &mut lib, "playbackRate", "", &json!({}))
            .unwrap();
        assert!(p
            .event(&mut v, &mut lib, "setRate", "900", &json!({}))
            .is_err());
        p.event(&mut v, &mut lib, "setRate", "125", &json!({}))
            .unwrap();
        assert_eq!(p.state, Transport::Paused);
        assert_eq!(
            v.effects.last().unwrap().args,
            json!({"op":"rate","epoch":5,"rate":1.25})
        );
        p.start(&mut v, 1).unwrap();
        p.resolved(&mut v, &json!({"url":"https://example.org/silent.wav"}))
            .unwrap();
        assert_eq!(v.effects.last().unwrap().args["rate"], 1.25);
        p.audio(
            &mut v,
            &json!({"state":"rateRejected","epoch":6,"rate":1.0}),
        )
        .unwrap();
        assert_eq!(p.rate.0, 100);
    }
    #[test]
    fn swipe_stop_is_scoped_to_the_bar_that_was_dragged() {
        let mut p = loaded();
        let mut v = View::default();
        let mut lib = Library::default();
        p.event(&mut v, &mut lib, "stopPlayer", "4", &json!({}))
            .unwrap();
        assert_eq!(p.state, Transport::Playing);
        p.event(&mut v, &mut lib, "stopPlayer", "5", &json!({}))
            .unwrap();
        assert_eq!(p.state, Transport::Idle);
        assert!(v.cancel.contains(&"preview"));
        assert_eq!(v.effects.last().unwrap().args["op"], "stop");
    }
    #[test]
    fn delayed_completion_cannot_advance_another_track() {
        let mut s = loaded();
        let mut v = View::default();
        s.audio(&mut v, &json!({"epoch":3,"state":"ended"}))
            .unwrap();
        assert_eq!(s.index, 0);
        s.audio(&mut v, &json!({"epoch":5,"state":"ended"}))
            .unwrap();
        assert_eq!(s.index, 1);
        assert!(v.ops.contains(&json!(["slide", "pCover", 1])));
        assert_eq!(s.state, Transport::Resolving);
        s.audio(
            &mut v,
            &json!({"epoch":5,"state":"error","message":"stale"}),
        )
        .unwrap();
        assert_eq!(s.state, Transport::Resolving);
        s.audio(&mut v, &json!({"epoch":6,"state":"ended"}))
            .unwrap();
        assert_eq!(s.state, Transport::Ended);
    }
    #[test]
    fn shuffle_skips_current_single_restarts_and_hiding_does_not_stop() {
        let mut s = loaded();
        let mut v = View::default();
        s.expanded = true;
        assert!(s.dismiss(&mut v));
        assert_eq!(s.state, Transport::Playing);
        s.mode = Mode::Single;
        s.forward(&mut v, true).unwrap();
        assert_eq!(v.effects.last().unwrap().args["op"], "restart");
        s.mode = Mode::Shuffle;
        s.forward(&mut v, true).unwrap();
        assert_eq!(s.index, 1);
        s.stop(&mut v);
        assert!(s.queue.is_empty());
        assert_eq!(s.state, Transport::Idle);
    }
    #[test]
    fn opening_an_existing_favorite_searches_without_replacing_playback() {
        let mut s = loaded();
        let mut v = View::default();
        let mut lib = Library::default();
        let key = "测试|示例";
        s.favorites.insert(key.into());
        s.event(&mut v, &mut lib, "favorites", "", &json!({}))
            .unwrap();
        assert!(s
            .event(&mut v, &mut lib, "findFavorite", "invalid", &json!({}))
            .is_err());
        s.event(&mut v, &mut lib, "findFavorite", key, &json!({}))
            .unwrap();
        assert_eq!(v.requests.last().unwrap().params["keyword"], "测试 示例");
        assert_eq!(s.state, Transport::Playing);
        assert!(s.sheet == Sheet::None);
    }
    #[test]
    fn track_and_favorite_are_independent_of_search_results() {
        let mut s = loaded();
        let mut v = View::default();
        let mut library = Library::default();
        s.event(&mut v, &mut library, "toggleFav", "", &json!({}))
            .unwrap();
        assert!(s.favorites.contains("a|"));
        s.duration = 180_000;
        s.event(
            &mut v,
            &mut library,
            "seek",
            "",
            &json!({"fields":{"pSeek":"250"}}),
        )
        .unwrap();
        assert_eq!(v.effects.last().unwrap().args["position"], 45000);
        assert_eq!(s.current().unwrap()["id"], "1");
    }
}
