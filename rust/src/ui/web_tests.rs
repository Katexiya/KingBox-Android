//! Check Rust-rendered views against the exact assets shipped to WebView.
//! No network or playback is required. All rows here are temporary test data.
use super::{
    accounts::Accounts, library::Library, player::Player, shell::Shell, video::Video, view::View,
};
use crate::{engine::Engine, platform::test::Offline};
use regex::Regex;
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::Arc};
const PAGE: &str = include_str!("../../../app/src/main/assets/web/index.html");

fn check(ops: &[Value], ids: &BTreeSet<&str>) {
    for op in ops {
        if matches!(
            op[0].as_str(),
            Some("store" | "systemBars" | "toast" | "timer" | "ready")
        ) {
            continue;
        }
        let name = op[1].as_str().unwrap();
        assert!(
            matches!(name, "$html" | "$body") || ids.contains(name),
            "missing DOM target {name} for {op}"
        );
    }
}
#[test]
fn controls_and_generated_markup_use_existing_targets() {
    let attrs = Regex::new(r#"\bid="([^"]+)""#).unwrap();
    let ids: BTreeSet<_> = attrs
        .captures_iter(PAGE)
        .map(|c| c.get(1).unwrap().as_str())
        .collect();
    assert_eq!(
        ids.len(),
        attrs.find_iter(PAGE).count(),
        "duplicate static id"
    );
    for a in
        Regex::new(r##"(?:data-fields|data-fallback|aria-controls|aria-labelledby|aria-describedby)="?([^"]+)""##)
            .unwrap()
            .captures_iter(PAGE)
    {
        for key in a[1].split_whitespace() {
            assert!(ids.contains(key), "bad field or label {key}");
        }
    }
    let icons = Regex::new(r##"<use href="#([^"]+)""##).unwrap();
    for item in icons.captures_iter(PAGE) {
        assert!(ids.contains(&item[1]), "bad icon {}", &item[1]);
    }
    let tmp = tempfile::tempdir().unwrap();
    let core = Engine::open(
        tmp.path(),
        tmp.path().to_owned(),
        tmp.path().join("tool"),
        Arc::new(Offline),
    )
    .unwrap();
    let mut shell = Shell::default();
    let mut lib = Library::default();
    let mut video = Video::default();
    let mut player = Player::default();
    let mut account = Accounts::default();
    let mut views = serde_json::Map::new();
    let mut v = View::default();
    let mut capture = |name: &str, v: &mut View| {
        check(&v.ops, &ids);
        for op in &v.ops {
            if op[0] == "html" {
                let html = op[2].as_str().unwrap();
                for item in icons.captures_iter(html) {
                    assert!(ids.contains(&item[1]));
                }
                assert!(!html.contains("<script>"));
            }
        }
        views.insert(name.to_owned(), Value::Array(std::mem::take(&mut v.ops)));
    };
    shell.init(&mut v, &json!({}));
    lib.init(&core, &mut v).unwrap();
    player.init(&mut v, &json!({}));
    account.init(&core, &mut v).unwrap();
    shell.go(&core, &mut v, "download").unwrap();
    v.ops.push(json!(["ready"]));
    capture("home", &mut v);
    video.share(&mut v, "BV1xx411c7mD").unwrap();
    video.resolved(&mut v,"bili_bv_info",&json!({}),json!({
        "title":"海边的灯塔与夏日风景","author":"示例作者","bvid":"BV1xx411c7mD","duration":"04:21","pnum":1,
        "audio_separate":true,
        "pages":[{"title":"海边的灯塔","index":1},{"title":"日落","index":2}],
        "qualities":[{"id":"80","label":"1080P","codec":"AVC","size":"78 MB"}]
    })).unwrap();
    capture("bili", &mut v);
    video
        .event(&mut v, "videoOutput", &json!({"arg":"audio"}))
        .unwrap();
    capture("bili-audio", &mut v);
    video.clear(&mut v, video.active, false);
    video.share(&mut v, "https://v.douyin.com/demo/").unwrap();
    video.resolved(&mut v, "douyin_detail", &json!({"link":"test"}),
        json!({"title":"海风吹过灯塔","author":"山海","duration":"00:35","kind":"视频","images":0,
            "options":[{"value":"best","label":"最高画质"}]})).unwrap();
    capture("douyin-video", &mut v);
    video
        .event(&mut v, "videoOutput", &json!({"arg":"audio"}))
        .unwrap();
    capture("douyin-audio", &mut v);
    video.clear(&mut v, video.active, false);
    video.share(&mut v, "https://v.douyin.com/demo/").unwrap();
    video
        .resolved(
            &mut v,
            "douyin_detail",
            &json!({"link":"test"}),
            json!({"title":"秋日小镇","images":6,
        "options":[{"value":"album","label":"原图"}]}),
        )
        .unwrap();
    capture("douyin", &mut v);
    video.dismiss(&mut v);
    shell.go(&core, &mut v, "music").unwrap();
    capture("music", &mut v);
    let tracks = json!({"items":[
        {"id":"010","platform":"kugou","platform_name":"酷狗","name":"窗外的列车","artist":"示例歌手","duration":"03:40","cover":"https://example.org/train.webp"},
        {"id":"011","platform":"netease","platform_name":"网易云","name":"海风经过","artist":"示例歌手","album":"沿岸","duration":"04:12","cover":"https://example.org/coast.webp"},
        {"id":"012","platform":"qq","platform_name":"QQ音乐","name":"山谷漫游","artist":"示例歌手","duration":"03:27","cover":"https://example.org/meadow.webp"},
        {"id":"013","platform":"kuwo","platform_name":"酷我","name":"落日之下","artist":"示例歌手","duration":"03:54","cover":"https://example.org/clock.webp","can_download":false}
    ]});
    lib.results(&mut v, "music", &tracks);
    lib.event(&mut v, "music", "musicPick", "0", &json!({}))
        .unwrap();
    capture("results", &mut v);
    player
        .event(&mut v, &mut lib, "openPlayer", "1", &json!({}))
        .unwrap();
    player
        .audio(
            &mut v,
            &json!({"epoch":1,"state":"playing","duration":252000,"position":81000}),
        )
        .unwrap();
    capture("player", &mut v);
    player
        .event(&mut v, &mut lib, "openPlayList", "", &json!({}))
        .unwrap();
    capture("queue", &mut v);
    assert!(player.dismiss(&mut v));
    player
        .event(&mut v, &mut lib, "nextTrack", "", &json!({}))
        .unwrap();
    capture("next", &mut v);
    assert!(player.dismiss(&mut v));
    capture("mini", &mut v);
    shell.go(&core, &mut v, "settings").unwrap();
    shell.go(&core, &mut v, "settings-ui").unwrap();
    capture("appearance", &mut v);
    shell.go(&core, &mut v, "settings-save").unwrap();
    capture("storage", &mut v);
    let mut files = super::files::Files::default();
    let records: Vec<_> = (0..crate::history::MAX_ITEMS)
        .map(|i| {
            json!({
                "title":format!("测试 {i} <雨> & 海岸"),"time":format!("第{}天 08:30", i/97),
                "kind":if i%2==0 {"audio"} else {"download"},"key":i.to_string(),
                "status":"ok","size":"8 MB","exists":i%3!=0,
            })
        })
        .collect();
    files
        .history_result(&mut v, json!({"items":records}))
        .unwrap();
    let packed = v.ops.iter().find(|op| op[0] == "historyRows").unwrap();
    assert_eq!(
        packed[2].as_array().unwrap().len(),
        crate::history::MAX_ITEMS
    );
    assert!(serde_json::to_vec(packed).unwrap().len() < 100_000);
    capture("history", &mut v);
    files
        .event(&core, &mut v, "history", "historyEdit", "", &json!({}))
        .unwrap();
    capture("history-edit", &mut v);
    files
        .event(&core, &mut v, "history", "histSelectAll", "all", &json!({}))
        .unwrap();
    assert_eq!(
        v.ops.iter().find(|op| op[0] == "picks").unwrap()[2]
            .as_array()
            .unwrap()
            .len(),
        crate::history::MAX_ITEMS
    );
    capture("history-all", &mut v);
    let mut jobs: Vec<_> = (0..40)
        .map(|n| {
            json!({
                "id":format!("t{n}"), "kind":"bili","kind_name":"B 站","title":format!("任务 {n}"),
                "status":"run","status_text":"进行中","pct":2.1,"can_pause":true
            })
        })
        .collect();
    files.update_live(&mut v, jobs.clone(), true);
    capture("jobs", &mut v);
    jobs[7]["pct"] = json!(47.8);
    jobs[7]["msg"] = json!("提取音频");
    jobs[7]["size_text"] = json!("12 MB");
    jobs[7]["speed_text"] = json!("3 MB/s");
    files.update_live(&mut v, jobs.clone(), false);
    assert_eq!(
        v.ops,
        [json!([
            "taskProgress",
            "taskList",
            [["t7", ["B 站 · 12 MB", "提取音频", "3 MB/s", 47]]]
        ])]
    );
    capture("jobs-tick", &mut v);
    jobs[7]["pct"] = json!(47.9);
    files.update_live(&mut v, jobs.clone(), false);
    assert!(v.ops.is_empty());
    jobs[7]["pct"] = json!(48.1);
    jobs[10]["status"] = json!("pause");
    jobs[10]["can_pause"] = json!(false);
    jobs[10]["can_resume"] = json!(true);
    files.update_live(&mut v, jobs.clone(), false);
    assert!(!v.ops.iter().any(|op| op[0] == "taskProgress"));
    assert!(v.ops.iter().any(|op| op[0] == "html"
        && op[1] == "taskList"
        && op[2].as_str().unwrap().contains("taskResume")));
    capture("jobs-paused", &mut v);
    let mut failed = Player::default();
    let mut test_lib = Library::default();
    test_lib.tracks = vec![
        json!({"id":"101","platform":"kuwo","platform_name":"酷我","name":"海风经过","artist":"示例歌手","duration":"04:12","duration_ms":252000}),
        json!({"id":"102","platform":"kugou","platform_name":"酷狗","name":"海风经过","artist":"示例歌手","duration":"04:11","duration_ms":251000}),
    ];
    failed
        .event(&mut v, &mut test_lib, "openPlayer", "0", &json!({}))
        .unwrap();
    failed.fail(&mut v, "平台未授予该版本播放权限");
    capture("player-failed", &mut v);
    failed
        .event(&mut v, &mut test_lib, "findVersions", "", &json!({}))
        .unwrap();
    capture("recover", &mut v);
    failed
        .event(&mut v, &mut test_lib, "playVersion", "0", &json!({}))
        .unwrap();
    capture("player-switched", &mut v);
    let mut qq = Player::default();
    let mut qq_lib = Library::default();
    let track = json!({"id":"A","name":"云海","artist":"示例歌手","platform":"qq",
        "platform_name":"QQ音乐","duration_ms":260000,"duration":"4:20"});
    let choice = json!({"id":"B","name":"云海","artist":"示例歌手","platform":"netease",
        "platform_name":"网易云","duration_ms":260400,"duration":"4:20","album":"示例合辑","source_label":"MP3 · 320 kbps"});
    qq_lib.tracks = vec![track, choice.clone()];
    qq.event(&mut v, &mut qq_lib, "openPlayer", "0", &json!({}))
        .unwrap();
    qq.fail(&mut v, "平台未授予该版本播放权限");
    capture("qq-failed", &mut v);
    qq.offer_playback_versions(&mut v, &mut qq_lib);
    qq_lib.versions_result(&mut v, &json!({"items":[choice]}));
    capture("qq-choices", &mut v);
    qq_lib.dismiss(&mut v);
    qq.event(&mut v, &mut qq_lib, "openPlayerDl", "", &json!({}))
        .unwrap();
    capture("qq-quality", &mut v);
    qq.event(
        &mut v,
        &mut qq_lib,
        "downloadOne",
        "",
        &json!({"fields":{"pDlQuality":"320"}}),
    )
    .unwrap();
    qq_lib.versions_result(&mut v, &json!({"items":[]}));
    capture("qq-denied", &mut v);
    qq_lib.dismiss(&mut v);
    qq.event(&mut v, &mut qq_lib, "stopPlayer", "", &json!({}))
        .unwrap();
    capture("qq-close", &mut v);
    jobs.pop();
    files.update_live(&mut v, jobs, false);
    assert!(v.requests.iter().any(|r| r.slot == "history"));
    // Optional inspection from a host UI test runner. Never written by the app.
    if let Some(path) = std::env::var_os("KINGBOX_UI_TEST_VIEWS") {
        std::fs::write(path, serde_json::to_vec(&views).unwrap()).unwrap();
    }
}
