//! 视频工具：探测、切割、拼接、首尾帧提取、首尾帧替换。

use super::probe::{self, MediaInfo};
use super::util;
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn get_str<'a>(req: &'a Value, key: &str) -> Option<&'a str> {
    req.get(key).and_then(|v| v.as_str())
}

fn output_dir(req: &Value, default_dir: &Path) -> PathBuf {
    match get_str(req, "output_dir") {
        Some(s) if !s.trim().is_empty() => PathBuf::from(s),
        _ => default_dir.to_path_buf(),
    }
}

fn source_stem(src: &Path) -> String {
    let raw = src.file_stem().and_then(|s| s.to_str()).unwrap_or("video");
    util::sanitize_filename(raw, 80, "video")
}

fn source_ext(src: &Path) -> String {
    let raw = src.extension().and_then(|s| s.to_str()).unwrap_or("");
    if raw.trim().is_empty() {
        return ".mp4".to_string();
    }
    let clean: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .take(16)
        .collect();
    if clean.trim_matches('.').is_empty() {
        ".mp4".to_string()
    } else {
        format!(".{clean}")
    }
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn parse_bool_value(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(v) => Some(*v),
        Value::Number(n) => match n.as_i64() {
            Some(0) => Some(false),
            Some(1) => Some(true),
            _ => None,
        },
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn parse_bool_default(req: &Value, key: &str, default: bool) -> Result<bool> {
    match req.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => parse_bool_value(v).ok_or_else(|| anyhow!("参数 {key} 必须是布尔值")),
    }
}

fn parse_crf(req: &Value) -> Result<i64> {
    let crf = match req.get("crf") {
        None | Some(Value::Null) => 18,
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f.fract() == 0.0 {
                    f as i64
                } else {
                    return Err(anyhow!("crf 必须是整数"));
                }
            } else {
                return Err(anyhow!("crf 必须是整数"));
            }
        }
        Some(Value::String(s)) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| anyhow!("crf 必须是整数"))?,
        _ => return Err(anyhow!("crf 必须是整数")),
    };
    if !(0..=51).contains(&crf) {
        return Err(anyhow!("crf 必须在 0 到 51 之间"));
    }
    Ok(crf)
}

pub(super) fn action_probe(ffmpeg: &Path, req: &Value) -> Result<Value> {
    let path_text = get_str(req, "path").unwrap_or("");
    if path_text.trim().is_empty() || !Path::new(path_text).is_file() {
        return Err(anyhow!("文件不存在"));
    }
    util::ensure_file(ffmpeg, "ffmpeg")?;
    let info = probe::probe_video(ffmpeg, Path::new(path_text))?;
    Ok(json!({
        "duration": info.duration,
        "width": info.width,
        "height": info.height,
        "vcodec": info.vcodec,"acodec":info.acodec, "pix_fmt":info.pix_fmt,"sar":info.sar,
        "rotation":info.rotation,"bit_rate":info.bit_rate,"video_stream":info.stream_id,"frames":info.frame_count,"container":info.container,
        "fps": info.fps(),
        "has_audio": info.has_audio,
        "size": info.size_bytes,
    }))
}

fn parse_at(req: &Value) -> Result<f64> {
    let value = match req.get("at") {
        None | Some(Value::Null) => return Err(anyhow!("请填写切割时间点。")),
        Some(Value::Number(n)) => n.as_f64().ok_or_else(|| anyhow!("切割时间点格式不对。"))?,
        Some(Value::String(s)) => return probe::parse_timecode(s),
        _ => return Err(anyhow!("切割时间点格式不对。")),
    };
    if !value.is_finite() {
        return Err(anyhow!("切割时间点格式不对。"));
    }
    if value <= 0.0 {
        return Err(anyhow!("时间点必须大于 0。"));
    }
    Ok(value)
}

