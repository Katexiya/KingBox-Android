use super::{
    video::{Site, Video},
    view::*,
};
use crate::{
    engine::Engine,
    net::{int, rows, string},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::{Duration, Instant};

const LOGIN_WINDOW: Duration = Duration::from_secs(180);
const LOGIN_POLL_MS: u64 = 1250;
#[derive(Default)]
struct Feed {
    logged: bool,
    tab: String,
    folder: Option<Value>,
    items: Vec<Value>,
    cursor: i64,
    more: bool,
    loaded: bool,
}
impl Feed {
    fn key(&self) -> &str {
        if self.tab.is_empty() {
            "history"
        } else {
            &self.tab
        }
    }
    fn request(&mut self, v: &mut View, site: Site, append: bool) {
        if !self.logged {
            return;
        }
        if !append {
            self.cursor = 0;
            self.items.clear();
            self.more = false;
            v.empty(list_id(site), "正在加载…");
        }
        let mut args = json!({"kind":self.key(),"cursor":self.cursor});
        let (slot, api, tabs, sub, folder_name) = if site == Site::Bili {
            args["count"] = json!(24);
            args["limit"] = json!(50);
            (
                "biliList",
                "bili_account",
                "biliTabs",
                "biliSub",
                "biliFolderName",
            )
        } else {
            (
                "dyList",
                "douyin_account_list",
                "dyAcctTabs",
                "dyAcctSub",
                "dyAcctFolderName",
            )
        };
        if let Some(folder) = &self.folder {
            v.text(folder_name, string(folder, "title"));
            if site == Site::Bili {
                args["kind"] = json!("favitems");
                args["media_id"] = folder["media_id"].clone();
            } else {
                args["kind"] = json!("collection_items");
                args["collects_id"] = folder["collects_id"].clone();
            }
        }
        v.show(sub, self.folder.is_some());
        v.select("kind", tabs, self.key());
        v.call(slot, api, args, "");
        if site == Site::Douyin {
            v.show("dyMoreBtn", false);
            v.text("dyAcctHint", if append { "正在加载更多…" } else { "" });
        }
        self.loaded = true;
    }
    fn next_or_retry(&mut self, v: &mut View) -> Result<()> {
        ensure!(self.logged && (self.more || !self.loaded), "没有更多内容");
        self.request(v, Site::Douyin, self.more);
        Ok(())
    }
    fn show(&mut self, v: &mut View, site: Site, data: &Value) {
        let before = self.items.len();
        let incoming = rows(&data["items"]);
        if site == Site::Douyin && before > 0 {
            // Pages may overlap when the user likes or saves something on another device.
            let field = if self.key() == "collections" && self.folder.is_none() {
                "collects_id"
            } else {
                "aweme_id"
            };
            let mut seen: HashSet<_> = self.items.iter().map(|row| val(&row[field])).collect();
            self.items.extend(
                incoming
                    .iter()
                    .filter(|r| {
                        let id = val(&r[field]);
                        id.is_empty() || seen.insert(id)
                    })
                    .cloned(),
            );
        } else {
            self.items.extend_from_slice(incoming);
        }
        self.more = data["has_more"] == true
            && int(&data["cursor"]) != self.cursor
            && self.items.len() > before;
        self.cursor = int(&data["cursor"]);
        let name = list_id(site);
        let key = site.key();
        let mut list = String::new();
        for (i, r) in self.items.iter().enumerate() {
            let note = if r["is_folder"] == true {
                format!("{} 个作品", int(&r["count"]))
            } else if r["invalid"] == true {
                "已失效".into()
            } else {
                join(&[
                    string(r, "author"),
                    string(r, "duration"),
                    string(r, "progress"),
                    string(r, "kind"),
                ])
            };
            let title = match string(r, "title") {
                "" => "无标题",
                s => s,
            };
            let img = image_url(string(r, "cover"));
            let thumb = if img.is_empty() {
                r#"<div class="cover"></div>"#.to_owned()
            } else {
                format!(
                    r#"<img class="cover" src="{}" loading="lazy" alt="" referrerpolicy="no-referrer">"#,
                    esc(&img)
                )
            };
            list += &format!(
                r#"<button class="vcard tap" data-action="{key}Card" data-arg="{i}" {}>{thumb}<div class="ctitle">{}</div><div class="cmeta">{}</div></button>"#,
                if r["invalid"] == true { "disabled" } else { "" },
                esc(title),
                esc(&note)
            );
        }
        if list.is_empty() {
            v.empty(name, "这里还没有内容")
        } else {
            v.html(name, list)
        }
        if site == Site::Douyin {
            v.text("dyMoreBtn", "加载更多");
            v.show("dyMoreBtn", self.more);
            v.text(
                "dyAcctHint",
                if self.items.is_empty() {
                    String::new()
                } else {
                    format!("已显示 {} 项", self.items.len())
                },
            );
        }
        if !rows(&data["warnings"]).is_empty() {
            v.toast("部分内容暂时无法显示，请稍后刷新");
        }
    }
}
fn list_id(site: Site) -> &'static str {
    match site {
        Site::Bili => "biliList",
        Site::Douyin => "dyAcctList",
    }
}
const QR_POLL_MS: u64 = 1800;
const QR_WINDOW: Duration = Duration::from_secs(180);
struct ScanTicket {
    key: String,
    image: String,
    created: Instant,
    failures: u32,
}
#[derive(Default)]
pub struct Accounts {
    bili: Feed,
    dy: Feed,
    dy_uid: String,
    qr: Option<ScanTicket>,
    dy_login: Option<Instant>,
    help: bool,
    logout: Option<Site>,
    selected: Option<Site>,
}
impl Accounts {
    fn feed(&mut self, site: Site) -> &mut Feed {
        match site {
            Site::Bili => &mut self.bili,
            Site::Douyin => &mut self.dy,
        }
    }
    pub fn init(&mut self, core: &Engine, v: &mut View) -> Result<()> {
        self.stop_login_check(v);
        let signed = !core.settings.bili_cookie()?.is_empty();
        // A new local document has no cards, even if the old Activity had
        // finished loading them. Never show private content before rechecking.
        self.bili.loaded = false;
        self.user(v, Site::Bili, signed, "");
        if signed {
            self.qr = None;
        } else if let Some(scan) = &self.qr {
            v.show("biliLoginBtn", false);
            v.show("biliQrCard", true);
            v.attr("qrImg", "src", &scan.image);
            v.text("qrStatus", "正在确认扫码状态…");
            self.poll_bili(v);
        }
        let previous = std::mem::take(&mut self.dy);
        self.user(v, Site::Douyin, false, "");
        self.dy.tab = previous.tab;
        self.dy.folder = previous.folder;
        self.select(v);
        v.call("dyAccount", "douyin_account_state", json!({}), "");
        Ok(())
    }
    pub fn open(&mut self, v: &mut View, site: Site) -> bool {
        // Bilibili's existing QR surface lives in account settings. Douyin
        // also supports a local app handoff without a signed-in web session.
        if site == Site::Bili && !self.bili.logged {
            return false;
        }
        self.selected = Some(site);
        self.select(v);
        true
    }
    pub fn close_feed(&mut self, v: &mut View) -> bool {
        let Some(site) = self.selected else {
            return false;
        };
        let feed = self.feed(site);
        if feed.folder.take().is_some() {
            feed.request(v, site, false);
        } else {
            self.selected = None;
            self.select(v);
        }
        true
    }
    pub fn select(&mut self, v: &mut View) {
        v.select("plat", "platformTabs", self.selected.map_or("", Site::key));
        v.show("dyGuest", !self.dy.logged);
        v.show("dyFeed", self.dy.logged);
        for (site, panel, hint) in [
            (Site::Bili, "biliListCard", "biliPlatformAction"),
            (Site::Douyin, "dyAcctListCard", "dyPlatformAction"),
        ] {
            let open = self.selected == Some(site);
            let feed = self.feed(site);
            v.on(panel, open);
            v.attr(panel, "aria-hidden", if open { "false" } else { "true" });
            v.text(
                hint,
                match (site, feed.logged) {
                    (_, true) => "已登录",
                    (Site::Bili, false) => "扫码登录",
                    (Site::Douyin, false) => "未登录",
                },
            );
            if open && feed.logged && !feed.loaded {
                feed.request(v, site, false);
            }
        }
    }
    fn douyin_user(&mut self, v: &mut View, data: &Value) {
        let logged = data["logged_in"] == true;
        let uid = val(&data["user"]["uid"]);
        if logged && self.dy_uid != uid {
            v.invalidate("dyList");
            v.html("dyAcctList", "");
            self.dy = Feed::default();
        }
        self.dy_uid = uid;
        self.user(v, Site::Douyin, logged, string(&data["user"], "display"));
        self.select(v);
    }
    fn user(&mut self, v: &mut View, site: Site, on: bool, name: &str) {
        if !on && self.selected == Some(site) && self.feed(site).logged {
            self.selected = None;
        }
        let feed = self.feed(site);
        if !on {
            *feed = Feed::default();
            v.invalidate(if site == Site::Bili {
                "biliList"
            } else {
                "dyList"
            });
            v.html(list_id(site), "");
        }
        feed.logged = on;
        let (label, login, logout) = match site {
            Site::Bili => ("biliUser", "biliLoginBtn", "biliLogoutBtn"),
            Site::Douyin => ("dyAcctUser", "dyLoginCard", "dyLogoutBtn"),
        };
        v.text(
            label,
            if !on {
                "未登录"
            } else if name.is_empty() {
                "已登录"
            } else {
                name
            },
        );
        v.show(login, !on);
        v.show(logout, on);
    }
    pub fn poll_bili(&mut self, v: &mut View) {
        if let Some(scan) = &self.qr {
            v.timer("pollBili", 0);
            if scan.created.elapsed() >= QR_WINDOW {
                self.qr = None;
                v.attr("qrImg", "src", "");
                v.text("qrStatus", "二维码已过期，请刷新");
            } else {
                v.call("qr", "bili_qr_poll", json!({"qrcode_key":scan.key}), "");
            }
        }
    }
    pub fn reset_qr(&mut self, core: &Engine, v: &mut View) -> Result<u64> {
        self.qr = None;
        let generation = core.cancel_login()?;
        v.invalidate("qr");
        v.timer("pollBili", 0);
        v.show("biliQrCard", false);
        v.show("biliLoginBtn", !self.bili.logged);
        v.attr("qrImg", "src", "");
        v.text("qrStatus", "");
        Ok(generation)
    }
    pub fn dismiss(&mut self, v: &mut View) -> bool {
        if self.logout.take().is_none() {
            return false;
        }
        v.on("cfmSheet", false);
        true
    }
    pub fn event(
        &mut self,
        core: &Engine,
        v: &mut View,
        video: &mut Video,
        name: &str,
        arg: &str,
    ) -> Result<bool> {
        match name {
            "biliKind" | "dyKind" => {
                let site = if name == "biliKind" {
                    Site::Bili
                } else {
                    Site::Douyin
                };
                let valid = if site == Site::Bili {
                    matches!(arg, "history" | "folders" | "toview")
                } else {
                    matches!(arg, "likes" | "collections" | "history" | "posts")
                };
                ensure!(valid, "该分类不可用");
                let feed = self.feed(site);
                feed.tab = arg.into();
                feed.folder = None;
                feed.request(v, site, false);
            }
            "biliCard" | "douyinCard" => {
                let site = if name == "biliCard" {
                    Site::Bili
                } else {
                    Site::Douyin
                };
                let feed = self.feed(site);
                let row = idx(&feed.items, arg)?.clone();
                ensure!(row["invalid"] != true, "作品已失效");
                if row["is_folder"] == true {
                    feed.folder = Some(row);
                    feed.request(v, site, false);
                } else {
                    let key = if site == Site::Bili { "bvid" } else { "url" };
                    video.parse(v, site, string(&row, key), 0)?;
                }
            }
            "biliBackFolders" | "dyBackFolders" => {
                let s = if name == "biliBackFolders" {
                    Site::Bili
                } else {
                    Site::Douyin
                };
                let f = self.feed(s);
                f.folder = None;
                f.request(v, s, false);
            }
            "dyLoadMore" => self.dy.next_or_retry(v)?,
            "biliQrStart" => {
                ensure!(!self.bili.logged, "账号已登录");
                let generation = self.reset_qr(core, v)?;
                v.show("biliLoginBtn", false);
                v.show("biliQrCard", true);
                v.text("qrStatus", "正在生成二维码…");
                v.call(
                    "qr",
                    "bili_qr_start",
                    json!({"generation":generation}),
                    "正在获取登录二维码",
                );
            }
            "dyHelpToggle" => {
                self.help = !self.help;
                v.show("dyHelpNote", self.help);
                v.attr(
                    "dyHelpBtn",
                    "aria-expanded",
                    if self.help { "true" } else { "false" },
                );
            }
            "dyLoginLocal" => self.sign_in(v),
            "dyOpenApp" => v.effect("openDouyin", json!({})),
            "pollDyLogin" => {
                if self.dy_login.is_some_and(|t| t.elapsed() < LOGIN_WINDOW) {
                    v.call("dyCheck", "douyin_login_probe", json!({}), "");
                } else if self.dy_login.is_some() {
                    self.stop_login_check(v);
                    v.effect("loginHint", json!({"message":"验证后，可点右上角检查登录"}));
                }
            }
            "biliLogout" | "dyLogout" => {
                self.logout = Some(if name == "biliLogout" {
                    Site::Bili
                } else {
                    Site::Douyin
                });
                v.confirm(
                    if name == "biliLogout" {
                        "退出 B 站登录"
                    } else {
                        "退出抖音登录"
                    },
                    "只清除本机的登录状态，已下载的文件会保留。",
                    "退出登录",
                );
            }
            "confirm" if self.logout.is_some() => {
                let site = self.logout.take().context("登录状态已更新")?;
                v.on("cfmSheet", false);
                match site {
                    Site::Bili => {
                        self.reset_qr(core, v)?;
                        v.invalidate("biliProfile");
                        core.request("config_set", &json!({"values":{"bili_cookie_b64":""}}))?;
                        self.user(v, site, false, "");
                        self.select(v);
                        v.toast("已退出 B 站登录");
                    }
                    Site::Douyin => v.call("dyAccount", "douyin_logout", json!({}), "正在退出登录"),
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
    pub fn sign_in(&mut self, v: &mut View) {
        if self.dy_login.is_some() {
            return;
        } // One native login surface at a time.
        v.invalidate("dyAccount");
        self.dy_login = Some(Instant::now());
        v.call(
            "dyLogin",
            "douyin_login_interactive",
            json!({}),
            "正在检查抖音登录状态",
        );
    }
    pub fn check_login(&mut self, v: &mut View, manual: bool) {
        // This event can only originate from the native login surface. Restart
        // bounded checks even if the provider required a long verification.
        self.dy_login = Some(Instant::now());
        v.timer("pollDyLogin", 0);
        v.call(
            "dyCheck",
            "douyin_login_probe",
            json!({"manual":manual}),
            "",
        );
    }
    fn stop_login_check(&mut self, v: &mut View) {
        self.dy_login = None;
        v.timer("pollDyLogin", 0);
        v.invalidate("dyCheck");
        v.invalidate("dyLogin");
    }
    pub fn web_closed(&mut self, v: &mut View, confirm: bool) {
        // Back and the manual confirmation both cancel pending polls. A late
        // success cannot close a subsequent, unrelated login window.
        self.stop_login_check(v);
        if confirm {
            v.call("dyAccount", "douyin_login_hide", json!({}), "正在确认登录");
        } else {
            v.call("dyLogin", "douyin_login_cancel", json!({}), "");
        }
    }
    pub fn complete(&mut self, v: &mut View, _active: Site, api: &str, data: &Value) -> Result<()> {
        match api {
            "bili_account" => self.bili.show(v, Site::Bili, data),
            "bili_profile" => {
                if self.bili.logged && data["logged_in"] == true {
                    self.user(v, Site::Bili, true, string(data, "uname"));
                }
            }
            "douyin_account_list" => self.dy.show(v, Site::Douyin, data),
            "douyin_login_interactive" | "douyin_login_probe" => {
                if self.dy_login.is_some() {
                    if data["logged_in"] == true && data["user"].is_object() {
                        self.stop_login_check(v);
                        self.douyin_user(v, data);
                        v.text("dyLoginAppHint", "");
                        if api == "douyin_login_interactive" {
                            v.toast("已恢复抖音登录");
                        } else {
                            v.call("dyLogin", "douyin_release", json!({}), "");
                        }
                    } else {
                        if api == "douyin_login_interactive" {
                            v.text("dyLoginAppHint", string(data, "hint"));
                        } else if data["manual"] == true {
                            v.effect(
                                "loginHint",
                                json!({"message":"尚未登录，请按抖音页面提示完成验证"}),
                            );
                        }
                        v.timer("pollDyLogin", LOGIN_POLL_MS);
                    }
                }
            }
            "douyin_login_cancel" => v.text("dyLoginAppHint", ""),
            "douyin_release" => {
                v.text("dyLoginAppHint", "");
                v.toast("抖音已登录");
            }
            "douyin_account_state" | "douyin_login_hide" | "douyin_logout" => {
                let ok = data["logged_in"] == true;
                self.douyin_user(v, data);
                v.text(
                    "dyLoginAppHint",
                    if api == "douyin_login_hide" && !ok {
                        "未确认登录，可重新打开官方页面"
                    } else {
                        ""
                    },
                );
                if api == "douyin_logout" {
                    v.toast("已退出抖音登录")
                } else if api == "douyin_login_hide" {
                    v.toast(if ok {
                        "抖音已登录"
                    } else {
                        "还未确认登录，可重新进入抖音验证"
                    });
                }
            }
            "bili_qr_start" => {
                let ticket = string(data, "qrcode_key");
                let png = string(data, "png_base64");
                ensure!(!ticket.is_empty() && !png.is_empty(), "扫码信息不完整");
                let image = format!("data:image/png;base64,{png}");
                v.attr("qrImg", "src", &image);
                self.qr = Some(ScanTicket {
                    key: ticket.into(),
                    image,
                    created: Instant::now(),
                    failures: 0,
                });
                v.text("qrStatus", "使用哔哩哔哩扫码登录");
                v.timer("pollBili", QR_POLL_MS);
            }
            "bili_qr_poll" => {
                v.text("qrStatus", string(data, "message"));
                if data["success"] == true {
                    self.qr = None;
                    v.attr("qrImg", "src", "");
                    v.show("biliQrCard", false);
                    v.timer("pollBili", 0);
                    self.user(v, Site::Bili, true, string(&data["user"], "uname"));
                    v.call("biliProfile", "bili_profile", json!({}), "");
                    self.select(v);
                    v.toast("B 站登录成功");
                } else if data["done"] == true {
                    self.qr = None;
                    v.attr("qrImg", "src", "");
                    v.timer("pollBili", 0);
                } else if let Some(scan) = self.qr.as_mut() {
                    scan.failures = 0;
                    v.timer("pollBili", QR_POLL_MS);
                }
            }
            _ => bail!("未知的账号操作"),
        }
        Ok(())
    }
    pub fn fail(&mut self, v: &mut View, slot: &str, err: &str) -> bool {
        match slot {
            "biliList" => {
                self.bili.loaded = false;
                if self.bili.items.is_empty() {
                    v.empty("biliList", err);
                } else {
                    v.toast(err);
                }
            }
            "dyList" => {
                if self.dy.items.is_empty() {
                    self.dy.loaded = false;
                    v.empty("dyAcctList", err);
                    v.text("dyMoreBtn", "重新加载");
                } else {
                    // Leave the successful pages and folder intact for a cursor retry.
                    v.text("dyAcctHint", err);
                    v.text("dyMoreBtn", "重试加载下一页");
                }
                v.show("dyMoreBtn", true);
            }
            "qr" => {
                if let Some(scan) = self.qr.as_mut().filter(|s| s.created.elapsed() < QR_WINDOW) {
                    scan.failures = scan.failures.saturating_add(1);
                    let delay = (QR_POLL_MS << scan.failures.min(2)).min(6500);
                    v.text("qrStatus", "正在重新确认登录，请稍候…");
                    v.timer("pollBili", delay);
                } else {
                    self.qr = None;
                    v.attr("qrImg", "src", "");
                    v.text("qrStatus", format!("{err}，请刷新二维码"));
                }
            }
            "biliProfile" => {
                // Profile details are optional. Do not discard a confirmed
                // session just because a separate display-name request failed.
                if self.bili.logged {
                    v.text("biliUser", "已登录");
                }
            }
            "dyCheck" => {
                // Network failure does not imply sign-in or cancellation.
                if self.dy_login.is_some() {
                    v.effect("loginHint", json!({"message":"暂时无法确认，将自动重试"}));
                    v.timer("pollDyLogin", LOGIN_POLL_MS * 4);
                }
            }
            "dyLogin" => {
                self.stop_login_check(v);
                v.toast(err);
            }
            "dyAccount" => v.text("dyLoginAppHint", err),
            _ => return false,
        }
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn feeds_are_only_requested_after_open_and_back_moves_up_one_level() {
        let mut a = Accounts::default();
        let mut v = View::default();
        assert!(!a.open(&mut v, Site::Bili));
        a.user(&mut v, Site::Bili, true, "");
        a.select(&mut v);
        assert!(v.requests.is_empty());
        assert!(a.open(&mut v, Site::Bili));
        assert_eq!(v.requests.len(), 1);
        a.bili.folder = Some(json!({"title":"test"}));
        assert!(a.close_feed(&mut v));
        assert_eq!(a.selected, Some(Site::Bili));
        assert!(a.close_feed(&mut v));
        assert!(!a.close_feed(&mut v));
    }
    #[test]
    fn guest_can_use_douyin_without_starting_a_login_or_loading_private_items() {
        let mut a = Accounts::default();
        let mut v = View::default();
        assert!(a.open(&mut v, Site::Douyin));
        a.complete(
            &mut v,
            Site::Bili,
            "douyin_account_state",
            &json!({"logged_in":false}),
        )
        .unwrap();
        assert_eq!(a.selected, Some(Site::Douyin));
        assert!(v.requests.is_empty() && v.effects.is_empty());
        assert!(v.ops.contains(&json!(["show", "dyGuest", true])));
        assert!(v.ops.contains(&json!(["show", "dyFeed", false])));
        if let Some(path) = std::env::var_os("KINGBOX_UI_TEST_GUEST") {
            std::fs::write(path, serde_json::to_vec(&v.ops).unwrap()).unwrap();
        }
        v.ops.clear();
        a.sign_in(&mut v);
        a.complete(
            &mut v,
            Site::Douyin,
            "douyin_login_interactive",
            &json!({"logged_in":true,"user":{"display":"测试"}}),
        )
        .unwrap();
        assert!(v.ops.contains(&json!(["show", "dyGuest", false])));
        assert!(v.ops.contains(&json!(["show", "dyFeed", true])));
        assert_eq!(v.requests.last().unwrap().api, "douyin_account_list");
        a.select(&mut v);
        assert_eq!(
            v.requests
                .iter()
                .filter(|r| r.api == "douyin_account_list")
                .count(),
            1
        );
    }
    #[test]
    fn switching_feeds_keeps_folders_and_ignores_background_selection() {
        let mut a = Accounts::default();
        let mut v = View::default();
        a.user(&mut v, Site::Bili, true, "");
        a.user(&mut v, Site::Douyin, true, "");
        a.bili.tab = "folders".into();
        a.bili.folder = Some(json!({"media_id":"42","title":"藏品"}));
        a.dy.tab = "likes".into();
        a.select(&mut v);
        let mut frames = vec![std::mem::take(&mut v.ops)];
        for s in [Site::Bili, Site::Douyin, Site::Douyin] {
            assert!(a.open(&mut v, s));
            assert_eq!(a.selected, Some(s));
            let target = if s == Site::Bili {
                "biliListCard"
            } else {
                "dyAcctListCard"
            };
            assert!(v
                .ops
                .contains(&json!(["select", "platformTabs", "plat", s.key()])));
            assert!(v.ops.contains(&json!(["class", target, "on", true])));
            frames.push(std::mem::take(&mut v.ops));
        }
        assert_eq!(v.requests.len(), 2);
        assert_eq!(v.requests[0].params["media_id"], "42");
        assert_eq!(v.requests[1].params["kind"], "likes");
        // Complete B first while D is visible. Neither completion may change tabs.
        for (api, source) in [("bili_account", "视频"), ("douyin_account_list", "作品")] {
            let items: Vec<_> = (1..=32).map(|n| json!({"title":format!("{source} {n}"),"author":"示例作者","duration":"03:26"})).collect();
            a.complete(&mut v, Site::Bili, api, &json!({"items":items}))
                .unwrap();
            assert_eq!(a.selected, Some(Site::Douyin));
            assert!(!v.ops.iter().any(|op| op[1] == "platformTabs"));
            frames.push(std::mem::take(&mut v.ops));
        }
        assert!(a.open(&mut v, Site::Bili));
        assert_eq!(a.bili.folder.as_ref().unwrap()["media_id"], "42");
        assert_eq!(a.bili.items.len(), 32);
        assert_eq!(v.requests.len(), 2);
        frames.push(std::mem::take(&mut v.ops));
        if let Some(path) = std::env::var_os("KINGBOX_UI_TEST_FEEDS") {
            std::fs::write(path, serde_json::to_vec(&frames).unwrap()).unwrap();
        }
        a.user(&mut v, Site::Bili, false, "");
        a.select(&mut v);
        assert_eq!(a.selected, None);
        assert!(a.bili.items.is_empty());
        assert!(!a.open(&mut v, Site::Bili));
        assert!(a.open(&mut v, Site::Douyin));
        assert_eq!(a.dy.items.len(), 32);
        assert_eq!(v.requests.len(), 2);
    }
    #[test]
    fn scan_recovers_after_network_loss_and_ignores_late_profile() {
        let mut a = Accounts::default();
        let mut v = View::default();
        a.complete(
            &mut v,
            Site::Bili,
            "bili_qr_start",
            &json!({"qrcode_key":"fixture","png_base64":"png"}),
        )
        .unwrap();
        a.fail(&mut v, "qr", "网络暂不可用");
        assert!(v.ops.contains(&json!(["timer", "pollBili", 3600])));
        a.poll_bili(&mut v);
        assert_eq!(v.requests.last().unwrap().params["qrcode_key"], "fixture");
        a.complete(
            &mut v,
            Site::Bili,
            "bili_qr_poll",
            &json!({"status":86090,"message":"确认"}),
        )
        .unwrap();
        assert_eq!(a.qr.as_ref().unwrap().failures, 0);
        a.complete(
            &mut v,
            Site::Bili,
            "bili_qr_poll",
            &json!({"success":true,"done":true}),
        )
        .unwrap();
        assert!(a.bili.logged);
        a.fail(&mut v, "biliProfile", "网络不可用");
        assert!(a.bili.logged);
        a.user(&mut v, Site::Bili, false, "");
        a.complete(
            &mut v,
            Site::Bili,
            "bili_profile",
            &json!({"logged_in":true,"uname":"stale"}),
        )
        .unwrap();
        assert!(!a.bili.logged);
        assert!(!json!(v.ops).to_string().contains("fixture"));
    }
    #[test]
    fn qr_ticket_stays_in_rust_and_is_not_polled_after_success() {
        let mut a = Accounts::default();
        let mut v = View::default();
        a.complete(
            &mut v,
            Site::Douyin,
            "bili_qr_start",
            &json!({"qrcode_key":"private_ticket","png_base64":"png"}),
        )
        .unwrap();
        assert!(!serde_json::to_string(&v.ops)
            .unwrap()
            .contains("private_ticket"));
        assert!(a.qr.is_some());
        a.complete(
            &mut v,
            Site::Douyin,
            "bili_qr_poll",
            &json!({"success":true,"done":true,"user":{"uname":"abc"}}),
        )
        .unwrap();
        assert!(a.qr.is_none());
        assert!(a.bili.logged);
        assert!(!a.dy.logged);
    }
    #[test]
    fn douyin_auto_return_is_verified_bounded_and_cancellable() {
        let mut a = Accounts::default();
        let mut v = View::default();
        a.sign_in(&mut v);
        a.sign_in(&mut v);
        assert_eq!(v.requests.len(), 1);
        assert_eq!(v.requests[0].api, "douyin_login_interactive");
        a.complete(&mut v, Site::Douyin, "douyin_login_interactive", &json!({}))
            .unwrap();
        assert!(v
            .ops
            .contains(&json!(["timer", "pollDyLogin", LOGIN_POLL_MS])));
        a.complete(
            &mut v,
            Site::Douyin,
            "douyin_login_probe",
            &json!({"logged_in":false}),
        )
        .unwrap();
        assert!(!a.dy.logged);
        a.web_closed(&mut v, true);
        let ok = json!({"logged_in":true,"user":{"display":"演示账户"}});
        a.complete(&mut v, Site::Douyin, "douyin_login_probe", &ok)
            .unwrap();
        assert!(!a.dy.logged);
        assert_eq!(v.requests.last().unwrap().api, "douyin_login_hide");
        a.sign_in(&mut v);
        a.complete(&mut v, Site::Douyin, "douyin_login_probe", &ok)
            .unwrap();
        assert!(a.dy.logged && a.dy_login.is_none());
        assert_eq!(v.requests.last().unwrap().api, "douyin_release");
        assert!(v.ops.contains(&json!(["timer", "pollDyLogin", 0])));
    }
    #[test]
    fn verified_douyin_session_returns_immediately_and_manual_probe_keeps_form() {
        let mut a = Accounts::default();
        let mut v = View::default();
        a.sign_in(&mut v);
        a.complete(
            &mut v,
            Site::Douyin,
            "douyin_login_interactive",
            &json!({"logged_in":true,"user":{"display":"本地测试"}}),
        )
        .unwrap();
        assert!(a.dy.logged && a.dy_login.is_none());
        assert!(v.effects.is_empty());
        assert_eq!(v.requests.len(), 1);
        let mut a = Accounts::default();
        let mut v = View::default();
        a.check_login(&mut v, true);
        assert_eq!(v.requests[0].params["manual"], true);
        a.complete(
            &mut v,
            Site::Douyin,
            "douyin_login_probe",
            &json!({"manual":true,"logged_in":false}),
        )
        .unwrap();
        assert!(a.dy_login.is_some() && !a.dy.logged);
        assert_eq!(v.effects[0].name, "loginHint");
        assert_eq!(v.requests.len(), 1);
        assert!(a.fail(&mut v, "dyCheck", "test"));
        assert_eq!(v.effects.last().unwrap().name, "loginHint");
        assert!(a.dy_login.is_some());
        a.web_closed(&mut v, false);
        assert!(a.dy_login.is_none());
    }
    #[test]
    fn douyin_retry_keeps_the_folder_and_only_retries_the_failed_page() {
        let mut a = Accounts::default();
        let mut v = View::default();
        a.dy = Feed {
            logged: true,
            tab: "collections".into(),
            folder: Some(json!({"title":"放映室","collects_id":"7312345678901234567"})),
            ..Default::default()
        };
        a.dy.request(&mut v, Site::Douyin, false);
        assert!(!v.requests[0]
            .params
            .as_object()
            .unwrap()
            .contains_key("count"));
        assert!(a.fail(&mut v, "dyList", "暂时无法读取"));
        assert!(v.ops.contains(&json!(["text", "dyMoreBtn", "重新加载"])));
        a.dy.next_or_retry(&mut v).unwrap();
        assert_eq!(v.requests[0].params, v.requests[1].params);
        let first =
            json!({"items":[{"aweme_id":"123","title":"雨后"}],"cursor":70,"has_more":true});
        a.dy.show(&mut v, Site::Douyin, &first);
        a.dy.next_or_retry(&mut v).unwrap();
        v.ops.clear();
        assert!(a.fail(&mut v, "dyList", "网络已断开"));
        assert_eq!(a.dy.items.len(), 1);
        assert!(!v.ops.iter().any(|op| op[1] == "dyAcctList"));
        assert!(v
            .ops
            .contains(&json!(["text", "dyMoreBtn", "重试加载下一页"])));
        a.dy.next_or_retry(&mut v).unwrap();
        assert_eq!(v.requests[2].params, v.requests[3].params);
        assert_eq!(v.requests[3].params["cursor"], 70);
        assert_eq!(v.requests[3].params["collects_id"], "7312345678901234567");
        a.dy.show(
            &mut v,
            Site::Douyin,
            &json!({"items":[{"aweme_id":"123"},{"aweme_id":"456","title":"雪天"}]}),
        );
        assert_eq!(a.dy.items.len(), 2);
        assert_eq!(a.dy.items[0]["title"], "雨后");
        assert!(a.dy.next_or_retry(&mut v).is_err());
        a.user(&mut v, Site::Douyin, false, "");
        assert!(a.dy.items.is_empty());
        assert!(a.dy.next_or_retry(&mut v).is_err());
    }
    #[test]
    fn folder_cursor_stops_on_duplicate_and_id_keeps_precision() {
        let mut v = View::default();
        let mut feed = Feed {
            logged: true,
            tab: "collections".into(),
            folder: Some(json!({"title":"test","collects_id":"9007199254740995"})),
            ..Default::default()
        };
        feed.request(&mut v, Site::Douyin, false);
        assert_eq!(v.requests[0].params["collects_id"], "9007199254740995");
        assert_eq!(v.requests[0].params["kind"], "collection_items");
        let data = json!({"items":[{"title":"a"}],"has_more":true,"cursor":1});
        feed.show(&mut v, Site::Douyin, &data);
        assert!(feed.more);
        feed.show(&mut v, Site::Douyin, &data);
        assert!(!feed.more);
    }
}
