//! An audio share is a one-shot UI intent, never part of the durable job.
//! In particular, restarting the app must not reopen a chooser by itself.
use super::view::View;
use crate::{
    engine::Engine,
    net::string,
    tasks::{State, Task},
};
use anyhow::{ensure, Result};
use serde_json::{json, Value};

#[derive(Default)]
pub(super) struct AudioShare {
    pending: Option<String>,
}
impl AudioShare {
    pub(super) fn active(&self) -> bool {
        self.pending.is_some()
    }
    pub(super) fn attach(&mut self, reply: &Value) -> Result<()> {
        let id = string(reply, "task_id");
        ensure!(
            reply["queued"] == true && reply["kind"] == "music" && !id.is_empty() && !self.active(),
            "无法关联分享任务"
        );
        self.pending = Some(id.into());
        Ok(())
    }
    pub(super) fn clear(&mut self, v: &mut View) {
        self.pending = None;
        v.timer("pollShare", 0);
        v.attr("pShareBtn", "data-busy", "");
        v.attr("pShareBtn", "aria-label", "分享音频文件");
        v.text("pSharePct", "");
    }
    pub(super) fn check(&mut self, core: &Engine, v: &mut View) {
        let Some(id) = &self.pending else {
            return;
        };
        match core.queue.get(id) {
            Ok(task) if task.kind == "music" => self.update(v, &task),
            Ok(_) => {
                self.clear(v);
                v.toast("分享任务已变更，请重新选择歌曲");
            }
            Err(error) => {
                eprintln!("无法读取分享任务 {error}");
                self.clear(v);
                v.toast("未找到该下载，请重新选择歌曲");
            }
        }
    }
    fn update(&mut self, v: &mut View, task: &Task) {
        if self.pending.as_deref() != Some(task.id.as_str()) {
            return;
        }
        if matches!(task.status, State::Wait | State::Run) {
            let progress = if task.status == State::Wait {
                "排队".into()
            } else {
                format!("{}%", task.pct.clamp(0., 99.).floor())
            };
            v.attr("pShareBtn", "data-busy", "1");
            v.attr(
                "pShareBtn",
                "aria-label",
                &format!("正在准备分享，{progress}，点击取消自动分享"),
            );
            v.text("pSharePct", progress);
            v.timer("pollShare", 600);
            return;
        }
        self.clear(v);
        match task.status {
            State::Ok => {
                // The primary output was validated and committed by finish_export.
                // A lyric sidecar or another concurrent job is never a substitute.
                let target = &task.target;
                let direct = task.artifacts.iter().any(|p| p.to_str() == Some(target));
                let exported = task.exports.iter().any(|e| e.uri == *target && e.bytes > 0);
                if !direct && !exported {
                    v.toast("未找到音频文件，请在下载历史中查看");
                    return;
                }
                v.effect("shareFile", json!({"path":target,"audio":true}));
            }
            State::Pause => v.toast("下载已暂停，已取消自动分享"),
            State::Cancel => v.toast("已取消分享"),
            State::Fail => v.toast("音频未下载完成，请换个音质或查看下载历史"),
            _ => unreachable!(),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{platform::test::Offline, tasks::Export};
    use std::{fs, sync::Arc};

    #[test]
    fn sharing_tracks_one_specific_committed_recording_and_dispatches_once() {
        let tmp = tempfile::tempdir().unwrap();
        let core = Engine::open(
            tmp.path(),
            tmp.path().to_owned(),
            tmp.path().join("none"),
            Arc::new(Offline),
        )
        .unwrap();
        let mut v = View::default();
        let mut s = AudioShare::default();
        let q = &core.queue;
        let t = q
            .enqueue(
                "music",
                "fixture",
                &json!({"id":"7","quality":"lossless"}),
                tmp.path(),
            )
            .unwrap();
        let other = q
            .enqueue("music", "other", &json!({"id":"8"}), tmp.path())
            .unwrap();
        s.attach(&json!({"kind":"music","queued":true,"task_id":t.id}))
            .unwrap();
        assert!(s
            .attach(&json!({"kind":"music","queued":true,"task_id":other.id}))
            .is_err());
        s.check(&core, &mut v);
        s.update(&mut v, &q.finish(&other.id, false, "unrelated").unwrap());
        assert!(s.active());
        assert!(v.effects.is_empty());
        q.begin(&t.id).unwrap().unwrap();
        let track = tmp.path().join("sample.wav");
        fs::write(&track, [0u8; 128]).unwrap();
        q.artifact(&t.id, &track).unwrap();
        let side = tmp.path().join("sample.lrc");
        fs::write(&side, b"fixture").unwrap();
        q.artifact(&t.id, &side).unwrap();
        s.check(&core, &mut v);
        assert!(v.effects.is_empty());
        q.finish_export(
            &t.id,
            true,
            "",
            vec![Export {
                source: track,
                uri: "content://media/external/downloads/42".into(),
                bytes: 128,
            }],
        )
        .unwrap();
        s.check(&core, &mut v);
        s.check(&core, &mut v);
        assert!(!s.active());
        assert_eq!(v.effects.len(), 1);
        assert_eq!(v.effects[0].name, "shareFile");
        assert_eq!(
            v.effects[0].args,
            json!({"path":"content://media/external/downloads/42","audio":true})
        );
    }
    #[test]
    fn rejected_paused_or_cancelled_shares_never_open_a_chooser() {
        for status in [State::Fail, State::Pause, State::Cancel, State::Ok] {
            let mut s = AudioShare::default();
            let mut v = View::default();
            let mut t = Task::default();
            t.id = "fixture".into();
            t.status = status;
            s.attach(&json!({"kind":"music","queued":true,"task_id":t.id}))
                .unwrap();
            s.update(&mut v, &t);
            assert!(!s.active());
            assert!(v.effects.is_empty());
        }
    }
}