pub(super) fn action_cut(
    ffmpeg: &Path,
    req: &Value,
    default_dir: &Path,
    progress: &dyn Fn(f64, &str),
) -> Result<Value> {
    let src_text = get_str(req, "path").unwrap_or("");
    if src_text.trim().is_empty() {
        return Err(anyhow!("视频不存在："));
    }
    let src = PathBuf::from(src_text);
    util::ensure_file(&src, "视频")?;
    let cut_at = parse_at(req)?;
    let mode = get_str(req, "mode")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("fast")
        .trim()
        .to_string();
    if mode != "fast" && mode != "exact" {
        return Err(anyhow!("不支持的切割模式：{mode}"));
    }
    util::ensure_file(ffmpeg, "ffmpeg")?;

    let info = probe::probe_video(ffmpeg, &src)?;
    let duration = info.duration;
    if !duration.is_finite() || duration <= 0.0 {
        return Err(anyhow!("无法读取视频时长，可能是损坏文件。"));
    }
    if !cut_at.is_finite() || cut_at >= duration {
        return Err(anyhow!(
            "切割点 {} 超出视频范围（视频时长 {}）。",
            probe::format_timecode(cut_at),
            probe::format_timecode(duration)
        ));
    }

    let out_dir = output_dir(req, default_dir);
    let stem = source_stem(&src);
    let ext = source_ext(&src);
    let p1 = util::unique_output_path(&out_dir, &format!("{stem}_前段{ext}"))?;
    let p2 = util::unique_output_path(&out_dir, &format!("{stem}_后段{ext}"))?;
    if util::same_path(&p1, &src) || util::same_path(&p2, &src) {
        return Err(anyhow!("输出路径不能覆盖源视频"));
    }

    let mut modes: Vec<&str> = vec![mode.as_str()];
    if mode == "fast" && duration > 1.0 {
        modes.push("exact");
    }
    let mut last_err = String::new();
    for current in modes {
        let first = cut_once(ffmpeg, &src, &p1, 0.0, Some(cut_at), current);
        if let Err(e) = first {
            last_err = e.to_string();
            util::clean(&p1)?;
            util::clean(&p2)?;
            continue;
        }
        util::emit_progress(progress, 50.0, "前半段完成，正在输出后半段…");
        if let Err(e) = cut_once(ffmpeg, &src, &p2, cut_at, None, current) {
            last_err = e.to_string();
            util::clean(&p1)?;
            util::clean(&p2)?;
            continue;
        }
        if current == "fast" {
            let why = verify_cut(ffmpeg, &p1, &p2, cut_at, duration);
            if !why.is_empty() {
                last_err = why;
                util::clean(&p1)?;
                util::clean(&p2)?;
                continue;
            }
        }

        let part1_seconds = probe::probe_video(ffmpeg, &p1)?.duration;
        let part2_seconds = probe::probe_video(ffmpeg, &p2)?.duration;
        util::emit_progress(progress, 100.0, "完成");
        return Ok(json!({
            "part1": p1.to_string_lossy().to_string(),
            "part2": p2.to_string_lossy().to_string(),
            "part1_seconds": part1_seconds,
            "part2_seconds": part2_seconds,
        }));
    }

    Err(anyhow!("切割失败：{last_err}"))
}

fn cut_timeout(dur: Option<f64>) -> Duration {
    let secs = match dur {
        None => 7200.0,
        Some(d) => {
            let scaled = if d.is_finite() { d * 60.0 } else { 600.0 };
            scaled.max(600.0)
        }
    };
    Duration::from_secs(secs as u64)
}

fn build_cut_command(
    ffmpeg: &Path,
    src: &Path,
    dst: &Path,
    start: f64,
    end: Option<f64>,
    mode: &str,
) -> std::process::Command {
    let dur = end.map(|e| (e - start).max(0.01));
    let mut cmd = util::command(ffmpeg);
    cmd.arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-y")
        .args(["-protocol_whitelist", "file,pipe", "-i"])
        .arg(src);

    if mode == "fast" {
        if start > 0.0 {
            cmd.arg("-ss").arg(format!("{:.3}", start));
        }
        cmd.arg("-c")
            .arg("copy")
            .arg("-avoid_negative_ts")
            .arg("make_zero");
        if let Some(d) = dur {
            cmd.arg("-to").arg(format!("{:.3}", d));
        }
    } else {
        if start > 0.0 {
            cmd.arg("-ss").arg(format!("{:.3}", start));
        }
        cmd.arg("-c:v")
            .arg("libx264")
            .arg("-preset")
            .arg("veryfast")
            .arg("-crf")
            .arg("18")
            .arg("-c:a")
            .arg("aac")
            .arg("-b:a")
            .arg("192k");
        if let Some(d) = dur {
            cmd.arg("-t").arg(format!("{:.3}", d));
        }
    }
    cmd.arg(dst);
    cmd
}

fn cut_once(
    ffmpeg: &Path,
    src: &Path,
    dst: &Path,
    start: f64,
    end: Option<f64>,
    mode: &str,
) -> Result<()> {
    let dur = end.map(|e| (e - start).max(0.01));
    let cmd = build_cut_command(ffmpeg, src, dst, start, end, mode);
    let (ok, _out, err) = util::run_command(cmd, Some(cut_timeout(dur)))?;
    let len = fs::metadata(dst).map(|m| m.len()).unwrap_or(0);
    if !ok || len == 0 {
        util::clean(dst)?;
        return Err(anyhow!(
            "ffmpeg 切割失败（{}）：{}",
            display_name(src),
            util::tail(&err, 400)
        ));
    }
    Ok(())
}

