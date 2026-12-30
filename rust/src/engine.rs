//! Process-wide application services. I/O happens off Android's UI thread.
use crate::{
    bili, catalog, disk, douyin,
    download::{Job, Receipt},
    history::{self, History},
    media, music,
    net::{self, string},
    platform::Host,
    settings::Settings,
    tasks::{Queue, State, Task},
};
use anyhow::{bail, ensure, Result};
use reqwest::blocking::Client;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::Instant,
};

const WORKERS: usize = 2;
pub struct Engine {
    pub host: Arc<dyn Host>,
    pub queue: Queue,
    pub history: History,
    pub settings: Settings,
    pub ffmpeg: PathBuf,
    pub default_dir: PathBuf,
    api: Client,
    media_client: Client,
    login: bili::Login,
    pub(crate) account: douyin::account::Account,
    send: mpsc::Sender<String>,
    notices: Mutex<Vec<String>>,
    reporting: Mutex<()>,
}
impl Engine {
    pub fn open(
        files: &Path,
        default_dir: PathBuf,
        ffmpeg: PathBuf,
        host: Arc<dyn Host>,
    ) -> Result<Arc<Self>> {
        ensure!(
            files.is_absolute() && default_dir.is_absolute(),
            "应用文件目录异常"
        );
        std::fs::create_dir_all(files)?;
        let (tx, rx) = mpsc::channel::<String>();
        let inbox = Arc::new(Mutex::new(rx));
        let this = Arc::new(Self {
            host,
            queue: Queue::open(files)?,
            history: History::open(files)?,
            settings: Settings::open(files, default_dir.clone())?,
            ffmpeg,
            default_dir,
            api: net::client()?,
            media_client: net::redirects()?,
            login: Default::default(),
            account: Default::default(),
            send: tx,
            notices: Default::default(),
            reporting: Default::default(),
        });
        for index in 0..WORKERS {
            let weak = Arc::downgrade(&this);
            let inbox = inbox.clone();
            thread::Builder::new()
                .name(format!("kb-download-{index}"))
                .spawn(move || loop {
                    let msg = match inbox.lock() {
                        Ok(rx) => rx.recv(),
                        Err(e) => {
                            eprintln!("队列锁异常 {e}");
                            break;
                        }
                    };
                    let (Some(state), Ok(id)) = (weak.upgrade(), msg) else {
                        break;
                    };
                    if let Err(e) = state.run(&id) {
                        state.warn(format!("任务 {id} 未能保存状态，{e}"));
                    }
                    state.report();
                })?;
        }
        Ok(this)
    }
    pub(crate) fn warn(&self, msg: String) {
        match self.notices.lock() {
            Ok(mut a) => {
                if !a.contains(&msg) && a.len() < 16 {
                    a.push(msg);
                }
            }
            Err(e) => eprintln!("无法保存提示 {e} {msg}"),
        }
    }
    pub fn cancel_login(&self) -> Result<u64> {
        self.login.cancel()
    }
    pub fn notices(&self) -> Result<Vec<String>> {
        Ok(std::mem::take(&mut *disk::lock(&self.notices)?))
    }
    pub(crate) fn report(&self) {
        let result = (|| -> Result<()> {
            let _serial = disk::lock(&self.reporting)?;
            let stats = self.queue.stats()?;
            self.host.invoke("downloadState", &stats)?;
            Ok(())
        })();
        if let Err(e) = result {
            self.warn(format!("后台下载通知不可用，{e}"));
        }
    }
    fn schedule(&self, id: &str) -> Result<()> {
        if self.send.send(id.into()).is_err() {
            self.queue.finish(id, false, "无法启动下载线程")?;
            bail!("下载线程不可用，请重启应用")
        }
        self.report();
        Ok(())
    }
    fn enqueue(&self, action: &str, req: &Value) -> Result<Value> {
        let config = self.settings.public()?;
        let mut params = req.clone();
        let (kind, title) = match action {
            "bili_download" => {
                default(&mut params, "quality", &config["bili_quality"]);
                default(&mut params, "page", &json!(1));
                default(&mut params, "name_template", &json!("{title}"));
                let id = string(&params, "bvid");
                ensure!(!id.is_empty(), "请先解析视频链接");
                ("bili", format!("B站视频 {id}"))
            }
            "douyin_download" => {
                default(&mut params, "quality", &json!("best"));
                ("douyin", "抖音作品".into())
            }
            "download_music" => {
                music::track_page(req)?;
                default(&mut params, "platform", &json!("netease"));
                for field in [
                    "quality",
                    "save_lyric",
                    "embed_cover",
                    "write_tags",
                    "output_dir",
                ] {
                    default(&mut params, field, &config[format!("music_{field}")]);
                }
                ("music", music::title(&params))
            }
            _ => bail!("未知的下载类型"),
        };
        let chosen = string(&params, "output_dir");
        let dir = if chosen.is_empty() {
            self.settings.download_dir()?
        } else {
            let p = PathBuf::from(chosen);
            disk::can_write(&p)?;
            p
        };
        params["destination"] = if dir == self.default_dir && chosen.is_empty() {
            self.settings.destination(self.host.as_ref())?
        } else {
            Value::Null
        };
        let task = self.queue.enqueue(kind, &title, &params, &dir)?;
        self.schedule(&task.id)?;
        Ok(json!({"kind":kind,"queued":true,"task_id":task.id,"title":title}))
    }
    fn execute(&self, task: &Task) -> Result<Receipt> {
        let job = Job {
            task,
            queue: &self.queue,
            client: &self.media_client,
            ffmpeg: &self.ffmpeg,
        };
        let req = task.request_data()?;
        self.queue.checkpoint(&task.id)?;
        match task.kind.as_str() {
            "bili" => job.bili(bili::video::plan(
                &self.api,
                &req,
                &self.settings.bili_cookie()?,
            )?),
            "douyin" => {
                job.douyin(douyin::Work::fetch(&self.api, self.host.as_ref(), &req)?.plan(&req)?)
            }
            "music" => job.music(
                &req,
                music::resolve(&self.api, &req, music::Purpose::Download)?,
            ),
            _ => bail!("不支持继续此任务"),
        }
    }
    fn run(&self, id: &str) -> Result<()> {
        let Some(task) = self.queue.begin(id)? else {
            return Ok(());
        };
        let started = Instant::now();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.execute(&task)))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("任务异常退出，文件已保留")));
        let (ok, detail, note, exports) = match result {
            Ok(mut r) => {
                let task = self.queue.get(id)?;
                let exported = self.publish(&task, &mut r.warnings);
                (true, r.quality, r.warnings.join("，"), exported)
            }
            Err(e) => (false, String::new(), format!("{e:#}"), vec![]),
        };
        let message = if ok && !note.is_empty() {
            format!("已保存，{note}")
        } else {
            note.clone()
        };
        let task = self.queue.finish_export(id, ok, &message, exports)?;
        self.release_exported(&task);
        if matches!(task.status, State::Pause | State::Cancel) {
            return Ok(());
        }
        let output = if ok { task.target.as_str() } else { "" };
        let size = task
            .artifacts
            .iter()
            .filter_map(|p| p.metadata().ok())
            .fold(0u64, |n, m| n.saturating_add(m.len()));
        let size = task
            .exports
            .iter()
            .fold(size, |sum, p| sum.saturating_add(p.bytes));
        if ok {
            for path in &task.artifacts {
                if let Err(e) = self.host.invoke("scan", &json!({"path":path})) {
                    self.warn(format!("已保存，媒体库未刷新，{e}"));
                }
            }
        }
        let kind = match task.kind.as_str() {
            "music" => "music",
            _ if task.audio_only() => "audio",
            _ => "download",
        };
        self.history.add(json!({"job_ref":task.reference(),"kind":kind,
            "output":output,"source":task.source,"title":task.title,"status":if ok{"ok"}else{"fail"},
            "detail":detail,"note":note,"seconds":started.elapsed().as_secs_f64(),"size":size,
            "extra":task.extra}))?;
        Ok(())
    }
    fn media(&self, action: &str, req: &Value) -> Result<Value> {
        let dir = if action == "video_probe" {
            self.default_dir.clone()
        } else {
            self.settings.download_dir()?
        };
        let start = Instant::now();
        let progress = |pct: f64, msg: &str| {
            if let Err(e) = self.host.invoke("progress", &json!({"pct":pct,"msg":msg})) {
                self.warn(format!("处理进度不可见，{e}"));
            }
        };
        let data = media::request(&self.ffmpeg, action, req, &dir, &progress)?;
        let (kind, parts): (&str, &[&str]) = match action {
            "video_cut" => ("cut", &["part1", "part2"]),
            "video_frames" => ("frame", &["first", "last"]),
            "video_join" => ("join", &["path"]),
            "video_replace" => ("replace", &["path"]),
            _ => return Ok(data),
        };
        let mut bytes = 0u64;
        for key in parts {
            let path = string(&data, key);
            bytes = bytes.saturating_add(Path::new(path).metadata()?.len());
            if let Err(e) = self.host.invoke("scan", &json!({"path":path})) {
                self.warn(format!("媒体库未刷新，{e}"));
            }
        }
        let title = Path::new(string(req, "path"))
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(history::kind_name(kind));
        if let Err(e)=self.history.add(json!({"kind":kind,"output":data[parts[0]],"title":title,"detail":history::kind_name(kind),
            "size":bytes,"seconds":start.elapsed().as_secs_f64(),"extra":data})){
            self.warn(format!("成品已保存，历史记录写入失败，{e}"));
        }
        Ok(data)
    }
    /// Internal operations only. The web surface submits UI events, never API names.
    pub fn request(&self, action: &str, req: &Value) -> Result<Value> {
        ensure!(req.is_object(), "请求结构无效");
        let id = string(req, "id");
        match action {
            "status" => {
                let ok = self.ffmpeg.is_file();
                Ok(
                    json!({"ffmpeg_ready":ok,"ffmpeg_path":self.ffmpeg,"ffmpeg_why":if ok{""}else{"未安装对应媒体组件"},
                    "platform":std::env::consts::ARCH,"native_lib_dir":self.ffmpeg.parent(),
                    "bili_logged_in":!self.settings.bili_cookie()?.is_empty(),"default_dir":self.default_dir}),
                )
            }
            "check_env" => {
                let version = media::version(&self.ffmpeg);
                let ok = version.is_ok();
                let title = version.unwrap_or_else(|e| e.to_string());
                let dir = self.settings.download_dir().and_then(|folder| {
                    let mut target = self.settings.destination(self.host.as_ref())?;
                    if target["kind"] == "tree" {
                        target = self
                            .host
                            .invoke("treeInfo", &json!({"uri":target["uri"]}))?;
                    }
                    let name = string(&target, "label");
                    Ok(if name.is_empty() {
                        folder.display().to_string()
                    } else {
                        name.into()
                    })
                });
                Ok(
                    json!({"items":[{"id":"media","name":"视频处理","ok":ok,"detail":title},
                    {"id":"destination","name":"保存目录","ok":dir.is_ok(),"detail":dir.unwrap_or_else(|e|e.to_string())}]}),
                )
            }
            "config_get" => self.settings.public(),
            "config_set" => {
                if req["values"].get("bili_cookie_b64").is_some() {
                    self.login.cancel()?;
                }
                self.settings.update(&req["values"])
            }
            "music_versions" => music::version_choices(&self.api, &self.media_client, req),
            "music_platforms" | "search_music" | "music_playlist" => {
                catalog::request(&self.media_client, action, req)
            }
            "preview_music" => {
                Ok(music::resolve(&self.api, req, music::Purpose::Preview)?.preview_data())
            }
            "bili_qr_start" | "bili_qr_poll" | "bili_profile" | "bili_account" => {
                self.login.request(&self.api, action, req, &self.settings)
            }
            "bili_info" | "bili_bv_info" => {
                bili::video::info(&self.api, req, &self.settings.bili_cookie()?)
            }
            "douyin_ready"
            | "douyin_detail"
            | "douyin_account_state"
            | "douyin_qr_start"
            | "douyin_qr_poll"
            | "douyin_login_probe"
            | "douyin_login_screen"
            | "douyin_login_hide"
            | "douyin_login_interactive"
            | "douyin_login_cancel"
            | "douyin_logout"
            | "douyin_account_list"
            | "douyin_release" => self
                .account
                .request(&self.api, self.host.as_ref(), action, req),
            "video_probe" | "video_cut" | "video_join" | "video_frames" | "video_replace" => {
                self.media(action, req)
            }
            "download_music" | "bili_download" | "douyin_download" => self.enqueue(action, req),
            "history_list" => self.downloads(req),
            "history_remove" => self.remove_records(req),
            "history_clear" => self.history.clear_kind(string(req, "kind")),
            "history_redownload" => {
                let mut args = history::replay(string(req, "source"))?;
                for key in ["output_dir", "quality"] {
                    if !string(req, key).is_empty() {
                        args[key] = req[key].clone();
                    }
                }
                self.enqueue(string(&args, "action"), &args)
            }
            "tasks_list" => self.queue.list(),
            "task_clear" => self.queue.clear(),
            "task_pause" | "task_resume" | "task_remove" => {
                let result = match action {
                    "task_pause" => self.queue.pause(id)?,
                    "task_resume" => {
                        let state = self.queue.resume(id)?;
                        self.schedule(id)?;
                        return Ok(state);
                    }
                    _ => self
                        .queue
                        .remove_with(id, req["delete_file"] == true, |doc| {
                            self.host.invoke(
                                "deleteDocument",
                                &json!({"uri":doc.uri,"bytes":doc.bytes}),
                            )?;
                            Ok(())
                        })?,
                };
                self.report();
                Ok(result)
            }
            _ => bail!("无此操作"),
        }
    }
}
fn default(req: &mut Value, key: &str, val: &Value) {
    if req[key].is_null() || req[key] == "" {
        req[key] = val.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Local;
    impl Host for Local {
        fn invoke(&self, op: &str, _: &Value) -> Result<Value> {
            match op {
                "session" => Ok(json!("")),
                "downloadState" | "scan" => Ok(json!({})),
                _ => bail!("unexpected {op}"),
            }
        }
    }
    fn local(dir: &Path) -> Arc<Engine> {
        Engine::open(dir, dir.join("out"), dir.join("no-ffmpeg"), Arc::new(Local)).unwrap()
    }
    #[test]
    fn no_account_or_ffmpeg_required_to_start() {
        let temp = tempfile::tempdir().unwrap();
        let eng = local(temp.path());
        let empty = json!({});
        assert_eq!(
            eng.request("status", &empty).unwrap()["ffmpeg_ready"],
            false
        );
        assert_eq!(
            eng.request("check_env", &empty).unwrap()["items"][1]["ok"],
            true
        );
        assert_eq!(
            eng.request("music_platforms", &empty).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
        assert_eq!(
            eng.request("tasks_list", &empty).unwrap()["stats"]["total"],
            0
        );
        assert_eq!(
            eng.request("history_list", &empty).unwrap()["stats"]["total"],
            0
        );
        assert!(eng.request("webOpen", &empty).is_err());
        assert!(eng.request("session", &empty).is_err());
        assert!(eng.request("download_music", &empty).is_err());
        assert!(eng.request("douyin_download", &empty).is_err());
        assert!(eng.request("bili_download", &empty).is_err());
        assert!(eng
            .request("history_redownload", &json!({"source":"{}"}))
            .is_err());
        assert!(eng
            .request("config_set", &json!({"values":{"download_dir":"../bad"}}))
            .is_err());
        eng.request("config_set", &json!({"values":{"music_quality":"128"}}))
            .unwrap();
        assert_eq!(
            local(temp.path()).settings.public().unwrap()["music_quality"],
            "128"
        );
    }
    #[test]
    fn invalid_local_input_moves_through_worker_and_failure_is_replayable() {
        let temp = tempfile::tempdir().unwrap();
        let eng = local(temp.path());
        let d = eng
            .request("bili_download", &json!({"bvid":"invalid"}))
            .unwrap();
        let wait = |count: u64| {
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let all = eng.history.list(&json!({})).unwrap();
                if all["stats"]["fail"] == count {
                    break all["items"][0].clone();
                }
                assert!(
                    Instant::now() < deadline,
                    "missing result {:?}",
                    eng.notices()
                );
                thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        let row = wait(1);
        assert_eq!(
            eng.queue.get(string(&d, "task_id")).unwrap().status,
            State::Fail
        );
        assert_eq!(row["can_redownload"], true);
        let replay = eng
            .request("history_redownload", &json!({"source":row["source"]}))
            .unwrap();
        assert_ne!(replay["task_id"], d["task_id"]);
        wait(2);
        assert_eq!(eng.request("task_clear", &json!({})).unwrap()["removed"], 2);
        assert_eq!(
            eng.request("history_list", &json!({})).unwrap()["stats"]["total"],
            2
        );
        assert!(eng.notices().unwrap().is_empty());
    }
}
