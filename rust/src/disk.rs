//! Private app storage. Keep unknown fields from earlier builds on every edit.
use anyhow::{ensure, Context, Result};
use serde::{de::DeserializeOwned, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

pub fn lock<T>(m: &Mutex<T>) -> Result<MutexGuard<'_, T>> {
    m.lock()
        .map_err(|_| anyhow::anyhow!("内部状态锁失效，请重启应用"))
}

pub fn read<T: DeserializeOwned>(path: &Path, empty: impl FnOnce() -> T) -> Result<T> {
    match File::open(path) {
        Ok(file) => serde_json::from_reader(BufReader::new(file))
            .with_context(|| format!("{} 格式异常，已保留原文件", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(empty()),
        Err(e) => Err(e).with_context(|| format!("无法读取 {}", path.display())),
    }
}

/// Replace only after flushing a complete file next to its destination.
pub fn save<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    let dir = path.parent().context("缺少数据目录")?;
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".kb-{:016x}.tmp", rand::random::<u64>()));
    let file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    let written = (|| -> Result<()> {
        let mut w = BufWriter::new(file);
        serde_json::to_writer(&mut w, value)?;
        w.flush()?;
        w.get_ref().sync_all()?;
        drop(w);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if let Err(e) = written {
        if let Err(cleanup) = fs::remove_file(&tmp) {
            return Err(e).context(format!("保存失败，未能清理 {} ({cleanup})", tmp.display()));
        }
        return Err(e).with_context(|| format!("保存 {} 失败", path.display()));
    }
    Ok(())
}

pub struct Document<T> {
    path: PathBuf,
    value: Mutex<T>,
}

impl<T: DeserializeOwned + Serialize + Clone> Document<T> {
    pub fn open(path: PathBuf, empty: impl FnOnce() -> T) -> Result<Self> {
        let value = Mutex::new(read(&path, empty)?);
        Ok(Self { path, value })
    }
    pub fn view<U>(&self, f: impl FnOnce(&T) -> U) -> Result<U> {
        let guard = lock(&self.value)?;
        Ok(f(&guard))
    }
    /// Never expose a change in memory until it has been saved successfully.
    pub fn edit<U>(&self, f: impl FnOnce(&mut T) -> Result<U>) -> Result<U> {
        let mut guard = lock(&self.value)?;
        let mut staged = guard.clone();
        let result = f(&mut staged)?;
        save(&self.path, &staged)?;
        *guard = staged;
        Ok(result)
    }
}

pub fn can_write(dir: &Path) -> Result<()> {
    ensure!(dir.is_absolute(), "请选择绝对路径");
    fs::create_dir_all(dir)?;
    let probe = dir.join(format!(".kingbox-{:016x}", rand::random::<u64>()));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .with_context(|| format!("目录不可写 {}", dir.display()))?;
    drop(file);
    fs::remove_file(probe)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bad_json_stays_intact() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("bad.json");
        fs::write(&p, b"{").unwrap();
        assert!(Document::open(p.clone(), Vec::<String>::new).is_err());
        assert_eq!(fs::read(p).unwrap(), b"{");
    }
    #[test]
    fn failed_transaction_does_not_change_disk_or_memory() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.json");
        let doc = Document::open(p.clone(), Vec::<u8>::new).unwrap();
        doc.edit(|v| {
            v.push(1);
            Ok(())
        })
        .unwrap();
        let result: Result<()> = doc.edit(|v| {
            v.clear();
            anyhow::bail!("reject")
        });
        assert!(result.is_err());
        assert_eq!(doc.view(Clone::clone).unwrap(), vec![1]);
        assert_eq!(read(&p, Vec::<u8>::new).unwrap(), vec![1]);
        fs::create_dir_all(d.path().join("existing-dir")).unwrap();
        let blocked = Document {
            path: d.path().join("existing-dir"),
            value: Mutex::new(vec![1u8]),
        };
        assert!(blocked
            .edit(|v| {
                v.push(9);
                Ok(())
            })
            .is_err());
        assert_eq!(blocked.view(Clone::clone).unwrap(), vec![1]);
    }
    #[test]
    fn edits_are_serialized() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.json");
        let doc = Document::open(p.clone(), || 0u64).unwrap();
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    doc.edit(|n| {
                        *n += 1;
                        Ok(())
                    })
                    .unwrap()
                });
            }
        });
        assert_eq!(read(&p, || 0u64).unwrap(), 8)
    }
}