fn verify_cut(ffmpeg: &Path, p1: &Path, p2: &Path, cut_at: f64, total: f64) -> String {
    for (path, expect) in [(p1, cut_at), (p2, (total - cut_at).max(0.0))] {
        if expect < 1.0 {
            continue;
        }
        let info = match probe::probe_video(ffmpeg, path) {
            Ok(info) => info,
            Err(e) => return format!("校验异常：{}", util::tail(&e.to_string(), 60)),
        };
        let fps = if info.fps() > 0.0 { info.fps() } else { 30.0 };
        let n = match probe::exact_frame_count(ffmpeg, path) {
            Ok(n) => n,
            Err(e) => return format!("校验异常：{}", util::tail(&e.to_string(), 60)),
        };
        if n == 0 {
            continue;
        }
        let real = n as f64 / fps;
        if real < expect * 0.85 {
            return format!(
                "{} 实际只有 {:.1}s，应为 {:.1}s",
                display_name(path),
                real,
                expect
            );
        }
    }
    String::new()
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn probe_join_inputs(ffmpeg: &Path, items: &[PathBuf]) -> (bool, String, Vec<Option<MediaInfo>>) {
    let mut infos: Vec<Option<MediaInfo>> = Vec::with_capacity(items.len());
    let mut compatible = true;
    let mut reason = String::new();
    let mut first_sig: Option<(u32, u32, String, String, f64)> = None;
    for path in items {
        match probe::probe_video(ffmpeg, path) {
            Ok(info) => {
                let sig = (
                    info.width,
                    info.height,
                    info.vcodec.to_ascii_lowercase(),
                    info.acodec.to_ascii_lowercase(),
                    round2(info.fps()),
                );
                if let Some(base) = first_sig.as_ref() {
                    if compatible && *base != sig {
                        compatible = false;
                        reason = format!(
                            "{} 的参数与第一个不同（{}×{} / {}）",
                            display_name(path),
                            info.width,
                            info.height,
                            info.vcodec
                        );
                    }
                } else {
                    first_sig = Some(sig);
                }
                infos.push(Some(info));
            }
            Err(e) => {
                if compatible {
                    compatible = false;
                    reason = format!("无法解析 {}：{}", display_name(path), e);
                }
                infos.push(None);
            }
        }
    }
    (compatible, reason, infos)
}

pub(super) fn action_join(
    ffmpeg: &Path,
    req: &Value,
    default_dir: &Path,
    progress: &dyn Fn(f64, &str),
) -> Result<Value> {
    let raw_paths = req.get("paths").and_then(|v| v.as_array());
    let list = raw_paths.ok_or_else(|| anyhow!("至少需要 2 个视频"))?;
    if list.len() < 2 {
        return Err(anyhow!("至少需要 2 个视频"));
    }
    let mut items: Vec<PathBuf> = Vec::with_capacity(list.len());
    for item in list {
        let text = item
            .as_str()
            .ok_or_else(|| anyhow!("视频路径列表格式不对"))?;
        if text.trim().is_empty() {
            return Err(anyhow!("视频路径不能为空"));
        }
        items.push(PathBuf::from(text));
    }
    for path in &items {
        if !path.is_file() {
            return Err(anyhow!("文件不存在：{}", path.display()));
        }
    }
    let mode = get_str(req, "mode")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("smart")
        .trim()
        .to_string();
    if !matches!(mode.as_str(), "smart" | "copy" | "reencode") {
        return Err(anyhow!("不支持的拼接模式：{mode}"));
    }
    util::ensure_file(ffmpeg, "ffmpeg")?;

    let out_dir = output_dir(req, default_dir);
    let raw_name = get_str(req, "name")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("拼接结果.mp4");
    let mut name = util::sanitize_filename(raw_name, 120, "拼接结果.mp4");
    if Path::new(&name).extension().is_none() {
        name.push_str(".mp4");
    }
    let out = util::unique_output_path(&out_dir, &name)?;
    if items.iter().any(|p| util::same_path(&out, p)) {
        return Err(anyhow!("输出路径不能覆盖输入视频"));
    }

    let (compatible, _reason, infos) = if mode == "copy" {
        (true, String::new(), Vec::new())
    } else {
        probe_join_inputs(ffmpeg, &items)
    };
    let use_copy = mode == "copy" || (mode == "smart" && compatible);

    util::emit_progress(progress, 10.0, "正在拼接…");
    if use_copy {
        join_copy(ffmpeg, &items, &out)?;
    } else {
        join_reencode(ffmpeg, &items, &infos, &out)?;
    }

    let seconds = probe::probe_video(ffmpeg, &out)?.duration;
    util::emit_progress(progress, 100.0, "完成");
    Ok(json!({
        "path": out.to_string_lossy().to_string(),
        "seconds": seconds,
        "count": items.len(),
    }))
}

pub(super) fn concat_list(items: &[PathBuf], out: &Path) -> Result<util::TempPath> {
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let (_list_path, list_guard) = util::create_temp_in(parent, "concat", ".txt")?;
    let mut content = String::new();
    for path in items {
        let resolved = fs::canonicalize(path)?;
        let text = resolved.to_string_lossy();
        if text.contains('\n') || text.contains('\r') {
            return Err(anyhow!("路径包含换行符，无法使用流复制拼接"));
        }
        let safe = text.replace('\'', "'\\''");
        content.push_str(&format!("file '{safe}'\n"));
    }
    fs::write(list_guard.path(), content).map_err(|e| anyhow!("写入 concat 清单失败：{e}"))?;
    Ok(list_guard)
}

pub(super) fn join_copy(ffmpeg: &Path, items: &[PathBuf], out: &Path) -> Result<()> {
    let list_guard = concat_list(items, out)?;
    let mut cmd = util::command(ffmpeg);
    cmd.arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-y")
        .arg("-f")
        .arg("concat")
        .arg("-safe")
        .arg("0")
        .args(["-protocol_whitelist", "file,pipe", "-i"])
        .arg(list_guard.path())
        .arg("-c")
        .arg("copy")
        .arg("-avoid_negative_ts")
        .arg("make_zero")
        .arg(out);
    let (ok, _stdout, err) = util::run_command(cmd, Some(Duration::from_secs(7200)))?;
    let len = fs::metadata(out).map(|m| m.len()).unwrap_or(0);
    drop(list_guard);
    if !ok || len == 0 {
        util::clean(out)?;
        return Err(anyhow!(
            "流复制拼接失败（片段参数可能不一致）：{}",
            util::tail(&err, 400)
        ));
    }
    Ok(())
}

fn join_reencode(
    ffmpeg: &Path,
    items: &[PathBuf],
    infos: &[Option<MediaInfo>],
    out: &Path,
) -> Result<()> {
    let mut target_w = 0_u32;
    let mut target_h = 0_u32;
    for info in infos.iter().flatten() {
        let w = info.width;
        let h = info.height;
        if w as u64 * h as u64 > target_w as u64 * target_h as u64 {
            target_w = w;
            target_h = h;
        }
    }
    if target_w == 0 || target_h == 0 {
        target_w = 1920;
        target_h = 1080;
    }
    target_w -= target_w % 2;
    target_h -= target_h % 2;
    if target_w == 0 {
        target_w = 2;
    }
    if target_h == 0 {
        target_h = 2;
    }

    let mut parts: Vec<String> = Vec::new();
    for idx in 0..items.len() {
        parts.push(format!(
            "[{idx}:v]scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps=30[v{idx}]",
            idx = idx,
            w = target_w,
            h = target_h
        ));
        parts.push(format!(
            "[{idx}:a]aresample=44100,aformat=channel_layouts=stereo[a{idx}]",
            idx = idx
        ));
    }
    let concat_inputs: String = (0..items.len()).map(|i| format!("[v{i}][a{i}]")).collect();
    parts.push(format!(
        "{concat_inputs}concat=n={}:v=1:a=1[outv][outa]",
        items.len()
    ));
    let filter_complex = parts.join(";");

    let mut cmd = util::command(ffmpeg);
    cmd.arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-y");
    for path in items {
        cmd.args(["-protocol_whitelist", "file,pipe", "-i"])
            .arg(path);
    }
    cmd.arg("-filter_complex")
        .arg(&filter_complex)
        .arg("-map")
        .arg("[outv]")
        .arg("-map")
        .arg("[outa]")
        .arg("-c:v")
        .arg("libx264")
        .arg("-preset")
        .arg("veryfast")
        .arg("-crf")
        .arg("20")
        .arg("-c:a")
        .arg("aac")
        .arg("-b:a")
        .arg("192k")
        .arg("-movflags")
        .arg("+faststart")
        .arg(out);

    let total: f64 = infos
        .iter()
        .flatten()
        .map(|i| {
            if i.duration.is_finite() {
                i.duration.max(0.0)
            } else {
                0.0
            }
        })
        .sum();
    let timeout_secs = (total * 120.0).max(1800.0);
    let (ok, _stdout, err) =
        util::run_command(cmd, Some(Duration::from_secs(timeout_secs as u64)))?;
    let len = fs::metadata(out).map(|m| m.len()).unwrap_or(0);
    if !ok || len == 0 {
        util::clean(out)?;
        return Err(anyhow!("重编码拼接失败：{}", util::tail(&err, 400)));
    }
    Ok(())
}

pub(super) fn action_frames(ffmpeg: &Path, req: &Value, default_dir: &Path) -> Result<Value> {
    let src_text = get_str(req, "path").unwrap_or("");
    if src_text.trim().is_empty() {
        return Err(anyhow!("视频文件不存在"));
    }
    let src = PathBuf::from(src_text);
    util::ensure_file(&src, "视频文件")?;
    util::ensure_file(ffmpeg, "ffmpeg")?;

    let out_dir = output_dir(req, default_dir);
    let stem = source_stem(&src);
    let f1 = util::unique_output_path(&out_dir, &format!("{stem}_首帧.jpg"))?;
    let f2 = util::unique_output_path(&out_dir, &format!("{stem}_尾帧.jpg"))?;
    if util::same_path(&f1, &src) || util::same_path(&f2, &src) {
        return Err(anyhow!("输出路径不能覆盖源视频"));
    }

    if let Err(e) = extract_first_frame(ffmpeg, &src, &f1) {
        util::clean(&f1)?;
        util::clean(&f2)?;
        return Err(e);
    }
    if let Err(e) = extract_last_frame(ffmpeg, &src, &f2) {
        util::clean(&f1)?;
        util::clean(&f2)?;
        return Err(e);
    }
    Ok(json!({
        "first": f1.to_string_lossy().to_string(),
        "last": f2.to_string_lossy().to_string(),
    }))
}

fn image_format_for(out: &Path) -> String {
    out.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.trim_start_matches('.').to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "png".to_string())
}

