//! Task receipts and history have different lifetimes. File deletion is
//! available only on an explicit second confirmation for a specific job.
use super::view::*;
use crate::{engine::Engine, history, net::string};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::Path};

// Match the longest tab fade. A repeat visit already has a usable list,
// so defer document-provider I/O until the user stays on that page.
const HISTORY_SETTLE_MS: u64 = 400;
#[derive(Default)]
enum Pending {
    #[default]
    None,
    HistoryItem(Value),
    HistoryKeys(Vec<String>, bool),
    BatchChoice(Vec<String>),
    Task(String),
    DeleteFiles(String),
    ClearFinished,
}
#[derive(Default)]
pub struct Files {
    filter: String,
    query: String,
    editing: bool,
    items: Vec<Value>,
    selected: BTreeSet<String>,
    pending: Pending,
    live: Vec<Value>,
    finished_jobs: usize,
    history_revision: u64,
    history_rendered: bool,
}
fn matches_tab(filter: &str, state: &str) -> bool {
    match filter {
        "wait" => state == "wait",
        "run" => matches!(state, "run" | "pause"),
        "ok" => state == "ok",
        "issues" => matches!(state, "fail" | "cancel"),
        "done" => matches!(state, "ok" | "fail" | "cancel"),
        _ => true,
    }
}
fn pct(row: &Value) -> u64 {
    if row["status"] == "ok" {
        return 100;
    }
    row["pct"].as_f64().unwrap_or(0.).clamp(0., 99.9).floor() as u64
}
fn task_progress(row: &Value) -> (String, &str, &str, u64) {
    let meta = join(&[
        string(row, "kind_name"),
        string(row, "size_text"),
        string(row, "time"),
    ]);
    let msg = match string(row, "msg") {
        phase @ ("合并视频" | "检查音频" | "写入标签" | "下载音频" | "下载视频" | "正在保存"
        | "下载视频源" | "下载画面" | "下载音轨" | "提取音频" | "等待网络")
            if row["status"] == "run" =>
        {
            phase
        }
        _ => "",
    };
    (meta, msg, string(row, "speed_text"), pct(row))
}
fn task_row(row: &Value) -> String {
    let id = string(row, "id");
    let state = string(row, "status");
    let mut actions = String::new();
    let mut push = |name: &str, label: &str| actions.push_str(&button(name, id, label, "btn mini"));
    if row["can_pause"] == true {
        push("taskPause", "暂停")
    }
    if row["can_resume"] == true {
        push("taskResume", "继续")
    }
    let (meta, msg, speed, p) = task_progress(row);
    let progress = if matches!(state, "run" | "pause" | "wait") {
        format!(
            r#"<div class="progress"><div class="track" role="progressbar" aria-label="下载进度" aria-valuenow="{p}"><i style="transform:scaleX({})"></i></div><b>{p}%</b></div>"#,
            p as f64 / 100.
        )
    } else {
        String::new()
    };
    let id = esc(id);
    format!(
        r#"<article class="task glass t-{}" data-row="{id}"><div class="item"><span class="type-icon">{}</span><div class="main"><strong>{}</strong><small>{}</small></div><span class="task-tag">{}</span></div>{progress}<p class="kb-detail">{}</p><div class="file-acts"><span class="speed">{}</span>{actions}<button class="remove" data-action="taskRemove" data-arg="{id}" aria-label="移除任务">{}</button></div></article>"#,
        esc(state),
        media_icon(row),
        esc(string(row, "title")),
        esc(&meta),
        esc(string(row, "status_text")),
        esc(msg),
        esc(speed),
        icon("trash")
    )
}
fn is_audio(row: &Value) -> bool {
    matches!(string(row, "kind"), "audio" | "music") || row["extra"]["audio_only"] == true
}
fn media_icon(row: &Value) -> String {
    icon(if is_audio(row) { "music" } else { "video" })
}
fn blank(v: &mut View, id: &str, glyph: &str, title: &str, hint: &str, action: &str) {
    v.html(id, format!(
        r#"<div class="blank glass"><span class="paper">{}</span><h2>{}</h2><p>{}</p>{action}</div>"#,
        icon(glyph), esc(title), esc(hint)
    ));
}
fn location_note(r: &Value) -> &str {
    if r["status"] != "ok" {
        return string(r, "status_text");
    }
    match string(r, "location") {
        "moved" => "已移至其他目录",
        "access" => "需要重新授权保存位置",
        "unknown" => "暂时无法确认文件位置",
        _ if r["exists"] == false => "文件已移走或删除",
        _ => "",
    }
}
fn history_actions(r: &Value) -> Vec<(&'static str, &'static str)> {
    let mut options = Vec::new();
    if r["status"] == "ok" && r["exists"] == true && !string(r, "output").is_empty() {
        options.extend([("open", "打开文件"), ("share", "分享文件")]);
    }
    if r["location"] == "access" {
        options.push(("authorize", "重新选择保存位置"));
    }
    if r["can_redownload"] == true {
        options.push((
            "retry",
            if r["status"] == "fail" {
                "重试"
            } else {
                "重新下载"
            },
        ));
    }
    if r["status"] == "fail" && r["kind"] == "music" && r["extra"].is_object() {
        options.push(("alternate", "换版本"));
    }
    if !string(r, "job_id").is_empty() || !string(r, "output").is_empty() {
        options.push(("remove_with_files", "删除记录及源文件"));
    }
    options.push(("remove", "删除记录"));
    options
}
fn history_note(row: &Value) -> String {
    let note = string(row, "note");
    if row["status"] == "fail" {
        return hint("task", note).into();
    }
    // A successful transfer may still carry a provider diagnostic from
    // storage, tagging or a sidecar. Describe the issue without its payload.
    if note.contains("未能保存到所选目录") {
        return "未能导出到所选目录，文件已保留在应用内".into();
    }
    let warnings: Vec<_> = ["封面未写入", "标签未写入", "歌词未保存", "临时文件未清理"]
        .into_iter()
        .filter(|text| note.contains(text))
        .collect();
    if !warnings.is_empty() {
        return warnings.join("，");
    }
    // Legacy receipts also carry short, plain Chinese status labels.
    if !note.is_empty()
        && note.chars().count() <= 24
        && note.chars().all(|c| ('一'..='鿿').contains(&c))
    {
        return note.to_owned();
    }
    let file = string(row, "output");
    // A document URI is a handle for Android's resolver, not a user-facing path.
    let path = if file.starts_with("content://") {
        ""
    } else {
        Path::new(file)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
    };
    let meta = join(&[
        string(row, "time"),
        string(row, "kind_name"),
        string(row, "size"),
        string(row, "detail"),
    ]);
    [meta.as_str(), path]
        .into_iter()
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}
fn open(v: &mut View, file: &str, share: bool) -> Result<()> {
    ensure!(
        file.starts_with("content://")
            || (Path::new(file).is_absolute() && Path::new(file).is_file()),
        "文件已移动或删除"
    );
    v.effect(
        if share { "shareFile" } else { "openFile" },
        json!({"path":file}),
    );
    Ok(())
}
impl Files {
    pub fn dismiss(&mut self, v: &mut View) -> bool {
        if matches!(self.pending, Pending::None) {
            return false;
        }
        self.pending = Pending::None;
        v.on("cfmSheet", false);
        v.on("askSheet", false);
        true
    }
    pub fn reset_dom(&mut self) {
        self.live.clear();
        self.history_rendered = false;
    }
    pub fn tasks(&mut self, core: &Engine, v: &mut View, page: &str, force: bool) -> Result<()> {
        let active_job = core.queue.active_summary()?;
        let on = page != "history" && active_job.is_some();
        v.on("gbWrap", on);
        v.class("$body", "gbar-on", on);
        if let Some((active, title, p)) = active_job {
            if on {
                v.text("gbarTxt", format!("{active} 项下载 · {title}"));
                v.text("gbarPct", format!("{p}%"));
                v.style(
                    "gbarFill",
                    "transform",
                    &format!("scaleX({:.3})", p as f64 / 100.),
                );
            }
            v.timer("refreshJobs", 1000);
        }
        for notice in core.notices()? {
            v.toast(hint("notice", &notice));
        }
        if page != "history" {
            return Ok(());
        }
        self.update_live(v, core.queue.live_rows()?, force);
        Ok(())
    }
    pub(super) fn update_live(&mut self, v: &mut View, live: Vec<Value>, force: bool) {
        if !force && self.patch_progress(v, &live) {
            self.live = live;
        } else {
            let finished = !force && {
                let ids: BTreeSet<_> = live.iter().map(|t| string(t, "id")).collect();
                self.live.iter().any(|t| !ids.contains(string(t, "id")))
            };
            let had_visible = self.live.iter().any(|t| self.visible(t));
            self.live = live;
            let has_visible = self.live.iter().any(|t| self.visible(t));
            if had_visible != has_visible && !self.items.iter().any(|r| self.visible(r)) {
                self.paint_history(v);
            } else {
                let n = self.items.iter().filter(|r| self.visible(r)).count();
                self.paint_jobs(v, n);
            }
            if finished {
                self.load_history(v);
            }
        }
    }
    // Keep pause/remove touch targets mounted while the byte counters change.
    // Collect first so a structural change never sends a partial patch.
    fn patch_progress(&self, v: &mut View, live: &[Value]) -> bool {
        if self.live.len() != live.len() {
            return false;
        }
        let mut changes = Vec::new();
        for (old, next) in self.live.iter().zip(live) {
            if old == next {
                continue;
            }
            if [
                "id",
                "job_ref",
                "title",
                "status",
                "status_text",
                "can_pause",
                "can_resume",
            ]
            .iter()
            .any(|&key| old[key] != next[key])
                || is_audio(old) != is_audio(next)
            {
                return false;
            }
            let visible = self.visible(next);
            if visible != self.visible(old) {
                return false;
            }
            if visible {
                let progress = task_progress(next);
                if progress != task_progress(old) {
                    changes.push(json!([next["id"], progress]));
                }
            }
        }
        if !changes.is_empty() {
            v.ops.push(json!(["taskProgress", "taskList", changes]));
        }
        true
    }
    fn paint_jobs(&self, v: &mut View, n: usize) -> usize {
        let visible: Vec<_> = self.live.iter().filter(|row| self.visible(row)).collect();
        let count = visible.len();
        v.html(
            "taskList",
            visible.into_iter().map(task_row).collect::<String>(),
        );
        v.show("clearTasksBtn", self.finished_jobs > 0);
        let total = n + count;
        v.text(
            "histStats",
            if self.query.is_empty() {
                format!("共 {total} 条")
            } else {
                format!("找到 {total} 条")
            },
        );
        count
    }
    pub fn enter_history(&self, v: &mut View) {
        if self.history_rendered {
            v.timer("refreshHistory", HISTORY_SETTLE_MS);
        } else {
            self.load_history(v);
        }
    }
    // File-system probes for the entire history must not hold the UI lock.
    // Keep a populated list live during refresh and discard stale snapshots.
    pub fn load_history(&self, v: &mut View) {
        v.timer("refreshHistory", 0);
        if v.requests.iter().any(|request| request.slot == "history") {
            return; // Finishing a task and entering the page can share one snapshot.
        }
        if !self.history_rendered && self.items.is_empty() {
            v.disabled("histEdit", true);
            v.text("histStats", "正在读取…");
        }
        v.call(
            "history",
            "history_list",
            json!({"limit":history::MAX_ITEMS,"merged":true}),
            "",
        );
    }
    pub fn history_result(&mut self, v: &mut View, mut data: Value) -> Result<()> {
        let jobs = data["finished_jobs"].as_u64().unwrap_or_default() as usize;
        let items = data["items"]
            .as_array_mut()
            .ok_or_else(|| anyhow::anyhow!("历史记录格式无效"))?;
        if self.history_rendered && self.finished_jobs == jobs && &self.items == items {
            return Ok(());
        }
        self.finished_jobs = jobs;
        self.items = std::mem::take(items);
        self.history_revision = self.history_revision.wrapping_add(1);
        self.selected
            .retain(|key| self.items.iter().any(|r| r["key"] == *key));
        self.paint_history(v);
        self.history_rendered = true;
        Ok(())
    }
    pub fn history_failure(&mut self, v: &mut View) {
        v.text("histStats", "暂时无法刷新");
        if !self.history_rendered {
            v.html("histList", button("go", "history", "重新加载", "btn ghost"));
        }
        self.history_rendered = false;
    }
    fn visible(&self, row: &Value) -> bool {
        let status = string(row, "status");
        let problem = status == "ok" && (row["exists"] == false || row["location"] == "moved");
        (matches_tab(&self.filter, status) || (self.filter == "issues" && problem))
            && (self.query.is_empty()
                || [
                    "title",
                    "detail",
                    "kind_name",
                    "status_text",
                    "output",
                    "target",
                    "note",
                    "time",
                ]
                .iter()
                .any(|k| string(row, k).to_lowercase().contains(&self.query))
                || ["artist", "name", "album", "bvid"].iter().any(|k| {
                    string(&row["extra"], k)
                        .to_lowercase()
                        .contains(&self.query)
                })
                || location_note(row).contains(&self.query))
    }
    pub fn reset_filters(&mut self, v: &mut View) {
        self.filter.clear();
        self.query.clear();
        v.value("histQuery", "");
        self.end_edit(v);
        self.history_rendered = false;
    }
    pub fn music_history(&mut self, v: &mut View) {
        self.reset_filters(v);
        self.paint_history(v);
    }
    pub fn end_edit(&mut self, v: &mut View) -> bool {
        if self.editing {
            self.history_rendered = false;
        }
        self.selected.clear();
        v.on("histBulk", false);
        std::mem::take(&mut self.editing)
    }
    pub fn back(&mut self, v: &mut View) -> bool {
        if !self.end_edit(v) {
            if self.query.is_empty() {
                return false;
            }
            self.query.clear();
            v.value("histQuery", "");
        }
        self.paint_history(v);
        true
    }
    fn history_selection(&self, v: &mut View, n: usize) {
        let checked = self.selected.len();
        v.text(
            "histDelBtn",
            if checked > 0 {
                format!("删除 {checked} 条")
            } else {
                "删除".into()
            },
        );
        v.disabled("histDelBtn", checked == 0);
        v.disabled("histAllBtn", checked == n);
        v.disabled("histNoneBtn", checked == 0);
    }
    fn change_selection(&self, v: &mut View) {
        let mut keys = vec![];
        let mut n = 0;
        for (i, r) in self
            .items
            .iter()
            .enumerate()
            .filter(|(_, r)| self.visible(r))
        {
            n += 1;
            if self.selected.contains(string(r, "key")) {
                keys.push(format!("{}-{i}", self.history_revision));
            }
        }
        v.ops.push(json!(["picks", "histList", keys]));
        self.history_selection(v, n);
    }
    fn paint_history(&self, v: &mut View) {
        let rows: Vec<_> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, r)| self.visible(r))
            .collect();
        let n = rows.len();
        v.select(
            "tf",
            "taskTabs",
            if self.filter.is_empty() {
                "all"
            } else {
                &self.filter
            },
        );
        v.class(
            "$body",
            "jobs-art",
            matches!(self.filter.as_str(), "wait" | "run"),
        );
        let jobs = self.paint_jobs(v, n);
        v.text("histEdit", if self.editing { "完成" } else { "管理" });
        v.disabled("histEdit", n == 0 && !self.editing);
        v.on("histBulk", self.editing);
        self.history_selection(v, n);
        if n == 0 {
            if jobs > 0 {
                v.html("histList", "");
                return;
            }
            if !self.query.is_empty() {
                blank(
                    v,
                    "histList",
                    "search",
                    "没有匹配的记录",
                    "试试更短的关键词，或换个分类。",
                    &button("historyClearSearch", "", "清空搜索", "btn ghost"),
                );
            } else if !self.items.is_empty()
                || !self.live.is_empty()
                || !matches!(self.filter.as_str(), "" | "all")
            {
                blank(
                    v,
                    "histList",
                    "history",
                    "没有符合筛选条件的记录",
                    "已保存的其他记录仍可查看。",
                    &button("resetFilters", "", "查看全部", "btn ghost"),
                );
            } else {
                blank(
                    v,
                    "histList",
                    "history",
                    "还没有下载记录",
                    "视频和音乐的进度、文件和下载记录都会出现在这里。",
                    &button("go", "download", "去解析视频", "btn primary"),
                );
            }
            return;
        }
        // Keep keys, filtering and selection in Rust, including offscreen rows.
        // The WebView builds only visible rows from one shared local template.
        let mut list = Vec::with_capacity(n);
        for (i, r) in rows {
            let selected = self.selected.contains(string(r, "key"));
            let (day, time) = string(r, "time").split_once(' ').unwrap_or(("更早", ""));
            let meta = join(&[
                time,
                string(r, "kind_name"),
                string(r, "size"),
                string(r, "detail"),
            ]);
            list.push(json!([
                format!("{}-{i}", self.history_revision),
                day,
                string(r, "title"),
                meta,
                location_note(r),
                is_audio(r),
                selected
            ]));
        }
        v.ops.push(Value::Array(vec![
            json!("historyRows"),
            json!("histList"),
            Value::Array(list),
            Value::Bool(self.editing),
        ]));
    }
    fn remove_history(&mut self, v: &mut View, keys: Vec<String>, delete_files: bool) -> Result<()> {
        ensure!(!keys.is_empty(), "请先选择记录");
        if delete_files {
            v.confirm(
                "删除记录及源文件？",
                &format!(
                    "将删除这 {} 条历史记录及对应的源文件。此操作无法撤销。",
                    keys.len()
                ),
                "删除记录及源文件",
            );
        } else {
            v.confirm(
                "删除历史记录",
                &format!(
                    "删除这 {} 条记录和对应的已结束任务？文件会保留，进行中的下载不受影响。",
                    keys.len()
                ),
                "删除记录",
            );
        }
        self.pending = Pending::HistoryKeys(keys, delete_files);
        Ok(())
    }
    fn job_menu(&mut self, v: &mut View, task: crate::tasks::Task) {
        self.pending = Pending::Task(task.id);
        v.ask(
            "移除下载任务",
            &task.title,
            &[
                ("forget", "只移除任务，保留文件和历史记录"),
                ("erase", "同时删除已下载的文件"),
            ],
        );
    }
    pub fn take_option(&mut self, v: &mut View, arg: &str) -> Result<Value> {
        let Pending::HistoryItem(row) = &self.pending else {
            bail!("记录已更新，请重新选择")
        };
        ensure!(
            history_actions(row).iter().any(|(code, _)| *code == arg),
            "该选项已失效"
        );
        let extra = row["extra"].clone();
        self.dismiss(v);
        Ok(extra)
    }
    pub fn event(
        &mut self,
        core: &Engine,
        v: &mut View,
        page: &str,
        name: &str,
        arg: &str,
        ev: &Value,
    ) -> Result<bool> {
        match name {
            "refreshJobs" => self.tasks(core, v, page, false)?,
            "loadTasks" => {
                self.tasks(core, v, page, true)?;
                self.load_history(v);
            }
            "resetFilters" => {
                self.reset_filters(v);
                self.paint_history(v);
            }
            "filterTasks" => {
                ensure!(
                    matches!(arg, "all" | "wait" | "run" | "ok" | "issues"),
                    "未知的分类"
                );
                self.filter = arg.into();
                self.end_edit(v);
                self.paint_history(v);
            }
            "historySearch" | "historyClearSearch" => {
                self.end_edit(v);
                if name == "historyClearSearch" {
                    self.query.clear();
                    v.value("histQuery", "");
                } else {
                    self.query = field(ev, "histQuery").trim().to_lowercase();
                }
                self.paint_history(v);
            }
            "historyEdit" => {
                self.editing = !self.editing;
                self.selected.clear();
                self.paint_history(v);
            }
            "histSelectAll" => {
                ensure!(self.editing, "请先进入管理模式");
                self.selected = if arg == "all" {
                    self.items
                        .iter()
                        .filter(|r| self.visible(r))
                        .map(|r| string(r, "key").to_owned())
                        .collect()
                } else {
                    BTreeSet::new()
                };
                self.change_selection(v);
            }
            "deleteHistSel" => {
                let keys: Vec<String> = self.selected.iter().cloned().collect();
                ensure!(!keys.is_empty(), "请先选择记录");
                let count = keys.len();
                self.pending = Pending::BatchChoice(keys);
                v.ask(
                    &format!("删除选中的 {count} 条记录"),
                    "请选择是否同时删除已下载的源文件",
                    &[
                        ("batch_remove_only", "只删除历史记录（保留文件）"),
                        ("batch_remove_files", "删除历史记录及源文件"),
                    ],
                );
            }
            "historyTap" => {
                let (rev, index) = arg
                    .split_once('-')
                    .ok_or_else(|| anyhow::anyhow!("记录已更新，请重新选择"))?;
                ensure!(
                    rev.parse::<u64>().ok() == Some(self.history_revision),
                    "记录已更新，请重新选择"
                );
                let row = idx(&self.items, index)?;
                ensure!(self.visible(row), "记录已更新，请重新选择");
                if self.editing {
                    let key = string(row, "key");
                    if !self.selected.remove(key) {
                        self.selected.insert(key.into());
                    }
                    self.change_selection(v);
                    return Ok(true);
                }
                v.ask(
                    string(row, "title"),
                    &history_note(row),
                    &history_actions(row),
                );
                self.pending = Pending::HistoryItem(row.clone());
            }
            "taskPause" | "taskResume" => {
                let api = if name == "taskPause" {
                    "task_pause"
                } else {
                    "task_resume"
                };
                core.request(api, &json!({"id":arg}))?;
                self.tasks(core, v, page, true)?;
            }
            "taskRemove" => {
                let current = core.queue.get(arg)?;
                self.job_menu(v, current);
            }
            "clearTasks" => {
                self.pending = Pending::ClearFinished;
                v.confirm(
                    "清理已结束任务",
                    "清理完成、失败和已取消的任务，保留下载文件与历史记录。",
                    "清理",
                );
            }
            "choice" if !matches!(self.pending, Pending::None) => {
                v.on("askSheet", false);
                match (std::mem::take(&mut self.pending), arg) {
                    (Pending::HistoryItem(r), "remove_with_files") => {
                        self.remove_history(v, vec![string(&r, "key").into()], true)?
                    }
                    (Pending::HistoryItem(r), "remove") => {
                        self.remove_history(v, vec![string(&r, "key").into()], false)?
                    }
                    (Pending::BatchChoice(keys), "batch_remove_only") => v.call(
                        "files",
                        "history_remove",
                        json!({"keys":keys,"merged":true,"delete_files":false}),
                        "正在删除记录",
                    ),
                    (Pending::BatchChoice(keys), "batch_remove_files") => {
                        self.remove_history(v, keys, true)?
                    }
                    (Pending::HistoryItem(r), "open" | "share") => {
                        open(v, string(&r, "output"), arg == "share")?
                    }
                    (Pending::HistoryItem(r), "retry") => retry(v, string(&r, "source"))?,
                    (Pending::Task(id), "forget") => v.call(
                        "files",
                        "task_remove",
                        json!({"id":id,"delete_file":false}),
                        "正在移除任务",
                    ),
                    (Pending::Task(id), "erase") => {
                        let task = core.queue.get(&id)?;
                        self.pending = Pending::DeleteFiles(id);
                        v.confirm(
                            "同时删除文件？",
                            &format!(
                                "将停止任务并删除「{}」已下载的文件。此操作无法撤销。",
                                task.title
                            ),
                            "删除文件",
                        );
                    }
                    _ => bail!("该选项已失效"),
                }
            }
            "confirm" if !matches!(self.pending, Pending::None) => {
                v.on("cfmSheet", false);
                match std::mem::take(&mut self.pending) {
                    Pending::DeleteFiles(id) => v.call(
                        "files",
                        "task_remove",
                        json!({"id":id,"delete_file":true}),
                        "正在删除文件",
                    ),
                    Pending::ClearFinished => v.call("files", "task_clear", json!({}), "正在清理"),
                    Pending::HistoryKeys(keys, delete_files) => v.call(
                        "files",
                        "history_remove",
                        json!({"keys":keys,"merged":true,"delete_files":delete_files}),
                        if delete_files {
                            "正在删除记录及源文件"
                        } else {
                            "正在删除记录"
                        },
                    ),
                    _ => bail!("确认操作已失效"),
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
fn retry(v: &mut View, source: &str) -> Result<()> {
    history::replay(source).context("缺少可用的下载来源")?;
    v.call(
        "queue",
        "history_redownload",
        json!({"source":source}),
        "正在创建下载任务",
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_shows_file_information_instead_of_android_handles() {
        let mut item = json!({"kind_name":"视频下载","time":"今天 08:00","size":"27 MB","output":"content://media/external/downloads/123"});
        assert_eq!(history_note(&item), "今天 08:00 · 视频下载 · 27 MB");
        item["output"] = json!("/storage/emulated/0/Download/KingBox/海岸.mp4");
        assert_eq!(
            history_note(&item),
            "今天 08:00 · 视频下载 · 27 MB\n海岸.mp4"
        );
        item["note"] = json!("视频已失效");
        assert_eq!(history_note(&item), "视频已失效");
        item["note"] = json!("未能保存到所选目录，原件保留在 /data/private/path。provider failure");
        assert_eq!(
            history_note(&item),
            "未能导出到所选目录，文件已保留在应用内"
        );
        item["note"] = json!("封面未写入 /data/private，歌词未保存 http failure 404");
        assert_eq!(history_note(&item), "封面未写入，歌词未保存");
        item["note"] = json!("Exception /data/private 400");
        assert!(!history_note(&item).contains("private"));
    }
    #[test]
    fn only_successful_tasks_are_labelled_completed() {
        for state in ["fail", "cancel", "pause", "run", "wait"] {
            assert!(!matches_tab("ok", state));
        }
        assert!(matches_tab("ok", "ok"));
        assert!(matches_tab("issues", "fail"));
        assert!(matches_tab("issues", "cancel"));
        assert!(!matches_tab("issues", "ok"));
    }
    #[test]
    fn selecting_visible_history_never_includes_hidden_records() {
        let tmp = tempfile::tempdir().unwrap();
        let core = Engine::open(
            tmp.path(),
            tmp.path().to_owned(),
            tmp.path().join("none"),
            std::sync::Arc::new(crate::platform::test::Offline),
        )
        .unwrap();
        let mut s = Files {
            items: vec![
                json!({"title":"Blue","kind":"download","status":"fail","key":"a","time":"今天 09:30"}),
                json!({"title":"Blue","kind":"music","status":"ok","key":"b","time":"今天 08:30"}),
                json!({"title":"other","kind":"music","status":"ok","key":"c","time":"昨天 07:00"}),
            ],
            ..Default::default()
        };
        let mut v = View::default();
        for (name, arg) in [
            ("filterTasks", "ok"),
            ("historySearch", ""),
            ("historyEdit", ""),
            ("histSelectAll", "all"),
        ] {
            s.event(
                &core,
                &mut v,
                "history",
                name,
                arg,
                &json!({"fields":{"histQuery":"bLUE"}}),
            )
            .unwrap();
        }
        assert_eq!(s.selected, BTreeSet::from(["b".to_owned()]));
        assert_eq!(
            v.ops.iter().rev().find(|o| o[0] == "picks").unwrap()[2]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(s
            .event(&core, &mut v, "history", "historyTap", "99-0", &json!({}))
            .is_err());
        assert!(s.back(&mut v));
        assert!(s.selected.is_empty());
        assert_eq!(s.query, "blue");
        assert!(s.back(&mut v));
        assert!(s.query.is_empty());
        assert!(!s.back(&mut v));
        assert!(v.requests.is_empty());
    }
    #[test]
    fn history_loads_off_the_ui_lock_and_an_unchanged_refresh_leaves_the_dom_alone() {
        let mut f = Files::default();
        let mut v = View::default();
        f.load_history(&mut v);
        assert_eq!(v.requests[0].api, "history_list");
        assert!(v.requests[0].message.is_empty());
        let rows = json!({"items":[{"key":"abc","kind":"music","title":"旧录","status":"ok"}]});
        f.history_result(&mut v, rows.clone()).unwrap();
        assert!(json!(v.ops).to_string().contains("旧录"));
        v.ops.clear();
        f.history_result(&mut v, rows.clone()).unwrap();
        assert!(v.ops.is_empty());
        f.reset_dom();
        f.history_result(&mut v, rows).unwrap();
        assert!(json!(v.ops).to_string().contains("旧录"));
    }
    #[test]
    fn repeat_visits_preserve_rendered_history_and_force_refresh_cancels_the_timer() {
        let mut f = Files::default();
        let mut v = View::default();
        f.enter_history(&mut v);
        assert_eq!(v.requests[0].api, "history_list");
        let mut v = View::default();
        f.history_result(
            &mut v,
            json!({"items":[{"title":"已保存","status":"ok","key":"r"}]}),
        )
        .unwrap();
        let mut v = View::default();
        f.enter_history(&mut v);
        assert!(v.requests.is_empty());
        assert_eq!(
            v.ops,
            [json!(["timer", "refreshHistory", HISTORY_SETTLE_MS])]
        );
        f.load_history(&mut v);
        f.load_history(&mut v);
        assert_eq!(v.requests.len(), 1);
        assert_eq!(v.ops.last(), Some(&json!(["timer", "refreshHistory", 0])));
        f.reset_dom();
        let mut v = View::default();
        f.enter_history(&mut v);
        assert_eq!(v.requests.len(), 1);
    }
    #[test]
    fn paused_tasks_visible_and_only_completed_files_can_be_shared() {
        assert!(matches_tab("run", "pause"));
        assert!(!matches_tab("done", "pause"));
        assert!(matches_tab("done", "fail"));
        let mut r = json!({"id":"t1","status":"run","pct":47.3,"title":"<a>","can_pause":true,"target":"/dir/a","exists":true});
        let html = task_row(&r);
        assert!(html.contains("taskPause") && html.contains("47%") && html.contains("&lt;a&gt;"));
        assert!(!history_actions(&r).iter().any(|(k, _)| *k == "share"));
        let failed = json!({"id":"t2","kind":"music","extra":{"id":"a"},"status":"fail","note":"ConnectError https://private"});
        assert!(
            !history_note(&failed).contains("private")
                && history_note(&failed).contains("下载未完成")
        );
        assert!(history_actions(&failed).contains(&("alternate", "换版本")));
        r["status"] = json!("ok");
        r["output"] = json!("content://downloads/1");
        assert!(history_actions(&r).contains(&("share", "分享文件")));
        r["exists"] = json!(false);
        assert!(!history_actions(&r)
            .iter()
            .any(|(k, _)| matches!(*k, "share" | "open")));
        assert!(location_note(&r).contains("移走"));
    }
    #[test]
    fn audio_items_show_music_icon_without_music_version_actions() {
        let files = Files::default();
        for row in [
            json!({"kind":"douyin","extra":{"audio_only":true},"status":"run"}),
            json!({"kind":"bili","extra":{"audio_only":true},"status":"wait"}),
            json!({"kind":"audio","status":"fail","can_redownload":true,"extra":{"audio_only":true}}),
        ] {
            assert!(files.visible(&row));
            assert_eq!(media_icon(&row), icon("music"));
            assert!(!history_actions(&row).iter().any(|(k, _)| *k == "alternate"));
        }
        assert_eq!(
            history_note(&json!({"status":"fail","note":"这个文件里没有找到音频轨道。"})),
            "这个视频没有可提取的音轨"
        );
    }
    #[test]
    fn search_and_status_filter_intersect_for_active_and_finished_rows() {
        let mut f = Files {
            query: "blue".into(),
            ..Default::default()
        };
        let active = json!({"kind":"music","status":"run","title":"A","extra":{"artist":"BLUE"}});
        let missing = json!({"kind":"music","status":"ok","title":"Blue Sky","exists":false});
        let other = json!({"kind":"download","status":"ok","title":"Sunset","exists":false});
        assert!(f.visible(&active) && f.visible(&missing) && !f.visible(&other));
        f.filter = "issues".into();
        assert!(f.visible(&missing) && !f.visible(&active));
        f.filter = "run".into();
        assert!(f.visible(&active) && !f.visible(&missing));
        f.filter = "ok".into();
        assert!(f.visible(&missing) && !f.visible(&active));
        f.reset_filters(&mut View::default());
        assert!(f.visible(&other) && f.visible(&active));
    }
    #[test]
    fn explicit_delete_requires_two_steps_and_cancellation_resets_state() {
        let tmp = tempfile::tempdir().unwrap();
        let core = Engine::open(
            tmp.path(),
            tmp.path().to_owned(),
            tmp.path().join("none"),
            std::sync::Arc::new(crate::platform::test::Offline),
        )
        .unwrap();
        let record = core
            .queue
            .enqueue("music", "title", &json!({"id":1}), tmp.path())
            .unwrap();
        let mut state = Files::default();
        let mut v = View::default();
        let click = |s: &mut Files, v: &mut View, n: &str, a: &str| {
            s.event(&core, v, "history", n, a, &json!({})).unwrap()
        };
        click(&mut state, &mut v, "taskRemove", &record.id);
        click(&mut state, &mut v, "choice", "erase");
        assert!(v.requests.is_empty());
        assert!(state.dismiss(&mut v));
        assert!(!click(&mut state, &mut v, "confirm", ""));
        assert!(v.requests.is_empty());
        click(&mut state, &mut v, "taskRemove", &record.id);
        click(&mut state, &mut v, "choice", "forget");
        assert_eq!(v.requests[0].params["delete_file"], false);
        click(&mut state, &mut v, "taskRemove", &record.id);
        click(&mut state, &mut v, "choice", "erase");
        click(&mut state, &mut v, "confirm", "");
        assert_eq!(v.requests[1].params["delete_file"], true);
    }
}
