//! Declarative DOM changes. Only fixed operation names reach the WebView.
//! Dynamic data is text or escaped markup, never an executable expression.
use crate::net::{self, string};
use anyhow::{Context, Result};
use serde_json::{json, Value};

/// Allow only local input guidance through verbatim. Remote bodies, platform
/// exceptions, URLs and paths must never reach an error label or snackbar.
pub fn hint<'a>(slot: &str, detail: &'a str) -> &'a str {
    if slot == "preview" {
        return match detail {
            "media-format" => "设备不支持这个音频格式",
            "平台未提供可识别的音频格式" => "无法识别音频格式",
            "media-network" | "网络请求失败" | "读取服务器响应失败" => {
                "连接中断，点播放重试"
            }
            "media-timeout" => "连接超时，点播放重试",
            "该音源需要在平台客户端内播放" => "请在原平台播放",
            "平台没有接受音源请求" => "请前往原平台播放",
            "平台未授予该版本播放权限"
            | "平台拒绝了该次请求，请在官方页面确认权限"
            | "服务器返回 HTTP 401"
            | "服务器返回 HTTP 403" => "请在原平台确认播放权限",
            "该版本暂不可用，请查看平台页面或其他版本"
            | "平台暂未返回可用的音源"
            | "QQ 音乐未提供可播放版本，请在官方页面查看" => {
                "平台未提供播放地址"
            }
            "平台返回的数据格式有误，请检查网络或登录状态" => {
                "无法读取音源信息"
            }
            "链接域名或协议与平台不匹配" | "不支持的播放来源" | "QQ 音乐未提供安全的播放地址" => {
                "无法确认音源地址"
            }
            _ => "这个版本暂时无法播放",
        };
    }
    match detail {
        "抖音登录已失效" if slot == "dyList" => {
            return "抖音登录已过期，请在账号管理中重新登录"
        }
        "请在抖音确认访问权限" if slot == "dyList" => {
            return "请在抖音确认能否查看此列表"
        }
        "请粘贴视频链接或输入 BV 号"
        | "请输入歌名、歌手或歌单链接"
        | "没有识别到歌单，请粘贴平台的歌单分享链接"
        | "请先选择记录"
        | "请选择画质"
        | "请选择音质"
        | "请选择下载音质"
        | "请先解析链接"
        | "该分 P 不存在"
        | "请等待分 P 解析完成"
        | "请先选择要下载的歌曲"
        | "这个版本暂未开放完整下载"
        | "文件已移动或删除"
        | "未选择保存目录"
        | "请先选择一首歌"
        | "请选择当前平台的歌曲"
        | "没有更多内容"
        | "暂时忙不过来，请稍后再试" => return detail,
        _ => {}
    }
    if detail.contains("过长") || detail.contains("太长") {
        return "内容太长，请缩短关键词或只粘贴链接";
    }
    if detail.contains("登录") || detail.contains("未授权") {
        return "请登录相应平台后再试";
    }
    if detail.contains("空间不足") || detail.contains("No space left") {
        return "存储空间不足，请清理后重试";
    }
    if detail.contains("Permission denied") || detail.contains("目录授权") {
        return "请在设置中重新选择保存位置";
    }
    if slot == "task" {
        if detail.contains("未授予该版本播放权限")
            || detail.contains("未授予此版本下载权限")
            || detail.contains("仅供试听或不可下载")
        {
            return "该版本未开放下载，可换版本";
        }
        if detail.contains("没有找到音频轨道") || detail.contains("没有可提取的音轨")
        {
            return "这个视频没有可提取的音轨";
        }
        if detail.contains("分段音轨") || detail.contains("分段音频") {
            return "分段音轨不完整，未保存音频";
        }
        if detail.contains("提取音频失败") || detail.contains("未能提取有效音轨") {
            return "无法提取音频，请检查视频格式";
        }
        if detail.contains("没有开放下载权限") {
            return "此作品没有开放下载权限";
        }
    }
    match slot {
        "catalog" => "请检查网络或歌单链接后重试",
        "versions" => "暂时找不到可用版本，请稍后再试",
        "input" => "请粘贴哔哩哔哩或抖音分享链接",
        "detail" => "暂时无法读取视频，请检查链接或稍后再试",
        "files" => "请检查文件和保存位置后重试",
        "task" => "下载未完成，可稍后重试",
        "share" => "暂时无法准备分享，请检查音源和存储空间",
        "queue" | "batch" => "暂时无法加入下载，请稍后再试",
        "qr" => "暂时无法连接哔哩哔哩",
        "dyLogin" | "dyAccount" => "暂时无法确认登录，请重试",
        "dyList" => "暂时没能加载抖音内容，请重试",
        "biliList" => "暂时无法读取列表，请稍后再试",
        "notice" if detail.contains("未能保存到所选目录") => {
            "未能导出，文件已保留在应用内"
        }
        "notice" if detail.contains("历史记录") => "文件已保存，历史记录未同步",
        "notice" if detail.contains("媒体库") => "文件已保存，系统媒体库尚未刷新",
        "notice" if detail.contains("通知") => "请在下载历史中查看进度",
        "notice" => "下载状态尚未同步，请稍后查看",
        _ => "暂时无法完成，请稍后重试",
    }
}

