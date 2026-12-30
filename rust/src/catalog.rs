//! 音乐目录模块：四平台公开元数据搜索、歌单列表、平台摘要与同名版本。
//!
//! 仅覆盖正常用户可见的元数据查询，不包含音频直链解析、下载、歌词或播放。

mod http;
mod model;
pub use model::record_playback;
pub(crate) use model::trial_flag;
pub(crate) use model::PLATFORM_KEYS;
pub(crate) use model::TRIAL_MIN_SEC;
mod playlist;
pub use playlist::detect_platform;
mod qq;
mod search;
mod trials;
mod versions;
pub(crate) use versions::playback_alternatives;

use anyhow::anyhow;
#[cfg(test)]
use reqwest::blocking::Client;

/// 统一入口：对应旧 bridge 的 `search_music` / `music_platforms` /
/// `music_playlist` / `music_versions` 四个 action，返回其 data（不含外层 ok）。
pub fn request(
    client: &reqwest::blocking::Client,
    action: &str,
    req: &serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    match action {
        "search_music" => search::handle_search(client, req),
        "music_platforms" => Ok(serde_json::json!({
            "items": model::platform_summary(),
        })),
        "music_playlist" => playlist::handle_playlist(client, req),
        "music_versions" => versions::handle_versions(client, req),
        other => Err(anyhow!("未知的音乐目录操作：{}", other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn 平台摘要保持四平台顺序与中文名() {
        let client = Client::builder().build().expect("测试客户端构建失败");
        let data = request(&client, "music_platforms", &json!({})).unwrap();
        let items = data["items"].as_array().unwrap();
        assert_eq!(items.len(), 4);
        assert_eq!(items[0]["key"], "netease");
        assert_eq!(items[0]["name"], "网易云");
        assert_eq!(items[1]["key"], "kugou");
        assert_eq!(items[2]["key"], "kuwo");
        assert_eq!(items[3]["key"], "qq");
        assert_eq!(items[3]["name"], "QQ音乐");
        for item in items {
            assert_eq!(item["can_download"], true);
        }
    }

    #[test]
    fn 未知操作与空输入在联网前失败() {
        let client = Client::builder().build().expect("测试客户端构建失败");
        let err = request(&client, "download_music", &json!({})).unwrap_err();
        assert!(err.to_string().contains("未知的音乐目录操作"));

        let err = request(&client, "search_music", &json!({"keyword": ""})).unwrap_err();
        assert!(err.to_string().contains("请输入歌名"));

        let err = request(&client, "music_playlist", &json!({"text": ""})).unwrap_err();
        assert!(err.to_string().contains("请粘贴歌单链接"));

        let err = request(&client, "music_versions", &json!({})).unwrap_err();
        assert!(err.to_string().contains("缺少歌名"));
    }

    #[test]
    fn 未知平台搜索保留_errors_且不崩溃() {
        let client = Client::builder().build().expect("测试客户端构建失败");
        let data = request(
            &client,
            "search_music",
            &json!({"keyword": "晴天", "platforms": ["migu"], "limit": 5}),
        )
        .unwrap();
        assert_eq!(data["count"], 0);
        assert!(data["errors"]["migu"]
            .as_str()
            .unwrap_or("")
            .contains("不支持的平台"));
        assert_eq!(data["prefetching"], false);
    }
}
