//! 音频抽取/转码（迁移自 audio_utils.py 的 FFmpeg 处理）。
//!
//! 只使用调用方传入的 ffmpeg，不依赖 ffprobe；通过文本探测识别音轨。

use super::probe::{self, AudioProbe};
use super::util;
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
struct AudioFormat {
    key: &'static str,
    name: &'static str,
    ext: &'static str,
    codec: &'static str,
    bitrates: &'static [u32],
    stream_copy_from: &'static [&'static str],
    lossless: bool,
}

const MP3_BITRATES: &[u32] = &[128, 192, 320];
const M4A_BITRATES: &[u32] = &[96, 128, 192, 256];
const OPUS_BITRATES: &[u32] = &[96, 128, 192];

const FORMATS: &[AudioFormat] = &[
    AudioFormat {
        key: "mp3",
        name: "MP3",
        ext: ".mp3",
        codec: "libmp3lame",
        bitrates: MP3_BITRATES,
        stream_copy_from: &["mp3"],
        lossless: false,
    },
    AudioFormat {
        key: "m4a",
        name: "M4A (AAC)",
        ext: ".m4a",
        codec: "aac",
        bitrates: M4A_BITRATES,
        stream_copy_from: &["aac"],
        lossless: false,
    },
    AudioFormat {
        key: "flac",
        name: "FLAC",
        ext: ".flac",
        codec: "flac",
        bitrates: &[],
        stream_copy_from: &[],
        lossless: true,
    },
    AudioFormat {
        key: "wav",
        name: "WAV",
        ext: ".wav",
        codec: "pcm_s16le",
        bitrates: &[],
        stream_copy_from: &[],
        lossless: true,
    },
    AudioFormat {
        key: "opus",
        name: "OPUS",
        ext: ".opus",
        codec: "libopus",
        bitrates: OPUS_BITRATES,
        stream_copy_from: &["opus"],
        lossless: false,
    },
    AudioFormat {
        key: "copy",
        name: "保持原样",
        ext: "",
        codec: "",
        bitrates: &[],
        stream_copy_from: &[],
        lossless: true,
    },
];

fn find_format(key: &str) -> Option<&'static AudioFormat> {
    FORMATS.iter().find(|f| f.key == key)
}

fn natural_ext(codec: &str) -> &'static str {
    match codec.to_ascii_lowercase().as_str() {
        "aac" => ".m4a",
        "mp3" => ".mp3",
        "flac" => ".flac",
        "opus" => ".opus",
        "vorbis" => ".ogg",
        "ac3" => ".ac3",
        "eac3" => ".eac3",
        "alac" => ".m4a",
        "pcm_s16le" | "pcm_s24le" => ".wav",
        _ => ".mka",
    }
}

fn get_str<'a>(req: &'a Value, key: &str) -> Option<&'a str> {
    req.get(key).and_then(|v| v.as_str())
}

fn number_value(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        _ => None,
    }
}

fn opt_u32(req: &Value, key: &str, default: u32) -> Result<u32> {
    match req.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => {
            let number = number_value(v).ok_or_else(|| anyhow!("参数 {key} 必须是非负整数"))?;
            if number < 0.0 || number.fract() != 0.0 || number > u32::MAX as f64 {
                return Err(anyhow!("参数 {key} 必须是非负整数"));
            }
            Ok(number as u32)
        }
    }
}

fn opt_f64(req: &Value, key: &str, default: f64) -> Result<f64> {
    match req.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => number_value(v).ok_or_else(|| anyhow!("参数 {key} 必须是数字")),
    }
}

fn opt_time(req: &Value, key: &str) -> Result<Option<f64>> {
    match req.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let value = number_value(v).ok_or_else(|| anyhow!("参数 {key} 必须是数字"))?;
            if value < 0.0 {
                return Err(anyhow!("参数 {key} 不能为负数"));
            }
            Ok(Some(value))
        }
    }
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

fn opt_bool(req: &Value, key: &str, default: bool) -> Result<bool> {
    match req.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => parse_bool_value(v).ok_or_else(|| anyhow!("参数 {key} 必须是布尔值")),
    }
}

fn output_dir(req: &Value, default_dir: &Path) -> PathBuf {
    match get_str(req, "output_dir") {
        Some(s) if !s.trim().is_empty() => PathBuf::from(s),
        _ => default_dir.to_path_buf(),
    }
}

fn info_json(info: &AudioProbe) -> Value {
    json!({
        "duration": info.duration,
        "codec": info.codec,
        "bitrate": info.bitrate,
        "sample_rate": info.sample_rate,
        "channels": info.channels,
        "channel_layout": info.channel_layout,
        "stream_index": info.stream_index,
        "title": info.title,
    })
}

pub(super) fn action_probe(ffmpeg: &Path, req: &Value) -> Result<Value> {
    let path_text = get_str(req, "path").unwrap_or("");
    if path_text.trim().is_empty() || !Path::new(path_text).is_file() {
        return Err(anyhow!("文件不存在"));
    }
    let stream_index = opt_u32(req, "stream_index", 0)? as usize;
    util::ensure_file(ffmpeg, "ffmpeg")?;
    let info = probe::probe_audio(ffmpeg, Path::new(path_text), stream_index)?;
    Ok(info_json(&info))
}

