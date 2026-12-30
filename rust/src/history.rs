use crate::disk::Document;
use anyhow::{anyhow, ensure, Context, Result};
use serde_json::{json, Value};
use std::{collections::HashSet, path::Path};
use time::{OffsetDateTime, UtcOffset};

pub(crate) const MAX_ITEMS: usize = 500;
pub(crate) fn now() -> f64 {
    OffsetDateTime::now_utc().unix_timestamp_nanos() as f64 / 1e9
}
pub(crate) fn fmt_size(n: u64) -> String {
    match n {
        0 => String::new(),
        1..=1023 => format!("{n} B"),
        1024..=1048575 => format!("{:.0} KB", n as f64 / 1024.0),
        1048576..=1073741823 => format!("{:.1} MB", n as f64 / 1048576.0),
        _ => format!("{:.2} GB", n as f64 / 1073741824.0),
    }
}
pub(crate) fn local_now() -> OffsetDateTime {
    let zone = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
    OffsetDateTime::now_utc().to_offset(zone)
}
pub(crate) fn display_time(ts: f64, today: OffsetDateTime) -> (String, bool) {
    let Ok(date) = OffsetDateTime::from_unix_timestamp(ts as i64) else {
        return (Default::default(), false);
    };
    let local = date.to_offset(today.offset());
    let is_today = local.date() == today.date();
    let day = if is_today {
        "今天".to_owned()
    } else if local.year() == today.year() {
        format!("{:02}-{:02}", local.month() as u8, local.day())
    } else {
        local.date().to_string()
    };
    (
        format!("{day} {:02}:{:02}", local.hour(), local.minute()),
        is_today,
    )
}
pub(crate) fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}
pub(crate) fn id_text(v: &Value) -> String {
    match v {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_string(),
        _ => String::new(),
    }
}
// The old database can contain other kinds of records. Keep those rows untouched
// on disk, outside the live count, selection, retention limit and delete actions.
fn supported(row: &Value) -> bool {
    matches!(
        text(row, "kind"),
        "download" | "music" | "cut" | "join" | "frame" | "replace" | "audio"
    )
}
pub(crate) fn kind_name(k: &str) -> &'static str {
    match k {
        "download" => "视频下载",
        "music" => "音乐下载",
        "cut" => "视频切割",
        "join" => "视频拼接",
        "frame" => "首尾帧提取",
        "replace" => "首尾帧替换",
        "audio" => "音频抽取",
        _ => "其他",
    }
}
pub(crate) fn replay(raw: &str) -> Result<Value> {
    let mut source: Value = serde_json::from_str(raw).context("缺少可用的下载来源")?;
    let action = match text(&source, "plat") {
        "bili" if !text(&source, "bvid").trim().is_empty() => "bili_download",
        "douyin" if !text(&source, "link").trim().is_empty() => "douyin_download",
        "" if matches!(
            text(&source, "platform"),
            "netease" | "qq" | "kuwo" | "kugou"
        ) && !id_text(&source["id"]).is_empty() =>
        {
            "download_music"
        }
        _ => return Err(anyhow!("这条记录不支持重新下载")),
    };
    source["action"] = json!(action);
    Ok(source)
}
fn key(row: &Value) -> String {
    format!(
        "{}|{}|{}|{}",
        row["ts"],
        text(row, "kind"),
        text(row, "title"),
        text(row, "output")
    )
}

