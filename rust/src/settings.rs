use crate::disk::{can_write, Document};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

pub struct Settings {
    data: Document<Map<String, Value>>,
    fallback: PathBuf,
}

const PUBLIC: &[&str] = &[
    "music_quality",
    "music_output_dir",
    "name_template",
    "bili_quality",
    "window_geometry",
    "download_dir",
    "music_save_lyric",
    "music_embed_cover",
    "music_write_tags",
];
const COOKIE_FIELDS: [(&str, &str); 5] = [
    ("sessdata", "SESSDATA"),
    ("bili_jct", "bili_jct"),
    ("dede_user_id", "DedeUserID"),
    ("dede_user_id_ckmd5", "DedeUserID__ckMd5"),
    ("sid", "sid"),
];

impl Settings {
    pub fn open(files: &Path, fallback: PathBuf) -> Result<Self> {
        Ok(Self {
            data: Document::open(files.join("config.json"), Map::new)?,
            fallback,
        })
    }
    pub fn public(&self) -> Result<Value> {
        self.data.view(|m| {
            let mut data=json!({"music_quality":"lossless","music_output_dir":"","name_template":"{author} - {title}","bili_quality":"best","window_geometry":"","download_dir":"","music_save_lyric":true,"music_embed_cover":false,"music_write_tags":true});
            for &k in PUBLIC { if let Some(val)=m.get(k){data[k]=val.clone()} }
            data
        })
    }
    pub fn update(&self, values: &Value) -> Result<Value> {
        let patch = values.as_object().context("设置格式错误")?;
        ensure!(!patch.is_empty(), "未提供要修改的设置");
        for (k, v) in patch {
            if k == "bili_cookie_b64" {
                ensure!(v.as_str() == Some(""), "此处只允许退出登录");
                continue;
            }
            ensure!(PUBLIC.contains(&k.as_str()), "未知设置 {k}");
            if matches!(
                k.as_str(),
                "music_save_lyric" | "music_embed_cover" | "music_write_tags"
            ) {
                ensure!(v.is_boolean(), "开关值无效");
            } else {
                let text = v.as_str().context("设置值应为文本")?;
                ensure!(
                    text.len() <= 4096 && !text.contains('\0'),
                    "设置内容过长或无效"
                );
                if k.ends_with("_dir") && !text.is_empty() {
                    can_write(Path::new(text))?;
                }
            }
        }
        self.data.edit(|m| {
            m.extend(patch.clone());
            if patch.contains_key("download_dir") {
                m.remove("android_tree");
            }
            if patch.contains_key("bili_cookie_b64") {
                m.remove("bili_mid_cache");
            }
            Ok(json!({"saved":true}))
        })
    }
    pub fn select_tree(&self, uri: &str, label: &str) -> Result<()> {
        let parsed = url::Url::parse(uri)?;
        ensure!(
            parsed.scheme() == "content"
                && parsed.has_host()
                && parsed.path().starts_with("/tree/")
                && !label.is_empty(),
            "所选文件夹缺少系统授权"
        );
        self.data.edit(|m| {
            m.insert("download_dir".to_string(), json!(""));
            m.insert("music_output_dir".to_string(), json!(""));
            m.insert(
                "android_tree".to_string(),
                json!({"kind":"tree","uri":uri,"label":label}),
            );
            Ok(())
        })
    }
    pub fn destination(&self, host: &dyn crate::platform::Host) -> Result<Value> {
        let selected = self.data.view(|m| m.get("android_tree").cloned())?;
        if let Some(tree) = selected {
            return Ok(tree);
        }
        if crate::net::string(&self.public()?, "download_dir").is_empty() {
            host.default_destination()
        } else {
            Ok(Value::Null)
        }
    }
    pub fn download_dir(&self) -> Result<PathBuf> {
        let requested = self.public()?["download_dir"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let path = if requested.is_empty() {
            self.fallback.clone()
        } else {
            PathBuf::from(requested)
        };
        can_write(&path).context("下载目录不可写，请在设置中重新选择")?;
        Ok(path)
    }
    pub fn bili_cookie(&self) -> Result<String> {
        let b64 = self.data.view(|m| {
            m.get("bili_cookie_b64")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        })?;
        if b64.is_empty() {
            return Ok(String::new());
        }
        let fields: Value =
            serde_json::from_slice(&STANDARD.decode(b64).context("B 站登录信息损坏")?)?;
        let pairs: Vec<_> = COOKIE_FIELDS
            .iter()
            .filter_map(|(field, key)| {
                let value = match &fields[*field] {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    _ => return None,
                };
                (!value.is_empty()).then(|| format!("{key}={value}"))
            })
            .collect();
        let cookie = pairs.join("; ");
        ensure!(!cookie.contains(['\n', '\r']), "B 站登录数据格式错误");
        Ok(cookie)
    }
    pub fn set_bili_cookie(&self, cookie: &str) -> Result<()> {
        let mut values = Map::new();
        for pair in cookie.split(';') {
            if let Some((name, text)) = pair.trim().split_once('=') {
                if let Some((internal, _)) = COOKIE_FIELDS.iter().find(|(_, k)| *k == name) {
                    ensure!(!text.contains(['\r', '\n']), "无效登录数据");
                    values.insert(internal.to_string(), Value::String(text.to_owned()));
                }
            }
        }
        ensure!(
            values
                .get("sessdata")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty()),
            "没有收到有效的 B 站登录信息"
        );
        let encoded = STANDARD.encode(serde_json::to_vec(&values)?);
        self.data.edit(|m| {
            m.insert("bili_cookie_b64".into(), Value::String(encoded));
            if let Some(mid) = values.get("dede_user_id") {
                m.insert("bili_mid_cache".into(), mid.clone());
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn document_tree_remains_private_and_is_cleared_by_reset() {
        let d = tempfile::tempdir().unwrap();
        let host = crate::platform::test::Offline;
        let s = Settings::open(d.path(), d.path().to_owned()).unwrap();
        assert!(s.select_tree("file:///tmp/foo", "folder").is_err());
        s.select_tree("content://example.org/tree/primary%3AFiles", "Files")
            .unwrap();
        assert_eq!(s.destination(&host).unwrap()["label"], "Files");
        assert!(s.public().unwrap().get("android_tree").is_none());
        s.update(&json!({"download_dir":""})).unwrap();
        assert!(s.destination(&host).unwrap().is_null());
    }
    #[test]
    fn legacy_settings_survive_edits_and_secrets_stay_private() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("config.json");
        let raw = json!({"unrelated":[42],"bili_cookie_b64":STANDARD.encode(br#"{"sessdata":"sample","dede_user_id":12}"#)});
        std::fs::write(&file, raw.to_string()).unwrap();
        let s = Settings::open(d.path(), d.path().to_owned()).unwrap();
        assert_eq!(s.bili_cookie().unwrap(), "SESSDATA=sample; DedeUserID=12");
        assert!(s.public().unwrap().get("bili_cookie_b64").is_none());
        assert!(s.update(&json!({"download_dir":"../unsafe"})).is_err());
        assert!(s.update(&json!({"bili_cookie_b64":"invalid"})).is_err());
        s.set_bili_cookie("SESSDATA=abc=; DedeUserID=5").unwrap();
        assert_eq!(s.bili_cookie().unwrap(), "SESSDATA=abc=; DedeUserID=5");
        s.update(&json!({"bili_cookie_b64":"","music_quality":"320"}))
            .unwrap();
        let stored: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(stored["unrelated"], json!([42]));
        assert_eq!(stored["music_quality"], "320");
        assert!(s.bili_cookie().unwrap().is_empty());
        assert_eq!(s.download_dir().unwrap(), d.path());
    }
}
