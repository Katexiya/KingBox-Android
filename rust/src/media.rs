//! 媒体处理入口：视频工具、B站音视频合并、音乐标签与封面。
//!
//! 本模块不依赖 crate 内其他模块，也不自行查找 ffmpeg 或记录历史；
//! 所有外部可执行文件路径都由调用方显式传入。

mod audio;
mod probe;
mod util;
mod video;

use anyhow::anyhow;
use std::fs;
use std::path::Path;
use std::time::Duration;

/// 统一的动作入口，返回原 bridge 对应动作的 data 内容（不含外层 ok）。
///
/// 支持的 video_* 动作与 Android 端保持一致：
/// `video_probe`、`video_cut`、`video_join`、`video_frames`、`video_replace`。
/// 另提供音频抽取/探测动作 `audio_extract`、`audio_probe`。
/// All tool outputs are generated in a fresh directory on the same volume.
/// Reserve every requested public name before moving the first result, so a
/// failed cut or frame export never leaves just the first half in Downloads.
pub fn request(
    ffmpeg: &Path,
    action: &str,
    req: &serde_json::Value,
    default_dir: &Path,
    progress: &dyn Fn(f64, &str),
) -> anyhow::Result<serde_json::Value> {
    use anyhow::{ensure, Context};
    let keys: &[&str] = match action {
        "video_probe" | "audio_probe" => {
            return execute(ffmpeg, action, req, default_dir, progress)
        }
        "video_cut" => &["part1", "part2"],
        "video_frames" => &["first", "last"],
        "video_join" | "video_replace" | "audio_extract" | "extract_audio" => &["path"],
        _ => return Err(anyhow!("未知的媒体操作 {action}")),
    };
    let dir = req["output_dir"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(Path::new)
        .unwrap_or(default_dir);
    ensure!(dir.is_absolute(), "请选择绝对路径作为保存目录");
    fs::create_dir_all(dir)?;
    let temp = tempfile::Builder::new()
        .prefix(".kb-tool-")
        .tempdir_in(dir)
        .context("不能创建处理目录")?;
    let mut input = req.clone();
    ensure!(input.is_object(), "媒体任务格式错误");
    input["output_dir"] = serde_json::json!(temp.path());
    let mut data = execute(ffmpeg, action, &input, temp.path(), progress)?;
    let mut outputs = vec![];
    for k in keys {
        let path = Path::new(data[k].as_str().context("没有找到输出路径")?);
        ensure!(
            path.parent() == Some(temp.path())
                && path.symlink_metadata()?.file_type().is_file()
                && path.metadata()?.len() > 0,
            "输出为空或不在安全的任务目录"
        );
        let filename = path
            .file_name()
            .and_then(|p| p.to_str())
            .context("文件名无效")?;
        let mut chosen = None;
        for _ in 0..32 {
            let dest = util::unique_output_path(dir, filename)?;
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&dest)
            {
                Ok(file) => {
                    drop(file);
                    chosen = Some(util::TempPath::new(dest));
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e).context("无法保留输出文件名"),
            }
        }
        outputs.push((
            *k,
            path.to_owned(),
            chosen.context("无法取得空闲的输出名称")?,
        ));
    }
    for (key, src, guard) in &outputs {
        fs::rename(src, guard.path()).context("写入处理结果失败")?;
        data[*key] = serde_json::json!(guard.path());
    }
    temp.close().context("无法清理临时处理目录")?;
    for (_, _, guard) in &mut outputs {
        guard.disarm();
    }
    Ok(data)
}

/// Concatenate complete, ordered segments. Callers keep all inputs until the
/// merged file is published, making interrupted jobs safe to resume.
pub fn join_segments(
    ffmpeg: &Path,
    inputs: &[std::path::PathBuf],
    dest: &Path,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        (2..=crate::tasks::MAX_SEGMENTS).contains(&inputs.len()),
        "分段数量无效"
    );
    let parent = dest.parent().ok_or_else(|| anyhow!("合并路径无效"))?;
    let (out, _guard) = util::create_temp_in(parent, "segments", ".mp4")?;
    video::join_copy(ffmpeg, inputs, &out)?;
    let info = probe::probe_video(ffmpeg, &out)?;
    anyhow::ensure!(info.duration > 0.0, "合并结果没有有效时长");
    crate::transfer::publish(&out, dest)
}
pub fn audio_duration(ffmpeg: &Path, path: &Path) -> anyhow::Result<f64> {
    Ok(probe::probe_audio(ffmpeg, path, 0)?.duration)
}

