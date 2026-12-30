//! Export only complete artifacts into Android shared storage. A failed
//! export leaves the local result usable and reports the actual location.
use crate::{
    engine::Engine,
    net::string,
    tasks::{Export, Task},
};
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::{fs, path::Path};
impl Engine {
    fn publish_one(&self, path: &Path, destination: &Value) -> Result<Export> {
        let file = path.symlink_metadata()?;
        ensure!(
            path.parent() == Some(&self.default_dir)
                && file.file_type().is_file()
                && file.len() > 0,
            "只能导出已完成的文件"
        );
        let data = self.host.invoke(
            "publish",
            &json!({"path":path,"destination":destination,"bytes":file.len()}),
        )?;
        let uri = string(&data, "uri");
        ensure!(
            uri.starts_with("content://") && data["bytes"] == file.len(),
            "系统保存结果不完整"
        );
        Ok(Export {
            source: path.to_owned(),
            uri: uri.into(),
            bytes: file.len(),
        })
    }
    pub(super) fn publish(&self, task: &Task, warnings: &mut Vec<String>) -> Vec<Export> {
        let dest = &task.resume["kwargs"]["destination"];
        if dest.is_null() {
            return vec![];
        }
        let mut exports = Vec::new();
        for p in &task.artifacts {
            match self.publish_one(p, dest) {
                Ok(receipt) => exports.push(receipt),
                Err(e) => {
                    let msg = format!("未能保存到所选目录，原件保留在 {}。{e}", p.display());
                    self.warn(msg.clone());
                    warnings.push(msg);
                    break;
                }
            }
        }
        exports
    }
    pub(super) fn release_exported(&self, task: &Task) {
        // Run only after the receipt is durably written. Never delete a path
        // supplied by a provider or a pre-existing user file in another folder.
        for export in &task.exports {
            let result = (|| -> Result<()> {
                let p = &export.source;
                let m = p.symlink_metadata()?;
                ensure!(
                    p.parent() == Some(&self.default_dir)
                        && m.file_type().is_file()
                        && m.len() == export.bytes,
                    "文件发生变化，保留原件"
                );
                fs::remove_file(p)?;
                Ok(())
            })();
            if let Err(e) = result {
                self.warn(format!("文件已导出，本地副本保留，{e}"));
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Host;
    use std::sync::Arc;
    struct Android;
    impl Host for Android {
        fn invoke(&self, op: &str, p: &Value) -> Result<Value> {
            ensure!(op == "publish", "unexpected operation");
            let n = if p["destination"]["fail"] == true {
                1
            } else {
                p["bytes"].as_u64().unwrap()
            };
            Ok(json!({"uri":"content://media/example/1","bytes":n}))
        }
    }
    #[test]
    fn publish_keeps_original_until_verified_and_saved() {
        let temp = tempfile::tempdir().unwrap();
        let e = Engine::open(
            temp.path(),
            temp.path().into(),
            temp.path().join("tool"),
            Arc::new(Android),
        )
        .unwrap();
        for fail in [true, false] {
            let t = e
                .queue
                .enqueue(
                    "douyin",
                    "sample",
                    &json!({"link":"123","destination":{"kind":"downloads","fail":fail}}),
                    temp.path(),
                )
                .unwrap();
            e.queue.begin(&t.id).unwrap();
            let f = e.queue.target(&t.id, "x", "x.jpg").unwrap();
            fs::write(&f, b"sample").unwrap();
            e.queue.artifact(&t.id, &f).unwrap();
            let mut warnings = vec![];
            let exported = e.publish(&e.queue.get(&t.id).unwrap(), &mut warnings);
            assert_eq!(exported.is_empty(), fail);
            assert_eq!(warnings.is_empty(), !fail);
            assert!(f.exists());
            let t = e.queue.finish_export(&t.id, true, "", exported).unwrap();
            e.release_exported(&t);
            assert_eq!(f.exists(), fail);
        }
    }
}