#[derive(Default)]
pub struct View {
    pub tab_revision: Option<u64>,
    pub ops: Vec<Value>,
    pub effects: Vec<Effect>,
    pub requests: Vec<Request>,
    pub cancel: Vec<&'static str>,
}
pub struct Effect {
    pub name: &'static str,
    pub args: Value,
}
pub struct Request {
    pub slot: &'static str,
    pub api: &'static str,
    pub params: Value,
    pub message: &'static str,
}
impl View {
    pub fn text(&mut self, id: &str, value: impl ToString) {
        self.ops.push(json!(["text", id, value.to_string()]));
    }
    pub fn html(&mut self, id: &str, value: impl ToString) {
        self.ops.push(json!(["html", id, value.to_string()]));
    }
    pub fn class(&mut self, id: &str, k: &str, v: bool) {
        self.ops.push(json!(["class", id, k, v]));
    }
    pub fn on(&mut self, id: &str, v: bool) {
        self.class(id, "on", v)
    }
    pub fn show(&mut self, id: &str, v: bool) {
        self.ops.push(json!(["show", id, v]));
    }
    pub fn attr(&mut self, id: &str, k: &str, value: &str) {
        self.ops.push(json!(["attr", id, k, value]));
    }
    pub fn image(&mut self, id: &str, src: &str) {
        self.attr(id, "src", &image_url(src))
    }
    pub fn value(&mut self, id: &str, value: impl ToString) {
        self.ops.push(json!(["value", id, value.to_string()]));
    }
    pub fn checked(&mut self, id: &str, v: bool) {
        self.ops.push(json!(["checked", id, v]));
    }
    pub fn disabled(&mut self, id: &str, v: bool) {
        self.ops.push(json!(["disabled", id, v]));
    }
    pub fn style(&mut self, id: &str, prop: &str, value: &str) {
        self.ops.push(json!(["style", id, prop, value]));
    }
    pub fn select(&mut self, attr: &str, group: &str, value: &str) {
        self.ops.push(json!(["select", group, attr, value]));
    }
    pub fn focus(&mut self, id: &str) {
        self.ops.push(json!(["focus", id]));
    }
    pub fn toast(&mut self, msg: impl ToString) {
        self.ops.push(json!(["toast", msg.to_string()]));
    }
    pub fn timer(&mut self, key: &str, ms: u64) {
        self.ops.push(json!(["timer", key, ms]));
    }
    pub fn store(&mut self, key: &str, val: &str) {
        self.ops.push(json!(["store", key, val]));
    }
    pub fn effect(&mut self, name: &'static str, args: Value) {
        self.effects.push(Effect { name, args });
    }
    pub fn call(
        &mut self,
        slot: &'static str,
        api: &'static str,
        params: Value,
        message: &'static str,
    ) {
        self.requests.push(Request {
            slot,
            api,
            params,
            message,
        });
    }
    pub fn invalidate(&mut self, slot: &'static str) {
        self.cancel.push(slot);
    }
    pub fn empty(&mut self, id: &str, msg: &str) {
        self.html(id, format!(r#"<div class="empty">{}</div>"#, esc(msg)));
    }
    pub fn confirm(&mut self, title: &str, note: &str, action: &str) {
        self.text("cfmTitle", title);
        self.text("cfmNote", note);
        self.text("cfmYes", action);
        self.on("cfmSheet", true);
    }
    pub fn ask(&mut self, title: &str, note: &str, items: &[(&str, &str)]) {
        self.text("askTitle", title);
        self.text("askNote", note);
        self.html(
            "askList",
            items
                .iter()
                .map(|(code, label)| button("choice", code, label, "btn ghost"))
                .collect::<String>(),
        );
        self.on("askSheet", true);
    }
}
pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
pub fn image_url(s: &str) -> String {
    let mut src = s.trim().to_owned();
    if src.starts_with("//") {
        src.insert_str(0, "https:");
    }
    if src.starts_with("http://") {
        src.replace_range(0..4, "https");
    }
    match crate::transfer::valid_url(&src) {
        Ok(u) if u.scheme() == "https" => u.into(),
        _ => String::new(),
    }
}
pub fn val(v: &Value) -> String {
    crate::history::id_text(v)
}
pub fn idx<'a>(rows: &'a [Value], arg: &str) -> Result<&'a Value> {
    rows.get(arg.parse::<usize>().context("条目编号无效")?)
        .context("列表已更新，请重新选择")
}
pub fn field<'a>(event: &'a Value, id: &str) -> &'a str {
    string(&event["fields"], id)
}
pub fn button(action: &str, arg: &str, label: &str, css: &str) -> String {
    format!(
        r#"<button type="button" class="{}" data-action="{}" data-arg="{}">{}</button>"#,
        esc(css),
        esc(action),
        esc(arg),
        esc(label)
    )
}
pub fn option(id: &str, label: &str) -> String {
    format!(r#"<option value="{}">{}</option>"#, esc(id), esc(label))
}
pub fn join(parts: &[&str]) -> String {
    parts
        .iter()
        .copied()
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}
pub fn icon(name: &str) -> String {
    format!(
        r##"<svg aria-hidden="true" class="ico"><use href="#i-{}"/></svg>"##,
        esc(name)
    )
}
pub fn check(on: bool) -> &'static str {
    if on {
        r#"<span class="ico"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m5 12 4 4L19 6"/></svg></span>"#
    } else {
        ""
    }
}
pub fn cover(v: &Value) -> String {
    let src = image_url(net::string(v, "cover"));
    if src.is_empty() {
        return String::new();
    }
    format!(
        r#"<img src="{}" class="thumb" loading="lazy" alt="" referrerpolicy="no-referrer">"#,
        esc(&src)
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_failures_expose_only_useful_reasons() {
        assert!(hint("preview", "media-timeout").contains("超时"));
        assert!(hint("preview", "media-network").contains("重试"));
        assert!(hint("preview", "media-format").contains("格式"));
        assert!(hint("preview", "服务器返回 HTTP 403").contains("权限"));
        assert_eq!(
            hint("preview", "登录错误 https://example.invalid/?token=x"),
            "这个版本暂时无法播放"
        );
    }
    #[test]
    fn untrusted_metadata_cannot_become_handlers_or_local_paths() {
        let s = button("tap", "\"><img src=x>", "<script>bad</script>", "btn");
        assert!(!s.contains("<img"));
        assert!(!s.contains("<script"));
        assert_eq!(image_url("file:///data/data"), "");
        assert_eq!(image_url("javascript:bad()"), "");
        assert_eq!(image_url("https://a:b@example.org"), "");
        assert_eq!(image_url("//example.org/a"), "https://example.org/a");
        assert_eq!(image_url("http://example.org/a"), "https://example.org/a");
    }
}