/// Save just the first audio track from a DASH stream, a movie, or ordered
/// progressive segments. Never assemble an intermediate full-size movie.
pub fn save_audio(ffmpeg: &Path, inputs: &[std::path::PathBuf], dest: &Path) -> anyhow::Result<()> {
    use anyhow::ensure;
    ensure!(
        (1..=crate::tasks::MAX_SEGMENTS).contains(&inputs.len()),
        "音频分段数量无效"
    );
    ensure!(
        dest.extension().and_then(|s| s.to_str()) == Some("m4a"),
        "音频输出格式无效"
    );
    ensure!(!dest.try_exists()?, "目标文件已存在，拒绝覆盖");
    let first = probe::probe_audio(ffmpeg, &inputs[0], 0)?;
    let mut expected = first.duration;
    for input in &inputs[1..] {
        let part = probe::probe_audio(ffmpeg, input, 0)?;
        expected += part.duration;
        ensure!(
            part.codec == first.codec
                && part.sample_rate == first.sample_rate
                && part.channels == first.channels,
            "分段音轨格式不一致，无法完整提取"
        );
    }
    let (tmp, _guard) = util::create_temp_sibling(dest, "audio")?;
    let mut cmd = util::command(ffmpeg);
    cmd.args(["-nostdin", "-hide_banner", "-v", "error", "-y"]);
    let list = if inputs.len() > 1 {
        // Let the concat muxer normalise overlapping AAC encoder priming
        // timestamps at joins. Check actual errors and total duration below.
        cmd.args(["-f", "concat", "-safe", "0"]);
        Some(video::concat_list(inputs, dest)?)
    } else {
        cmd.arg("-xerror");
        None
    };
    cmd.args(["-protocol_whitelist", "file,pipe", "-i"])
        .arg(
            list.as_ref()
                .map_or(inputs[0].as_path(), util::TempPath::path),
        )
        .args(["-map", "0:a:0", "-vn", "-sn", "-dn", "-map_chapters", "-1"]);
    match first.codec.as_str() {
        "aac" | "alac" => cmd.args(["-c:a", "copy"]),
        _ => cmd.args(["-c:a", "aac", "-b:a", "192k"]),
    };
    cmd.args(["-f", "ipod"]).arg(&tmp);
    let (ok, _, error) = util::run_command(cmd, Some(Duration::from_secs(7200)))?;
    ensure!(
        ok && error.trim().is_empty(),
        "提取音频失败：{}",
        util::tail(&error, 300)
    );
    let out = probe::probe_media_raw(ffmpeg, &tmp)?;
    ensure!(
        out.streams.len() == 1 && out.streams[0].codec_type == "audio" && out.duration > 0.,
        "未能提取有效音轨"
    );
    if list.is_some() {
        // Allow for one leading and one trailing AAC frame per clip plus
        // FFmpeg's centisecond duration precision.
        let margin = 0.01 + 2048.0 / f64::from(first.sample_rate.max(1));
        ensure!(
            out.duration + margin * inputs.len() as f64 >= expected,
            "提取的分段音频不完整"
        );
    }
    crate::transfer::publish(&tmp, dest)
}

pub fn version(ffmpeg: &Path) -> anyhow::Result<String> {
    util::ensure_file(ffmpeg, "FFmpeg")?;
    let mut cmd = util::command(ffmpeg);
    cmd.arg("-version");
    let (ok, out, err) = util::run_command(cmd, Some(Duration::from_secs(8)))?;
    anyhow::ensure!(ok, "无法运行 FFmpeg {}", util::tail(&err, 180));
    out.lines()
        .next()
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("FFmpeg 未返回版本信息"))
}

fn execute(
    ffmpeg: &std::path::Path,
    action: &str,
    req: &serde_json::Value,
    default_dir: &std::path::Path,
    progress: &dyn Fn(f64, &str),
) -> anyhow::Result<serde_json::Value> {
    match action {
        "video_probe" => video::action_probe(ffmpeg, req),
        "video_cut" => video::action_cut(ffmpeg, req, default_dir, progress),
        "video_join" => video::action_join(ffmpeg, req, default_dir, progress),
        "video_frames" => video::action_frames(ffmpeg, req, default_dir),
        "video_replace" => video::action_replace(ffmpeg, req, default_dir, progress),
        "audio_probe" => audio::action_probe(ffmpeg, req),
        "audio_extract" | "extract_audio" => {
            audio::action_extract(ffmpeg, req, default_dir, progress)
        }
        _ => Err(anyhow!("未知的媒体操作：{action}")),
    }
}

