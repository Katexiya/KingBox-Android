//! Persistent task state. Only the worker transitions an active task to
//! paused/completed, so a resume can never overlap a previous file writer.
use super::{
    disk::{self, lock},
    history::{display_time, fmt_size, id_text, local_now, now, text},
    transfer::{filename, suffix},
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

pub(crate) const MAX_SEGMENTS: usize = 512;
const LIMIT: usize = 200;
const SNAPSHOT_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Wait,
    Run,
    Pause,
    Ok,
    #[default]
    Fail,
    Cancel,
}
impl State {
    fn finished(self) -> bool {
        matches!(self, Self::Ok | Self::Fail | Self::Cancel)
    }
    fn label(self) -> &'static str {
        match self {
            Self::Wait => "等待中",
            Self::Run => "下载中",
            Self::Pause => "已暂停",
            Self::Ok => "已完成",
            Self::Fail => "失败",
            Self::Cancel => "已取消",
        }
    }
}
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum Request {
    #[default]
    Proceed,
    Pause,
    Cancel,
}

/// Durable receipt for a file handed to Android's document provider.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Export {
    pub source: PathBuf,
    pub uri: String,
    pub bytes: u64,
}
#[derive(Clone, Default, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Task {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub status: State,
    pub pct: f64,
    pub msg: String,
    pub out: String,
    pub target: String,
    pub source: String,
    pub error: String,
    pub ts: f64,
    pub resume: Value,
    pub extra: Value,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub artifacts: Vec<PathBuf>,
    pub exports: Vec<Export>,
    scratch: Vec<PathBuf>,
    segments: usize,
    layout: Vec<String>,
    staged: std::collections::BTreeMap<PathBuf, u64>,
    #[serde(flatten)]
    pub other: serde_json::Map<String, Value>,
    #[serde(skip)]
    request: Request,
    #[serde(skip)]
    speed: u64,
    #[serde(skip)]
    sample: Option<(Instant, u64)>,
}

impl Task {
    pub fn audio_only(&self) -> bool {
        self.extra["audio_only"] == true
    }

    pub fn request_data(&self) -> Result<Value> {
        let mut req = self.resume["kwargs"].clone();
        ensure!(req.is_object(), "旧任务缺少续传参数，请重新下载");
        if req["id"].is_null() {
            req["id"] = req["track_id"].clone();
        }
        if req["output_dir"].is_null() {
            req["output_dir"] = json!(self.out)
        }
        Ok(req)
    }
    pub(crate) fn reference(&self) -> String {
        // Sequence numbers can be reused after a restart with an empty queue.
        format!("{}@{:.6}", self.id, self.ts)
    }
    fn rows(tasks: &[Self]) -> Vec<Value> {
        if tasks.is_empty() {
            return Vec::new();
        }
        let as_of = local_now();
        tasks.iter().map(|t| t.row(as_of)).collect()
    }
    fn row(&self, as_of: time::OffsetDateTime) -> Value {
        let total = self.total_bytes;
        let size = if total > 0 {
            fmt_size(total)
        } else if self.done_bytes > 0 {
            format!("已下 {}", fmt_size(self.done_bytes))
        } else {
            String::new()
        };
        let name = match self.kind.as_str() {
            "music" => "音乐下载",
            "bili" if self.audio_only() => "B 站 · 仅音频",
            "douyin" if self.audio_only() => "抖音 · 仅音频",
            "bili" => "B站下载",
            "douyin" => "抖音下载",
            _ => "文件下载",
        };
        let speed = if self.status == State::Run {
            self.speed
        } else {
            0
        };
        json!({"id":self.id,"job_ref":self.reference(),"ts":self.ts,"kind":self.kind,"kind_name":name,"title":self.title,"status":self.status,"status_text":self.status.label(),
            "pct":self.pct.clamp(0.0,100.0),"msg":self.msg,"error":self.error,"time":display_time(self.ts,as_of).0,
            "size_text":size,"done_bytes":self.done_bytes,"total_bytes":self.total_bytes,"speed_bps":speed,
            "speed_text":if speed==0{String::new()}else{format!("{}/s",fmt_size(speed))},
            "out":self.out,"target":self.target,"exists":self.status==State::Ok&&!self.target.starts_with("content://")&&Path::new(&self.target).is_file(),
            "can_pause":matches!(self.status,State::Run|State::Wait)&&self.request==Request::Proceed,
            "can_resume":self.status==State::Pause&&self.resume["kwargs"].is_object(),"source":self.source,"extra":self.extra})
    }
    pub fn interrupted(&self) -> Result<()> {
        ensure!(
            self.status == State::Run && self.request == Request::Proceed,
            "任务已停止"
        );
        Ok(())
    }
}

struct Inner {
    // Opaque legacy rows are never interpreted, resumed or removed by the active queue.
    archived: Vec<Value>,
    rows: Vec<Task>,
    next: u64,
    saved: Instant,
}
impl Inner {
    fn save(&self, path: &Path, active: &[Task]) -> Result<()> {
        if self.archived.is_empty() {
            return disk::save(path, active);
        }
        let mut rows = active
            .iter()
            .map(serde_json::to_value)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.extend_from_slice(&self.archived);
        disk::save(path, &rows)
    }
}
// One-way migration of the old queue. Only exact task metadata identifies an
// obsolete job. Never inspect titles or touch any path mentioned by a job.
fn obsolete_job(raw: &Value) -> bool {
    let removed = |tag: &str| matches!(tag, "pan" | "transcribe" | "asr");
    if removed(text(raw, "kind")) || removed(text(&raw["resume"], "fn")) {
        return true;
    }
    let source = &raw["source"];
    match source.as_str() {
        Some(s) if !s.is_empty() => {
            serde_json::from_str::<Value>(s).is_ok_and(|v| removed(text(&v, "plat")))
        }
        _ => removed(text(source, "plat")),
    }
}

