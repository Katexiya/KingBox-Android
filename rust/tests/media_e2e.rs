//! Integration test with the host FFmpeg, generated colors and digital silence.
//! Local fixtures only. No external hosts, microphone or personal media.
use kingbox::media;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
fn executable() -> PathBuf {
    if let Some(path) = std::env::var_os("KINGBOX_TEST_FFMPEG") {
        return path.into();
    }
    std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))
        .map(|p| {
            p.join(if cfg!(windows) {
                "ffmpeg.exe"
            } else {
                "ffmpeg"
            })
        })
        .find(|p| p.is_file())
        .expect("请将本机 ffmpeg 加入 PATH 或设置 KINGBOX_TEST_FFMPEG")
}
fn run(args: &[&str]) -> Vec<u8> {
    let mut command = Command::new(executable());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let out = command
        .args(["-nostdin", "-v", "error", "-n"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}
fn t(p: &Path) -> &str {
    p.to_str().unwrap()
}
fn call(action: &str, req: Value, d: &Path) -> Value {
    media::request(&executable(), action, &req, d, &|pct, _| {
        assert!((0.0..=100.0).contains(&pct))
    })
    .unwrap_or_else(|e| panic!("{action} failed {e:#}"))
}
fn fixture(d: &Path) -> PathBuf {
    fs::create_dir_all(d).unwrap();
    let movie = d.join("测试 file '01.mp4");
    run(&[
        "-f",
        "lavfi",
        "-i",
        "color=c=red:s=128x96:r=20:d=2",
        "-f",
        "lavfi",
        "-i",
        "anullsrc=r=44100:cl=mono",
        "-t",
        "2",
        "-map",
        "0:v",
        "-map",
        "1:a",
        "-c:v",
        "libx264",
        "-g",
        "20",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        t(&movie),
    ]);
    movie
}
fn path<'a>(x: &'a Value, k: &str) -> &'a str {
    x[k].as_str().unwrap()
}

#[test]
fn audio_download_copies_aac_concatenates_and_rejects_muted_input() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let ff = executable();
    let movie = fixture(d);
    let output = d.join("音轨.m4a");
    let track = |file: &Path| {
        run(&[
            "-i",
            t(file),
            "-map",
            "0:a:0",
            "-c:a",
            "copy",
            "-f",
            "adts",
            "-",
        ])
    };
    media::save_audio(&ff, std::slice::from_ref(&movie), &output).unwrap();
    assert_eq!(
        track(&movie),
        track(&output),
        "the AAC packets must be unchanged"
    );
    assert!(media::request(&ff, "video_probe", &json!({"path":output}), d, &|_, _| {}).is_err());
    let before = fs::read(&output).unwrap();
    assert!(media::save_audio(&ff, std::slice::from_ref(&movie), &output).is_err());
    assert_eq!(before, fs::read(&output).unwrap());
    let combined = d.join("joined.m4a");
    media::save_audio(&ff, &[movie.clone(), movie.clone()], &combined).unwrap();
    assert!((media::audio_duration(&ff, &combined).unwrap() - 4.).abs() < 0.1);
    let mute = d.join("silent.mp4");
    run(&["-i", t(&movie), "-an", "-c:v", "copy", t(&mute)]);
    let rejected = d.join("no.m4a");
    let count = fs::read_dir(d).unwrap().count();
    for input in [vec![mute.clone()], vec![movie.clone(), mute]] {
        let err = media::save_audio(&ff, &input, &rejected).unwrap_err();
        assert!(err.to_string().contains("音频轨道"), "{err}");
        assert!(!rejected.exists());
        assert_eq!(fs::read_dir(d).unwrap().count(), count);
    }
    let pcm = d.join("pcm.wav");
    run(&["-i", t(&movie), "-vn", "-c:a", "pcm_s16le", t(&pcm)]);
    media::save_audio(&ff, &[pcm], &rejected).unwrap();
    assert_eq!(
        call("audio_probe", json!({"path":rejected}), d)["codec"],
        "aac"
    );
}