pub struct History(Document<Value>);
impl History {
    pub fn open(dir: &Path) -> Result<Self> {
        let doc = Document::open(dir.join("history.json"), || json!({"version":1,"items":[]}))?;
        let intact = doc.view(|v| {
            v["items"]
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_object))
        })?;
        ensure!(intact, "历史格式异常，已保留原文件");
        Ok(Self(doc))
    }
    fn change<U>(&self, f: impl FnOnce(&mut Vec<Value>) -> Result<U>) -> Result<U> {
        self.0.edit(|v| {
            let result = f(v["items"].as_array_mut().context("历史格式无效")?)?;
            v["saved"] = json!(now());
            Ok(result)
        })
    }
    pub fn add(&self, mut item: Value) -> Result<()> {
        ensure!(supported(&item), "不支持这种历史记录");
        item["ts"] = json!(now());
        if !item["status"].is_string() {
            item["status"] = json!("ok");
        }
        self.change(|rows| {
            rows.insert(0, item);
            let mut live = 0;
            rows.retain(|r| {
                if !supported(r) {
                    return true;
                }
                live += 1;
                live <= MAX_ITEMS
            });
            Ok(())
        })
    }
    pub fn remove(&self, req: &Value) -> Result<Value> {
        let keys: HashSet<&str> = match &req["keys"] {
            Value::Array(arr) => arr
                .iter()
                .filter_map(Value::as_str)
                .filter(|k| !k.is_empty())
                .collect(),
            Value::String(k) if !k.is_empty() => HashSet::from([k.as_str()]),
            _ => HashSet::new(),
        };
        ensure!(!keys.is_empty(), "没有要删除的记录");
        self.change(|items| {
            let before = items.len();
            items.retain(|r| !supported(r) || !keys.contains(key(r).as_str()));
            ensure!(before > items.len(), "这些记录已不在列表中");
            Ok(json!({"removed":before-items.len()}))
        })
    }
    pub fn clear(&self) -> Result<Value> {
        self.clear_kind("")
    }
    pub fn clear_kind(&self, kind: &str) -> Result<Value> {
        self.change(|items| {
            let n = items.len();
            items.retain(|row| !supported(row) || (!kind.is_empty() && text(row, "kind") != kind));
            Ok(json!({"removed":n-items.len(),"cleared":true}))
        })
    }
    /// The raw store can be inspected by migration tools, never by the app.
    pub fn list(&self, req: &Value) -> Result<Value> {
        self.list_matching(req, |_| true)
    }
    pub(crate) fn active(&self, req: &Value) -> Result<Value> {
        self.list_matching(req, supported)
    }
    fn list_matching(&self, req: &Value, include: fn(&Value) -> bool) -> Result<Value> {
        let rows = self
            .0
            .view(|m| {
                m["items"].as_array().map(|items| {
                    items
                        .iter()
                        .filter(|row| include(row))
                        .cloned()
                        .collect::<Vec<_>>()
                })
            })?
            .context("历史列表格式无效")?;
        let kind = text(req, "kind");
        let status = text(req, "status");
        let keyword = text(req, "keyword").trim().to_lowercase();
        let limit = req["limit"]
            .as_u64()
            .filter(|n| *n > 0)
            .unwrap_or(200)
            .min(MAX_ITEMS as u64) as usize;
        let (mut ok, mut fail, mut total_size, mut today) = (0, 0, 0u64, 0);
        let mut items = Vec::new();
        // Take a single local calendar snapshot for all rows, even at midnight.
        let as_of = local_now();
        for r in &rows {
            let k = text(r, "kind");
            let state = r["status"].as_str().unwrap_or("ok");
            let size = r["size"].as_u64().unwrap_or(0);
            let (date, day) = display_time(r["ts"].as_f64().unwrap_or(0.0), as_of);
            if state == "ok" {
                ok += 1;
            } else if state == "fail" {
                fail += 1;
            }
            total_size = total_size.saturating_add(size);
            if day {
                today += 1;
            }
            if items.len() >= limit
                || (!kind.is_empty() && k != kind)
                || (!status.is_empty() && state != status)
            {
                continue;
            }
            if !keyword.is_empty()
                && !["title", "detail", "output", "note"]
                    .iter()
                    .any(|key| text(r, key).to_lowercase().contains(&keyword))
            {
                continue;
            }
            let out = text(r, "output");
            let source = text(r, "source");
            let secs = r["seconds"].as_f64().unwrap_or_default();
            let duration = if secs <= 0.0 {
                String::new()
            } else if secs < 60.0 {
                format!("{secs:.1}s")
            } else {
                format!("{}分{}秒", secs as u64 / 60, secs as u64 % 60)
            };
            items.push(json!({"key":key(r),"job_ref":r["job_ref"],"ts":r["ts"],"time":date,"kind":k,"kind_name":kind_name(k),"title":text(r,"title"),
                "status":state,"status_text":match state{"ok"=>"完成","fail"=>"失败","cancel"=>"已取消",_=>state},
                "detail":text(r,"detail"),"output":out,"exists":!out.is_empty()&&!out.starts_with("content://")&&Path::new(out).is_file(),"note":text(r,"note"),
                "seconds":duration,"size":fmt_size(size),"source":source,"can_redownload":replay(source).is_ok(),"extra":r["extra"]}));
        }
        Ok(
            json!({"items":items,"stats":{"total":rows.len(),"ok":ok,"fail":fail,"today":today,"size":total_size}}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn groups_rows_by_one_local_day_across_a_year_boundary() {
        use time::macros::datetime;
        let today = datetime!(2026-01-01 00:01 +08:00);
        let midnight = today.unix_timestamp() as f64 - 60.;
        assert_eq!(display_time(midnight, today), ("今天 00:00".into(), true));
        assert_eq!(
            display_time(midnight - 1., today),
            ("2025-12-31 23:59".into(), false)
        );
        assert_eq!(
            display_time(midnight, today.to_offset(UtcOffset::UTC)),
            ("今天 16:00".into(), true)
        );
    }
    #[test]
    fn loads_old_records_filters_and_removes_only_selected_rows() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("user.mp4");
        fs::write(&file, b"keep").unwrap();
        let old = json!({"version":1,"meta":{"keep":true},"items":[{"kind":"download","title":"Video","ts":12.5,"status":"ok","size":1024,"output":file,"source":r#"{"plat":"bili","bvid":"BV1"}"#},{"kind":"legacy","ts":1.1,"title":"old","status":"fail","extra":{"v":2}}]});
        let path = d.path().join("history.json");
        fs::write(&path, old.to_string()).unwrap();
        let h = History::open(d.path()).unwrap();
        let a = h.list(&json!({"keyword":"vid","kind":"download"})).unwrap();
        assert_eq!(a["stats"]["total"], 2);
        assert_eq!(a["stats"]["fail"], 1);
        assert_eq!(a["items"].as_array().unwrap().len(), 1);
        assert_eq!(a["items"][0]["can_redownload"], true);
        assert_eq!(a["items"][0]["size"], "1 KB");
        assert!(h.remove(&json!({"keys":[]})).is_err());
        h.remove(&json!({"keys":[a["items"][0]["key"]]})).unwrap();
        let after: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(after["items"][0], old["items"][1]);
        assert_eq!(after["meta"], old["meta"]);
        h.clear().unwrap();
        assert_eq!(fs::read(file).unwrap(), b"keep");
    }
    #[test]
    fn retired_rows_are_inert_even_when_clearing_or_reaching_capacity() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("history.json");
        let retired =
            json!({"kind":"retired","ts":1,"title":"keep hidden","detail":"opaque","extra":[1,2]});
        let mut rows = vec![retired.clone()];
        rows.extend((0..MAX_ITEMS).map(|i| json!({"kind":"download","ts":i, "title":"video"})));
        rows.push(retired.clone());
        fs::write(&path, json!({"version":1,"items":rows}).to_string()).unwrap();
        let h = History::open(d.path()).unwrap();
        assert_eq!(
            h.active(&json!({"limit":1})).unwrap()["items"][0]["title"],
            "video"
        );
        assert!(h.remove(&json!({"keys":[key(&retired)]})).is_err());
        assert!(h.add(retired.clone()).is_err());
        h.add(json!({"kind":"music","title":"track"})).unwrap();
        let a = h.active(&json!({"limit":MAX_ITEMS})).unwrap();
        assert_eq!(a["stats"]["total"], MAX_ITEMS);
        assert_eq!(a["items"][0]["title"], "track");
        assert_eq!(h.clear().unwrap()["removed"], MAX_ITEMS);
        assert_eq!(h.active(&json!({})).unwrap()["stats"]["total"], 0);
        let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["items"], json!([retired, retired]));
    }
    #[test]
    fn invalid_sources_are_not_downloadable() {
        for source in [
            "{}",
            "null",
            "xxx",
            r#"{"plat":"pan","url":"a","files":[]}"#,
            r#"{"plat":"bili","bvid":""}"#,
        ] {
            assert!(replay(source).is_err());
        }
        assert!(replay(r#"{"plat":"pan","url":"a","files":["1"]}"#).is_err());
        assert!(replay(r#"{"plat":"retired","platform":"qq","id":9}"#).is_err());
        assert_eq!(
            replay(r#"{"platform":"qq","id":9}"#).unwrap()["action"],
            "download_music"
        );
        assert_eq!(
            replay(r#"{"plat":"douyin","link":"a"}"#).unwrap()["action"],
            "douyin_download"
        );
    }
    #[test]
    fn empty_and_malformed_lists() {
        let d = tempfile::tempdir().unwrap();
        let h = History::open(d.path()).unwrap();
        assert_eq!(h.list(&json!({})).unwrap()["stats"]["total"], 0);
        h.add(json!({"kind":"join","title":"拼接"})).unwrap();
        assert_eq!(
            History::open(d.path()).unwrap().list(&json!({})).unwrap()["items"][0]["kind_name"],
            "视频拼接"
        );
        fs::write(d.path().join("history.json"), r#"{"items":["broken"]}"#).unwrap();
        assert!(History::open(d.path()).is_err());
    }

    #[test]
    fn clearing_a_single_category_keeps_every_other_entry() {
        let temp = tempfile::tempdir().unwrap();
        let h = History::open(temp.path()).unwrap();
        h.add(json!({"kind":"download","title":"A"})).unwrap();
        h.add(json!({"kind":"music","title":"B"})).unwrap();
        assert_eq!(h.clear_kind("unknown").unwrap()["removed"], 0);
        assert_eq!(h.clear_kind("music").unwrap()["removed"], 1);
        let list = History::open(temp.path())
            .unwrap()
            .list(&json!({}))
            .unwrap();
        assert_eq!(list["items"][0]["title"], "A");
        assert_eq!(list["stats"]["total"], 1);
    }
}