fn image_encode_args(image_format: &str, quality: i32) -> Vec<String> {
    let fmt = image_format.trim_start_matches('.').to_ascii_lowercase();
    let qc = quality.clamp(1, 100);
    if fmt == "jpg" || fmt == "jpeg" {
        let q = (((100 - qc) as f64) * 0.29 + 2.0).round() as i32;
        vec!["-q:v".to_string(), q.clamp(2, 31).to_string()]
    } else if fmt == "webp" {
        vec!["-quality".to_string(), qc.to_string()]
    } else {
        Vec::new()
    }
}

fn check_output_absent(path: &Path) -> Result<()> {
    if fs::symlink_metadata(path).is_ok() {
        return Err(anyhow!("输出文件已存在：{}", path.display()));
    }
    Ok(())
}

fn extract_first_frame(ffmpeg: &Path, video: &Path, out: &Path) -> Result<()> {
    util::ensure_file(video, "视频文件")?;
    check_output_absent(out)?;
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| anyhow!("创建输出目录失败（{}）：{e}", parent.display()))?;
    }
    let format = image_format_for(out);
    let mut cmd = util::command(ffmpeg);
    cmd.arg("-y")
        .arg("-v")
        .arg("error")
        .args(["-protocol_whitelist", "file,pipe", "-i"])
        .arg(video)
        .arg("-map")
        .arg("0:v:0")
        .arg("-frames:v")
        .arg("1")
        .arg("-update")
        .arg("1");
    for arg in image_encode_args(&format, 95) {
        cmd.arg(arg);
    }
    cmd.arg(out);
    let (ok, _stdout, err) = util::run_command(cmd, None)?;
    let len = fs::metadata(out).map(|m| m.len()).unwrap_or(0);
    if !ok || len == 0 {
        util::clean(out)?;
        return Err(anyhow!(
            "首帧提取失败：{}：{}",
            display_name(video),
            util::tail(&err, 400)
        ));
    }
    Ok(())
}