/// 用 ffmpeg 把分离的视频流和音频流合并为 mp4（B站高清下载用）。
///
/// 先写到同目录唯一临时文件，成功后再改名到目标路径；目标已存在时拒绝覆盖，
/// 输入文件在任何失败路径下都不会被删除。
pub fn mux(ffmpeg: &Path, video: &Path, audio: &Path, dest: &Path) -> anyhow::Result<()> {
    util::ensure_file(ffmpeg, "ffmpeg")?;
    util::ensure_file(video, "视频文件")?;
    util::ensure_file(audio, "音频文件")?;
    if dest.as_os_str().is_empty() {
        return Err(anyhow!("输出路径为空"));
    }
    if dest.is_dir() {
        return Err(anyhow!("输出路径是目录：{}", dest.display()));
    }
    if fs::symlink_metadata(dest).is_ok() {
        return Err(anyhow!("目标文件已存在，拒绝覆盖：{}", dest.display()));
    }
    if util::same_path(dest, video) || util::same_path(dest, audio) {
        return Err(anyhow!("输出路径不能与输入文件相同"));
    }
    let (temp_path, _temp_guard) = util::create_temp_sibling(dest, "mux")?;

    let mut cmd = util::command(ffmpeg);
    cmd.arg("-y")
        .arg("-v")
        .arg("error")
        .arg("-nostdin")
        .args(["-protocol_whitelist", "file,pipe", "-i"])
        .arg(video)
        .args(["-protocol_whitelist", "file,pipe", "-i"])
        .arg(audio)
        .arg("-map")
        .arg("0:v:0")
        .arg("-map")
        .arg("1:a:0")
        .arg("-c")
        .arg("copy")
        .arg("-movflags")
        .arg("+faststart")
        .args(["-f", "mp4"])
        .arg(&temp_path);
    let (ok, _stdout, stderr) = util::run_command(cmd, Some(Duration::from_secs(3600)))?;
    if !ok {
        return Err(anyhow!("合并音视频失败：{}", util::tail(&stderr, 500)));
    }
    let len = fs::metadata(&temp_path).map(|m| m.len()).unwrap_or(0);
    if len == 0 {
        return Err(anyhow!(
            "合并后没有产生有效文件。{}",
            util::tail(&stderr, 300)
        ));
    }
    if fs::symlink_metadata(dest).is_ok() {
        return Err(anyhow!("目标文件已存在，拒绝覆盖：{}", dest.display()));
    }
    let output = probe::probe_video(ffmpeg, &temp_path)?;
    anyhow::ensure!(
        output.has_audio && output.duration > 0.0,
        "合并文件缺少音轨或实际时长"
    );
    crate::transfer::publish(&temp_path, dest)
}