#[test]
fn both_providers_publish_only_one_audio_file_and_dash_skips_video() {
    use kingbox::{
        douyin::{Asset, Plan},
        download::Job,
        tasks::Queue,
    };
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
    };
    fn serve(path: &Path) -> (String, thread::JoinHandle<()>) {
        let bytes = fs::read(path).unwrap();
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/local", socket.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (mut conn, _) = socket.accept().unwrap();
            let req = BufReader::new(&conn);
            for line in req.lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                bytes.len()
            )
            .unwrap();
            conn.write_all(&bytes).unwrap();
        });
        (url, server)
    }
    let root = tempfile::tempdir().unwrap();
    let d = root.path();
    let movie = fixture(d);
    let audio = d.join("dash.m4a");
    run(&["-i", t(&movie), "-vn", "-c:a", "copy", t(&audio)]);
    let q = Queue::open(d).unwrap();
    let ff = executable();
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .build()
        .unwrap();
    for mode in ["dash", "progressive", "segments", "douyin"] {
        let dir = d.join(mode);
        fs::create_dir(&dir).unwrap();
        let kind = if mode == "douyin" { "douyin" } else { "bili" };
        let task = q
            .enqueue(
                kind,
                "test",
                &json!({"link":"123","bvid":"BV1234567890","audio_only":true}),
                &dir,
            )
            .unwrap();
        let task = q.begin(&task.id).unwrap().unwrap();
        let job = Job {
            queue: &q,
            task: &task,
            client: &client,
            ffmpeg: &ff,
        };
        let (url, server) = serve(if mode == "dash" { &audio } else { &movie });
        let mut plan = json!({"title":"test","filename":"test.P2.mp4","quality":"best","referer":"",
            "video":["invalid://must-not-fetch"],"audio":[],"segments":[]});
        let receipt = match mode {
            "douyin" => job
                .douyin(Plan {
                    title: "test".into(),
                    quality: "best".into(),
                    files: vec![Asset {
                        name: "test.P2.mp4".into(),
                        urls: vec![url],
                    }],
                })
                .unwrap(),
            "segments" => {
                let (next, second) = serve(&movie);
                plan["segments"] = json!([[url], [next]]);
                let r = job.bili(plan).unwrap();
                second.join().unwrap();
                r
            }
            _ => {
                plan[if mode == "dash" { "audio" } else { "video" }] = json!([url]);
                job.bili(plan).unwrap()
            }
        };
        server.join().unwrap();
        assert!(receipt.warnings.is_empty());
        let task = q.finish(&task.id, true, "").unwrap();
        let target = dir.join("test.P2.m4a");
        assert_eq!(task.artifacts, std::slice::from_ref(&target));
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            1,
            "{mode} left intermediate files"
        );
        let duration = if mode == "segments" { 4.0 } else { 2.0 };
        assert!((media::audio_duration(&ff, &target).unwrap() - duration).abs() < 0.1);
        if mode == "dash" {
            assert_eq!(task.done_bytes, fs::metadata(&audio).unwrap().len());
        }
    }
}