fn extract_last_frame(ffmpeg: &Path, video: &Path, out: &Path) -> Result<()> {
    util::ensure_file(video, "视频文件")?;
    check_output_absent(out)?;
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| anyhow!("创建输出目录失败（{}）：{e}", parent.display()))?;
    }
    let format = image_format_for(out);
    let mut fast = util::command(ffmpeg);
    fast.arg("-y")
        .arg("-v")
        .arg("error")
        .arg("-sseof")
        .arg("-1")
        .args(["-protocol_whitelist", "file,pipe", "-i"])
        .arg(video)
        .arg("-map")
        .arg("0:v:0")
        .arg("-update")
        .arg("1");
    for arg in image_encode_args(&format, 95) {
        fast.arg(arg);
    }
    fast.arg(out);
    let (ok, _stdout, err) = util::run_command(fast, Some(Duration::from_secs(600)))?;
    let len = fs::metadata(out).map(|m| m.len()).unwrap_or(0);
    if ok && len > 0 {
        return Ok(());
    }
    util::clean(out)?;

    let info = probe::probe_video(ffmpeg, video)?;
    let info = probe::ensure_frame_count(ffmpeg, &info)?;
    let n = info.frame_count.max(1);
    let idx = n.saturating_sub(1);
    let mut precise = util::command(ffmpeg);
    precise
        .arg("-y")
        .arg("-v")
        .arg("error")
        .args(["-protocol_whitelist", "file,pipe", "-i"])
        .arg(video)
        .arg("-map")
        .arg("0:v:0")
        .arg("-vf")
        .arg(format!("select='eq(n\\,{idx})'"))
        .arg("-frames:v")
        .arg("1");
    for arg in image_encode_args(&format, 95) {
        precise.arg(arg);
    }
    precise.arg(out);
    let (ok2, _out2, err2) = util::run_command(precise, Some(Duration::from_secs(1800)))?;
    let len2 = fs::metadata(out).map(|m| m.len()).unwrap_or(0);
    if !ok2 || len2 == 0 {
        util::clean(out)?;
        let detail = if !err2.trim().is_empty() { err2 } else { err };
        return Err(anyhow!(
            "尾帧提取失败：{}：{}",
            display_name(video),
            util::tail(&detail, 400)
        ));
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct ReplaceSpec {
    video: PathBuf,
    output: PathBuf,
    head_image: Option<PathBuf>,
    tail_image: Option<PathBuf>,
    fill: String,
    crf: i64,
    preset: String,
    keep_audio: bool,
    keep_metadata: bool,
}

impl ReplaceSpec {
    fn mode(&self) -> &'static str {
        if self.head_image.is_some() && self.tail_image.is_some() {
            "both"
        } else if self.head_image.is_some() {
            "head"
        } else {
            "tail"
        }
    }

    fn validate(&self) -> Result<()> {
        util::ensure_file(&self.video, "视频文件")?;
        if self.head_image.is_none() && self.tail_image.is_none() {
            return Err(anyhow!("请至少指定一张替换图片。"));
        }
        if let Some(img) = &self.head_image {
            util::ensure_file(img, "图片文件")?;
        }
        if let Some(img) = &self.tail_image {
            util::ensure_file(img, "图片文件")?;
        }
        if !matches!(self.fill.as_str(), "black" | "white" | "blur") {
            return Err(anyhow!("不支持的填充方式：{}", self.fill));
        }
        if util::same_path(&self.output, &self.video) {
            return Err(anyhow!("输出路径不能覆盖源视频"));
        }
        if self
            .head_image
            .as_ref()
            .map(|p| util::same_path(&self.output, p))
            .unwrap_or(false)
            || self
                .tail_image
                .as_ref()
                .map(|p| util::same_path(&self.output, p))
                .unwrap_or(false)
        {
            return Err(anyhow!("输出路径不能覆盖替换图片"));
        }
        Ok(())
    }
}