/// 给音乐文件写入标题/歌手/专辑标签，可选嵌入封面。
///
/// 封面通过 `-disposition:v 1024` 标记为 attached picture，兼容 Android
/// FFmpeg 3.3.2（该版本不认字面量 attached_pic）。先写入同目录唯一临时文件，
/// 成功后替换原文件；任何失败都保留原文件。
pub fn tag(
    ffmpeg: &Path,
    song: &Path,
    cover: Option<&Path>,
    title: &str,
    artist: &str,
    album: &str,
) -> anyhow::Result<()> {
    util::ensure_file(ffmpeg, "ffmpeg")?;
    util::ensure_file(song, "音频文件")?;
    if let Some(cover_path) = cover {
        util::ensure_file(cover_path, "封面文件")?;
        if util::same_path(cover_path, song) {
            return Err(anyhow!("封面文件不能与音频文件相同"));
        }
    }
    let (temp_path, _temp_guard) = util::create_temp_sibling(song, "tag")?;

    let mut cmd = util::command(ffmpeg);
    cmd.arg("-y")
        .arg("-v")
        .arg("error")
        .arg("-nostdin")
        .args(["-protocol_whitelist", "file,pipe", "-i"])
        .arg(song);
    if let Some(cover_path) = cover {
        cmd.args(["-protocol_whitelist", "file,pipe", "-i"])
            .arg(cover_path);
    }
    cmd.arg("-map").arg("0:a");
    if cover.is_some() {
        cmd.arg("-map")
            .arg("1:v")
            .arg("-c:v")
            .arg("mjpeg")
            .arg("-disposition:v")
            .arg("1024");
    }
    cmd.arg("-c:a").arg("copy");
    cmd.arg("-metadata").arg(format!("title={title}"));
    cmd.arg("-metadata").arg(format!("artist={artist}"));
    cmd.arg("-metadata").arg(format!("album={album}"));
    cmd.arg(&temp_path);
    let (ok, _stdout, stderr) = util::run_command(cmd, Some(Duration::from_secs(180)))?;
    if !ok {
        return Err(anyhow!("标签写入失败：{}", util::tail(&stderr, 300)));
    }
    let len = fs::metadata(&temp_path).map(|m| m.len()).unwrap_or(0);
    if len == 0 {
        return Err(anyhow!("标签写入失败：输出文件为空。"));
    }

    // Atomically swap the completed sibling. A crash or a failed rename
    // leaves the original path usable, with no intermediate backup window.
    let before = probe::probe_audio(ffmpeg, song, 0)?;
    let after = probe::probe_audio(ffmpeg, &temp_path, 0)?;
    anyhow::ensure!(
        after.duration > 0.0 && after.duration + 0.25 >= before.duration,
        "写入标签后音轨不完整，已保留原文件"
    );
    fs::OpenOptions::new()
        .write(true)
        .open(&temp_path)?
        .sync_all()
        .map_err(|e| anyhow!("音频落盘失败 {e}"))?;
    fs::rename(&temp_path, song).map_err(|e| anyhow!("更新音频文件失败 {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn no_progress(_: f64, _: &str) {}

    #[test]
    fn unknown_action_and_basic_parameter_errors() {
        let dir = Path::new(".");
        let ff = Path::new("no-such-ffmpeg");
        assert!(request(ff, "nope", &json!({}), dir, &no_progress).is_err());
        assert!(request(ff, "video_probe", &json!({}), dir, &no_progress).is_err());
        assert!(request(
            ff,
            "video_cut",
            &json!({"path": "missing.mp4", "at": 1}),
            dir,
            &no_progress
        )
        .is_err());
        assert!(request(
            ff,
            "video_join",
            &json!({"paths": ["a.mp4"]}),
            dir,
            &no_progress
        )
        .is_err());
        assert!(request(
            ff,
            "video_replace",
            &json!({"path": "missing.mp4"}),
            dir,
            &no_progress
        )
        .is_err());
        assert!(request(
            ff,
            "audio_extract",
            &json!({"path": "missing.mp3", "format": "mp3"}),
            dir,
            &no_progress
        )
        .is_err());
    }

    #[test]
    fn mux_refuses_existing_destination_and_preserves_it() {
        let dir = tempfile::tempdir().unwrap();
        let ff = dir.path().join("fake-ffmpeg");
        let video = dir.path().join("v.m4s");
        let audio = dir.path().join("a.m4s");
        let dest = dir.path().join("out.mp4");
        fs::write(&ff, b"not executable").unwrap();
        fs::write(&video, b"v").unwrap();
        fs::write(&audio, b"a").unwrap();
        fs::write(&dest, b"original").unwrap();
        let err = mux(&ff, &video, &audio, &dest).unwrap_err();
        assert!(err.to_string().contains("拒绝覆盖"));
        assert_eq!(fs::read(&dest).unwrap(), b"original");
        assert_eq!(fs::read(&video).unwrap(), b"v");
        assert_eq!(fs::read(&audio).unwrap(), b"a");
    }

    #[test]
    fn tag_validates_inputs_before_running_ffmpeg() {
        let dir = tempfile::tempdir().unwrap();
        let ff = dir.path().join("fake-ffmpeg");
        fs::write(&ff, b"not executable").unwrap();
        let missing = dir.path().join("missing.mp3");
        assert!(tag(&ff, &missing, None, "t", "a", "al").is_err());

        let song = dir.path().join("song.mp3");
        fs::write(&song, b"orig").unwrap();
        let missing_cover = dir.path().join("cover.jpg");
        let err = tag(&ff, &song, Some(&missing_cover), "t", "a", "al").unwrap_err();
        assert!(err.to_string().contains("封面文件不存在"));
        assert_eq!(fs::read(&song).unwrap(), b"orig");
    }

    #[test]
    fn video_replace_rejects_missing_images_without_touching_disk() {
        let dir = tempfile::tempdir().unwrap();
        let ff = dir.path().join("fake-ffmpeg");
        let src = dir.path().join("clip.mp4");
        fs::write(&ff, b"x").unwrap();
        fs::write(&src, b"video").unwrap();
        let req = json!({"path": src.to_string_lossy(), "head_image": ""});
        let err = request(&ff, "video_replace", &req, dir.path(), &no_progress).unwrap_err();
        assert!(err.to_string().contains("至少"));
        assert_eq!(fs::read(&src).unwrap(), b"video");
        assert!(!dir.path().join("clip_换帧.mp4").exists());
    }
}
