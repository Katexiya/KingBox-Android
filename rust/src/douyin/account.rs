//! User-initiated account operations. Sign-in stays inside
//! the official page. Only profile and list display fields reach the UI.
use super::*;
use crate::disk::lock;
use std::sync::Mutex;

#[derive(Default, Copy, Clone, Eq, PartialEq)]
enum LoginPhase {
    #[default]
    Closed,
    Screen,
}

#[derive(Default)]
pub struct Account {
    phase: Mutex<LoginPhase>,
    // Only a successful profile check can choose the owner of likes/posts.
    owner: Mutex<Option<String>>,
}

fn profile(data: &Value) -> Result<Value> {
    if data["status_code"] == 8 {
        return Ok(Value::Null);
    }
    ensure!(
        data["status_code"] == 0 && data["user"].is_object(),
        "无法获取抖音个人信息，请在登录页确认"
    );
    let u = &data["user"];
    let id = id_text(&u["uid"]);
    ensure!(!id.is_empty(), "抖音未返回用户编号");
    let name = string(u, "nickname");
    let avatar = urls(&u["avatar_thumb"]["url_list"])
        .into_iter()
        .next()
        .unwrap_or_default();
    Ok(
        json!({"uid":id,"nickname":name,"display":if name.is_empty(){&id}else{name},
        "sec_uid":string(u,"sec_uid"),"avatar":avatar,"unique_id":string(u,"unique_id"),"signature":string(u,"signature"),
        "following":int(&u["following_count"]),"follower":int(&u["follower_count"]),
        "liking":int(&u["favoriting_count"]),"collect_count":int(&u["collect_count"]),"watch_later_count":int(&u["watch_later_count"])}),
    )
}
// Visitor cookies are common before sign-in. They are not grounds to keep
// contacting the profile service. Only the service can confirm a real user.
fn session_candidate(header: &str) -> bool {
    header
        .split(';')
        .filter_map(|kv| kv.trim().split_once('='))
        .any(|(key, value)| {
            matches!(key, "sessionid" | "sessionid_ss" | "sid_tt") && !value.is_empty()
        })
}
fn user(c: &Client, h: &dyn Host) -> Result<Value> {
    if !session_candidate(&platform::session(h, SITE)?) {
        return Ok(Value::Null);
    }
    profile(&net::json(
        api(c, h, "user/profile/self")?.timeout(std::time::Duration::from_secs(6)),
    )?)
}
fn folder(it: &Value) -> Option<Value> {
    let id = match string(it, "collects_id_str") {
        "" => id_text(&it["collects_id"]),
        s => s.to_owned(),
    };
    if id.is_empty() {
        return None;
    }
    let name = string(it, "collects_name");
    let total = int(&it["total_number"]);
    let thumb = urls(&it["collects_cover"]["url_list"])
        .into_iter()
        .next()
        .unwrap_or_default();
    Some(
        json!({"collects_id":id,"title":name,"name":name,"cover":thumb,"count":total,"total":total,"item_type":int(&it["item_type"]),"is_folder":true}),
    )
}
fn item(d: &Value, dates: &Value, as_of: time::OffsetDateTime) -> Option<Value> {
    let id = id_text(&d["aweme_id"]);
    if id.is_empty() {
        return None;
    }
    let title = match string(d, "desc") {
        "" => "（无标题）",
        s => s,
    };
    let author = &d["author"];
    let ms = int(&d["duration"]);
    let note = !rows(&d["images"]).is_empty();
    let ts = int(&dates[&id]);
    let created = int(&d["create_time"]);
    let when = if ts > 0 { ts } else { created };
    let stats = &d["statistics"];
    let kind = if note { "图集" } else { "视频" };
    let url = format!("{SITE}{}/{id}", if note { "note" } else { "video" });
    Some(
        json!({"aweme_id":id,"title":title,"author":string(author,"nickname"),"author_id":string(author,"sec_uid"),
        "cover":cover(d),"duration":display_time(ms/1000),"duration_ms":ms,"kind":kind,
        "when":if when>0{crate::history::display_time(when as f64,as_of).0}else{String::new()},
        "history_time":ts,"create_time":created,"digg":int(&stats["digg_count"]),"comment":int(&stats["comment_count"]),
        "collect":int(&stats["collect_count"]),"url":url,"is_folder":false}),
    )
}
fn page(kind: &str, data: &Value) -> Result<Value> {
    let group = kind == "collections";
    let fields: &[&str] = match kind {
        "collections" => &["collects_list"],
        "watch_later" => &["aweme_list", "data", "aweme_detail_list"],
        _ => &["aweme_list"],
    };
    let raw = fields
        .iter()
        .filter_map(|k| data.get(*k))
        .find(|a| a.is_array())
        .or_else(|| {
            fields
                .iter()
                .filter_map(|k| data.get(*k))
                .find(|a| a.is_null())
        })
        .context("抖音列表响应格式错误")?;
    let mut seen = HashSet::new();
    let as_of = crate::history::local_now();
    let items: Vec<_> = rows(raw)
        .iter()
        .filter_map(|d| {
            if group {
                folder(d)
            } else {
                item(d, &data["aweme_date"], as_of)
            }
        })
        .filter(|row| {
            seen.insert(id_text(
                &row[if group { "collects_id" } else { "aweme_id" }],
            ))
        })
        .collect();
    ensure!(
        rows(raw).is_empty() || !items.is_empty(),
        "抖音列表中的作品无法识别"
    );
    let paging = match kind {
        "collections" | "collection_items" => "cursor",
        "watch_later" => "offset",
        _ => "max_cursor",
    };
    let total = int(&data["total_number"])
        .max(int(&data["total"]))
        .max(items.len() as i64);
    let more = data["has_more"] == true || int(&data["has_more"]) == 1;
    Ok(
        json!({"items":items,"cursor":int(&data[paging]),"has_more":more,"total":total,"count":items.len(),"kind":kind}),
    )
}
fn list(c: &Client, h: &dyn Host, req: &Value, owner: &str) -> Result<Value> {
    let kind = match string(req, "kind") {
        "" => "history",
        s => s,
    };
    let cursor = int(&req["cursor"]).max(0);
    let count = match int(&req["count"]) {
        0 => {
            if kind == "collections" {
                12
            } else {
                20
            }
        }
        n => n.clamp(1, 50),
    };
    let r = match kind {
        "history" => api_request(c, "history/read").query(&[("max_cursor", cursor)]),
        "collections" => api_request(c, "collects/list").query(&[("cursor", cursor)]),
        "collection_items" => {
            let id = id_text(&req["collects_id"]);
            ensure!(
                !id.is_empty() && id.len() <= 32 && id.bytes().all(|b| b.is_ascii_digit()),
                "请先选一个收藏夹"
            );
            api_request(c, "collects/video/list")
                .query(&[("cursor", cursor)])
                .query(&[("collects_id", id)])
        }
        "watch_later" => api_request(c, "watchlater/list").query(&[
            ("offset", cursor),
            ("list_type", 0),
            ("operate_type", 0),
        ]),
        "likes" | "posts" => {
            ensure!(!owner.is_empty(), "请先登录抖音并确认账号");
            let r = if kind == "likes" {
                api_request(c, "aweme/favorite")
                    .query(&[("min_cursor", 0)])
                    .query(&[("whale_cut_token", "")])
            } else {
                api_request(c, "aweme/post").query(&[
                    ("need_time_list", 0),
                    ("time_list_query", 0),
                    ("show_live_replay_strategy", 1),
                ])
            };
            r.query(&[("sec_user_id", owner)])
                .query(&[("max_cursor", cursor), ("cut_version", 1)])
        }
        _ => bail!("未知的抖音列表"),
    };
    // Build only the fixed read URL. The official page owns the HTTP request,
    // including its same-origin session. Never pass headers through the UI.
    let request = r.query(&[("count", count)]).build()?;
    let result = h.invoke(
        "douyinList",
        &json!({"url":request.url().as_str(),"desktopAgent":net::UA_WEB}),
    )?;
    let text = result.as_str().context("抖音列表响应格式错误")?;
    ensure!(text.len() <= 8 * 1024 * 1024, "抖音列表过大");
    let data: Value = serde_json::from_str(text).context("抖音列表响应格式错误")?;
    match id_text(&data["status_code"]).as_str() {
        "0" => page(kind, &data),
        "8" => bail!("抖音登录已失效"),
        "" => bail!("抖音列表响应格式错误"),
        _ => bail!("请在抖音确认访问权限"),
    }
}
impl Account {
    // A slower profile probe may finish after a successful login. The UI
    // controller confirms only responses belonging to its current generation.
    pub(crate) fn accept_profile(&self, data: &Value) -> Result<()> {
        *lock(&self.owner)? = (data["logged_in"] == true && data["user"].is_object())
            .then(|| string(&data["user"], "sec_uid").to_owned());
        Ok(())
    }
    fn state(&self, c: &Client, h: &dyn Host) -> Result<Value> {
        let p = user(c, h)?;
        let logged = p.is_object();
        let phase = *lock(&self.phase)?;
        let mode = if logged {
            "logged_in"
        } else {
            match phase {
                LoginPhase::Closed => "idle",
                LoginPhase::Screen => "screen",
            }
        };
        Ok(
            json!({"logged_in":logged,"user":p,"login_mode":mode,"has_sec_uid":!string(&p,"sec_uid").is_empty(),"warmed":phase!=LoginPhase::Closed}),
        )
    }
    fn close(&self, h: &dyn Host) -> Result<()> {
        if *lock(&self.phase)? != LoginPhase::Closed {
            platform::web_close(h, "douyin")?;
        }
        *lock(&self.phase)? = LoginPhase::Closed;
        Ok(())
    }
    pub fn request(&self, c: &Client, h: &dyn Host, action: &str, req: &Value) -> Result<Value> {
        match action {
            "douyin_detail" => {
                let id = resolve(c, string(req, "link"))?;
                match Work::fetch_id(c, h, &id) {
                    Ok(work) => Ok(work.summary()),
                    Err(err) if !session_candidate(&platform::session(h, SITE)?) => {
                        // A failed detail request may still have an official
                        // public share card. It conveys no download permission.
                        public::preview(c, &id).map_err(|_| err)
                    }
                    Err(err) => Err(err),
                }
            }
            "douyin_account_list" => {
                let owner = lock(&self.owner)?.clone().context("抖音登录已失效")?;
                list(c, h, req, &owner)
            }
            "douyin_account_state" => self.state(c, h),
            "douyin_ready" => h.invoke("webReady", &json!({})),
            "douyin_login_probe" => {
                let mut state = self.state(c, h)?;
                state["manual"] = json!(req["manual"] == true);
                Ok(state)
            }
            "douyin_login_screen" | "douyin_login_interactive" => {
                // A session in this app's own official page can survive a restart.
                // Only a fresh profile response is proof. Visitor cookies are common.
                let hint = match self.state(c, h) {
                    Ok(st) if st["logged_in"] == true => return Ok(st),
                    Ok(_) => "登录成功后自动返回",
                    Err(_) => "暂时未能确认登录，请在抖音页面查看",
                };
                platform::web_open(h, "https://www.douyin.com/user/self", "douyin")?;
                *lock(&self.phase)? = LoginPhase::Screen;
                Ok(json!({"ok":true,"opened_page":true,"login_mode":"screen","hint":hint}))
            }
            // Old clients must not treat an ordinary web page as a scannable QR.
            "douyin_qr_start" => bail!("请使用本机登录"),
            "douyin_qr_poll" => Ok(json!({"status":"cancelled","done":true,"success":false})),
            "douyin_login_hide" => {
                self.close(h)?;
                let mut st = self.state(c, h)?;
                st["hidden"] = json!(true);
                Ok(st)
            }
            "douyin_login_cancel" | "douyin_release" => {
                self.close(h)?;
                Ok(json!({"cancelled":true,"released":true}))
            }
            "douyin_logout" => {
                self.close(h)?;
                h.invoke("forgetSite", &json!({"url":SITE}))?;
                *lock(&self.owner)? = None;
                Ok(json!({"logged_in":false}))
            }
            _ => bail!("未知的抖音操作"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::test::Offline;
    #[test]
    fn account_paging_and_large_id() {
        let d = json!({"collects_list":[{"collects_id_str":"9007199254740995","collects_name":"文档","total_number":12}],"cursor":40,"has_more":1});
        let f = page("collections", &d).unwrap();
        assert_eq!(f["items"][0]["collects_id"], "9007199254740995");
        assert_eq!(f["items"][0]["count"], 12);
        assert_eq!(f["cursor"], 40);
        assert_eq!(f["has_more"], true);
        let d = json!({"aweme_list":[{"aweme_id":"123","images":[{}]},{"aweme_id":"123"},{"irrelevant":1}],"max_cursor":37,"aweme_date":{"123":1700000000}});
        let f = page("history", &d).unwrap();
        assert_eq!(f["count"], 1);
        assert_eq!(f["items"][0]["history_time"], 1700000000);
        assert!(string(&f["items"][0], "url").contains("/note/"));
        assert_eq!(f["cursor"], 37);
    }
    #[test]
    fn account_reads_use_the_official_page_and_verified_owner() {
        use std::collections::HashMap;
        struct Web;
        impl Host for Web {
            fn invoke(&self, op: &str, args: &Value) -> Result<Value> {
                assert_eq!(op, "douyinList");
                assert_eq!(args["desktopAgent"], net::UA_WEB);
                assert_eq!(args.as_object().unwrap().len(), 2);
                let url = reqwest::Url::parse(string(args, "url"))?;
                assert_eq!(url.origin().ascii_serialization(), "https://www.douyin.com");
                let q: HashMap<_, _> = url.query_pairs().collect();
                assert_eq!(
                    q["count"],
                    if url.path().ends_with("/collects/list/") {
                        "12"
                    } else {
                        "20"
                    }
                );
                match url.path() {
                    "/aweme/v1/web/collects/list/" => {
                        assert_eq!(q["cursor"], "700");
                        return Ok(json!(
                            r#"{"status_code":0,"collects_list":[{"collects_id":7312345678901234567,"collects_name":"旅行"}],"cursor":701,"has_more":1}"#
                        ));
                    }
                    "/aweme/v1/web/collects/video/list/" => {
                        assert_eq!(q["cursor"], "700");
                        assert_eq!(q["collects_id"], "7312345678901234567");
                    }
                    "/aweme/v1/web/aweme/post/" | "/aweme/v1/web/aweme/favorite/" => {
                        assert_eq!(q["sec_user_id"], "verified-owner");
                        assert_eq!(q["max_cursor"], "700");
                        assert_eq!(
                            q.contains_key("need_time_list"),
                            url.path().ends_with("/post/")
                        );
                        assert_eq!(
                            q.contains_key("min_cursor"),
                            url.path().ends_with("/favorite/")
                        );
                    }
                    "/aweme/v1/web/history/read/" => assert_eq!(q["max_cursor"], "700"),
                    "/aweme/v1/web/watchlater/list/" => assert_eq!(q["offset"], "700"),
                    other => panic!("unexpected path: {other}"),
                }
                Ok(json!(
                    r#"{"status_code":"0","aweme_list":[{"aweme_id":"7312345678901234569","desc":"雨后","video":{"cover":{"url_list":["https://p.douyinpic.com/test"]}}}],"cursor":"701","max_cursor":701,"offset":701,"has_more":true}"#
                ))
            }
        }
        let c = net::client().unwrap();
        let account = Account::default();
        let get =
            |kind: &str, folder: &str| {
                account.request(&c, &Web, "douyin_account_list",
            &json!({"kind":kind, "sec_user_id":"injected", "cursor":700, "collects_id":folder}))
            };
        assert!(get("history", "").is_err());
        account
            .accept_profile(&json!({"logged_in":true,"user":{"sec_uid":"verified-owner"}}))
            .unwrap();
        let folders = get("collections", "").unwrap();
        let id = string(&folders["items"][0], "collects_id");
        assert_eq!(id, "7312345678901234567");
        assert!(get("collection_items", "0&cursor=3").is_err());
        for kind in [
            "history",
            "likes",
            "collection_items",
            "posts",
            "watch_later",
        ] {
            let result = get(kind, id).unwrap();
            assert_eq!(result["items"][0]["title"], "雨后");
            assert_eq!(
                result["items"][0]["url"],
                "https://www.douyin.com/video/7312345678901234569"
            );
            assert_eq!(result["cursor"], 701);
            assert_eq!(result["has_more"], true);
        }
    }
    #[test]
    fn empty_lists_are_not_bad_or_partial_responses() {
        for value in [
            json!({}),
            json!({"aweme_list":"error"}),
            json!({"aweme_list":[{}]}),
        ] {
            assert!(page("likes", &value).is_err());
        }
        for value in [json!({"aweme_list":null}), json!({"aweme_list":[]})] {
            assert_eq!(page("posts", &value).unwrap()["count"], 0);
        }
        assert!(page("collections", &json!({"aweme_list":[]})).is_err());
        assert!(page(
            "collections",
            &json!({"collects_list":[{"collects_name":"编号缺失"}]})
        )
        .is_err());
    }
    #[test]
    fn profile_and_collections_use_the_embedded_desktop_layout() {
        let c = net::client().unwrap();
        for path in ["user/profile/self", "collects/list"] {
            let request = api(&c, &Offline, path).unwrap().build().unwrap();
            assert_eq!(request.headers()[USER_AGENT], net::UA_WEB);
            assert_eq!(request.headers()[REFERER], SITE);
            assert_eq!(request.url().host_str(), Some("www.douyin.com"));
            assert!(!request.headers().contains_key(reqwest::header::COOKIE));
        }
    }
    #[test]
    fn anonymous_browser_state_never_starts_a_profile_lookup() {
        struct Visitor;
        impl Host for Visitor {
            fn invoke(&self, op: &str, _: &Value) -> Result<Value> {
                assert_eq!(op, "session");
                Ok(json!("anonymous=1; notsessionid=visitor; sessionid="))
            }
        }
        assert!(!session_candidate("first=sessionid=invalid; sid_tt="));
        assert!(session_candidate("visitor=1; sessionid_ss=test"));
        let a = Account::default();
        assert_eq!(
            a.request(
                &net::client().unwrap(),
                &Visitor,
                "douyin_login_probe",
                &json!({})
            )
            .unwrap()["logged_in"],
            false
        );
    }
    #[test]
    fn visitor_opens_only_the_official_page_and_can_check_again() {
        #[derive(Default)]
        struct Visitor(Mutex<Vec<String>>);
        impl Host for Visitor {
            fn invoke(&self, op: &str, args: &Value) -> Result<Value> {
                self.0.lock().unwrap().push(op.into());
                match op {
                    "webOpen" => {
                        assert_eq!(args["home"], SITE);
                        assert_eq!(args["owner"], "douyin");
                        assert_eq!(args["desktopAgent"], net::UA_WEB);
                        assert_eq!(args["url"], "https://www.douyin.com/user/self");
                        Ok(json!({}))
                    }
                    "session" => Ok(json!("visitor=1")),
                    "webClose" => Ok(json!({})),
                    _ => panic!("unexpected host operation"),
                }
            }
        }
        let h = Visitor::default();
        let a = Account::default();
        let c = net::client().unwrap();
        let shown = a
            .request(&c, &h, "douyin_login_interactive", &json!({}))
            .unwrap();
        assert_eq!(shown["opened_page"], true);
        let status = a
            .request(&c, &h, "douyin_login_probe", &json!({"manual":true}))
            .unwrap();
        assert_eq!(status["manual"], true);
        assert_eq!(status["logged_in"], false);
        assert_eq!(status["login_mode"], "screen");
        a.request(&c, &h, "douyin_login_cancel", &json!({}))
            .unwrap();
        assert_eq!(
            *h.0.lock().unwrap(),
            ["session", "webOpen", "session", "webClose"]
        );
    }
    #[test]
    fn no_login_or_authorization_implied() {
        let a = Account::default();
        let c = net::client().unwrap();
        assert_eq!(a.state(&c, &Offline).unwrap()["logged_in"], false);
        assert!(a
            .request(&c, &Offline, "douyin_qr_start", &json!({}))
            .is_err());
        assert_eq!(
            a.request(&c, &Offline, "douyin_qr_poll", &json!({}))
                .unwrap()["success"],
            false
        );
        assert!(list(&c, &Offline, &json!({"kind":"collection_items"}), "").is_err());
        assert!(profile(&json!({"status_code":0})).is_err());
        assert!(profile(&json!({"status_code":8})).unwrap().is_null());
        let u=profile(&json!({"status_code":0,"user":{"uid":11,"nickname":"测试","access_key":"never expose"}})).unwrap();
        assert_eq!(u["display"], "测试");
        assert!(u.get("access_key").is_none());
    }
}