fn fit_chain(src: &str, dst: &str, w: u32, h: u32, tb: &str, fill: &str, uid: &str) -> String {
    let tail =
        format!("setsar=1,format=yuv420p,trim=end_frame=1,settb={tb},setpts=PTS-STARTPTS{dst}");
    if fill == "blur" {
        let bg = format!("[bg{uid}]");
        let fg = format!("[fg{uid}]");
        let s1 = format!("[s1{uid}]");
        let s2 = format!("[s2{uid}]");
        format!(
            "{src}split=2{s1}{s2};{s1}scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},setsar=1,gblur=sigma=24{bg};{s2}scale={w}:{h}:force_original_aspect_ratio=decrease,setsar=1{fg};{bg}{fg}overlay=(W-w)/2:(H-h)/2,{tail}"
        )
    } else {
        let color = if fill == "black" { "black" } else { "white" };
        format!(
            "{src}scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color={color},{tail}"
        )
    }
}

// Labels represent physical FFmpeg inputs in order. For either single-image
// mode the sole image occupies input 1. Only "both" can have input 2.
#[allow(clippy::too_many_arguments)]
fn build_filter_graph(
    mode: &str,
    image1: Option<&str>,
    image2: Option<&str>,
    w: u32,
    h: u32,
    tb: &str,
    n: u64,
    fill: &str,
) -> Result<String> {
    let first = image1.ok_or_else(|| anyhow!("缺少第一个图片输入"))?;
    let (head, tail) = match (mode, image2) {
        ("both", Some(second)) if second != first => (Some(first), Some(second)),
        ("head", None) => (Some(first), None),
        ("tail", None) => (None, Some(first)),
        _ => return Err(anyhow!("替换模式和图片输入不匹配")),
    };
    let mut parts: Vec<String> = Vec::new();
    match mode {
        "head" => {
            let head = head.ok_or_else(|| anyhow!("缺少首帧图片"))?;
            parts.push(format!(
                "[0:v]trim=start_frame=1,settb={tb},setpts=PTS-STARTPTS[rest]"
            ));
            parts.push(fit_chain(head, "[imgH]", w, h, tb, fill, "H"));
            parts.push("[imgH][rest]concat=n=2:v=1:a=0[vout]".to_string());
        }
        "tail" => {
            let tail = tail.ok_or_else(|| anyhow!("缺少尾帧图片"))?;
            let head_part = if n > 0 {
                let cut = std::cmp::max(1, n - 1);
                format!("[0:v]trim=end_frame={cut},settb={tb},setpts=PTS-STARTPTS[main]")
            } else {
                format!("[0:v]trim=end_frame=-1,settb={tb},setpts=PTS-STARTPTS[main]")
            };
            parts.push(head_part);
            parts.push(fit_chain(tail, "[imgT]", w, h, tb, fill, "T"));
            parts.push("[main][imgT]concat=n=2:v=1:a=0[vout]".to_string());
        }
        "both" => {
            let head = head.ok_or_else(|| anyhow!("缺少首帧图片"))?;
            let tail = tail.ok_or_else(|| anyhow!("缺少尾帧图片"))?;
            let mid = if n > 0 {
                let cut = std::cmp::max(1, n - 1);
                format!(
                    "[0:v]trim=start_frame=1:end_frame={cut},settb={tb},setpts=PTS-STARTPTS[mid]"
                )
            } else {
                format!("[0:v]trim=start_frame=1,settb={tb},setpts=PTS-STARTPTS[mid]")
            };
            parts.push(mid);
            parts.push(fit_chain(head, "[imgH]", w, h, tb, fill, "H"));
            parts.push(fit_chain(tail, "[imgT]", w, h, tb, fill, "T"));
            parts.push("[imgH][mid][imgT]concat=n=3:v=1:a=0[vout]".to_string());
        }
        _ => return Err(anyhow!("未知的替换模式：{mode}")),
    }
    Ok(parts.join(";"))
}

fn capabilities(ffmpeg: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = util::command(ffmpeg);
    cmd.arg("-hide_banner").args(args);
    let (ok, out, err) = util::run_command(cmd, Some(Duration::from_secs(20)))?;
    anyhow::ensure!(ok, "FFmpeg 未能列出编码器 {}", util::tail(&err, 160));
    Ok(format!("{out}\\n{err}"))
}
fn video_encode_args(ffmpeg: &Path, spec: &ReplaceSpec) -> Result<Vec<String>> {
    let ext = spec
        .output
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))
        .unwrap_or_default();
    if ext == ".webm" {
        if !capabilities(ffmpeg, &["-encoders"])?
            .split_whitespace()
            .any(|t| t == "libvpx-vp9")
        {
            return Err(anyhow!(
                "当前 ffmpeg 不含 libvpx-vp9 编码器，无法输出 webm。请把输出格式改为 mp4。"
            ));
        }
        let mut args = vec![
            "-c:v".to_string(),
            "libvpx-vp9".to_string(),
            "-crf".to_string(),
            std::cmp::min(63, spec.crf + 12).to_string(),
            "-b:v".to_string(),
            "0".to_string(),
        ];
        if capabilities(ffmpeg, &["-h", "encoder=libvpx-vp9"])?.contains("row-mt") {
            args.push("-row-mt".to_string());
            args.push("1".to_string());
        }
        args.push("-pix_fmt".to_string());
        args.push("yuv420p".to_string());
        return Ok(args);
    }
    Ok(vec![
        "-c:v".to_string(),
        "libx264".to_string(),
        "-crf".to_string(),
        spec.crf.to_string(),
        "-preset".to_string(),
        spec.preset.clone(),
        "-pix_fmt".to_string(),
        "yuv420p".to_string(),
    ])
}

