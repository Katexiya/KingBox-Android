use super::view::*;
use crate::{
    engine::Engine,
    net::{rows, string},
};
use anyhow::{bail, ensure, Result};
use serde_json::{json, Value};
use std::path::Path;

const THEMES: [(&str, &str, &str, &str, &str); 8] = [
    ("indigo", "海蓝", "默认", "#cdeaff", "#195dc5"),
    ("forest", "松绿", "", "#d4f0e2", "#12684f"),
    ("amber", "琥珀", "", "#ffedbb", "#955000"),
    ("violet", "紫罗兰", "", "#e1daff", "#6643bd"),
    ("teal", "青碧", "", "#bdeaeb", "#006f73"),
    ("rose", "绯樱", "", "#f9dcea", "#af385e"),
    ("graphite", "石墨", "", "#d9e2ef", "#354452"),
    ("sand", "陶土", "", "#f6dfcf", "#9b4727"),
];
const ART: &str = "kb.ui.art";
const ARTWORK: [(&str, &str); 3] = [("shore", "山海"), ("press", "印刷"), ("silk", "流光")];
const THEME: &str = "kb.ui.theme";
const NIGHT: &str = "kb.ui.night";
const PAGES: &[&str] = &[
    "download",
    "music",
    "history",
    "settings",
    "settings-ui",
    "settings-account",
    "settings-save",
    "settings-play",
    "settings-env",
];
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Environment {
    #[default]
    Unknown,
    Checking,
    Passed,
    Attention,
}
#[derive(Default)]
pub struct Shell {
    pub page: &'static str,
    // A shortcut from a tab should return to that tab, even when it links
    // directly to one of the settings sections.
    parents: Vec<&'static str>,
    environment: Environment,
    theme: usize,
    art: usize,
    night: bool,
    coexist: bool,
}
impl Shell {
    pub fn init(&mut self, v: &mut View, ev: &Value) {
        let data = &ev["storage"];
        self.art = ARTWORK
            .iter()
            .position(|a| a.0 == string(data, ART))
            .unwrap_or(0);
        self.apply_art(v);
        self.theme = THEMES
            .iter()
            .position(|t| t.0 == string(data, THEME))
            .unwrap_or(0);
        self.night = data[NIGHT] == "1";
        self.coexist = ev["coexist"] == true;
        self.apply(v);
        self.environment = Environment::Unknown;
        self.badge(v);
    }
    fn badge(&self, v: &mut View) {
        use Environment::*;
        v.text(
            "envBadge",
            match self.environment {
                Unknown => "待检测",
                Checking => "检测中",
                Passed => "通过",
                Attention => "需处理",
            },
        );
        v.class("envBadge", "ok", self.environment == Passed);
        v.class("envBadge", "bad", self.environment == Attention);
        v.disabled("envRefresh", self.environment == Checking);
    }
    pub fn check_environment(&mut self, v: &mut View) {
        if self.environment != Environment::Checking {
            self.environment = Environment::Checking;
            self.badge(v);
            v.empty("envList", "正在检测…");
            v.call("env", "check_env", json!({}), "");
        }
    }
    pub fn back(&self) -> Option<&'static str> {
        if self.page == "download" {
            None
        } else {
            self.parents.last().copied().or(Some("download"))
        }
    }
    pub fn go(&mut self, core: &Engine, v: &mut View, name: &str) -> Result<()> {
        let page = PAGES
            .iter()
            .copied()
            .find(|p| *p == name)
            .ok_or_else(|| anyhow::anyhow!("页面不存在"))?;
        if !page.starts_with("settings") {
            self.parents.clear();
        } else if let Some(index) = self.parents.iter().position(|p| *p == page) {
            self.parents.truncate(index);
        } else if !self.page.is_empty() && page != self.page {
            self.parents.push(self.page);
        }
        let entering_settings = !self.page.starts_with("settings");
        let repeat = page == self.page;
        self.page = page;
        v.attr("$body", "data-screen", page);
        v.select("page", "pages", page);
        v.select("go", "$body", page);
        v.show("gearBtn", !page.starts_with("settings"));
        if repeat {
            v.ops.push(json!(["scroll", "pages", 0]));
        }
        match page {
            "settings-ui" | "settings-play" => self.paint(v),
            "settings" | "settings-env"
                if entering_settings || self.environment == Environment::Unknown =>
            {
                self.check_environment(v)
            }
            "settings-save" => self.path(core, v)?,
            _ => (),
        }
        Ok(())
    }
    fn paint(&self, v: &mut View) {
        let items=THEMES.iter().enumerate().map(|(i,(key,name,detail,bg,ink))|{
            let ok=check(i==self.theme);
            format!(r#"<button class="set-row" data-action="setTheme" data-arg="{key}" aria-pressed="{}"><span class="ui-sw"><i style="background:{bg}"></i><i style="background:{ink}"></i></span><span class="ui-sw-t"><span class="set-row-t">{name}</span><span class="ui-sw-s">{detail}</span></span><span class="set-check">{ok}</span></button>"#,i==self.theme)
        }).collect::<String>();
        v.html("uiStyleList", items);
        for (key, on) in [("uiNight", self.night), ("uiCoexist", self.coexist)] {
            v.on(&format!("{key}Row"), on);
            v.text(&format!("{key}Hint"), if on { "开" } else { "关" });
            v.attr(
                &format!("{key}Row"),
                "aria-pressed",
                if on { "true" } else { "false" },
            );
        }
    }
    fn apply_art(&self, v: &mut View) {
        let (key, label) = ARTWORK[self.art];
        v.attr("$html", "data-art", key);
        v.select("arg", "uiArtList", key);
        v.text("artName", label);
        v.store(ART, key);
    }
    fn apply(&self, v: &mut View) {
        let theme = THEMES[self.theme].0;
        v.attr("$html", "data-theme", theme);
        v.attr("$html", "data-night", if self.night { "1" } else { "0" });
        v.attr(
            "nightBtn",
            "aria-label",
            if self.night {
                "切换到浅色模式"
            } else {
                "切换到深色模式"
            },
        );
        v.store(THEME, theme);
        v.store(NIGHT, if self.night { "1" } else { "0" });
        v.ops.push(json!(["systemBars"]));
        self.paint(v);
    }
    fn path(&self, core: &Engine, v: &mut View) -> Result<()> {
        let config = core.settings.public()?;
        let dir = string(&config, "download_dir");
        let destination = core.settings.destination(core.host.as_ref())?;
        let custom = !dir.is_empty() || destination["kind"] == "tree";
        let p = if custom {
            Path::new(dir)
        } else {
            &core.default_dir
        };
        v.text(
            "savePathName",
            if custom {
                "自定义目录"
            } else {
                "默认下载目录"
            },
        );
        let label = string(&destination, "label");
        v.text(
            "savePath",
            if label.is_empty() {
                p.display().to_string()
            } else {
                label.into()
            },
        );
        v.show("savePathClear", custom);
        v.show("savePathNoteDef", !custom);
        v.show("savePathNoteCustom", custom);
        Ok(())
    }
    pub fn select_dir(&mut self, core: &Engine, v: &mut View, path: &str) -> Result<()> {
        if path.starts_with("content://") {
            let info = core.host.invoke("treeInfo", &json!({"uri":path}))?;
            core.settings.select_tree(path, string(&info, "label"))?;
        } else {
            core.settings
                .update(&json!({"download_dir":path,"music_output_dir":""}))?;
        }
        // A new generation supersedes any check of the previous directory.
        self.environment = Environment::Unknown;
        self.check_environment(v);
        self.path(core, v)?;
        v.toast(if path.is_empty() {
            "已恢复默认位置"
        } else {
            "已更改保存目录"
        });
        Ok(())
    }
    pub fn event(&mut self, core: &Engine, v: &mut View, name: &str, arg: &str) -> Result<bool> {
        match name {
            "toggleNight" => {
                self.night = !self.night;
                self.apply(v);
            }
            "toggleCoexist" => {
                let on = !self.coexist;
                let result = core.host.invoke("coexist", &json!({"enabled":on}))?;
                ensure!(result["enabled"] == on, "系统未能修改音频共存设置");
                self.coexist = on;
                self.paint(v);
            }
            "setArt" => {
                self.art = ARTWORK
                    .iter()
                    .position(|item| item.0 == arg)
                    .ok_or_else(|| anyhow::anyhow!("插画不可用"))?;
                self.apply_art(v);
            }
            "setTheme" => {
                let Some(i) = THEMES.iter().position(|t| t.0 == arg) else {
                    bail!("主题不可用")
                };
                self.theme = i;
                self.apply(v);
            }
            "clearSavePath" => self.select_dir(core, v, "")?,
            "pickSavePath" => v.effect("pickDir", json!({})),
            "checkEnv" => self.check_environment(v),
            "openCreatorDouyin" => v.effect(
                "openDouyinProfile",
                json!({
                    "uid": "3872910103299848",
                    "secUid": "MS4wLjABAAAAPvBobpGKLf1LXBbElAifKV4jRJeQKt6o_xFjb2gk8ypNTrWXiHkFtdto_-ZngvX9",
                }),
            ),
            _ => return Ok(false),
        }
        Ok(true)
    }
    pub fn environment(&mut self, v: &mut View, data: &Value) {
        let items = rows(&data["items"]);
        let complete = ["media", "destination"]
            .iter()
            .all(|key| items.iter().any(|item| item["id"] == *key));
        self.environment = if complete && items.iter().all(|item| item["ok"] == true) {
            Environment::Passed
        } else {
            Environment::Attention
        };
        self.badge(v);
        if !complete {
            v.empty("envList", "检测未完成，请重新检测");
            return;
        }
        let mut list = String::new();
        for item in items {
            let (badge, label) = if item["ok"] == true {
                ("ok", "正常")
            } else {
                ("fail", "异常")
            };
            list += &format!(
                r#"<div class="item"><div class="main"><div class="title">{}</div><div class="meta kb-path">{}</div></div><span class="task-tag t-{badge}">{label}</span></div>"#,
                esc(string(item, "name")),
                esc(if item["ok"] == true {
                    string(item, "detail")
                } else if item["id"] == "destination" {
                    "请重新选择保存位置"
                } else {
                    "请确认应用是否安装完整"
                })
            );
        }
        v.html("envList", list);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_badge_never_reports_an_incomplete_or_failed_check_as_passed() {
        let mut s = Shell::default();
        let mut v = View::default();
        s.check_environment(&mut v);
        s.check_environment(&mut v);
        assert_eq!(v.requests.len(), 1);
        assert!(v.requests[0].message.is_empty());
        for items in [
            json!(null),
            json!([]),
            json!([{"id":"media","ok":true}]),
            json!([{"id":"media","ok":true},{"id":"destination","ok":false,"detail":"secret path"}]),
        ] {
            v.ops.clear();
            s.environment(&mut v, &json!({"items":items}));
            assert!(v.ops.contains(&json!(["text", "envBadge", "需处理"])));
            assert!(!json!(v.ops).to_string().contains("secret path"));
        }
        s.check_environment(&mut v);
        s.environment(
            &mut v,
            &json!({"items":[{"id":"destination","ok":true},{"id":"media","ok":true}]}),
        );
        assert!(v.ops.contains(&json!(["text", "envBadge", "通过"])));
        assert!(v.ops.contains(&json!(["class", "envBadge", "ok", true])));
        assert!(v.ops.contains(&json!(["disabled", "envRefresh", false])));
    }
    #[test]
    fn settings_sections_back_to_original_tab_and_persist_theme() {
        let tmp = tempfile::tempdir().unwrap();
        let core = Engine::open(
            tmp.path(),
            tmp.path().to_owned(),
            tmp.path().join("none"),
            std::sync::Arc::new(crate::platform::test::Offline),
        )
        .unwrap();
        let mut state = Shell::default();
        let mut view = View::default();
        state.init(
            &mut view,
            &json!({"storage":{"kb.ui.theme":"forest","kb.ui.night":"1"}}),
        );
        assert_eq!(state.theme, 1);
        assert!(view
            .ops
            .contains(&json!(["attr", "$html", "data-art", "shore"])));
        for (key, _) in ARTWORK {
            state.event(&core, &mut view, "setArt", key).unwrap();
            assert!(view.ops.contains(&json!(["store", ART, key])));
            assert!(view
                .ops
                .contains(&json!(["select", "uiArtList", "arg", key])));
        }
        assert!(state
            .event(&core, &mut view, "setArt", "../unknown")
            .is_err());
        state.init(
            &mut view,
            &json!({"storage":{"kb.ui.art":"press","kb.ui.theme":"forest","kb.ui.night":"1"}}),
        );
        assert_eq!(state.art, 1);
        assert!(state.night);
        state.go(&core, &mut view, "music").unwrap();
        state.go(&core, &mut view, "settings").unwrap();
        state.go(&core, &mut view, "settings-play").unwrap();
        assert_eq!(state.back(), Some("settings"));
        state.go(&core, &mut view, "settings").unwrap();
        assert_eq!(state.back(), Some("music"));
        state.go(&core, &mut view, "history").unwrap();
        state.go(&core, &mut view, "settings-save").unwrap();
        assert_eq!(state.back(), Some("history"));
        state.go(&core, &mut view, "history").unwrap();
        assert_eq!(state.back(), Some("download"));
        state.go(&core, &mut view, "download").unwrap();
        assert_eq!(state.back(), None);
        assert!(state.go(&core, &mut view, "unknown").is_err());
        assert!(state
            .event(&core, &mut view, "setTheme", "invalid")
            .is_err());
        assert!(state.event(&core, &mut view, "toggleCoexist", "").is_err());
        assert!(!state.coexist);
        view.effects.clear();
        assert!(state
            .event(&core, &mut view, "openCreatorDouyin", "")
            .unwrap());
        assert_eq!(view.effects.len(), 1);
        assert_eq!(view.effects[0].name, "openDouyinProfile");
        assert_eq!(
            view.effects[0].args,
            json!({
                "uid": "3872910103299848",
                "secUid": "MS4wLjABAAAAPvBobpGKLf1LXBbElAifKV4jRJeQKt6o_xFjb2gk8ypNTrWXiHkFtdto_-ZngvX9",
            })
        );
    }
}