pub struct Queue {
    path: PathBuf,
    data: Mutex<Inner>,
    notify: Condvar,
}
impl Queue {
    pub fn open(dir: &Path) -> Result<Self> {
        let path = dir.join("download_tasks.json");
        let mut rows: Vec<Value> = disk::read(&path, Vec::new)?;
        let previous = rows.len();
        rows.retain(|row| !obsolete_job(row));
        let migration = (rows.len() != previous).then(|| rows.clone());
        let mut seen = std::collections::HashSet::new();
        let mut tasks = vec![];
        let mut archived = vec![];
        let mut max = 0;
        for mut raw in rows {
            let obj = raw.as_object_mut().context("任务存档不是对象，保留原件")?;
            let kind = obj.get("kind").and_then(Value::as_str).unwrap_or_default();
            // The oldest completed rows only had an id, a result path and status.
            let receipt = kind.is_empty()
                && matches!(
                    obj.get("status").and_then(Value::as_str),
                    Some("ok" | "fail" | "cancel")
                );
            if !receipt && !matches!(kind, "bili" | "douyin" | "music") {
                let id = text(&raw, "id");
                ensure!(
                    !id.is_empty() && seen.insert(id.to_string()),
                    "历史任务标识重复或为空"
                );
                max = max.max(id.trim_start_matches('t').parse::<u64>().unwrap_or(0));
                archived.push(raw);
                continue;
            }
            obj.retain(|_, v| !v.is_null());
            let mut t: Task = serde_json::from_value(raw).context("无法读取旧任务记录")?;
            ensure!(
                !t.id.is_empty() && seen.insert(t.id.clone()),
                "任务标识重复或为空"
            );
            max = max.max(t.id.trim_start_matches('t').parse::<u64>().unwrap_or(0));
            t.done_bytes = t
                .done_bytes
                .max(t.other.get("got").and_then(Value::as_u64).unwrap_or(0));
            t.total_bytes = t
                .total_bytes
                .max(t.other.get("total").and_then(Value::as_u64).unwrap_or(0));
            if matches!(t.status, State::Run | State::Wait) {
                if t.resume["kwargs"].is_object() {
                    t.status = State::Pause;
                    t.msg = "上次下载中断，可以继续".into();
                } else {
                    t.status = State::Fail;
                    t.error = "应用重启，旧任务无法续传".into();
                    t.msg = "已中断".into();
                }
            }
            tasks.push(t);
        }
        let next = max.checked_add(1).context("任务编号用尽")?;
        // Validate everything else before atomically replacing the file. Preserve
        // all unrelated values verbatim, including unknown fields and nulls.
        if let Some(remaining) = migration {
            disk::save(&path, &remaining).context("未能清理已停用的任务")?;
        }
        Ok(Self {
            path,
            data: Mutex::new(Inner {
                archived,
                rows: tasks,
                next,
                saved: Instant::now(),
            }),
            notify: Condvar::new(),
        })
    }
    fn update<R>(&self, f: impl FnOnce(&mut Vec<Task>) -> Result<R>) -> Result<R> {
        let mut data = lock(&self.data)?;
        let mut staged = data.rows.clone();
        let changed = f(&mut staged)?;
        data.save(&self.path, &staged)?;
        data.rows = staged;
        data.saved = Instant::now();
        self.notify.notify_all();
        Ok(changed)
    }
    pub fn enqueue(&self, kind: &str, title: &str, req: &Value, dir: &Path) -> Result<Task> {
        let (mut source, mut extra) = match kind {
            "music" => {
                let id = id_text(&req["id"]);
                ensure!(!id.is_empty(), "缺少歌曲 ID");
                let detail = json!({"platform":req["platform"].as_str().unwrap_or("netease"),"id":id,"name":req["name"],"artist":req["artist"],"album":req["album"],"cover":req["cover"],"quality":req["quality"]});
                (detail.clone(), detail)
            }
            "bili" => {
                ensure!(!text(req, "bvid").trim().is_empty(), "缺少视频 BV 号");
                (
                    json!({"plat":kind,"bvid":req["bvid"],"quality":req["quality"],"page":req["page"]}),
                    json!({"bvid":req["bvid"],"page":req["page"],"quality":req["quality"]}),
                )
            }
            "douyin" => {
                ensure!(!text(req, "link").trim().is_empty(), "缺少视频分享链接");
                (
                    json!({"plat":kind,"link":req["link"],"quality":req["quality"]}),
                    json!({"link":req["link"],"quality":req["quality"]}),
                )
            }
            _ => bail!("不支持的任务类型 {kind}"),
        };
        if !req["audio_only"].is_null() {
            ensure!(
                matches!(kind, "bili" | "douyin") && req["audio_only"].is_boolean(),
                "无效的视频下载选项"
            );
            if req["audio_only"] == true {
                source["audio_only"] = json!(true);
                extra["audio_only"] = json!(true);
            }
        }
        let seq = {
            let mut data = lock(&self.data)?;
            let n = data.next;
            data.next = n.checked_add(1).context("任务编号用尽")?;
            n
        };
        let mut args = req.clone();
        args["out_dir"] = json!(dir);
        if kind == "music" {
            args["track_id"] = req["id"].clone();
        }
        let task = Task {
            id: format!("t{seq}"),
            kind: kind.into(),
            title: title.into(),
            out: dir.to_string_lossy().into_owned(),
            ts: now(),
            status: State::Wait,
            msg: "等待下载".into(),
            source: source.to_string(),
            extra,
            resume: json!({"fn":kind,"kwargs":args}),
            ..Task::default()
        };
        self.update(|rows| {
            while rows.len() >= LIMIT {
                let oldest = rows
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.status.finished())
                    .min_by(|(_, a), (_, b)| a.ts.total_cmp(&b.ts))
                    .map(|(idx, _)| idx)
                    .context("下载队列已满，请先完成或清理任务")?;
                rows.remove(oldest);
            }
            rows.push(task.clone());
            Ok(task)
        })
    }
    // Notification and bottom-rail updates do not need metadata, disk
    // existence probes or a copy of every serialized download request.
    fn counts(tasks: &[Task]) -> Value {
        let count = |s| tasks.iter().filter(|r| r.status == s).count();
        let bytes = tasks
            .iter()
            .fold(0u64, |n, t| n.saturating_add(t.done_bytes));
        json!({"total":tasks.len(),"running":count(State::Run),"waiting":count(State::Wait),"done":count(State::Ok),"failed":count(State::Fail),"bytes_text":fmt_size(bytes)})
    }
    pub fn stats(&self) -> Result<Value> {
        Ok(Self::counts(&lock(&self.data)?.rows))
    }
    pub fn active_summary(&self) -> Result<Option<(usize, String, u64)>> {
        let data = lock(&self.data)?;
        let mut count = 0;
        let current = data
            .rows
            .iter()
            .filter(|t| matches!(t.status, State::Run | State::Wait))
            .inspect(|_| count += 1)
            .max_by(|a, b| {
                (a.status == State::Run)
                    .cmp(&(b.status == State::Run))
                    .then_with(|| a.ts.total_cmp(&b.ts))
                    .then_with(|| a.id.len().cmp(&b.id.len()))
                    .then_with(|| a.id.cmp(&b.id))
            });
        Ok(current.map(|t| (count, t.title.clone(), t.pct.clamp(0., 99.9).floor() as u64)))
    }
    pub(crate) fn finished_rows(&self) -> Result<Vec<Value>> {
        let mut jobs: Vec<_> = lock(&self.data)?
            .rows
            .iter()
            .filter(|t| t.status.finished())
            .cloned()
            .collect();
        jobs.sort_by(|a, b| b.ts.total_cmp(&a.ts));
        Ok(Task::rows(&jobs))
    }
    pub(crate) fn live_rows(&self) -> Result<Vec<Value>> {
        let mut jobs: Vec<_> = lock(&self.data)?
            .rows
            .iter()
            .filter(|t| !t.status.finished())
            .cloned()
            .collect();
        jobs.sort_by(|a, b| b.ts.total_cmp(&a.ts));
        Ok(Task::rows(&jobs))
    }
    pub(crate) fn forget_finished(&self, refs: &std::collections::HashSet<&str>) -> Result<()> {
        self.update(|rows| {
            rows.retain(|t| !t.status.finished() || !refs.contains(t.reference().as_str()));
            Ok(())
        })
    }
    pub fn list(&self) -> Result<Value> {
        let mut tasks = lock(&self.data)?.rows.clone();
        tasks.sort_by(|a, b| {
            b.ts.total_cmp(&a.ts)
                .then_with(|| b.id.len().cmp(&a.id.len()))
                .then_with(|| b.id.cmp(&a.id))
        });
        Ok(json!({"stats":Self::counts(&tasks),"items":Task::rows(&tasks) }))
    }
    pub fn get(&self, id: &str) -> Result<Task> {
        lock(&self.data)?
            .rows
            .iter()
            .find(|t| t.id == id)
            .cloned()
            .context("找不到任务")
    }
    fn find<'a>(rows: &'a mut [Task], id: &str) -> Result<&'a mut Task> {
        rows.iter_mut().find(|t| t.id == id).context("找不到任务")
    }
    pub fn begin(&self, id: &str) -> Result<Option<Task>> {
        self.update(|rows| {
            let Some(t) = rows
                .iter_mut()
                .find(|r| r.id == id && r.status == State::Wait)
            else {
                return Ok(None);
            };
            t.status = State::Run;
            t.msg = "开始下载".into();
            t.request = Request::Proceed;
            t.sample = None;
            t.speed = 0;
            Ok(Some(t.clone()))
        })
    }
    pub fn pause(&self, id: &str) -> Result<Value> {
        self.update(|rows| {
            let t = Self::find(rows, id)?;
            ensure!(t.request == Request::Proceed, "任务正在停止");
            match t.status {
                State::Run => {
                    t.request = Request::Pause;
                    t.msg = "正在暂停…".into();
                }
                State::Wait => {
                    t.status = State::Pause;
                    t.msg = "已暂停".into();
                }
                _ => bail!("这个任务不在下载中"),
            }
            Ok(json!({"paused":true}))
        })
    }
    pub fn resume(&self, id: &str) -> Result<Value> {
        self.update(|rows| {
            let t = Self::find(rows, id)?;
            ensure!(
                t.status == State::Pause && t.resume["kwargs"].is_object(),
                "任务当前不能继续"
            );
            t.status = State::Wait;
            t.request = Request::Proceed;
            t.error.clear();
            t.msg = "等待继续".into();
            Ok(json!({"resumed":true}))
        })
    }
    pub fn checkpoint(&self, id: &str) -> Result<()> {
        let mut data = lock(&self.data)?;
        Self::find(&mut data.rows, id)?.interrupted()
    }
    pub fn progress(
        &self,
        id: &str,
        done: u64,
        total: Option<u64>,
        pct: f64,
        msg: &str,
    ) -> Result<()> {
        let mut d = lock(&self.data)?;
        let t = Self::find(&mut d.rows, id)?;
        t.interrupted()?;
        if let Some((when, last)) = t.sample {
            let elapsed = when.elapsed().as_secs_f64();
            if elapsed >= 0.5 {
                t.speed = (done.saturating_sub(last) as f64 / elapsed) as u64;
                t.sample = Some((Instant::now(), done));
            }
        } else {
            t.sample = Some((Instant::now(), done));
        }
        t.done_bytes = done;
        t.total_bytes = total.unwrap_or_default();
        t.pct = pct.clamp(0.0, 99.9);
        if msg != t.msg {
            t.msg = msg.to_owned();
        }
        if d.saved.elapsed() >= SNAPSHOT_INTERVAL {
            d.save(&self.path, &d.rows)?;
            d.saved = Instant::now();
        }
        Ok(())
    }
    /// Refreshed URLs may change at every resume. File roles and order must not.
    pub fn pin(&self, id: &str, layout: &[String]) -> Result<()> {
        ensure!(!layout.is_empty(), "缺少下载内容");
        self.update(|rows| {
            let t = Self::find(rows, id)?;
            t.interrupted()?;
            ensure!(
                t.layout.is_empty() || t.layout == layout,
                "资源的画质、分段或文件列表已变化，请新建任务"
            );
            t.layout = layout.to_vec();
            Ok(())
        })
    }
    pub fn staged(&self, id: &str, path: &Path) -> Result<Option<u64>> {
        let t = self.get(id)?;
        t.interrupted()?;
        ensure!(
            t.scratch.iter().any(|p| p == path) && path.parent() == Some(Path::new(&t.out)),
            "该任务未预留此中间文件"
        );
        if !path.try_exists()? {
            return Ok(None);
        }
        let len = t
            .staged
            .get(path)
            .context("路径已被其他文件占用，不覆盖原件")?;
        let m = path.symlink_metadata()?;
        ensure!(
            m.file_type().is_file() && *len == m.len() && *len > 0,
            "中间文件发生变化，已停止处理"
        );
        Ok(Some(*len))
    }
    pub fn stage(&self, id: &str, path: &Path, bytes: u64) -> Result<()> {
        self.update(|rows| {
            let t = Self::find(rows, id)?;
            ensure!(
                t.status == State::Run
                    && t.scratch.iter().any(|p| p == path)
                    && path.parent() == Some(Path::new(&t.out)),
                "该任务未预留此中间文件"
            );
            let m = path.symlink_metadata()?;
            ensure!(
                m.file_type().is_file() && m.len() == bytes && bytes > 0,
                "保存的文件长度异常"
            );
            t.staged.insert(path.to_owned(), bytes);
            Ok(())
        })
    }
    /// Give each active task a unique destination. A previously reserved
    /// partial may only be reused by the same task and in the same directory.
    pub fn target(&self, id: &str, title: &str, name: &str) -> Result<PathBuf> {
        self.update(|rows| {
            let previous = rows.iter().find(|t| t.id == id).context("找不到任务")?;
            previous.interrupted()?;
            let dir = PathBuf::from(&previous.out);
            ensure!(dir.is_absolute(), "下载目录无效");
            let old = PathBuf::from(&previous.target);
            let name = filename(name);
            let base = Path::new(&name);
            let stem = base.file_stem().and_then(|s| s.to_str()).unwrap_or("下载");
            let ext = base
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| format!(".{s}"))
                .unwrap_or_default();
            let taken = |path: &Path| {
                rows.iter().any(|t| {
                    t.id != id
                        && (path == Path::new(&t.target)
                            || t.artifacts.iter().any(|p| path == p)
                            || t.scratch.iter().any(|p| path == p))
                })
            };
            let mut picked = None;
            if old.parent() == Some(dir.as_path())
                && !taken(&old)
                && !old.try_exists()?
                && !previous.artifacts.contains(&old)
            {
                picked = Some(old);
            }
            if picked.is_none() {
                for i in 0..10_000 {
                    let candidate = dir.join(if i == 0 {
                        name.clone()
                    } else {
                        format!("{stem} ({i}){ext}")
                    });
                    if !taken(&candidate)
                        && !candidate.try_exists()?
                        && part_files(&candidate)
                            .iter()
                            .all(|p| !p.exists() && !taken(p))
                    {
                        picked = Some(candidate);
                        break;
                    }
                }
            }
            let path = picked.context("没有可用的文件名")?;
            let t = Self::find(rows, id)?;
            if Path::new(&t.target) != path {
                t.scratch = part_files(&path);
                t.segments = 0;
                t.staged.clear();
            } else if t.scratch.is_empty() {
                let parts = part_files(&path);
                for p in parts.iter().skip(2) {
                    ensure!(!p.try_exists()?, "旧任务中间文件已被占用，不能覆盖");
                }
                t.scratch = parts;
            }
            t.title = title.into();
            t.target = path.to_string_lossy().into_owned();
            Ok(path)
        })
    }
    /// Reserve every individual segment before the first byte is written.
    /// This prevents a retry with a different segment layout from mixing files.
    pub fn segments(&self, id: &str, n: usize) -> Result<Vec<PathBuf>> {
        ensure!((2..=MAX_SEGMENTS).contains(&n), "分段数量无效");
        self.update(|rows| {
            let t = rows.iter().find(|t| t.id == id).context("任务不存在")?;
            t.interrupted()?;
            let dest = Path::new(&t.target);
            ensure!(
                dest.parent() == Some(Path::new(&t.out)) && dest.is_absolute(),
                "下载路径无效"
            );
            ensure!(
                t.segments == 0 || t.segments == n,
                "视频分段发生变化，请重新建立任务"
            );
            let parts = segment_paths(dest, n);
            if t.segments == 0 {
                let extra = segment_files(&parts);
                for path in &extra {
                    ensure!(
                        !path.try_exists()?
                            && !rows.iter().any(|r| Path::new(&r.target) == path
                                || r.scratch.contains(path)
                                || r.artifacts.contains(path)),
                        "视频分段文件已被占用，未覆盖"
                    );
                }
                let t = Self::find(rows, id)?;
                t.scratch.extend(extra);
                t.segments = n;
            }
            Ok(parts)
        })
    }
    pub fn artifact(&self, id: &str, path: &Path) -> Result<()> {
        self.update(|rows| {
            let t = Self::find(rows, id)?;
            ensure!(
                t.status == State::Run
                    && path.parent() == Some(Path::new(&t.out))
                    && path.is_file(),
                "无效的下载产物"
            );
            if !t.artifacts.iter().any(|p| p == path) {
                t.artifacts.push(path.to_owned());
            }
            Ok(())
        })
    }
    pub fn finish(&self, id: &str, success: bool, detail: &str) -> Result<Task> {
        self.finish_export(id, success, detail, Vec::new())
    }
    pub fn finish_export(
        &self,
        id: &str,
        success: bool,
        detail: &str,
        exports: Vec<Export>,
    ) -> Result<Task> {
        self.update(|rows| {
            let t = Self::find(rows, id)?;
            ensure!(
                t.status == State::Run || t.status == State::Wait,
                "任务已经结束"
            );
            let mut primary = t
                .artifacts
                .first()
                .map(|p| p.to_string_lossy().into_owned());
            for receipt in exports {
                ensure!(
                    success
                        && receipt.uri.starts_with("content://")
                        && receipt.bytes > 0
                        && receipt.source.parent() == Some(Path::new(&t.out))
                        && t.artifacts.contains(&receipt.source),
                    "系统返回的文件与任务不一致"
                );
                if primary.as_deref() == receipt.source.to_str() {
                    primary = Some(receipt.uri.clone());
                }
                t.artifacts.retain(|p| p != &receipt.source);
                t.exports.push(receipt);
            }
            t.speed = 0;
            t.status = match t.request {
                Request::Cancel => State::Cancel,
                _ if success => State::Ok,
                Request::Pause => State::Pause,
                _ => State::Fail,
            };
            t.msg = t.status.label().into();
            t.request = Request::Proceed;
            if t.status == State::Ok {
                t.pct = 100.0;
                if let Some(path) = primary {
                    t.target = path;
                }
                if !detail.is_empty() {
                    t.msg = detail.chars().take(350).collect();
                }
                t.error.clear();
            }
            if t.status == State::Fail {
                t.error = detail.chars().take(350).collect();
            }
            Ok(t.clone())
        })
    }
    pub fn clear(&self) -> Result<Value> {
        self.update(|rows| {
            let before = rows.len();
            rows.retain(|t| !t.status.finished());
            Ok(json!({"removed":before-rows.len()}))
        })
    }
    pub fn remove(&self, id: &str, delete: bool) -> Result<Value> {
        self.remove_with(id, delete, |_| bail!("需要系统授权才能删除该文件"))
    }
    pub fn remove_with(
        &self,
        id: &str,
        delete: bool,
        erase: impl Fn(&Export) -> Result<()>,
    ) -> Result<Value> {
        let mut data = lock(&self.data)?;
        let t = Self::find(&mut data.rows, id)?;
        if t.status == State::Run {
            t.request = Request::Cancel;
            t.msg = "正在取消…".into();
            let (guard, wait) = self
                .notify
                .wait_timeout_while(data, Duration::from_secs(5), |d| {
                    d.rows.iter().any(|r| r.id == id && r.status == State::Run)
                })
                .map_err(|_| anyhow!("任务停止状态失效"))?;
            data = guard;
            ensure!(!wait.timed_out(), "任务仍在停止，文件未删除，稍后再试");
        }
        let index = data
            .rows
            .iter()
            .position(|t| t.id == id)
            .context("找不到任务")?;
        let task = &data.rows[index];
        let mut deleted = vec![];
        if delete && !task.out.is_empty() {
            let dir = Path::new(&task.out);
            let mut paths = task.artifacts.clone();
            if !task.target.is_empty() && !task.target.starts_with("content://") {
                let dest = PathBuf::from(&task.target);
                if task.status == State::Ok && paths.is_empty() {
                    paths.push(dest.clone());
                }
                if !task.status.finished()
                    || task.status == State::Cancel
                    || task.status == State::Fail
                {
                    let mut possible = part_files(&dest);
                    possible.extend(segment_files(&segment_paths(
                        &dest,
                        task.segments.min(MAX_SEGMENTS),
                    )));
                    paths.extend(
                        task.scratch
                            .iter()
                            .filter(|p| possible.contains(p))
                            .cloned(),
                    );
                }
            }
            for export in &task.exports {
                ensure!(
                    export.uri.starts_with("content://") && export.bytes > 0,
                    "不合法的系统文件标识"
                );
                if !data
                    .rows
                    .iter()
                    .any(|r| r.id != id && r.exports.iter().any(|other| other.uri == export.uri))
                {
                    erase(export)?;
                }
            }
            for p in paths {
                ensure!(
                    dir.is_absolute() && p.parent() == Some(dir),
                    "任务路径超出下载目录，已拒绝删除"
                );
                if !p.try_exists()? {
                    continue;
                }
                if data
                    .rows
                    .iter()
                    .any(|t| t.id != id && (Path::new(&t.target) == p || t.artifacts.contains(&p)))
                {
                    continue;
                }
                ensure!(
                    p.symlink_metadata()?.file_type().is_file(),
                    "只允许删除此任务生成的普通文件"
                );
                fs::remove_file(&p)?;
                deleted.push(p);
            }
        }
        let mut staged = data.rows.clone();
        staged.remove(index);
        data.save(&self.path, &staged)?;
        data.rows = staged;
        Ok(json!({"removed":true,"deleted":deleted}))
    }
}
fn segment_paths(dest: &Path, n: usize) -> Vec<PathBuf> {
    (0..n)
        .map(|i| suffix(dest, &format!(".kb-seg-{i}")))
        .collect()
}
fn segment_files(parts: &[PathBuf]) -> Vec<PathBuf> {
    parts
        .iter()
        .flat_map(|d| [d.clone(), suffix(d, ".part"), suffix(d, ".part.json")])
        .collect()
}
pub fn part_files(dest: &Path) -> Vec<PathBuf> {
    let mut files = vec![];
    for ext in [
        "",
        ".kb-video",
        ".kb-audio",
        ".kb-cover",
        ".kb-merge",
        ".kb-lyrics",
    ] {
        let p = suffix(dest, ext);
        if !ext.is_empty() {
            files.push(p.clone());
        }
        files.push(suffix(&p, ".part"));
        files.push(suffix(&p, ".part.json"));
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn audio_choice_survives_restart_retry_and_redownload_without_stream_urls() {
        let root = tempfile::tempdir().unwrap();
        for (kind, req) in [
            (
                "bili",
                json!({"bvid":"BV0123456789","page":3,"audio_only":true}),
            ),
            ("douyin", json!({"link":"123","audio_only":true})),
        ] {
            let q = Queue::open(root.path()).unwrap();
            let task = q.enqueue(kind, "示例", &req, root.path()).unwrap();
            drop(q);
            let saved = Queue::open(root.path()).unwrap().get(&task.id).unwrap();
            assert!(saved.audio_only());
            assert_eq!(saved.request_data().unwrap()["audio_only"], true);
            assert_eq!(saved.row(local_now())["extra"]["audio_only"], true);
            let replay = crate::history::replay(&saved.source).unwrap();
            assert_eq!(replay["action"], format!("{kind}_download"));
            assert_eq!(replay["audio_only"], true);
            assert_eq!(replay["page"], req["page"]);
            assert!(replay["out_dir"].is_null());
        }
    }

    fn start(q: &Queue, dir: &Path) -> Task {
        q.enqueue(
            "bili",
            "示例",
            &json!({"bvid":"BV0123456789","quality":"best"}),
            dir,
        )
        .unwrap()
    }
    #[test]
    fn rail_and_notification_summaries_match_the_full_queue() {
        let dir = tempfile::tempdir().unwrap();
        let q = Queue::open(dir.path()).unwrap();
        assert!(q.active_summary().unwrap().is_none());
        let first = start(&q, dir.path());
        q.begin(&first.id).unwrap();
        q.progress(&first.id, 42, Some(100), 42.5, "下载视频")
            .unwrap();
        let second = q
            .enqueue("music", "等待的任务", &json!({"id":"test"}), dir.path())
            .unwrap();
        assert_eq!(q.active_summary().unwrap(), Some((2, "示例".into(), 42)));
        assert_eq!(q.stats().unwrap(), q.list().unwrap()["stats"]);
        q.finish(&first.id, false, "模拟失败").unwrap();
        assert_eq!(q.active_summary().unwrap().unwrap().1, "等待的任务");
        q.pause(&second.id).unwrap();
        assert!(q.active_summary().unwrap().is_none());
        assert_eq!(q.stats().unwrap(), q.list().unwrap()["stats"]);
    }
    #[test]
    fn old_inflight_jobs_resume_once_after_restart() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("download_tasks.json");
        let old = json!([{"id":"t108","status":"run","ts":10,"title":"old","kind":"music","out":root.path(),
            "resume":{"fn":"music","kwargs":{"track_id":22}},"extension":"preserve","total":500,"got":200,"extra":null},
            {"id":"t2","status":"run","kind":"bili","resume":null}]);
        fs::write(&path, old.to_string()).unwrap();
        let q = Queue::open(root.path()).unwrap();
        let t = q.get("t108").unwrap();
        assert_eq!(t.status, State::Pause);
        assert_eq!(t.request_data().unwrap()["id"], 22);
        assert_eq!((t.done_bytes, t.total_bytes), (200, 500));
        assert_eq!(q.get("t2").unwrap().status, State::Fail);
        q.resume("t108").unwrap();
        assert!(q.resume("t108").is_err());
        let mut active = q.begin("t108").unwrap().unwrap();
        assert!(q.begin("t108").unwrap().is_none());
        assert_eq!(active.other.remove("extension"), Some(json!("preserve")));
        q.progress("t108", 250, Some(500), 50.0, "一半").unwrap();
        q.pause("t108").unwrap();
        assert!(q.checkpoint("t108").is_err());
        assert!(q.resume("t108").is_err());
        assert_eq!(q.finish("t108", false, "").unwrap().status, State::Pause);
        assert_eq!(start(&q, root.path()).id, "t109");
        drop(q);
        let restarted = Queue::open(root.path()).unwrap();
        assert_eq!(restarted.get("t108").unwrap().done_bytes, 250);
        assert_eq!(restarted.get("t109").unwrap().status, State::Pause);
        assert_eq!(restarted.clear().unwrap()["removed"], 1);
        assert_eq!(restarted.list().unwrap()["stats"]["total"], 2);
    }
    #[test]
    fn disjoint_reservations_and_file_delete_scope() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let q = Queue::open(dir).unwrap();
        let t1 = start(&q, dir);
        let t2 = start(&q, dir);
        q.begin(&t1.id).unwrap();
        q.begin(&t2.id).unwrap();
        fs::write(dir.join("video.mp4"), "old").unwrap();
        let p = q.target(&t1.id, "a", "video.mp4").unwrap();
        let p2 = q.target(&t2.id, "b", "video.mp4").unwrap();
        assert_ne!(p, p2);
        assert_ne!(p, dir.join("video.mp4"));
        fs::write(&p, "a").unwrap();
        fs::write(&p2, "b").unwrap();
        let unrelated = suffix(&p, "-not-mine.part");
        fs::write(&unrelated, "keep").unwrap();
        q.artifact(&t1.id, &p).unwrap();
        q.finish(&t1.id, true, "").unwrap();
        q.remove(&t1.id, true).unwrap();
        assert!(!p.exists());
        assert!(p2.exists());
        assert!(unrelated.exists());
        assert_eq!(fs::read(dir.join("video.mp4")).unwrap(), b"old");
    }
    #[test]
    fn removing_a_running_task_waits_for_worker() {
        let root = tempfile::tempdir().unwrap();
        let q = Queue::open(root.path()).unwrap();
        let id = start(&q, root.path()).id;
        q.begin(&id).unwrap();
        let part = suffix(&q.target(&id, "x", "x.mp4").unwrap(), ".part");
        fs::write(&part, "bytes").unwrap();
        std::thread::scope(|s| {
            s.spawn(|| {
                let start = Instant::now();
                while q.checkpoint(&id).is_ok() {
                    assert!(start.elapsed() < Duration::from_secs(4));
                    std::thread::yield_now();
                }
                assert!(part.exists());
                assert_eq!(q.finish(&id, false, "停止").unwrap().status, State::Cancel);
            });
            q.remove(&id, true).unwrap();
        });
        assert!(!part.exists());
        assert!(q.get(&id).is_err());
    }
    #[test]
    fn invalid_rows_locked_and_completed_task_does_not_delete_external_files() {
        let root = tempfile::tempdir().unwrap();
        let inside = root.path().join("dir");
        fs::create_dir_all(&inside).unwrap();
        let other = root.path().join("mine");
        fs::write(&other, "safe").unwrap();
        let path = root.path().join("download_tasks.json");
        let bad = json!([{"id":"t7","status":"ok","target":other,"out":inside}]);
        fs::write(&path, bad.to_string()).unwrap();
        let q = Queue::open(root.path()).unwrap();
        assert!(q.remove("t7", true).is_err());
        assert!(q.get("t7").is_ok());
        assert!(q.remove("t7", false).is_ok());
        assert!(other.exists());
        assert!(q.enqueue("music", "", &json!({}), &inside).is_err());
        fs::write(&path, r#"[{"id":"x"},{"id":"x"}]"#).unwrap();
        assert!(Queue::open(root.path()).is_err());
    }
    #[test]
    fn queued_pause_and_reservation_persist() {
        let root = tempfile::tempdir().unwrap();
        let q = Queue::open(root.path()).unwrap();
        let id = start(&q, root.path()).id;
        q.pause(&id).unwrap();
        assert!(q.begin(&id).unwrap().is_none());
        q.resume(&id).unwrap();
        q.begin(&id).unwrap();
        let name = q.target(&id, "sample", "a.mp4").unwrap();
        fs::write(suffix(&name, ".part"), "part").unwrap();
        q.pause(&id).unwrap();
        q.finish(&id, false, "").unwrap();
        q.resume(&id).unwrap();
        q.begin(&id).unwrap();
        assert_eq!(q.target(&id, "sample", "a.mp4").unwrap(), name);
        assert_eq!(q.finish(&id, true, "").unwrap().pct, 100.0);
        assert!(q.resume(&id).is_err());
    }

    #[test]
    fn split_parts_stay_bound_to_their_task_and_layout() {
        let root = tempfile::tempdir().unwrap();
        let q = Queue::open(root.path()).unwrap();
        let id = start(&q, root.path()).id;
        q.begin(&id).unwrap();
        let p = q.target(&id, "分段", "分段.mp4").unwrap();
        let user = suffix(&p, ".kb-seg-5");
        fs::write(&user, b"mine").unwrap();
        assert!(q.segments(&id, 6).is_err());
        let parts = q.segments(&id, 3).unwrap();
        fs::write(&parts[0], b"test").unwrap();
        assert_eq!(q.segments(&id, 3).unwrap(), parts);
        assert!(q.segments(&id, 4).is_err());
        q.finish(&id, false, "aborted").unwrap();
        q.remove(&id, true).unwrap();
        assert!(!parts[0].exists());
        assert_eq!(fs::read(user).unwrap(), b"mine");
    }

    #[test]
    fn resume_requires_unchanged_layout_and_recorded_files() {
        let dir = tempfile::tempdir().unwrap();
        let q = Queue::open(dir.path()).unwrap();
        let id = start(&q, dir.path()).id;
        q.begin(&id).unwrap();
        q.pin(&id, &["1080".into(), "video".into(), "audio".into()])
            .unwrap();
        let dest = q.target(&id, "v", "v.mp4").unwrap();
        let track = suffix(&dest, ".kb-video");
        assert!(q.staged(&id, &track).unwrap().is_none());
        fs::write(&track, b"abcd").unwrap();
        assert!(q.staged(&id, &track).is_err());
        assert!(q.stage(&id, &track, 3).is_err());
        q.stage(&id, &track, 4).unwrap();
        drop(q);
        let q = Queue::open(dir.path()).unwrap();
        q.resume(&id).unwrap();
        q.begin(&id).unwrap();
        assert!(q.pin(&id, &["720".into()]).is_err());
        q.pin(&id, &["1080".into(), "video".into(), "audio".into()])
            .unwrap();
        assert_eq!(q.staged(&id, &track).unwrap(), Some(4));
        fs::write(&track, b"changed").unwrap();
        assert!(q.staged(&id, &track).is_err());
    }
    #[test]
    fn exported_files_no_longer_own_the_staging_path() {
        let dir = tempfile::tempdir().unwrap();
        let queue = Queue::open(dir.path()).unwrap();
        let id = start(&queue, dir.path()).id;
        queue.begin(&id).unwrap();
        let file = queue.target(&id, "test", "photo.jpg").unwrap();
        fs::write(&file, b"image").unwrap();
        queue.artifact(&id, &file).unwrap();
        let receipt = Export {
            source: file.clone(),
            uri: "content://media/downloads/55".into(),
            bytes: 5,
        };
        let task = queue.finish_export(&id, true, "", vec![receipt]).unwrap();
        assert_eq!(task.target, "content://media/downloads/55");
        assert!(task.artifacts.is_empty());
        fs::write(&file, b"unrelated").unwrap();
        drop(queue);
        let queue = Queue::open(dir.path()).unwrap();
        assert!(queue.remove(&id, true).is_err());
        let erased = std::cell::Cell::new(false);
        queue
            .remove_with(&id, true, |r| {
                assert_eq!(r.uri, task.target);
                erased.set(true);
                Ok(())
            })
            .unwrap();
        assert!(erased.get());
        assert_eq!(fs::read(&file).unwrap(), b"unrelated");
    }
    #[test]
    fn startup_purges_removed_jobs_from_disk_without_touching_outputs_or_other_jobs() {
        let temp = tempfile::tempdir().unwrap();
        let p = temp.path().join("download_tasks.json");
        let existing = temp.path().join("file.txt");
        fs::write(&existing, b"keep").unwrap();
        let live = json!({"id":"t2","kind":"music","status":"ok","title":"pan","extra":null,"extension":1});
        let unknown = json!({"id":"t8","kind":"other","status":"done","future":42});
        let old = json!([{"id":"t1","kind":"pan","status":"run","target":existing,
                "resume":{"fn":"pan","kwargs":{"password":"legacy-value"}}},
            live, {"id":"t3","kind":"transcribe","status":"wait"},
            {"id":"t4","kind":"asr","status":"pause"},
            {"id":"t5","resume":{"fn":"pan"},"status":"fail"},
            {"id":"t6","source":r#"{"plat":"pan"}"#,"status":"ok"},unknown]);
        fs::write(&p, old.to_string()).unwrap();
        let queue = Queue::open(temp.path()).unwrap();
        assert_eq!(queue.list().unwrap()["stats"]["total"], 1);
        let saved = fs::read(&p).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&saved).unwrap(),
            json!([live, unknown])
        );
        assert_eq!(fs::read(existing).unwrap(), b"keep");
        drop(queue);
        let again = Queue::open(temp.path()).unwrap();
        assert_eq!(fs::read(&p).unwrap(), saved);
        again.clear().unwrap();
        assert_eq!(
            disk::read::<Value>(&p, || json!([])).unwrap(),
            json!([unknown])
        );
    }
    #[test]
    fn purge_does_not_rewrite_an_invalid_unrelated_queue() {
        let temp = tempfile::tempdir().unwrap();
        let p = temp.path().join("download_tasks.json");
        let bad = r#"[{"id":"t1","kind":"pan"},{"kind":"music","status":"ok"}]"#;
        fs::write(&p, bad).unwrap();
        assert!(Queue::open(temp.path()).is_err());
        assert_eq!(fs::read_to_string(p).unwrap(), bad);
    }
    #[test]
    fn retired_jobs_survive_storage_changes_but_cannot_run() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("download_tasks.json");
        let previous = json!({"id":"t91","kind":"retired","status":"run","extra":null,"user_field":"preserve"});
        fs::write(&path, json!([previous]).to_string()).unwrap();
        let q = Queue::open(temp.path()).unwrap();
        assert!(q.get("t91").is_err());
        assert!(q.resume("t91").is_err());
        assert!(q.remove("t91", true).is_err());
        assert_eq!(q.list().unwrap()["items"], json!([]));
        assert!(q
            .enqueue("retired", "old", &json!({}), temp.path())
            .is_err());
        assert_ne!(start(&q, temp.path()).id, "t91");
        let raw: Vec<Value> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert!(raw.contains(&previous));
    }
}
