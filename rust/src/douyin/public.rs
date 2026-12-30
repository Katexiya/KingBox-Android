//! Read only the preview of a public, user-shared post. This branch never
//! constructs a Work or a download plan and never forwards session headers.
use super::*;
use std::time::Duration;

const PAGE_LIMIT: usize = 2 * 1024 * 1024;

pub(super) fn preview(c: &Client, id: &str) -> Result<Value> {
    let url = format!("https://www.iesdouyin.com/share/video/{id}/");
    let bytes = net::read_response(
        net::send(c.get(url).timeout(Duration::from_secs(7)))?,
        PAGE_LIMIT,
    )?;
    metadata(std::str::from_utf8(&bytes)?, id)
}

fn metadata(html: &str, id: &str) -> Result<Value> {
    let (_, payload) = html
        .split_once("window._ROUTER_DATA")
        .context("未提供公开预览")?;
    let payload = payload
        .trim_start()
        .strip_prefix('=')
        .context("公开作品信息格式有误")?;
    // Deserialize a single JSON object. Never execute page scripts.
    let mut objects = serde_json::Deserializer::from_str(payload).into_iter::<Value>();
    let data = objects.next().context("未提供作品资料")??;
    let feed = &data["loaderData"]["video_(id)/page"]["videoInfoRes"];
    ensure!(feed["status_code"] == 0, "作品暂时不可见");
    let post = rows(&feed["item_list"])
        .iter()
        .find(|r| id_text(&r["aweme_id"]) == id)
        .context("公开预览与分享的作品不一致")?;
    let risk = &post["risk_infos"];
    ensure!(
        risk["warn"] == false
            && risk["reflow_unplayable"] == 0
            && int(&post["status"]["private_status"]) == 0
            && int(&post["private_status"]) == 0
            && post["status"]["is_delete"] != true
            && post["status"]["allow_share"] != false,
        "请在抖音内查看作品"
    );
    let images = rows(&post["images"]).len();
    let duration = int(&post["video"]["duration"]);
    let title = string(post, "desc").chars().take(512).collect::<String>();
    let name = string(&post["author"], "nickname")
        .chars()
        .take(96)
        .collect::<String>();
    ensure!(!title.is_empty() || !name.is_empty(), "未收到公开信息");
    Ok(
        json!({"preview_only":true, "aweme_id":id,"title":title,"author":name,
        "cover":cover(post),"images":images,"kind":if images>0 {"图集"} else {"视频"},
        "duration":if duration>0 {display_time(duration/1000)} else {String::new()}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn page(item: Value) -> String {
        let data = json!({"loaderData":{"video_(id)/page":{"videoInfoRes":{"status_code":0,"item_list":[item]}}}});
        format!("<script>window._ROUTER_DATA = {data};</script>ignored")
    }
    #[test]
    fn guest_preview_never_supplies_download_urls_or_unverified_items() {
        let id = "7500000000000000000";
        let item = json!({"aweme_id":id,"desc":"示例","author":{"nickname":"作者"},
            "risk_infos":{"warn":false,"reflow_unplayable":0},
            "video":{"duration":58001,"play_addr":{"url_list":["https://example.org/private"]}}});
        let summary = metadata(&page(item.clone()), id).unwrap();
        assert_eq!(summary["title"], "示例");
        assert_eq!(summary["duration"], "00:58");
        assert_eq!(summary["preview_only"], true);
        assert!(summary.get("options").is_none() && !summary.to_string().contains("private"));
        assert!(metadata(&page(item.clone()), "7200000000000000000").is_err());
        for restriction in [
            json!({"risk_infos":{"warn":true,"reflow_unplayable":0}}),
            json!({"risk_infos":{"warn":false,"reflow_unplayable":1}}),
            json!({"status":{"allow_share":false}}),
            json!({"status":{"private_status":1}}),
            json!({"status":{"is_delete":true}}),
            json!({"risk_infos":null}),
        ] {
            let mut blocked = item.clone();
            blocked
                .as_object_mut()
                .unwrap()
                .extend(restriction.as_object().unwrap().clone());
            assert!(metadata(&page(blocked), id).is_err());
        }
        assert!(metadata("window._ROUTER_DATA=()=>{}", id).is_err());
    }
    #[test]
    #[ignore = "Requires a public Douyin URL in KINGBOX_PUBLIC_LINK. No account or media requests."]
    fn live_public_metadata() {
        let c = net::client().unwrap();
        let link = std::env::var("KINGBOX_PUBLIC_LINK").unwrap();
        let id = resolve(&c, &link).unwrap();
        let result = preview(&c, &id).unwrap();
        assert_eq!(result["aweme_id"], id);
        assert!(result["title"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(result["preview_only"], true);
    }
}