fn build_replace_command(
    ffmpeg: &Path,
    spec: &ReplaceSpec,
    info: &MediaInfo,
) -> Result<std::process::Command> {
    let tb = format!("{}/{}", info.fps_den, info.fps_num);
    let mut cmd = util::command(ffmpeg);
    cmd.arg("-y")
        .arg("-v")
        .arg("error")
        .arg("-nostdin")
        .arg("-progress")
        .arg("pipe:1")
        .arg("-nostats")
        .args(["-protocol_whitelist", "file,pipe", "-i"])
        .arg(&spec.video);

    let mut labels = Vec::new();
    for image in [&spec.head_image, &spec.tail_image].into_iter().flatten() {
        cmd.args(["-protocol_whitelist", "file,pipe", "-i"])
            .arg(image);
        labels.push(format!("[{}:v]", labels.len() + 1));
    }
    let graph = build_filter_graph(
        spec.mode(),
        labels.first().map(String::as_str),
        labels.get(1).map(String::as_str),
        info.width,
        info.height,
        &tb,
        info.frame_count,
        &spec.fill,
    )?;
    cmd.arg("-filter_complex")
        .arg(&graph)
        .arg("-map")
        .arg("[vout]");

    let ext = spec
        .output
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))
        .unwrap_or_default();
    let is_webm = ext == ".webm";
    if spec.keep_audio && info.has_audio {
        cmd.arg("-map").arg("0:a?");
        if is_webm {
            cmd.arg("-c:a").arg("libopus").arg("-b:a").arg("128k");
        } else {
            cmd.arg("-c:a").arg("copy");
        }
    }
    if spec.keep_metadata {
        cmd.arg("-map_metadata")
            .arg("0")
            .arg("-map_chapters")
            .arg("0");
    }
    for arg in video_encode_args(ffmpeg, spec)? {
        cmd.arg(arg);
    }
    if matches!(ext.as_str(), ".mp4" | ".mov" | ".m4v") {
        cmd.arg("-movflags").arg("+faststart");
    }
    cmd.arg(&spec.output);
    Ok(cmd)
}

fn replace_frames(
    ffmpeg: &Path,
    spec: &ReplaceSpec,
    progress: &dyn Fn(f64, &str),
) -> Result<PathBuf> {
    spec.validate()?;
    util::ensure_file(ffmpeg, "ffmpeg")?;
    check_output_absent(&spec.output)?;
    let info = probe::probe_video(ffmpeg, &spec.video)?;
    let info = probe::ensure_frame_count(ffmpeg, &info)?;
    if info.frame_count == 0 {
        return Err(anyhow!("无法确定视频帧数，已中止以免破坏帧序列。"));
    }
    if let Some(parent) = spec.output.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| anyhow!("创建输出目录失败（{}）：{e}", parent.display()))?;
    }

    let cmd = build_replace_command(ffmpeg, spec, &info)?;
    let total = info.frame_count;
    let started = Instant::now();
    let mut last_pct = -1.0;
    let (ok, _out, err) = util::run_progress(cmd, Some(Duration::from_secs(7200)), &mut |line| {
        if let Some(("frame", v)) = line.trim().split_once('=') {
            if let Ok(done) = v.trim().parse::<u64>() {
                let pct = (done as f64 * 100.0 / total as f64).min(99.0);
                if pct - last_pct >= 0.2 {
                    last_pct = pct;
                    let eta = if pct > 1.0 {
                        started.elapsed().as_secs_f64() / pct * (100.0 - pct)
                    } else {
                        0.0
                    };
                    let mut msg = format!("已编码 {done}/{total} 帧");
                    if eta > 1.0 {
                        msg += &format!(" · 剩余约 {} 秒", eta as u64);
                    }
                    util::emit_progress(progress, pct, &msg);
                }
            }
        }
    })?;
    if !ok {
        util::clean(&spec.output)?;
        return Err(anyhow!(
            "替换失败，请检查磁盘空间和编码格式。{}",
            util::tail(&err, 500)
        ));
    }
    let len = fs::metadata(&spec.output).map(|m| m.len()).unwrap_or(0);
    if len == 0 {
        util::clean(&spec.output)?;
        return Err(anyhow!("输出文件未生成或为空。{}", util::tail(&err, 400)));
    }
    util::emit_progress(progress, 100.0, "完成");
    Ok(spec.output.clone())
}

