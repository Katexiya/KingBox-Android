//! Streaming jobs run on a bounded pool. Provider URLs stay in memory.
//! The queue owns destinations, checkpoints and durable completion receipts.
use crate::{
    douyin, media, music, net,
    tasks::{Queue, Task},
    transfer::{self, suffix, Content},
};
use anyhow::{ensure, Context, Result};
use reqwest::{
    blocking::Client,
    header::{HeaderMap, REFERER},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
pub struct Video {
    title: String,
    filename: String,
    quality: String,
    referer: String,
    video: Vec<String>,
    audio: Vec<String>,
    segments: Vec<Vec<String>>,
}
#[derive(Default)]
pub struct Receipt {
    pub quality: String,
    pub warnings: Vec<String>,
}
impl Receipt {
    fn new(quality: String) -> Self {
        Self {
            quality,
            ..Self::default()
        }
    }
    fn warn(&mut self, because: impl std::fmt::Display) {
        self.warnings.push(because.to_string());
    }
    fn discard(&mut self, path: &Path) {
        if let Err(e) = fs::remove_file(path) {
            self.warn(format!("临时文件未清理 {e}"));
        }
    }
}
pub struct Job<'a> {
    pub queue: &'a Queue,
    pub task: &'a Task,
    pub client: &'a Client,
    pub ffmpeg: &'a Path,
}
struct Part<'a> {
    index: usize,
    count: usize,
    prev: u64,
    label: &'a str,
    stage: bool,
}
fn regular(p: &Path) -> Result<u64> {
    let m = p.symlink_metadata().context("已完成的文件已被移动或删除")?;
    ensure!(m.file_type().is_file() && m.len() > 0, "文件为空或已被替换");
    Ok(m.len())
}
impl Job<'_> {
    fn fetch(&self, path: &Path, urls: &[String], referer: &str, part: Part<'_>) -> Result<u64> {
        let id = &self.task.id;
        self.queue.checkpoint(id)?;
        if part.stage {
            if let Some(bytes) = self.queue.staged(id, path)? {
                return Ok(bytes);
            }
        }
        let mut headers = HeaderMap::new();
        if !referer.is_empty() {
            headers.insert(REFERER, referer.parse()?);
        }
        let update = |done: u64, total: Option<u64>| {
            let fraction = total
                .filter(|n| *n > 0)
                .map(|n| done as f64 / n as f64)
                .unwrap_or(0.);
            let percent = 96. * (part.index as f64 + fraction) / part.count as f64;
            let estimate = if part.index + 1 == part.count {
                total.map(|v| part.prev.saturating_add(v))
            } else {
                None
            };
            self.queue.progress(
                id,
                part.prev.saturating_add(done),
                estimate,
                percent,
                part.label,
            )
        };
        let mut error = None;
        for url in urls {
            match transfer::fetch(self.client, url, &headers, path, Content::Media, &update) {
                Ok(n) => {
                    if part.stage {
                        self.queue.stage(id, path, n)?;
                    } else {
                        self.queue.artifact(id, path)?;
                    }
                    return Ok(n);
                }
                Err(e) => {
                    self.queue.checkpoint(id)?;
                    if path.try_exists()? {
                        return Err(e);
                    }
                    error = Some(e);
                }
            }
        }
        Err(error.unwrap_or_else(|| anyhow::anyhow!("没有可用的下载地址")))
    }
    pub fn bili(&self, data: Value) -> Result<Receipt> {
        let v: Video = serde_json::from_value(data).context("视频下载信息不完整")?;
        self.video(v)
    }
    fn video(&self, v: Video) -> Result<Receipt> {
        let id = &self.task.id;
        let segmented = !v.segments.is_empty();
        ensure!(!(segmented && !v.audio.is_empty()), "不明确的视频分段信息");
        let audio_only = self.task.audio_only();
        let separate = !v.audio.is_empty();
        let tracks = if segmented {
            v.segments
        } else if !separate {
            vec![v.video]
        } else if audio_only {
            vec![v.audio]
        } else {
            vec![v.video, v.audio]
        };
        let count = tracks.len();
        ensure!(!segmented || count > 1, "视频分段数量不正确");
        let mode = if segmented {
            "segments"
        } else if separate {
            "dash"
        } else {
            "single"
        };
        self.queue.pin(
            id,
            &[
                if audio_only {
                    format!("audio-{mode}")
                } else {
                    mode.into()
                },
                count.to_string(),
                v.quality.clone(),
                v.filename.clone(),
            ],
        )?;
        let (name, quality) = if audio_only {
            let stem = Path::new(&v.filename)
                .file_stem()
                .and_then(|s| s.to_str())
                .context("音频文件名无效")?;
            (format!("{stem}.m4a"), "M4A".to_owned())
        } else {
            (v.filename, v.quality)
        };
        let mut receipt = Receipt::new(quality);
        let dest = self.queue.target(id, &v.title, &name)?;
        if count == 1 && !audio_only {
            self.fetch(
                &dest,
                &tracks[0],
                &v.referer,
                Part {
                    index: 0,
                    count,
                    prev: 0,
                    label: "下载视频",
                    stage: false,
                },
            )?;
            return Ok(receipt);
        }
        let parts = if segmented {
            self.queue.segments(id, count)?
        } else if audio_only {
            vec![suffix(
                &dest,
                if separate { ".kb-audio" } else { ".kb-video" },
            )]
        } else {
            vec![suffix(&dest, ".kb-video"), suffix(&dest, ".kb-audio")]
        };
        let mut prev = 0;
        for (i, (path, urls)) in parts.iter().zip(tracks.iter()).enumerate() {
            let label = if segmented {
                format!("下载分段 {}/{}", i + 1, count)
            } else if audio_only && separate {
                "下载音轨".into()
            } else if audio_only {
                "下载视频源".into()
            } else if i == 0 {
                "下载画面".into()
            } else {
                "下载音轨".into()
            };
            prev += self.fetch(
                path,
                urls,
                &v.referer,
                Part {
                    index: i,
                    count,
                    prev,
                    label: &label,
                    stage: true,
                },
            )?;
        }
        let phase = if audio_only {
            "提取音频"
        } else {
            "合并视频"
        };
        self.queue.progress(id, prev, Some(prev), 98., phase)?;
        if audio_only {
            media::save_audio(self.ffmpeg, &parts, &dest)?;
        } else if segmented {
            media::join_segments(self.ffmpeg, &parts, &dest)?;
        } else {
            media::mux(self.ffmpeg, &parts[0], &parts[1], &dest)?;
        }
        self.queue.artifact(id, &dest)?;
        for p in parts {
            receipt.discard(&p);
        }
        Ok(receipt)
    }
    pub fn douyin(&self, plan: douyin::Plan) -> Result<Receipt> {
        let id = &self.task.id;
        let count = plan.files.len();
        ensure!(count > 0, "未找到能保存的图片或视频");
        if self.task.audio_only() {
            ensure!(
                count == 1 && plan.files[0].name.ends_with(".mp4"),
                "请选择单个视频提取音频"
            );
            let file = plan.files.into_iter().next().context("没有视频源")?;
            return self.video(Video {
                title: plan.title,
                filename: file.name,
                quality: plan.quality,
                referer: "https://www.douyin.com/".into(),
                video: file.urls,
                audio: Vec::new(),
                segments: Vec::new(),
            });
        }
        let mut layout = vec![plan.quality.clone()];
        layout.extend(plan.files.iter().map(|f| f.name.clone()));
        self.queue.pin(id, &layout)?;
        let mut prev = 0;
        for (i, f) in plan.files.iter().enumerate() {
            if let Some(done) = self.task.artifacts.get(i) {
                ensure!(
                    done.parent() == Some(Path::new(&self.task.out)),
                    "已保存文件的目录不匹配"
                );
                prev += regular(done)?;
                continue;
            }
            let dest = self.queue.target(id, &plan.title, &f.name)?;
            let label = if count > 1 {
                format!("下载 {}/{}", i + 1, count)
            } else {
                "下载视频".into()
            };
            prev += self.fetch(
                &dest,
                &f.urls,
                "https://www.douyin.com/",
                Part {
                    index: i,
                    count,
                    prev,
                    label: &label,
                    stage: false,
                },
            )?;
        }
        Ok(Receipt::new(plan.quality))
    }
    fn cover(&self, req: &Value, dir: &Path) -> Result<PathBuf> {
        let url = net::string(req, "cover").replacen("http://", "https://", 1);
        let url = net::trusted(
            &url,
            &[
                "music.126.net",
                "music.163.com",
                "music.127.net",
                "qq.com",
                "gtimg.cn",
                "gtimg.com",
                "kuwo.cn",
                "kugou.com",
                "kgimg.com",
            ],
        )?;
        let bytes = net::read_response(net::send(self.client.get(url))?, 8 * 1024 * 1024)?;
        ensure!(
            bytes.starts_with(b"\xff\xd8\xff") || bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            "暂不支持该封面格式"
        );
        let path = dir.join("cover");
        fs::write(&path, bytes)?;
        Ok(path)
    }
    fn lyrics(&self, req: &Value, dest: &Path) -> Result<()> {
        let Some(lyric) = music::lyric(self.client, req)? else {
            return Ok(());
        };
        let lrc = dest.with_extension("lrc");
        let mut file = tempfile::NamedTempFile::new_in(dest.parent().context("无保存目录")?)?;
        file.write_all(lyric.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist_noclobber(&lrc)
            .context("歌词文件已存在或不能保存")?;
        self.queue.artifact(&self.task.id, &lrc)
    }
    pub fn music(&self, req: &Value, src: music::Source) -> Result<Receipt> {
        ensure!(src.trial != Some(true), "试听版本不能保存为完整歌曲");
        let id = &self.task.id;
        let mut receipt = Receipt::new(src.label);
        let filename = music::filename(req, &src.ext);
        self.queue
            .pin(id, &[filename.clone(), receipt.quality.clone()])?;
        let dest = self.queue.target(id, &music::title(req), &filename)?;
        let input = suffix(&dest, ".kb-audio");
        let n = self.fetch(
            &input,
            &[src.url],
            src.referer,
            Part {
                index: 0,
                count: 1,
                prev: 0,
                label: "下载音频",
                stage: true,
            },
        )?;
        self.queue.progress(id, n, Some(n), 97., "检查音频")?;
        if self.ffmpeg.is_file() {
            let actual = media::audio_duration(self.ffmpeg, &input)?;
            music::record(req, actual, src.trial);
            let expected = net::int(&req["duration_ms"]) as f64 / 1000.;
            ensure!(
                !music::is_short(expected.max(src.seconds), actual),
                "音频时长不足，未当成完整歌曲保存"
            );
        }
        let mut published = false;
        if req["write_tags"] != false {
            self.queue.progress(id, n, Some(n), 98., "写入标签")?;
            let tag_result = (|| -> Result<()> {
                let dir = tempfile::Builder::new()
                    .prefix(".kb-music-")
                    .tempdir_in(&self.task.out)?;
                let path = dir.path().join(format!("audio.{}", src.ext));
                let mut cover = None;
                if req["embed_cover"] == true && !net::string(req, "cover").is_empty() {
                    match self.cover(req, dir.path()) {
                        Ok(p) => cover = Some(p),
                        Err(e) => receipt.warn(format!("封面未写入 {e}")),
                    }
                }
                fs::copy(&input, &path)?;
                let write = |p: Option<&Path>| {
                    media::tag(
                        self.ffmpeg,
                        &path,
                        p,
                        net::string(req, "name"),
                        net::string(req, "artist"),
                        net::string(req, "album"),
                    )
                };
                if let Err(e) = write(cover.as_deref()) {
                    if cover.is_none() {
                        return Err(e);
                    }
                    receipt.warn(format!("封面未写入 {e}"));
                    write(None)?;
                }
                self.queue.checkpoint(id)?;
                transfer::publish(&path, &dest)?;
                published = true;
                Ok(())
            })();
            if let Err(e) = tag_result {
                receipt.warn(format!("已保留原音频，标签未写入 {e}"));
            }
        }
        if !published {
            self.queue.checkpoint(id)?;
            transfer::publish(&input, &dest)?;
        }
        self.queue.artifact(id, &dest)?;
        if published {
            receipt.discard(&input);
        }
        if req["save_lyric"] != false {
            if let Err(e) = self.lyrics(req, &dest) {
                receipt.warn(format!("歌词未保存 {e}"));
            }
        }
        Ok(receipt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        thread,
    };
    fn local(content: &[u8]) -> (String, thread::JoinHandle<()>) {
        let content = content.to_vec();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}/clip", listener.local_addr().unwrap());
        (
            url,
            thread::spawn(move || {
                let (mut sock, _) = listener.accept().unwrap();
                let mut req = BufReader::new(&sock);
                let mut line = String::new();
                while req.read_line(&mut line).unwrap() != 0 && line != "\r\n" {
                    line.clear();
                }
                write!(
                    sock,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    content.len()
                )
                .unwrap();
                sock.write_all(&content).unwrap();
            }),
        )
    }
    #[test]
    fn local_silence_passes_the_music_queue_and_publish_path_byte_for_byte() {
        // One second of silent mono 16-bit PCM at 8000 Hz, served only on loopback.
        let mut audio = b"RIFF\xa4\x3e\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x80\x3e\0\0".to_vec();
        audio.resize(44 + 16000, 0);
        let root = tempfile::tempdir().unwrap();
        let q = Queue::open(root.path()).unwrap();
        let req = json!({"platform":"qq","name":"Silence","artist":"Fixture","id":"local",
            "duration_ms":1000,"quality":"128","save_lyric":false,"write_tags":false});
        let task = q
            .enqueue("music", &music::title(&req), &req, root.path())
            .unwrap();
        let running = q.begin(&task.id).unwrap().unwrap();
        let client = net::redirects().unwrap();
        let job = Job {
            task: &running,
            queue: &q,
            client: &client,
            ffmpeg: Path::new("missing"),
        };
        let (url, server) = local(&audio);
        let source = music::Source {
            url,
            ext: "wav".into(),
            label: "WAV".into(),
            trial: Some(false),
            seconds: 1.,
            referer: "https://y.qq.com/",
        };
        let receipt = job.music(&running.request_data().unwrap(), source).unwrap();
        server.join().unwrap();
        assert!(receipt.warnings.is_empty());
        let saved = q.finish(&task.id, true, "").unwrap();
        assert!(saved.target.ends_with("Fixture - Silence.wav"));
        assert_eq!(fs::read(&saved.target).unwrap(), audio);
        assert_eq!(saved.artifacts.len(), 1);
        assert!(!saved.resume.to_string().contains("127.0.0.1"));
    }
    #[test]
    fn single_file_uses_no_media_tool_and_keeps_existing_file() {
        let root = tempfile::tempdir().unwrap();
        let q = Queue::open(root.path()).unwrap();
        let item = q
            .enqueue(
                "bili",
                "sample",
                &json!({"bvid":"BV1234567890"}),
                root.path(),
            )
            .unwrap();
        let t = q.begin(&item.id).unwrap().unwrap();
        let client = net::redirects().unwrap();
        let job = Job {
            task: &t,
            queue: &q,
            client: &client,
            ffmpeg: Path::new("missing.exe"),
        };
        let (url, h) = local(b"local synthetic sample");
        let original = root.path().join("clip.mp4");
        fs::write(&original, b"mine").unwrap();
        job.bili(json!({"title":"clip","filename":"clip.mp4","quality":"720P","referer":"","video":["invalid",url],"audio":[],"segments":[]})).unwrap();
        h.join().unwrap();
        let t = q.finish(&item.id, true, "").unwrap();
        assert_eq!(fs::read(original).unwrap(), b"mine");
        assert_eq!(fs::read(&t.target).unwrap(), b"local synthetic sample");
        assert_eq!(t.done_bytes, 22);
        assert_eq!(t.artifacts.len(), 1);
    }
    #[test]
    fn interrupted_album_resumes_at_the_next_asset() {
        let root = tempfile::tempdir().unwrap();
        let q = Queue::open(root.path()).unwrap();
        let item = q
            .enqueue("douyin", "sample", &json!({"link":"123"}), root.path())
            .unwrap();
        let first = q.begin(&item.id).unwrap().unwrap();
        q.pin(&item.id, &["album".into(), "A.jpg".into(), "B.jpg".into()])
            .unwrap();
        let path = q.target(&item.id, "sample", "A.jpg").unwrap();
        fs::write(&path, b"initial").unwrap();
        q.artifact(&first.id, &path).unwrap();
        q.pause(&first.id).unwrap();
        q.finish(&first.id, false, "").unwrap();
        q.resume(&first.id).unwrap();
        let t = q.begin(&item.id).unwrap().unwrap();
        let (url, h) = local(b"second");
        let client = net::redirects().unwrap();
        let job = Job {
            task: &t,
            queue: &q,
            client: &client,
            ffmpeg: Path::new("missing"),
        };
        job.douyin(douyin::Plan {
            title: "album".into(),
            quality: "album".into(),
            files: vec![
                douyin::Asset {
                    name: "A.jpg".into(),
                    urls: vec![],
                },
                douyin::Asset {
                    name: "B.jpg".into(),
                    urls: vec![url],
                },
            ],
        })
        .unwrap();
        h.join().unwrap();
        let t = q.finish(&item.id, true, "").unwrap();
        assert_eq!(t.artifacts.len(), 2);
        assert_eq!(t.done_bytes, 13);
        assert_eq!(fs::read(&t.target).unwrap(), b"initial");
        assert_eq!(fs::read(&t.artifacts[1]).unwrap(), b"second");
    }
}
