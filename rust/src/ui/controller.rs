//! Serialize presentation updates and discard superseded asynchronous results.
//! Network calls never hold the presentation lock or Android's UI thread.
use super::{
    accounts::Accounts,
    files::Files,
    library::{self, Library},
    player::Player,
    sharing::AudioShare,
    shell::Shell,
    video::{Site, Video},
    view::{hint, Request, View},
};
use crate::{disk::lock, engine::Engine, net::string};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{
        mpsc::{self, SyncSender},
        Arc, Mutex,
    },
    thread,
};
const PARALLEL_REQUESTS: usize = 3;
struct Work {
    generation: u64,
    request: Request,
}
#[derive(Default)]
struct Screen {
    shell: Shell,
    files: Files,
    account: Accounts,
    video: Video,
    library: Library,
    player: Player,
    share: AudioShare,
    pending: BTreeMap<&'static str, (u64, &'static str)>,
    generation: u64,
    busy: Option<(&'static str, &'static str)>,
}
impl Screen {
    fn current(&self, work: &Work) -> bool {
        self.pending
            .get(work.request.slot)
            .is_some_and(|t| t.0 == work.generation)
    }
    fn close(&mut self, v: &mut View) -> bool {
        self.files.dismiss(v)
            || self.account.dismiss(v)
            || self.library.dismiss(v)
            || self.video.dismiss(v)
            || self.player.dismiss(v)
    }
    fn go(&mut self, core: &Engine, v: &mut View, page: &str) -> Result<()> {
        if self.shell.page == "settings-account" && page != "settings-account" {
            self.account.reset_qr(core, v)?;
        }
        let previous = self.shell.page;
        self.shell.go(core, v, page)?;
        if page != "history" {
            if previous == "history" {
                v.timer("refreshHistory", 0);
            }
            v.invalidate("history");
            self.files.end_edit(v);
        }
        match page {
            "history" if previous == "history" => self.files.load_history(v),
            "history" => self.files.enter_history(v),
            "download" => self.account.select(v),
            "settings-account" => {
                v.attr("acctCard", "data-first", "");
                v.call("dyAccount", "douyin_account_state", json!({}), "");
            }
            _ => (),
        }
        self.files.tasks(core, v, page, false)?;
        self.library.fab(v, page);
        Ok(())
    }
    fn back(&mut self, core: &Engine, v: &mut View) -> Result<()> {
        if self.busy.is_some() {
            return self.cancel_busy(core, v);
        }
        if self.close(v) {
            return Ok(());
        }
        if self.shell.page == "music" && self.library.back(v) {
            return Ok(());
        }
        if self.shell.page == "history" && self.files.back(v) {
            return Ok(());
        }
        if self.shell.page == "download" && self.account.close_feed(v) {
            return Ok(());
        }
        if let Some(page) = self.shell.back() {
            self.go(core, v, page)?
        } else {
            v.effect("background", json!({}));
        }
        Ok(())
    }
    fn link(&mut self, core: &Engine, v: &mut View, input: &str) -> Result<()> {
        if !crate::catalog::detect_platform(input).is_empty() {
            self.go(core, v, "music")?;
            v.value("musicKw", input);
            self.library.search(v, input)?;
            return Ok(());
        }
        if self.shell.page != "download" {
            self.go(core, v, "download")?;
        }
        if let Err(e) = self.video.share(v, input) {
            v.text("videoNote", hint("input", &e.to_string()));
            v.attr("videoInput", "aria-invalid", "true");
            v.focus("videoInput");
        }
        Ok(())
    }
    fn native(
        &mut self,
        core: &Engine,
        v: &mut View,
        name: &str,
        arg: &str,
        event: &Value,
    ) -> Result<()> {
        match name {
            "audioStatus" => {
                if let Some(key) = self.player.audio(v, event)? {
                    self.library.discard_clip(v, self.shell.page, &key);
                }
            }
            "keyBack" => self.back(core, v)?,
            "dirPicked" => {
                ensure!(!arg.is_empty(), "未选择保存目录");
                self.shell.select_dir(core, v, arg)?;
            }
            "webClosed" => self.account.web_closed(v, arg == "confirm"),
            "checkLogin" => {
                if !self.pending.contains_key("dyCheck") || arg == "manual" {
                    self.account.check_login(v, arg == "manual");
                }
            }
            "hostError" => v.toast(hint("host", arg)),
            "resume" => {
                self.share.check(core, v);
                if matches!(self.shell.page, "settings" | "settings-env") {
                    self.shell.check_environment(v);
                }
                self.files.tasks(core, v, self.shell.page, true)?;
                if self.shell.page == "history" {
                    self.files.load_history(v);
                }
                if self.shell.page == "settings-account" {
                    if !self.pending.contains_key("qr") {
                        self.account.poll_bili(v);
                    }
                    v.call("dyAccount", "douyin_account_state", json!({}), "");
                }
                if self.player.expanded {
                    v.effect("audio", json!({"op":"snapshot"}));
                }
            }
            "inbound" => {
                while self.close(v) {}
                self.link(core, v, arg)?;
            }
            "notification" => {
                ensure!(
                    matches!(
                        arg,
                        "togglePlay" | "nextTrack" | "prevTrack" | "stopPlayer" | "seek"
                    ),
                    "不支持的播放操作"
                );
                self.player.event(v, &mut self.library, arg, "", event)?;
            }
            "openTasks" => {
                while self.close(v) {}
                self.files.reset_filters(v);
                self.go(core, v, "history")?;
            }
            _ => bail!("无效的设备事件"),
        }
        Ok(())
    }
    fn event(&mut self, core: &Engine, v: &mut View, event: &Value, native: bool) -> Result<()> {
        ensure!(event.is_object(), "界面事件无效");
        let name = string(event, "name");
        let arg = string(event, "arg");
        if native {
            return self.native(core, v, name, arg, event);
        }
        let page = self.shell.page;
        match name {
            "boot" => {
                self.pending
                    .retain(|key, _| matches!(*key, "preview" | "share"));
                self.busy = None;
                while self.files.dismiss(v)
                    || self.account.dismiss(v)
                    || self.library.dismiss(v)
                    || self.video.dismiss(v)
                {}
                self.files.reset_dom();
                self.shell.init(v, event);
                self.video.select(v, self.video.active);
                self.library.init(core, v)?;
                self.player.init(v, &event["storage"]);
                self.share.check(core, v);
                self.account.init(core, v)?;
                self.go(core, v, if page.is_empty() { "download" } else { page })?;
                v.ops.push(json!(["ready"]));
                v.effect("ready", json!({}));
            }
            "refreshHistory" => {
                if page == "history" && !self.pending.contains_key("history") {
                    self.files.load_history(v);
                }
            }
            "pollShare" => self.share.check(core, v),
            "openPlayerShare" if self.share.active() => {
                self.share.clear(v);
                v.toast("已取消自动分享，下载将继续");
            }
            "pollBili" => {
                if page == "settings-account" && !self.pending.contains_key("qr") {
                    self.account.poll_bili(v);
                }
            }
            "go" => {
                v.tab_revision = event["tabRevision"].as_u64();
                self.go(core, v, arg)?;
            }
            "showDownloads" => {
                self.files.reset_filters(v);
                self.go(core, v, "history")?;
                v.ops.push(json!(["scroll", "pages", 0]));
            }
            "paste" => {
                let field = match page {
                    "download" => "videoInput",
                    "music" => "musicKw",
                    _ => bail!("请先打开视频或音乐页"),
                };
                v.effect("paste", json!({"field":field}));
            }
            "back" => self.back(core, v)?,
            "dismiss" | "closeConfirm" | "closeAsk" => {
                self.close(v);
            }
            "choice" if arg == "alternate" || arg == "authorize" => {
                let extra = self.files.take_option(v, arg)?;
                if arg == "authorize" {
                    self.go(core, v, "settings-save")?;
                } else {
                    self.library.versions(v, &extra);
                }
            }
            "musicHistory" => {
                self.files.music_history(v);
                self.go(core, v, "history")?;
                v.ops.push(json!(["scroll", "pages", 0]));
            }
            "parseVideo" => self.link(core, v, super::view::field(event, "videoInput"))?,
            "videoPlatform" => {
                let site = Site::parse(arg)?;
                if !self.account.open(v, site) {
                    self.go(core, v, "settings-account")?;
                    v.attr("acctCard", "data-first", site.key());
                }
            }
            "cancelBusy" => self.cancel_busy(core, v)?,
            _ => {
                let handled = self.shell.event(core, v, name, arg)?
                    || self.files.event(core, v, page, name, arg, event)?
                    || self.video.event(v, name, event)?
                    || self.account.event(core, v, &mut self.video, name, arg)?
                    || self.library.event(v, page, name, arg, event)?
                    || self.player.event(v, &mut self.library, name, arg, event)?;
                ensure!(handled, "此操作已过期，请重新选择");
            }
        }
        Ok(())
    }
    fn complete(&mut self, core: &Engine, v: &mut View, req: &Request, data: Value) -> Result<()> {
        let page = self.shell.page;
        match req.slot {
            "preview" => {
                if let Some(key) = self.player.resolved(v, &data)? {
                    self.library.discard_clip(v, page, &key);
                }
            }
            "detail" => self.video.resolved(v, req.api, &req.params, data)?,
            "catalog" => self.library.catalog_result(v, page, &req.params, &data),
            "catalogRetry" => self.library.retry_result(v, page, &req.params, &data),
            "history" => self.files.history_result(v, data)?,
            "versions" => self.library.versions_result(v, &data),
            "share" => {
                self.share.attach(&data)?;
                self.share.check(core, v);
                self.files.tasks(core, v, page, true)?;
            }
            "batch" | "queue" | "files" => {
                if req.slot == "batch" {
                    self.library.batch_result(v, page, &data);
                } else if req.slot == "queue" {
                    v.toast("已加入下载队列");
                } else {
                    if req.api == "history_remove" {
                        self.files.end_edit(v);
                    }
                    v.toast(match req.api {
                        "history_remove" if req.params["delete_files"] == true => {
                            "已删除记录及源文件"
                        }
                        "history_remove" => "已删除记录，文件已保留",
                        "task_clear" => "已清理结束的任务",
                        "task_remove" if req.params["delete_file"] == true => {
                            "已移除任务及关联文件"
                        }
                        _ => "已移除任务",
                    });
                }
                self.files.tasks(core, v, page, true)?;
                if page == "history" {
                    self.files.load_history(v)
                }
            }
            "env" => self.shell.environment(v, &data),
            "biliProfile" | "biliList" | "dyList" | "dyLogin" | "dyCheck" | "dyAccount" | "qr" => {
                if req.slot == "dyAccount"
                    || (matches!(req.api, "douyin_login_interactive" | "douyin_login_probe")
                        && data["logged_in"] == true)
                {
                    core.account.accept_profile(&data)?;
                }
                self.account
                    .complete(v, self.video.active, req.api, &data)?;
                if matches!(req.api, "douyin_login_interactive" | "douyin_login_probe")
                    && data["logged_in"] == true
                    && data["user"].is_object()
                {
                    self.video.refresh_guest_sheet(v);
                }
            }
            _ => bail!("未知的响应"),
        }
        Ok(())
    }
    fn error(&mut self, v: &mut View, slot: &str, err: anyhow::Error) {
        let detail = err.to_string();
        if slot == "preview" {
            self.player.fail(v, &detail);
            if matches!(
                detail.as_str(),
                "平台未授予该版本播放权限"
                    | "平台暂未返回可用的音源"
                    | "QQ 音乐未提供可播放版本，请在官方页面查看"
                    | "该版本暂不可用，请查看平台页面或其他版本"
            ) {
                self.player.offer_playback_versions(v, &mut self.library);
            }
            return;
        }
        let msg = hint(slot, &detail);
        match slot {
            "env" => self.shell.environment(v, &Value::Null),
            "history" => self.files.history_failure(v),
            "detail" => {
                self.video.reset_part(v);
                v.toast(msg);
            }
            "versions" => v.empty("verList", msg),
            "catalog" => self.library.failed(v, msg),
            "catalogRetry" => v.toast("暂时无法刷新，已保留原有结果"),
            _ => {
                if !self.account.fail(v, slot, msg) {
                    v.toast(msg);
                }
            }
        }
    }
    fn busy(&mut self, v: &mut View) {
        let next = self
            .pending
            .iter()
            .filter(|(_, (_, label))| !label.is_empty())
            .max_by_key(|(_, (seq, _))| *seq)
            .map(|(&slot, &(_, label))| (slot, label));
        if next != self.busy {
            self.busy = next;
            v.on("overlay", next.is_some());
            v.text("ovMsg", next.map_or("", |(_, msg)| msg));
            v.text("ovPct", "");
            v.show("ovCancel", self.cancellable().is_some());
        }
    }
    fn cancellable(&self) -> Option<&'static str> {
        self.busy
            .map(|(slot, _)| slot)
            .filter(|slot| matches!(*slot, "detail" | "catalog" | "catalogRetry" | "qr"))
    }
    // The overlay owns Back while visible. Keep the underlying sheet, the
    // last usable episode and every unrelated operation intact.
    fn cancel_busy(&mut self, core: &Engine, v: &mut View) -> Result<()> {
        match self.cancellable() {
            Some("qr") => {
                self.account.reset_qr(core, v)?;
            }
            Some(slot) => {
                if slot == "detail" {
                    self.video.reset_part(v);
                }
                v.invalidate(slot);
            }
            None => {} // Queue and file mutations finish before navigation resumes.
        }
        Ok(())
    }
}
pub struct Controller {
    core: Arc<Engine>,
    screen: Mutex<Screen>,
    sender: SyncSender<Work>,
}
impl Controller {
    pub fn new(core: Arc<Engine>) -> Result<Arc<Self>> {
        let (tx, rx) = mpsc::sync_channel::<Work>(32);
        let inbox = Arc::new(Mutex::new(rx));
        let this = Arc::new(Self {
            core,
            screen: Default::default(),
            sender: tx,
        });
        for n in 0..PARALLEL_REQUESTS {
            let weak = Arc::downgrade(&this);
            let inbox = inbox.clone();
            thread::Builder::new()
                .name(format!("kb-ui-{n}"))
                .spawn(move || loop {
                    let next = match inbox.lock() {
                        Ok(r) => r.recv(),
                        Err(e) => {
                            eprintln!("无法读取待办操作 {e}");
                            break;
                        }
                    };
                    let (Ok(work), Some(app)) = (next, weak.upgrade()) else {
                        break;
                    };
                    if let Err(e) = app.execute(work) {
                        eprintln!("处理界面事件失败 {e}");
                    }
                })?;
        }
        Ok(this)
    }
    fn execute(&self, work: Work) -> Result<()> {
        if !lock(&self.screen)?.current(&work) {
            return Ok(());
        }
        let req = &work.request;
        let response = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match req.api {
            "batch" => library::batch(&self.core, &req.params),
            api => self.core.request(api, &req.params),
        }))
        .unwrap_or_else(|_| Err(anyhow::anyhow!("处理出现异常，请重新尝试")));
        let mut s = lock(&self.screen)?;
        if !s.current(&work) {
            return Ok(());
        }
        s.pending.remove(req.slot);
        let mut v = View::default();
        if let Err(e) = response.and_then(|data| s.complete(&self.core, &mut v, req, data)) {
            s.error(&mut v, req.slot, e);
        }
        self.apply(&mut s, v)
    }
    pub fn dispatch(&self, native: bool, event: &Value) -> Result<()> {
        let mut s = lock(&self.screen)?;
        let mut v = View::default();
        if let Err(e) = s.event(&self.core, &mut v, event, native) {
            if event["name"] == "boot" {
                return Err(e).context("界面启动失败");
            }
            s.error(&mut v, "event", e);
        }
        self.apply(&mut s, v)
    }
    fn apply(&self, s: &mut Screen, mut v: View) -> Result<()> {
        for slot in v.cancel.drain(..) {
            s.pending.remove(slot);
        }
        for request in std::mem::take(&mut v.requests) {
            let slot = request.slot;
            let label = request.message;
            if (matches!(slot, "queue" | "batch" | "files" | "share")
                && s.pending.contains_key(slot))
                || (slot == "share" && s.share.active())
            {
                v.toast("上一个操作还在处理");
                continue;
            }
            s.generation = s.generation.wrapping_add(1);
            let generation = s.generation;
            if self
                .sender
                .try_send(Work {
                    generation,
                    request,
                })
                .is_err()
            {
                s.error(&mut v, slot, anyhow::anyhow!("暂时忙不过来，请稍后再试"));
                continue;
            }
            s.pending.insert(slot, (generation, label));
        }
        s.busy(&mut v);
        if !v.ops.is_empty() {
            let mut envelope = json!({});
            envelope["ops"] = Value::Array(v.ops);
            if let Some(revision) = v.tab_revision {
                envelope["tabRevision"] = json!(revision);
            }
            self.core.host.invoke("render", &envelope)?;
        }
        for effect in v.effects {
            if let Err(e) = self.core.host.invoke(effect.name, &effect.args) {
                let mut view = View::default();
                if effect.name == "audio" && effect.args["op"] == "load" {
                    s.player.fail(&mut view, &e.to_string());
                } else {
                    view.toast(hint("host", &e.to_string()));
                }
                self.core.host.invoke("render", &json!({"ops":view.ops}))?;
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Host;
    #[derive(Default)]
    struct Log(Mutex<Vec<Value>>);
    impl Host for Log {
        fn invoke(&self, op: &str, args: &Value) -> Result<Value> {
            if op == "session" {
                return Ok(json!(""));
            }
            lock(&self.0)?.push(json!([op, args]));
            Ok(json!({}))
        }
    }
    #[test]
    fn douyin_profile_to_folder_and_video_survives_a_new_document_without_crossing_accounts(
    ) -> Result<()> {
        struct Browser;
        impl Host for Browser {
            fn invoke(&self, op: &str, args: &Value) -> Result<Value> {
                if op == "session" {
                    return Ok(json!(""));
                }
                ensure!(op == "douyinList", "unexpected operation {op}");
                let url = reqwest::Url::parse(string(args, "url"))?;
                let body = match url.path() {
                    "/aweme/v1/web/collects/list/" => json!({"status_code":0, "collects_list":[
                        {"collects_id":7312345678901234567_i64,"collects_name":"旅行","total_number":2}]}),
                    "/aweme/v1/web/collects/video/list/" => {
                        assert!(url
                            .query_pairs()
                            .any(|(k, v)| k == "collects_id" && v == "7312345678901234567"));
                        json!({"status_code":0,"aweme_list":[
                            {"aweme_id":"7312345678901234568","desc":"清晨的湖畔", "author":{"nickname":"旅人"},"duration":55000},
                            {"aweme_id":"7312345678901234569","desc":"日落","images":[{}]}]})
                    }
                    "/aweme/v1/web/aweme/favorite/" | "/aweme/v1/web/aweme/post/" => {
                        assert!(url
                            .query_pairs()
                            .any(|(k, v)| k == "sec_user_id" && v == "viewer-a"));
                        json!({"status_code":0, "aweme_list":[{"aweme_id":"7312345678901234568","desc":"风景"}]})
                    }
                    "/aweme/v1/web/history/read/" => json!({"status_code":0,"aweme_list":[]}),
                    other => bail!("unexpected list: {other}"),
                };
                Ok(json!(body.to_string()))
            }
        }
        let tmp = tempfile::tempdir()?;
        let core = Engine::open(
            tmp.path(),
            tmp.path().join("out"),
            tmp.path().join("missing"),
            Arc::new(Browser),
        )?;
        let mut screen = Screen::default();
        let mut v = View::default();
        let status = Request {
            slot: "dyAccount",
            api: "douyin_account_state",
            params: json!({}),
            message: "",
        };
        let me =
            json!({"logged_in":true,"user":{"uid": "01","sec_uid":"viewer-a","display":"旅人"}});
        screen.complete(&core, &mut v, &status, me.clone())?;
        let mut frames = Vec::new();
        for (action, arg, kind) in [
            ("videoPlatform", "douyin", "history"),
            ("dyKind", "likes", "likes"),
            ("dyKind", "posts", "posts"),
            ("dyKind", "collections", "collections"),
            ("douyinCard", "0", "collection_items"),
        ] {
            screen.event(
                &core,
                &mut v,
                &json!({"name":action,"arg":arg,"sec_user_id":"foreign"}),
                false,
            )?;
            let request = v.requests.pop().context("missing list request")?;
            assert_eq!(request.params["kind"], kind);
            let response = core.request(request.api, &request.params)?;
            screen.complete(&core, &mut v, &request, response)?;
            let ops = json!(&v.ops).to_string();
            assert!(!ops.contains("viewer-a"));
            if kind == "collections" {
                assert!(ops.contains("旅行"));
            }
            if kind == "collection_items" {
                assert!(ops.contains("清晨的湖畔") && ops.contains("图集"));
            }
            frames.push(std::mem::take(&mut v.ops));
        }
        screen.account.init(&core, &mut v)?;
        assert!(v.requests.iter().all(|r| r.slot != "dyList"));
        screen.complete(&core, &mut v, &status, me)?;
        let folder = v.requests.pop().context("folder not reloaded")?;
        assert_eq!(folder.params["kind"], "collection_items");
        let response = core.request(folder.api, &folder.params)?;
        screen.complete(&core, &mut v, &folder, response)?;
        screen.event(
            &core,
            &mut v,
            &json!({"name":"douyinCard","arg":"0"}),
            false,
        )?;
        let detail = v.requests.pop().context("missing video link")?;
        assert_eq!(
            detail.params["link"],
            "https://www.douyin.com/video/7312345678901234568"
        );
        v.ops.clear();
        screen.complete(
            &core,
            &mut v,
            &status,
            json!({"logged_in":true,"user":{"uid":"02","sec_uid":"viewer-b"}}),
        )?;
        assert!(v.cancel.contains(&"dyList"));
        assert_eq!(v.requests.last().unwrap().params["kind"], "history");
        assert!(!json!(&v.ops).to_string().contains("旅行"));
        if let Some(path) = std::env::var_os("KINGBOX_UI_TEST_DY_FOLDERS") {
            std::fs::write(path, serde_json::to_vec(&frames)?)?;
        }
        Ok(())
    }
    #[test]
    fn diagnostics_do_not_escape_to_screen() {
        for slot in [
            "catalog",
            "versions",
            "preview",
            "detail",
            "queue",
            "files",
            "dyList",
            "dyAccount",
            "event",
            "env",
            "qr",
        ] {
            let mut s = Screen::default();
            let mut v = View::default();
            s.error(
                &mut v,
                slot,
                anyhow::anyhow!("ConnectError https://example.org/a?key=PRIVATE"),
            );
            let ops = json!(v.ops).to_string();
            assert!(
                !ops.contains("PRIVATE") && !ops.contains("ConnectError"),
                "{slot}"
            );
        }
        assert_eq!(hint("event", "请选择画质"), "请选择画质");
        assert!(!hint("event", "请登录 https://private").contains("private"));
    }
    #[test]
    fn navigation_and_native_origin_are_separated() {
        let tmp = tempfile::tempdir().unwrap();
        let host = Arc::new(Log::default());
        let core = Engine::open(
            tmp.path(),
            tmp.path().join("out"),
            tmp.path().join("missing"),
            host.clone(),
        )
        .unwrap();
        let app = Controller::new(core).unwrap();
        app.dispatch(false, &json!({"name":"boot"})).unwrap();
        app.dispatch(false, &json!({"name":"refreshHistory"}))
            .unwrap();
        assert!(!lock(&app.screen).unwrap().pending.contains_key("history"));
        app.dispatch(true, &json!({"name":"openTasks"})).unwrap();
        assert_eq!(lock(&app.screen).unwrap().shell.page, "history");
        app.dispatch(false, &json!({"name":"go","arg":"music","tabRevision":7}))
            .unwrap();
        assert!(lock(&host.0).unwrap().iter().any(|msg| msg[0] == "render"
            && msg[1]["tabRevision"] == 7
            && msg[1]["ops"]
                .as_array()
                .unwrap()
                .contains(&json!(["select", "pages", "page", "music"]))));
        for page in ["music", "history", "download", "settings", "settings-ui"] {
            app.dispatch(false, &json!({"name":"go","arg":page}))
                .unwrap();
            assert_eq!(lock(&app.screen).unwrap().shell.page, page);
        }
        app.dispatch(true, &json!({"name":"keyBack"})).unwrap();
        assert_eq!(lock(&app.screen).unwrap().shell.page, "settings");
        let reads = || {
            host.0
                .lock()
                .unwrap()
                .iter()
                .filter(|x| x[0] == "paste")
                .map(|x| x[1]["field"].clone())
                .collect::<Vec<_>>()
        };
        assert!(reads().is_empty());
        app.dispatch(false, &json!({"name":"paste"})).unwrap();
        assert!(reads().is_empty());
        for tab in ["download", "music"] {
            app.dispatch(false, &json!({"name":"go","arg":tab}))
                .unwrap();
            app.dispatch(false, &json!({"name":"paste","arg":"untrusted"}))
                .unwrap();
        }
        assert_eq!(reads(), vec![json!("videoInput"), json!("musicKw")]);
        let fake = json!({"name":"dirPicked","arg":tmp.path()});
        app.dispatch(false, &fake).unwrap();
        assert_eq!(app.core.settings.public().unwrap()["download_dir"], "");
        app.dispatch(true, &fake).unwrap();
        assert_eq!(
            app.core.settings.public().unwrap()["download_dir"],
            json!(tmp.path())
        );
        for call in [
            "webOpen",
            "task_remove",
            "audio",
            "session",
            "openFile",
            "bili_download",
        ] {
            app.dispatch(false, &json!({"name":call,"arg":"invalid"}))
                .unwrap();
        }
        assert!(!host
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|x| x[0] == "webOpen" || x[0] == "openFile"));
        assert_eq!(app.core.queue.list().unwrap()["stats"]["total"], 0);
    }
    #[test]
    fn back_and_cancel_stop_only_the_top_request_and_keep_the_part_chooser() {
        let tmp = tempfile::tempdir().unwrap();
        let core = Engine::open(
            tmp.path(),
            tmp.path().into(),
            tmp.path().join("none"),
            Arc::new(crate::platform::test::Offline),
        )
        .unwrap();
        let mut s = Screen::default();
        s.video
            .resolved(
                &mut View::default(),
                "bili_info",
                &json!({}),
                json!({
                    "title":"sample","bvid":"BV1xx411c7mD","pnum":1,
                    "pages":[{"title":"first","index":1},{"title":"second","index":2}]
                }),
            )
            .unwrap();
        s.pending.insert("catalog", (1, "other"));
        s.pending.insert("detail", (2, "loading"));
        s.busy(&mut View::default());
        for (name, native) in [("cancelBusy", false), ("keyBack", true)] {
            let mut v = View::default();
            s.event(&core, &mut v, &json!({"name":name}), native)
                .unwrap();
            assert_eq!(v.cancel, vec!["detail"]);
            assert!(v.ops.contains(&json!(["value", "bsPage", "1"])));
            assert!(!v.ops.contains(&json!(["class", "biliSheet", "on", false])));
        }
        s.pending.insert("files", (3, "loading"));
        let mut v = View::default();
        s.busy(&mut v);
        assert!(v.ops.contains(&json!(["show", "ovCancel", false])));
        s.back(&core, &mut v).unwrap();
        assert!(v.cancel.is_empty());
        assert!(s.video.dismiss(&mut v));
    }
    #[test]
    fn cancelling_a_scan_clears_the_loading_card_and_poll_timer() {
        let tmp = tempfile::tempdir().unwrap();
        let core = Engine::open(
            tmp.path(),
            tmp.path().into(),
            tmp.path().join("none"),
            Arc::new(crate::platform::test::Offline),
        )
        .unwrap();
        let mut s = Screen::default();
        let mut v = View::default();
        s.event(&core, &mut v, &json!({"name":"biliQrStart"}), false)
            .unwrap();
        let request = &v.requests[0];
        assert!(request.params["generation"].is_u64());
        s.pending.insert(request.slot, (1, request.message));
        s.busy(&mut v);
        let mut cancel = View::default();
        s.event(&core, &mut cancel, &json!({"name":"cancelBusy"}), false)
            .unwrap();
        assert_eq!(cancel.cancel, vec!["qr"]);
        assert!(cancel.ops.contains(&json!(["timer", "pollBili", 0])));
        assert!(cancel.ops.contains(&json!(["show", "biliQrCard", false])));
        assert!(cancel.ops.contains(&json!(["text", "qrStatus", ""])));
    }
    #[test]
    fn older_responses_and_cancelled_work_do_not_replace_current_page() {
        let mut s = Screen::default();
        let work = Work {
            generation: 8,
            request: Request {
                slot: "detail",
                api: "bili_info",
                params: json!({}),
                message: "loading",
            },
        };
        s.pending.insert("detail", (8, "loading"));
        assert!(s.current(&work));
        s.pending.insert("detail", (9, "new"));
        assert!(!s.current(&work));
        s.pending.clear();
        assert!(!s.current(&work));
    }
}