fn build_output_name(info: &AudioProbe, opts: &ExtractOptions, fmt: &AudioFormat) -> String {
    let stem = info
        .path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("audio");
    let replaced = opts
        .name_template
        .replace("{name}", stem)
        .replace("{ext}", "");
    let mut base = util::sanitize_filename(&replaced, 120, "audio");
    base = base
        .trim_matches(|c: char| c == ' ' || c == '.' || c == '_' || c == '-')
        .to_string();
    if base.is_empty() {
        base = "audio".to_string();
    }
    let ext = if fmt.key == "copy" || fmt.ext.is_empty() {
        natural_ext(&info.codec).to_string()
    } else {
        fmt.ext.to_string()
    };
    format!("{base}{ext}")
}

struct ExtractOptions {
    output_dir: PathBuf,
    bitrate: u32,
    sample_rate: u32,
    channels: u32,
    volume_db: f64,
    start: Option<f64>,
    end: Option<f64>,
    name_template: String,
    overwrite_skip: bool,
    stream_index: usize,
}

pub(super) fn action_extract(
    ffmpeg: &Path,
    req: &Value,
    default_dir: &Path,
    progress: &dyn Fn(f64, &str),
) -> Result<Value> {
    let path_text = get_str(req, "path").unwrap_or("");
    if path_text.trim().is_empty() {
        return Err(anyhow!("文件不存在："));
    }
    let src = PathBuf::from(path_text);
    util::ensure_file(&src, "文件")?;

    let fmt_key = get_str(req, "format")
        .or_else(|| get_str(req, "fmt"))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("mp3")
        .trim()
        .to_ascii_lowercase();
    let fmt = find_format(&fmt_key).ok_or_else(|| anyhow!("不支持的格式：{fmt_key}"))?;
    let bitrate = opt_u32(req, "bitrate", 320)?;
    let sample_rate = opt_u32(req, "sample_rate", 0)?;
    let channels = opt_u32(req, "channels", 0)?;
    if channels > 8 {
        return Err(anyhow!("声道数不合法：{channels}"));
    }
    let volume_db = opt_f64(req, "volume_db", 0.0)?;
    let start = opt_time(req, "start")?;
    let end = opt_time(req, "end")?;
    if let (Some(s), Some(e)) = (start, end) {
        if e <= s {
            return Err(anyhow!("结束时间必须大于开始时间"));
        }
    }
    let stream_index = opt_u32(req, "stream_index", 0)? as usize;
    let name_template = get_str(req, "name_template")
        .filter(|s| !s.is_empty())
        .unwrap_or("{name}")
        .to_string();
    let overwrite_skip = opt_bool(req, "overwrite_skip", true)?;
    util::ensure_file(ffmpeg, "ffmpeg")?;

    let opts = ExtractOptions {
        output_dir: output_dir(req, default_dir),
        bitrate,
        sample_rate,
        channels,
        volume_db,
        start,
        end,
        name_template,
        overwrite_skip,
        stream_index,
    };
    let info = probe::probe_audio(ffmpeg, &src, opts.stream_index)?;
    let out_dir = opts.output_dir.clone();
    let fname = build_output_name(&info, &opts, fmt);
    let candidate = out_dir.join(&fname);
    let candidate_exists = fs::symlink_metadata(&candidate).is_ok();
    if candidate_exists && opts.overwrite_skip {
        let size = fs::metadata(&candidate).map(|m| m.len()).unwrap_or(0);
        return Ok(json!({
            "path": candidate.to_string_lossy().to_string(),
            "bytes_written": size,
            "seconds": 0.0,
            "skipped": true,
            "stream_copy": false,
            "note": "",
            "info": info_json(&info),
        }));
    }
    let dst = if candidate_exists {
        util::unique_output_path(&out_dir, &fname)?
    } else {
        fs::create_dir_all(&out_dir)
            .map_err(|e| anyhow!("创建输出目录失败（{}）：{e}", out_dir.display()))?;
        candidate
    };
    if util::same_path(&dst, &src) {
        return Ok(json!({
            "path": dst.to_string_lossy().to_string(),
            "bytes_written": fs::metadata(&dst).map(|m| m.len()).unwrap_or(0),
            "seconds": 0.0,
            "skipped": true,
            "stream_copy": false,
            "note": "",
            "info": info_json(&info),
        }));
    }

    let want_change = opts.sample_rate > 0
        || opts.channels > 0
        || opts.volume_db.abs() > 0.01
        || opts.start.is_some()
        || opts.end.is_some();
    let can_copy =
        fmt.key != "copy" && fmt.stream_copy_from.iter().any(|c| *c == info.codec) && !want_change;
    let is_copy = fmt.key == "copy" || can_copy;

    let mut cmd = util::command(ffmpeg);
    cmd.arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-y");
    if let Some(s) = opts.start {
        if s > 0.0 {
            cmd.arg("-ss").arg(format!("{:.3}", s));
        }
    }
    cmd.args(["-protocol_whitelist", "file,pipe", "-i"])
        .arg(&info.path);
    if let Some(e) = opts.end {
        let s = opts.start.unwrap_or(0.0);
        let dur = (e - s).max(0.01);
        cmd.arg("-t").arg(format!("{:.3}", dur));
    }
    cmd.arg("-map")
        .arg(format!("0:a:{}?", info.stream_index))
        .arg("-vn");
    if is_copy {
        cmd.arg("-c:a").arg("copy");
    } else {
        cmd.arg("-c:a").arg(fmt.codec);
        if !fmt.bitrates.is_empty() && opts.bitrate > 0 {
            cmd.arg("-b:a").arg(format!("{}k", opts.bitrate));
        }
        if fmt.key == "mp3" && opts.bitrate >= 320 {
            cmd.arg("-q:a").arg("0");
        }
        if fmt.key == "opus" {
            cmd.arg("-application").arg("audio");
        }
        if fmt.key == "flac" {
            cmd.arg("-compression_level").arg("8");
        }
    }
    if opts.sample_rate > 0 {
        cmd.arg("-ar").arg(opts.sample_rate.to_string());
    }
    if opts.channels > 0 {
        cmd.arg("-ac").arg(opts.channels.to_string());
    }
    if opts.volume_db.abs() > 0.01 {
        cmd.arg("-af")
            .arg(format!("volume={:.2}dB", opts.volume_db));
    }
    let title = if info.title.trim().is_empty() {
        info.path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("audio")
            .to_string()
    } else {
        info.title.clone()
    };
    cmd.arg("-metadata").arg(format!("title={title}"));
    cmd.arg(&dst);

    let started = Instant::now();
    util::emit_progress(progress, 5.0, "正在处理…");
    let result = util::run_command(cmd, Some(Duration::from_secs(7200)));
    let (ok, _stdout, err) = match result {
        Ok(v) => v,
        Err(e) => {
            util::clean(&dst)?;
            return Err(e);
        }
    };
    let bytes = fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
    if !ok || bytes == 0 {
        util::clean(&dst)?;
        return Err(anyhow!(
            "处理失败（{}）。\n可能这个文件没有音轨，或者格式不受支持。\n{}",
            info.path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| info.path.display().to_string()),
            util::tail(&err, 300)
        ));
    }
    util::emit_progress(progress, 100.0, "完成");

    let mut note = String::new();
    let expect = if opts.start.is_some() || opts.end.is_some() {
        let s = opts.start.unwrap_or(0.0);
        let e = opts.end.unwrap_or(info.duration);
        (e - s).max(0.0)
    } else {
        info.duration
    };
    match probe::probe_audio(ffmpeg, &dst, 0) {
        Ok(out_info) => {
            if out_info.duration <= 0.0 {
                note = "产物时长异常，请检查".to_string();
            } else if expect > 5.0 && out_info.duration < expect * 0.7 {
                note = format!(
                    "产物偏短（{:.0}s / 应为 {:.0}s）",
                    out_info.duration, expect
                );
            }
        }
        Err(_) => {
            note = "产物无法解析".to_string();
        }
    }

    Ok(json!({
        "path": dst.to_string_lossy().to_string(),
        "bytes_written": bytes,
        "seconds": started.elapsed().as_secs_f64(),
        "skipped": false,
        "stream_copy": is_copy,
        "note": note,
        "info": info_json(&info),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_name_is_sanitized_and_keeps_format_extension() {
        let info = AudioProbe {
            path: PathBuf::from("../song.tmp.mp3"),
            duration: 1.0,
            codec: "mp3".to_string(),
            bitrate: 128000,
            sample_rate: 44100,
            channels: 2,
            channel_layout: "stereo".to_string(),
            stream_index: 0,
            title: String::new(),
        };
        let fmt = find_format("m4a").unwrap();
        let opts = ExtractOptions {
            output_dir: PathBuf::from("."),
            bitrate: 128,
            sample_rate: 0,
            channels: 0,
            volume_db: 0.0,
            start: None,
            end: None,
            name_template: "../{name}".to_string(),
            overwrite_skip: true,
            stream_index: 0,
        };
        let name = build_output_name(&info, &opts, fmt);
        assert_eq!(name, "song.tmp.m4a");
        assert!(!name.contains('/'));
        assert!(!name.contains('\\'));
    }

    #[test]
    fn formats_are_complete_and_unique() {
        let keys: Vec<&str> = FORMATS.iter().map(|f| f.key).collect();
        assert_eq!(keys, vec!["mp3", "m4a", "flac", "wav", "opus", "copy"]);
        assert_eq!(natural_ext("aac"), ".m4a");
        assert_eq!(natural_ext("unknown"), ".mka");
        assert!(find_format("flac").unwrap().lossless);
    }
}
