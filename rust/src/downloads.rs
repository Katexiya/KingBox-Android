//! A read model for the Downloads tab. Running jobs are cheap live snapshots.
//! Finished job receipts and durable history records have independent lifetimes.
use crate::{
    engine::Engine,
    history::{self, text},
    net::rows,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

fn attach(record: &mut Value, job: &Value) {
    record["job_id"] = job["id"].clone();
    record["job_ref"] = job["job_ref"].clone();
    record["kind_name"] = job["kind_name"].clone();
    if !record["extra"].is_object() {
        record["extra"] = job["extra"].clone();
    }
    if record["can_redownload"] != true && history::replay(text(job, "source")).is_ok() {
        record["source"] = job["source"].clone();
        record["can_redownload"] = json!(true);
    }
}

fn orphan(job: &Value) -> Value {
    let output = if job["status"] == "ok" {
        text(job, "target")
    } else {
        ""
    };
    let mut record = json!({
        "key":format!("task:{}",text(job,"job_ref")), "task_only":true,
        "title":job["title"],"kind":job["kind"],"status":job["status"],
        "status_text":job["status_text"],"time":job["time"],"ts":job["ts"],
        "size":job["size_text"],"output":output,"exists":job["exists"],
        "source":job["source"],"can_redownload":history::replay(text(job,"source")).is_ok()
    });
    attach(&mut record, job);
    record
}

fn merge(records: &mut Vec<Value>, jobs: &[Value]) {
    if jobs.is_empty() {
        return;
    }
    let mut by_ref = HashMap::new();
    let mut by_output = HashMap::new();
    let mut failures = HashMap::new();
    // The two stores are newest first. Match older APKs one-to-one, never by
    // title alone. Repeated downloads of the same source are distinct entries.
    for (index, row) in records.iter().enumerate().rev() {
        let key = text(row, "job_ref");
        let output = text(row, "output");
        if !key.is_empty() {
            by_ref.insert(key.to_owned(), index);
        } else if row["status"] == "ok" && !output.is_empty() {
            by_output
                .entry(output.to_owned())
                .or_insert_with(Vec::new)
                .push(index);
        } else if row["status"] == "fail" && !text(row, "source").is_empty() {
            failures
                .entry((
                    text(row, "source").to_owned(),
                    text(row, "title").to_owned(),
                ))
                .or_insert_with(Vec::new)
                .push(index);
        }
    }
    for job in jobs {
        let index = by_ref
            .remove(text(job, "job_ref"))
            .or_else(|| match text(job, "status") {
                "ok" => by_output.get_mut(text(job, "target")).and_then(Vec::pop),
                "fail" => failures
                    .get_mut(&(
                        text(job, "source").to_owned(),
                        text(job, "title").to_owned(),
                    ))
                    .and_then(|ids| {
                        let i = *ids.last()?;
                        // Never link an old attempt to a job created after it.
                        (records[i]["ts"].as_f64()? >= job["ts"].as_f64()?)
                            .then(|| ids.pop())
                            .flatten()
                    }),
                _ => None,
            });
        if let Some(i) = index {
            attach(&mut records[i], job);
        } else {
            records.push(orphan(job));
        }
    }
    records.sort_by(|a, b| {
        b["ts"]
            .as_f64()
            .unwrap_or_default()
            .total_cmp(&a["ts"].as_f64().unwrap_or_default())
    });
}

impl Engine {
    fn records(&self) -> Result<Value> {
        let jobs = self.queue.finished_rows()?;
        let mut history = self.history.active(&json!({"limit":history::MAX_ITEMS}))?;
        let records = history["items"]
            .as_array_mut()
            .context("下载记录格式无效")?;
        merge(records, &jobs);
        history["finished_jobs"] = json!(jobs.len());
        Ok(history)
    }
    pub(crate) fn downloads(&self, req: &Value) -> Result<Value> {
        let mut reply = if req["merged"] == true {
            self.records()?
        } else {
            self.history.active(req)?
        };
        let records = reply["items"].as_array_mut().context("下载记录格式无效")?;
        if records
            .iter()
            .any(|r| r["status"] == "ok" && text(r, "output").starts_with("content://"))
        {
            let handles: HashSet<_> = records
                .iter()
                .filter(|r| r["status"] == "ok")
                .map(|r| text(r, "output"))
                .filter(|p| p.starts_with("content://"))
                .collect();
            let locations = self
                .host
                .invoke("fileLocations", &json!({"uris":handles}))
                .unwrap_or_else(|e| {
                    eprintln!("无法检查下载文件位置 {e}");
                    Value::Null
                });
            for row in records
                .iter_mut()
                .filter(|r| r["status"] == "ok" && text(r, "output").starts_with("content://"))
            {
                let state = locations[text(row, "output")]
                    .as_str()
                    .filter(|code| matches!(*code, "present" | "moved" | "missing" | "access"))
                    .unwrap_or("unknown");
                row["location"] = json!(state);
                row["exists"] = json!(matches!(state, "present" | "moved"));
            }
        }
        Ok(reply)
    }

    pub(crate) fn remove_records(&self, req: &Value) -> Result<Value> {
        if req["merged"] != true {
            return self.history.remove(req);
        }
        let reply = self.records()?;
        let wanted: HashSet<_> = rows(&req["keys"])
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let selected: Vec<_> = rows(&reply["items"])
            .iter()
            .filter(|r| wanted.contains(text(r, "key")))
            .collect();
        ensure!(
            !wanted.is_empty() && selected.len() == wanted.len(),
            "记录已更新，请重新选择"
        );
        let delete_files = req["delete_files"] == true;
        let keys: Vec<_> = selected
            .iter()
            .filter(|r| r["task_only"] != true)
            .map(|r| text(r, "key"))
            .collect();
        if delete_files {
            let mut handled_jobs = HashSet::new();
            for row in &selected {
                let job_id = text(row, "job_id");
                let job_ref = text(row, "job_ref");
                let mut removed_via_job = false;
                if !job_id.is_empty() && !job_ref.is_empty() {
                    if let Ok(task) = self.queue.get(job_id) {
                        if task.reference() == job_ref {
                            let res = self.queue.remove_with(job_id, true, |doc| {
                                self.host.invoke(
                                    "deleteDocument",
                                    &json!({"uri":doc.uri,"bytes":doc.bytes}),
                                )?;
                                Ok(())
                            });
                            if res.is_ok() {
                                handled_jobs.insert(job_ref);
                                removed_via_job = true;
                            } else {
                                // File may already be moved or removed externally; still forget finished job below.
                                let _ = self.queue.remove_with(job_id, false, |_| Ok(()));
                                handled_jobs.insert(job_ref);
                            }
                        }
                    }
                }
                if !removed_via_job {
                    let output = text(row, "output");
                    if output.starts_with("content://") {
                        let _ = self
                            .host
                            .invoke("deleteDocument", &json!({"uri":output,"bytes":-1}));
                    } else if !output.is_empty() {
                        let path = std::path::Path::new(output);
                        if path.is_absolute() && path.is_file() {
                            let _ = std::fs::remove_file(path);
                        }
                    }
                }
            }
            let remaining_jobs: HashSet<_> = selected
                .iter()
                .filter(|r| r["job_id"].is_string())
                .map(|r| text(r, "job_ref"))
                .filter(|key| !key.is_empty() && !handled_jobs.contains(*key))
                .collect();
            if !remaining_jobs.is_empty() {
                self.queue.forget_finished(&remaining_jobs)?;
            }
            if !keys.is_empty() {
                self.history.remove(&json!({"keys":keys}))?;
            }
            self.report();
            return Ok(json!({"removed":selected.len(),"delete_files":true}));
        }
        let jobs: HashSet<_> = selected
            .iter()
            .filter(|r| r["job_id"].is_string())
            .map(|r| text(r, "job_ref"))
            .filter(|key| !key.is_empty())
            .collect();
        // Metadata only. A job is matched again under the queue lock and must
        // still be terminal. This path cannot cancel a job or remove a file.
        if !jobs.is_empty() {
            self.queue.forget_finished(&jobs)?;
        }
        if !keys.is_empty() {
            self.history.remove(&json!({"keys":keys}))?;
        }
        Ok(json!({"removed":selected.len()}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Host;
    use std::{fs, sync::Arc};

    #[test]
    fn old_jobs_join_once_and_new_references_do_not_collapse_repeated_downloads() {
        let mut records = vec![
            json!({"key":"r4","status":"ok","job_ref":"t2@10","output":"two","ts":11}),
            json!({"key":"r3","status":"fail","source":"x","title":"A","ts":10}),
            json!({"key":"r2","status":"ok","output":"one","ts":8}),
            json!({"key":"r1","status":"fail","source":"x","title":"A","ts":4}),
        ];
        merge(
            &mut records,
            &[
                json!({"id":"t2","status":"ok","job_ref":"t2@10","target":"two","ts":10}),
                json!({"id":"t3","status":"fail","job_ref":"t3@9","source":"x","title":"A","ts":9}),
                json!({"id":"t4","status":"ok","job_ref":"t4@7","target":"one","ts":7}),
                json!({"id":"t1","status":"cancel","job_ref":"t1@1","ts":1}),
            ],
        );
        assert_eq!(records.len(), 5);
        assert_eq!(records[0]["job_id"], "t2");
        assert_eq!(records[1]["job_id"], "t3");
        assert_eq!(records[2]["job_id"], "t4");
        assert!(records[3]["job_id"].is_null());
        assert_eq!(records[4]["task_only"], true);
    }
    struct Provider;
    impl Host for Provider {
        fn invoke(&self, op: &str, args: &Value) -> Result<Value> {
            assert_eq!(op, "fileLocations");
            assert_eq!(rows(&args["uris"]).len(), 6);
            Ok(
                json!({"content://item/1":"present","content://item/2":"moved","content://item/3":"missing","content://item/4":"access","content://item/6":"unexpected"}),
            )
        }
    }
    #[test]
    fn location_lookup_distinguishes_stale_handles_permissions_and_moved_outputs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let e = Engine::open(root, root.into(), root.join("unused"), Arc::new(Provider)).unwrap();
        for n in 1..=6 {
            e.history
                .add(json!({"kind":"music","output":format!("content://item/{n}")}))
                .unwrap();
        }
        let reply = e.downloads(&json!({"merged":true})).unwrap();
        assert_eq!(rows(&reply["items"]).len(), 6);
        for (row, (label, exists)) in rows(&reply["items"]).iter().rev().zip([
            ("present", true),
            ("moved", true),
            ("missing", false),
            ("access", false),
            ("unknown", false),
            ("unknown", false),
        ]) {
            assert_eq!(row["location"], label);
            assert_eq!(row["exists"], exists);
        }
    }
    #[test]
    fn removing_a_merged_record_keeps_files_and_live_jobs_and_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let open =
            || Engine::open(root, root.into(), root.join("unused"), Arc::new(Provider)).unwrap();
        let e = open();
        let file = root.join("fixture");
        fs::write(&file, b"test").unwrap();
        let job = e
            .queue
            .enqueue("music", "A", &json!({"id":"a"}), root)
            .unwrap();
        let live = e
            .queue
            .enqueue("music", "B", &json!({"id":"b"}), root)
            .unwrap();
        e.queue.finish(&job.id, true, "").unwrap();
        e.history
            .add(json!({"kind":"music","job_ref":job.reference(),"output":file,"title":"A"}))
            .unwrap();
        let reply = e.downloads(&json!({"merged":true})).unwrap();
        assert_eq!(rows(&reply["items"]).len(), 1);
        assert_eq!(e.queue.live_rows().unwrap().len(), 1);
        let key = &reply["items"][0]["key"];
        assert!(e
            .remove_records(&json!({"merged":true,"keys":[key,"stale"]}))
            .is_err());
        assert!(e.queue.get(&job.id).is_ok());
        e.remove_records(&json!({"merged":true,"keys":[key]}))
            .unwrap();
        assert!(e.queue.get(&live.id).is_ok());
        assert!(file.is_file());
        drop(e);
        assert_eq!(
            open().downloads(&json!({"merged":true})).unwrap()["items"],
            json!([])
        );
    }
}
