pub mod video;
// Normal Bilibili account requests. A scan result can only be accepted for
// the current in-memory login. Credentials go directly to private settings.
use crate::{
    net::{self, display_time, int, rows, string},
    settings::Settings,
};
use anyhow::{bail, ensure, Context, Result};
use reqwest::{
    blocking::{Client, RequestBuilder},
    header::{HeaderMap, COOKIE, REFERER, SET_COOKIE},
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Mutex,
};
const API: &str = "https://api.bilibili.com/x/";
const QR: &str = "https://passport.bilibili.com/x/passport-login/web/qrcode/";
const SITE: &str = "https://www.bilibili.com/";

fn status_number(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.trim().parse().ok())
}
fn check(mut raw: Value) -> Result<Value> {
    let code = status_number(&raw["code"]).context("B 站缺少返回码")?;
    let msg = string(&raw, "message");
    match code {
        0 => {
            ensure!(raw["data"].is_object(), "B 站返回结果不完整");
            Ok(raw["data"].take())
        }
        -101 => bail!("登录已过期，请重新登录 B 站"),
        -404 => bail!("视频不存在或已被删除"),
        -403 | 62002 | -10403 => bail!("当前账号无权访问此内容，请在 B 站确认可用权限"),
        -352 | -412 => bail!("B 站需要验证，请在官方页面确认后再试"),
        _ => bail!(
            "B 站返回错误 {code} {}",
            msg.chars().take(140).collect::<String>()
        ),
    }
}
fn get(client: &Client, path: &str, cookie: &str) -> RequestBuilder {
    let r = client.get(format!("{API}{path}")).header(REFERER, SITE);
    if cookie.is_empty() {
        r
    } else {
        r.header(COOKIE, cookie)
    }
}
fn data(req: RequestBuilder) -> Result<Value> {
    check(net::json(req)?)
}
pub fn whoami(client: &Client, cookie: &str) -> Result<Value> {
    if cookie.is_empty() {
        return Ok(json!({"logged_in":false}));
    }
    let raw = net::json(get(client, "web-interface/nav", cookie))?;
    if raw["code"] == -101 {
        return Ok(json!({"logged_in":false,"message":"登录已过期"}));
    }
    let x = check(raw)?;
    if x["isLogin"] != true {
        return Ok(json!({"logged_in":false}));
    }
    Ok(
        json!({"logged_in":true,"uname":string(&x,"uname"),"mid":x["mid"],
      "vip":int(&x["vipStatus"])>0,"vip_label":string(&x["vip_label"],"text"),
      "level":x["level_info"]["current_level"],"avatar":string(&x,"face"),"coins":x["money"]}),
    )
}
fn login_cookie(headers: &HeaderMap, redirect: &str) -> Result<String> {
    const KEYS: [&str; 5] = [
        "SESSDATA",
        "bili_jct",
        "DedeUserID",
        "DedeUserID__ckMd5",
        "sid",
    ];
    let mut kv = BTreeMap::<String, String>::new();
    for h in headers.get_all(SET_COOKIE) {
        if let Some((k, v)) = h
            .to_str()?
            .split(';')
            .next()
            .and_then(|s| s.trim().split_once('='))
        {
            if KEYS.contains(&k) && !v.is_empty() {
                kv.insert(k.into(), v.into());
            }
        }
    }
    // The HTTPS passport response is authoritative. Current web logins
    // also return an SSO hand-off for a different site. Never visit it or
    // let it invalidate the authenticated headers. Only legacy replies
    // without a session need the existing bilibili.com query fallback.
    if !kv.contains_key("SESSDATA") && !redirect.is_empty() {
        let target = net::trusted(redirect, &["bilibili.com"])?;
        if let Some(query) = target.query() {
            for (k, v) in query.split('&').filter_map(|part| part.split_once('=')) {
                if KEYS.contains(&k) && !v.is_empty() {
                    ensure!(!v.contains([';', '\r', '\n']), "登录响应格式有误");
                    kv.entry(k.into()).or_insert_with(|| v.into());
                }
            }
        }
    }
    ensure!(
        kv.contains_key("SESSDATA"),
        "登录成功但缺少会话信息，请重新扫码"
    );
    Ok(kv
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; "))
}
#[derive(Default)]
struct Scan {
    generation: u64,
    key: Option<String>,
}
#[derive(Default)]
pub struct Login {
    scan: Mutex<Scan>,
}
impl Login {
    fn current(&self) -> Result<std::sync::MutexGuard<'_, Scan>> {
        self.scan
            .lock()
            .map_err(|_| anyhow::anyhow!("扫码会话异常，请重启应用"))
    }
    // Reserve the next scan before dispatch. A response can arrive after the
    // user cancelled, navigated away, or requested another QR code.
    pub fn cancel(&self) -> Result<u64> {
        let mut scan = self.current()?;
        scan.generation = scan.generation.wrapping_add(1);
        scan.key = None;
        Ok(scan.generation)
    }
    fn accept(&self, generation: u64, key: &str) -> Result<()> {
        let mut scan = self.current()?;
        ensure!(
            scan.generation == generation && scan.key.is_none(),
            "本次扫码已取消"
        );
        scan.key = Some(key.to_owned());
        Ok(())
    }
    fn start(&self, c: &Client, req: &Value) -> Result<Value> {
        let generation = match req["generation"].as_u64() {
            Some(generation) => generation,
            None => self.cancel()?,
        };
        ensure!(self.current()?.generation == generation, "本次扫码已取消");
        let x = data(c.get(format!("{QR}generate")).header(REFERER, SITE))?;
        let key = string(&x, "qrcode_key");
        ensure!(!key.is_empty(), "无法获取扫码会话");
        let url = net::trusted(string(&x, "url"), &["bilibili.com"])?;
        let img = net::qr(url.as_str())?;
        self.accept(generation, key)?;
        Ok(json!({"qrcode_key":key,"url":url.as_str(),"png_base64":img}))
    }
    fn poll(&self, c: &Client, req: &Value, settings: &Settings) -> Result<Value> {
        let key = string(req, "qrcode_key");
        ensure!(
            self.current()?.key.as_deref() == Some(key),
            "扫码会话已失效，请刷新"
        );
        let res = net::send(
            c.get(format!("{QR}poll"))
                .header(REFERER, SITE)
                .timeout(std::time::Duration::from_secs(8))
                .query(&[("qrcode_key", key), ("source", "main-fe-header")]),
        )?;
        let headers = res.headers().clone();
        let x = check(serde_json::from_slice(&net::read_response(
            res,
            128 * 1024,
        )?)?)?;
        self.apply_poll(key, &headers, &x, settings)
    }
    fn apply_poll(
        &self,
        key: &str,
        headers: &HeaderMap,
        x: &Value,
        settings: &Settings,
    ) -> Result<Value> {
        let status = status_number(&x["code"]).context("缺少扫码状态")?;
        let hint = match status {
            86101 => "请使用哔哩哔哩扫码",
            86090 => "已扫码，请在手机上确认",
            86038 => "二维码过期，请刷新",
            0 => "登录成功",
            _ => bail!("扫码失败 {status}"),
        };
        let mut session = self.current()?;
        ensure!(session.key.as_deref() == Some(key), "本次扫码已取消");
        if status == 0 {
            let cookie = match login_cookie(headers, string(x, "url")) {
                Ok(cookie) => cookie,
                Err(_) => {
                    session.key = None;
                    return Ok(
                        json!({"status":status,"message":"未收到有效的登录确认，请刷新二维码后重试","done":true,"success":false}),
                    );
                }
            };
            settings.set_bili_cookie(&cookie)?;
        }
        if matches!(status, 0 | 86038) {
            session.key = None;
        }
        // A profile lookup is optional and must not hold up a confirmed
        // session or consume the QR timeout. It has its own request slot.
        Ok(
            json!({"status":status,"message":hint,"done":matches!(status,0|86038),"success":status==0}),
        )
    }
    pub fn request(
        &self,
        c: &Client,
        action: &str,
        req: &Value,
        settings: &Settings,
    ) -> Result<Value> {
        match action {
            "bili_qr_start" => self.start(c, req),
            "bili_qr_poll" => self.poll(c, req, settings),
            "bili_profile" => whoami(c, &settings.bili_cookie()?),
            "bili_account" => account(c, req, &settings.bili_cookie()?),
            _ => bail!("未知 B 站账号操作"),
        }
    }
}
fn folder(v: &Value, own: bool) -> Value {
    let owner = match string(&v["upper"], "name") {
        "" if own => "我创建的",
        "" => "我收藏的",
        x => x,
    };
    json!({"bvid":"","title":string(v,"title"),"author":owner,"cover":string(v,"cover"),
        "duration":"","progress":"","is_folder":true,"media_id":int(&v["id"]),"count":int(&v["media_count"]),"invalid":false})
}
fn item(x: &Value) -> Option<Value> {
    let bv = match string(x, "bvid") {
        "" => string(&x["history"], "bvid"),
        other => other,
    };
    if bv.is_empty() {
        return None;
    }
    let author = [
        string(x, "author_name"),
        string(&x["owner"], "name"),
        string(&x["upper"], "name"),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or("");
    let cover = match string(x, "cover") {
        "" => string(x, "pic"),
        s => s,
    };
    let duration = display_time(int(&x["duration"]));
    let p = int(x.get("progress").unwrap_or(&x["history"]["progress"]));
    let progress = match p {
        -1 => "已看完".to_string(),
        1.. => format!("{} / {duration}", display_time(p)),
        _ => String::new(),
    };
    Some(
        json!({"bvid":bv,"title":string(x,"title"),"author":author,"cover":cover,
       "duration":duration,"progress":progress,"is_folder":false,"media_id":0,"count":0,
       "invalid":string(x,"title")=="已失效视频" || (x.get("upper").is_some() && int(&x["attr"])&1!=0)}),
    )
}
fn account(c: &Client, req: &Value, cookie: &str) -> Result<Value> {
    ensure!(!cookie.is_empty(), "请先扫码登录 B 站");
    let mut items = vec![];
    let mut warnings = vec![];
    let limit = match int(&req["limit"]) {
        1..=500 => int(&req["limit"]) as usize,
        501.. => 500,
        _ => 30,
    };
    let kind = string(req, "kind");
    match kind {
        "folders" => {
            let mid = int(&whoami(c, cookie)?["mid"]);
            ensure!(mid != 0, "登录已过期，请重新扫码");
            for (category, own) in [("created", true), ("collected", false)] {
                let path = format!("v3/fav/folder/{category}/list-all");
                match data(get(c, &path, cookie).query(&[("up_mid", mid)])) {
                    Ok(x) => items.extend(rows(&x["list"]).iter().map(|f| folder(f, own))),
                    Err(e) => warnings.push(e.to_string()),
                }
            }
            ensure!(warnings.len() < 2, "{}", warnings.join(" / "));
        }
        "toview" => {
            let x = data(get(c, "v2/history/toview", cookie))?;
            items.extend(rows(&x["list"]).iter().filter_map(item));
        }
        "history" | "" | "favitems" => {
            let fav = kind == "favitems";
            let media = int(&req["media_id"]);
            ensure!(!fav || media > 0, "请先选一个收藏夹");
            let mut seen = HashSet::new();
            let mut cursor = Value::Null;
            for pn in 1..=30 {
                let r = if fav {
                    get(c, "v3/fav/resource/list", cookie)
                        .query(&[("media_id", media), ("ps", 20), ("pn", pn)])
                        .query(&[("platform", "web"), ("order", "mtime")])
                } else {
                    let mut r = get(c, "web-interface/history/cursor", cookie).query(&[("ps", 30)]);
                    for k in ["max", "business", "view_at"] {
                        if !cursor[k].is_null() {
                            r = r.query(&[(k, &cursor[k])]);
                        }
                    }
                    r
                };
                let x = data(r)?;
                let count = items.len();
                for v in rows(&x[if fav { "medias" } else { "list" }])
                    .iter()
                    .filter_map(item)
                {
                    if seen.insert(string(&v, "bvid").to_owned()) {
                        items.push(v);
                    }
                    if items.len() == limit {
                        break;
                    }
                }
                if items.len() >= limit || items.len() == count {
                    break;
                }
                if fav {
                    if x["has_more"] != true {
                        break;
                    }
                } else {
                    if cursor == x["cursor"] || x["cursor"]["max"].is_null() {
                        break;
                    }
                    cursor = x["cursor"].clone();
                }
            }
        }
        _ => bail!("不支持该账号列表"),
    }
    Ok(json!({"items":items,"count":items.len(),"warnings":warnings}))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Anonymous HTTPS QR generation and first poll. No display, scan or account."]
    fn live_unsigned_qr_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::open(dir.path(), dir.path().into()).unwrap();
        let login = Login::default();
        let c = net::client().unwrap();
        let qr = login.start(&c, &json!({})).expect("Unable to start QR");
        assert!(!string(&qr, "png_base64").is_empty());
        let probe = login.poll(&c, &qr, &settings).expect("Unable to poll QR");
        assert_eq!(probe["status"], 86101);
        assert_eq!(probe["done"], false);
        assert_eq!(probe["success"], false);
        login.cancel().unwrap();
        assert!(settings.bili_cookie().unwrap().is_empty());
    }
    #[test]
    fn a_late_code_cannot_revive_or_replace_a_cancelled_scan() {
        let login = Login::default();
        let old = login.cancel().unwrap();
        let new = login.cancel().unwrap();
        assert!(login.accept(old, "stale").is_err());
        login.accept(new, "current").unwrap();
        assert!(login.accept(old, "stale").is_err());
        assert_eq!(login.current().unwrap().key.as_deref(), Some("current"));
        login.cancel().unwrap();
        assert!(login.accept(new, "late").is_err());
        assert!(login.current().unwrap().key.is_none());
    }
    #[test]
    fn login_only_accepts_the_current_session() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::open(dir.path(), dir.path().into()).unwrap();
        let login = Login::default();
        assert!(login
            .poll(
                &net::client().unwrap(),
                &json!({"qrcode_key":"old"}),
                &settings
            )
            .is_err());
        assert!(settings.bili_cookie().unwrap().is_empty());
    }
    #[test]
    fn confirmed_header_survives_cross_site_handoff_and_settings_restart() {
        let root = tempfile::tempdir().unwrap();
        let settings = Settings::open(root.path(), root.path().into()).unwrap();
        let login = Login::default();
        login.accept(login.cancel().unwrap(), "pending").unwrap();
        let mut headers = HeaderMap::new();
        for code in [86101, 86090] {
            let status = login
                .apply_poll("pending", &headers, &json!({"code":code}), &settings)
                .unwrap();
            assert_eq!(status["done"], false);
            assert!(settings.bili_cookie().unwrap().is_empty());
        }
        let reply = json!({"code":"0","url":"https://passport.biligame.com/x/passport-login/web/crossDomain?ticket=fixture"});
        headers.append(
            SET_COOKIE,
            "SESSDATA=fixture%2Conly; Secure; HttpOnly".parse().unwrap(),
        );
        headers.append(SET_COOKIE, "DedeUserID=42; Path=/".parse().unwrap());
        let result = login
            .apply_poll("pending", &headers, &reply, &settings)
            .unwrap();
        assert_eq!(result["success"], true);
        assert!(!result.to_string().contains("fixture"));
        assert!(login
            .apply_poll("pending", &headers, &reply, &settings)
            .is_err());
        let reopened = Settings::open(root.path(), root.path().into()).unwrap();
        assert_eq!(
            reopened.bili_cookie().unwrap(),
            "SESSDATA=fixture%2Conly; DedeUserID=42"
        );
    }

    #[test]
    fn expired_or_incomplete_handoff_cannot_create_a_session() {
        let root = tempfile::tempdir().unwrap();
        let settings = Settings::open(root.path(), root.path().into()).unwrap();
        let login = Login::default();
        for reply in [
            json!({"code":86038}),
            json!({"code":0,"url":"https://example.org/?SESSDATA=untrusted"}),
        ] {
            login.accept(login.cancel().unwrap(), "pending").unwrap();
            let result = login
                .apply_poll("pending", &HeaderMap::new(), &reply, &settings)
                .unwrap();
            assert_eq!(result["success"], false);
            assert_eq!(result["done"], true);
            assert!(login.current().unwrap().key.is_none());
            assert!(settings.bili_cookie().unwrap().is_empty());
        }
        assert!(status_number(&Value::Null).is_none());
        assert!(status_number(&json!("oops")).is_none());
    }
    #[test]
    fn auth_scope_and_header_fallback() {
        let mut h = HeaderMap::new();
        h.append(SET_COOKIE, "sid=example; Path=/".parse().unwrap());
        h.append(SET_COOKIE, "noise=sample".parse().unwrap());
        assert!(login_cookie(&h, "").is_err());
        let url = "https://www.bilibili.com/callback?SESSDATA=example%2Cvalue&extra=test";
        assert_eq!(
            login_cookie(&h, url).unwrap(),
            "SESSDATA=example%2Cvalue; sid=example"
        );
        assert!(login_cookie(
            &h,
            "https://bilibili.com.example.net/callback?SESSDATA=test"
        )
        .is_err());
    }
    #[test]
    fn account_mappings_and_permission_errors() {
        assert!(check(json!({"code":-10403})).is_err());
        assert!(check(json!({})).is_err());
        assert!(item(&json!({"history":{}})).is_none());
        let a =
            item(&json!({"history":{"bvid":"BV1234567890"},"progress":-1,"duration":60})).unwrap();
        assert_eq!(a["progress"], "已看完");
        assert_eq!(a["duration"], "01:00");
        let b = folder(&json!({"id":123,"media_count":7}), true);
        assert_eq!(b["count"], 7);
        assert_eq!(b["is_folder"], true);
    }
}