#[test]
fn silent_fixture_round_trip_and_protect_existing_files() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let movie = fixture(d);
    let src = fs::read(&movie).unwrap();
    let ff = executable();
    let video = d.join("only.video");
    let audio = d.join("only.m4a");
    run(&[
        "-i",
        t(&movie),
        "-an",
        "-c:v",
        "copy",
        "-f",
        "mp4",
        t(&video),
    ]);
    run(&["-i", t(&movie), "-vn", "-c:a", "copy", t(&audio)]);
    let output = d.join("合并.mp4");
    media::mux(&ff, &video, &audio, &output).unwrap();
    let initial = fs::read(&output).unwrap();
    assert!(media::mux(&ff, &video, &audio, &output).is_err());
    assert_eq!(initial, fs::read(&output).unwrap());
    let info = call("video_probe", json!({"path":output}), d);
    assert_eq!(info["width"], 128);
    assert_eq!(info["height"], 96);
    assert_eq!(info["has_audio"], true);
    assert!((info["duration"].as_f64().unwrap() - 2.0).abs() < 0.08);
    let frames = call("video_frames", json!({"path":output}), d);
    for key in ["first", "last"] {
        let jpg = fs::read(path(&frames, key)).unwrap();
        assert_eq!(&jpg[..2], &[0xff, 0xd8]);
    }
    let song = call(
        "audio_extract",
        json!({"path":movie,"format":"mp3","bitrate":128}),
        d,
    );
    let song = Path::new(path(&song, "path"));
    let blank = d.join("blank.jpg");
    fs::write(&blank, b"not an image").unwrap();
    let before = fs::read(song).unwrap();
    assert!(media::tag(&ff, song, Some(&blank), "test", "artist", "album").is_err());
    assert_eq!(before, fs::read(song).unwrap());
    media::tag(
        &ff,
        song,
        Some(Path::new(path(&frames, "first"))),
        "静音样本",
        "测试",
        "合成",
    )
    .unwrap();
    let tags = run(&["-i", t(song), "-f", "ffmetadata", "-"]);
    assert!(String::from_utf8_lossy(&tags).contains("title=静音样本"));
    run(&["-i", t(song), "-map", "0:v:0", "-f", "null", "-"]);
    let sentinel = d.join("existing.mp4");
    fs::write(&sentinel, b"private").unwrap();
    let parts = call(
        "video_cut",
        json!({"path":movie,"at":"00:00:01.000","mode":"exact"}),
        d,
    );
    let segments = [
        PathBuf::from(path(&parts, "part1")),
        PathBuf::from(path(&parts, "part2")),
    ];
    let segment_out = d.join("分段合并.mp4");
    media::join_segments(&ff, &segments, &segment_out).unwrap();
    assert!(media::join_segments(&ff, &segments, &segment_out).is_err());
    assert!(media::version(&ff)
        .unwrap()
        .to_ascii_lowercase()
        .contains("ffmpeg version"));
    assert!(media::audio_duration(&ff, &segment_out).unwrap() > 1.8);
    let joined = call(
        "video_join",
        json!({"paths":[parts["part1"],parts["part2"]],"name":"existing.mp4","mode":"copy"}),
        d,
    );
    assert_eq!(fs::read(&sentinel).unwrap(), b"private");
    let info = call("video_probe", json!({"path":joined["path"]}), d);
    assert_eq!(info["has_audio"], true);
    assert!(
        (info["duration"].as_f64().unwrap() - 2.0).abs() < 0.25,
        "{info}"
    );
    assert_eq!(src, fs::read(&movie).unwrap());
    assert!(!fs::read_dir(d).unwrap().any(|e| e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".kb-")));
}

#[test]
fn tail_replacement_preserves_all_frames_and_sound() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let movie = fixture(d);
    let img = d.join("blue.png");
    run(&[
        "-f",
        "lavfi",
        "-i",
        "color=c=blue:s=96x96",
        "-frames:v",
        "1",
        t(&img),
    ]);
    let output = call(
        "video_replace",
        json!({"path":movie,"tail_image":img,"fill":"white","keep_audio":true}),
        d,
    );
    let movie = path(&output, "path");
    let info = call("video_probe", json!({"path":movie}), d);
    assert_eq!(info["has_audio"], true);
    // Older Android FFmpeg calls passthrough "-vsync 0". Keep the same
    // raw-frame assertion on both old and current engines.
    let help = run(&["-h", "full"]);
    let mode = if String::from_utf8_lossy(&help).contains("-fps_mode") {
        ["-fps_mode", "passthrough"]
    } else {
        ["-vsync", "0"]
    };
    let pixels = run(&[
        "-i",
        movie,
        "-an",
        "-vf",
        "scale=1:1",
        "-pix_fmt",
        "rgb24",
        mode[0],
        mode[1],
        "-f",
        "rawvideo",
        "-",
    ]);
    assert_eq!(pixels.len() / 3, 40, "{info}");
    assert!(pixels[0] > pixels[2]);
    let tail = &pixels[pixels.len() - 3..];
    assert!(tail[2] > tail[0], "{tail:?}");
}