pub(super) fn action_replace(
    ffmpeg: &Path,
    req: &Value,
    default_dir: &Path,
    progress: &dyn Fn(f64, &str),
) -> Result<Value> {
    let src_text = get_str(req, "path").unwrap_or("");
    if src_text.trim().is_empty() {
        return Err(anyhow!("视频文件不存在"));
    }
    let src = PathBuf::from(src_text);
    util::ensure_file(&src, "视频文件")?;

    let head_text = get_str(req, "head_image").unwrap_or("");
    let tail_text = get_str(req, "tail_image").unwrap_or("");
    let head = if head_text.trim().is_empty() {
        None
    } else {
        Some(PathBuf::from(head_text))
    };
    let tail = if tail_text.trim().is_empty() {
        None
    } else {
        Some(PathBuf::from(tail_text))
    };
    if head.is_none() && tail.is_none() {
        return Err(anyhow!("至少要给一张图片（首帧或尾帧）"));
    }
    for image in head.iter().chain(tail.iter()) {
        if !image.is_file() {
            return Err(anyhow!("图片文件不存在：{}", image.display()));
        }
    }

    let fill = get_str(req, "fill")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("black")
        .trim()
        .to_ascii_lowercase();
    if !matches!(fill.as_str(), "black" | "white" | "blur") {
        return Err(anyhow!("不支持的填充方式：{fill}"));
    }
    let crf = parse_crf(req)?;
    let keep_audio = parse_bool_default(req, "keep_audio", true)?;
    util::ensure_file(ffmpeg, "ffmpeg")?;

    let out_dir = output_dir(req, default_dir);
    let stem = source_stem(&src);
    let raw_name = get_str(req, "name")
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("{stem}_换帧.mp4"));
    let mut out_name = util::sanitize_filename(&raw_name, 120, "换帧.mp4");
    if Path::new(&out_name).extension().is_none() {
        out_name.push_str(".mp4");
    }
    let out = util::unique_output_path(&out_dir, &out_name)?;
    if util::same_path(&out, &src) {
        return Err(anyhow!("输出路径不能覆盖源视频"));
    }

    let spec = ReplaceSpec {
        video: src,
        output: out,
        head_image: head,
        tail_image: tail,
        fill,
        crf,
        preset: "veryfast".to_string(),
        keep_audio,
        keep_metadata: true,
    };
    let result = replace_frames(ffmpeg, &spec, progress)?;
    let size = fs::metadata(&result).map(|m| m.len()).unwrap_or(0);
    let which = if spec.head_image.is_some() && spec.tail_image.is_some() {
        "首帧 + 尾帧"
    } else if spec.head_image.is_some() {
        "首帧"
    } else {
        "尾帧"
    };
    Ok(json!({
        "path": result.to_string_lossy().to_string(),
        "which": which,
        "size": size,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args_of(cmd: &std::process::Command) -> Vec<String> {
        cmd.get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn cut_command_seeks_after_input_and_uses_safe_args() {
        let cmd = build_cut_command(
            Path::new("ffmpeg"),
            Path::new("in put.mp4"),
            Path::new("out; rm -rf.mp4"),
            4.0,
            Some(10.0),
            "fast",
        );
        let args = args_of(&cmd);
        let i_pos = args.iter().position(|a| a == "-i").unwrap();
        let ss_pos = args.iter().position(|a| a == "-ss").unwrap();
        assert!(ss_pos > i_pos);
        assert!(args.iter().any(|a| a == "-avoid_negative_ts"));
        assert!(args.iter().any(|a| a == "-to"));
        assert_eq!(args.last().map(|s| s.as_str()), Some("out; rm -rf.mp4"));
    }

    #[test]
    fn filter_graph_modes_and_blur_labels_are_unique() {
        let head = build_filter_graph("head", Some("[1:v]"), None, 1920, 1080, "1/30", 10, "black")
            .unwrap();
        assert!(head.contains("[0:v]trim=start_frame=1"));
        assert!(head.contains("[imgH][rest]concat=n=2:v=1:a=0[vout]"));
        assert!(head.contains("pad=1920:1080"));
        assert!(head.contains("color=black"));

        let both = build_filter_graph(
            "both",
            Some("[1:v]"),
            Some("[2:v]"),
            640,
            480,
            "1/25",
            12,
            "blur",
        )
        .unwrap();
        assert!(both.contains("[0:v]trim=start_frame=1:end_frame=11"));
        assert!(both.contains("[bgH]"));
        assert!(both.contains("[bgT]"));
        assert!(both.contains("[imgH][mid][imgT]concat=n=3:v=1:a=0[vout]"));
        assert!(both.contains("gblur=sigma=24"));
        assert!(
            build_filter_graph("tail", None, Some("[1:v]"), 640, 480, "1/25", 12, "white").is_err()
        );
    }

    #[test]
    fn one_tail_image_occupies_the_first_input_and_white_is_supported() {
        let s =
            build_filter_graph("tail", Some("[1:v]"), None, 640, 480, "1/25", 12, "white").unwrap();
        assert!(s.contains("[1:v]scale="));
        assert!(s.contains("color=white"));
        assert!(s.contains("[main][imgT]concat=n=2:v=1:a=0[vout]"));
        assert!(
            build_filter_graph("both", Some("[1:v]"), None, 640, 480, "1/25", 12, "black").is_err()
        );
    }

    #[test]
    fn image_quality_args_follow_extension() {
        assert_eq!(
            image_encode_args("jpg", 95),
            vec!["-q:v".to_string(), "3".to_string()]
        );
        assert!(image_encode_args("png", 95).is_empty());
        assert_eq!(
            image_encode_args("webp", 90),
            vec!["-quality".to_string(), "90".to_string()]
        );
    }
}
