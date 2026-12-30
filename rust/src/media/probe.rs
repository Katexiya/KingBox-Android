//! 纯 ffmpeg 媒体探测：不依赖 ffprobe，适配 Android FFmpeg 3.3.2。
//!
//! 探测命令只读取 ffmpeg 打印到 stderr 的媒体信息，再把文本解析成
//! 与原先 `ffprobe_compat.py` 等价的结构。

use super::util;
use anyhow::{anyhow, Result};
use regex::Regex;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Default)]
pub(super) struct StreamInfo {
    pub(super) index: i64,
    pub(super) codec_type: String,
    pub(super) codec_name: String,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) r_frame_rate: String,
    pub(super) avg_frame_rate: String,
    pub(super) sample_rate: u32,
    pub(super) channels: u32,
    pub(super) channel_layout: String,
    pub(super) bit_rate: u64,
    pub(super) duration: f64,
    pub(super) nb_frames: u64,
    pub(super) pix_fmt: String,
    pub(super) sar: String,
    pub(super) rotation: i32,
    pub(super) title: String,
}

#[derive(Debug, Clone, Default)]
pub(super) struct ParsedMedia {
    pub(super) streams: Vec<StreamInfo>,
    pub(super) duration: f64,
    pub(super) bit_rate: u64,
    pub(super) format_name: String,
}

#[derive(Debug, Clone)]
pub(super) struct MediaInfo {
    pub(super) path: PathBuf,
    pub(super) stream_id: i64,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) fps_num: u32,
    pub(super) fps_den: u32,
    pub(super) frame_count: u64,
    pub(super) frame_count_exact: bool,
    pub(super) duration: f64,
    pub(super) has_audio: bool,
    pub(super) vcodec: String,
    pub(super) acodec: String,
    pub(super) pix_fmt: String,
    pub(super) sar: String,
    pub(super) rotation: i32,
    pub(super) bit_rate: u64,
    pub(super) container: String,
    pub(super) size_bytes: u64,
}

impl MediaInfo {
    pub(super) fn fps(&self) -> f64 {
        if self.fps_den == 0 {
            25.0
        } else {
            self.fps_num as f64 / self.fps_den as f64
        }
    }
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("内置媒体解析正则必须有效")
}

fn parse_u32(text: &str) -> Option<u32> {
    text.trim().parse::<u32>().ok()
}

fn parse_f64(text: &str) -> Option<f64> {
    let v = text.trim().parse::<f64>().ok()?;
    if v.is_finite() {
        Some(v)
    } else {
        None
    }
}

/// 把 ffmpeg stderr 的输入段解析成 ffprobe 风格数据。
pub(super) fn parse_ffmpeg_stderr(text: &str) -> ParsedMedia {
    let re_duration = regex(r"(?i)Duration:\s*(\d+):(\d+):(\d+(?:\.\d+)?)");
    let re_bitrate = regex(r"(?i)bitrate:\s*(\d+)\s*kb/s");
    let re_format = regex(r"(?i)Input\s+#\d+,\s*(.+?),\s*from\s");
    let re_video =
        regex(r"(?i)Stream\s+#(\d+):(\d+)(?:\([^)]*\))?[^\n]*?:\s*Video:\s*([a-zA-Z0-9_]+)");
    let re_audio =
        regex(r"(?i)Stream\s+#(\d+):(\d+)(?:\([^)]*\))?[^\n]*?:\s*Audio:\s*([a-zA-Z0-9_]+)");
    let re_size = regex(r"(\d{2,5})x(\d{2,5})");
    let re_fps = regex(r"(?i)(\d+(?:\.\d+)?)\s*fps");
    let re_sample = regex(r"(?i)(\d+)\s*Hz");
    let re_channels = regex(r"(?i)\b(mono|stereo|5\.1|7\.1)\b");
    let re_kbps = regex(r"(?i)(\d+)\s*kb/s");
    let re_pix_fmt = regex(r"(?i)Video:\s*[a-zA-Z0-9_]+(?:\s*\([^)]*\))*\s*,\s*([a-zA-Z0-9_]+)");
    let re_sar = regex(r"(?i)\[SAR\s+(\d+:\d+)");
    let re_title = regex(r"(?i)^\s*title\s*:\s*(.*)$");
    let re_rotate = regex(r"(?i)\brotate\s*:\s*(-?\d+(?:\.\d+)?)");
    let re_displaymatrix = regex(r"(?i)displaymatrix:\s*rotation of\s*(-?\d+(?:\.\d+)?)");

    let mut parsed = ParsedMedia::default();
    if let Some(caps) = re_duration.captures(text) {
        let h = parse_f64(caps.get(1).map(|m| m.as_str()).unwrap_or("0")).unwrap_or(0.0);
        let m = parse_f64(caps.get(2).map(|m| m.as_str()).unwrap_or("0")).unwrap_or(0.0);
        let s = parse_f64(caps.get(3).map(|m| m.as_str()).unwrap_or("0")).unwrap_or(0.0);
        let total = h * 3600.0 + m * 60.0 + s;
        if total > 0.0 {
            parsed.duration = total;
        }
    }
    if let Some(caps) = re_bitrate.captures(text) {
        if let Some(kbps) = caps.get(1).and_then(|m| parse_u32(m.as_str())) {
            parsed.bit_rate = kbps as u64 * 1000;
        }
    }
    if let Some(caps) = re_format.captures(text) {
        if let Some(m) = caps.get(1) {
            parsed.format_name = m.as_str().trim().to_string();
        }
    }

    let mut seen: HashSet<String> = HashSet::new();
    let mut last_stream: Option<usize> = None;

    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("Output #") || trimmed.contains("Stream mapping:") {
            break;
        }

        if let Some(caps) = re_video.captures(line) {
            let a = caps.get(1).and_then(|m| parse_u32(m.as_str())).unwrap_or(0);
            let b = caps.get(2).and_then(|m| parse_u32(m.as_str())).unwrap_or(0);
            let key = format!("{a}:{b}");
            if seen.insert(key) {
                let mut st = StreamInfo {
                    index: a as i64 * 100 + b as i64,
                    codec_type: "video".to_string(),
                    codec_name: caps
                        .get(3)
                        .map(|m| m.as_str().to_ascii_lowercase())
                        .unwrap_or_default(),
                    sar: "1:1".to_string(),
                    ..StreamInfo::default()
                };
                if let Some(m) = re_size.captures(line) {
                    st.width = m.get(1).and_then(|x| parse_u32(x.as_str())).unwrap_or(0);
                    st.height = m.get(2).and_then(|x| parse_u32(x.as_str())).unwrap_or(0);
                }
                if let Some(m) = re_fps.captures(line) {
                    if let Some(fps) = m.get(1).and_then(|x| parse_f64(x.as_str())) {
                        let ratio = fps_to_ratio(fps);
                        st.r_frame_rate = ratio.clone();
                        st.avg_frame_rate = ratio;
                    }
                }
                if let Some(m) = re_pix_fmt.captures(line) {
                    if let Some(x) = m.get(1) {
                        st.pix_fmt = x.as_str().to_ascii_lowercase();
                    }
                }
                if let Some(m) = re_sar.captures(line) {
                    if let Some(x) = m.get(1) {
                        st.sar = x.as_str().to_string();
                    }
                }
                parsed.streams.push(st);
                last_stream = Some(parsed.streams.len() - 1);
            }
            continue;
        }

        if let Some(caps) = re_audio.captures(line) {
            let a = caps.get(1).and_then(|m| parse_u32(m.as_str())).unwrap_or(0);
            let b = caps.get(2).and_then(|m| parse_u32(m.as_str())).unwrap_or(0);
            let key = format!("{a}:{b}");
            if seen.insert(key) {
                let mut st = StreamInfo {
                    index: a as i64 * 100 + b as i64,
                    codec_type: "audio".to_string(),
                    codec_name: caps
                        .get(3)
                        .map(|m| m.as_str().to_ascii_lowercase())
                        .unwrap_or_default(),
                    ..StreamInfo::default()
                };
                if let Some(m) = re_sample.captures(line) {
                    st.sample_rate = m.get(1).and_then(|x| parse_u32(x.as_str())).unwrap_or(0);
                }
                if let Some(m) = re_channels.captures(line) {
                    let name = m
                        .get(1)
                        .map(|x| x.as_str().to_ascii_lowercase())
                        .unwrap_or_default();
                    st.channels = match name.as_str() {
                        "mono" => 1,
                        "stereo" => 2,
                        "5.1" => 6,
                        "7.1" => 8,
                        _ => 2,
                    };
                    st.channel_layout = name;
                }
                let mut last_bitrate: Option<u32> = None;
                for caps in re_kbps.captures_iter(line) {
                    if let Some(v) = caps.get(1).and_then(|x| parse_u32(x.as_str())) {
                        last_bitrate = Some(v);
                    }
                }
                if let Some(kbps) = last_bitrate {
                    st.bit_rate = kbps as u64 * 1000;
                }
                parsed.streams.push(st);
                last_stream = Some(parsed.streams.len() - 1);
            }
            continue;
        }

        if let Some(idx) = last_stream {
            if let Some(caps) = re_title.captures(line) {
                if let Some(m) = caps.get(1) {
                    parsed.streams[idx].title = m.as_str().trim().to_string();
                }
            }
            let rotation = re_rotate
                .captures(line)
                .and_then(|c| c.get(1))
                .or_else(|| re_displaymatrix.captures(line).and_then(|c| c.get(1)))
                .and_then(|m| parse_f64(m.as_str()))
                .map(|v| v.trunc() as i32);
            if let Some(rot) = rotation {
                if parsed.streams[idx].codec_type == "video" {
                    parsed.streams[idx].rotation = rot.rem_euclid(360);
                }
            }
        }
    }

    parsed
}

/// 把浮点帧率还原为分数表达式（先判整数，再匹配 NTSC 系）。
pub(super) fn fps_to_ratio(fps: f64) -> String {
    if !fps.is_finite() || fps <= 0.0 {
        return "25/1".to_string();
    }
    let rounded = fps.round();
    if (fps - rounded).abs() < 0.001 {
        return format!("{}/1", rounded as i64);
    }
    for (value, text) in [
        (23.976_f64, "24000/1001"),
        (29.970_f64, "30000/1001"),
        (59.940_f64, "60000/1001"),
    ] {
        if (fps - value).abs() < 0.01 {
            return text.to_string();
        }
    }
    format!("{}/1000", (fps * 1000.0) as i64)
}

fn parse_ratio(text: &str) -> Option<(u32, u32)> {
    let re = regex(r"^\s*(\d+)\s*/\s*(\d+)\s*$");
    let caps = re.captures(text)?;
    let num = caps.get(1).and_then(|m| parse_u32(m.as_str()))?;
    let den = caps.get(2).and_then(|m| parse_u32(m.as_str()))?;
    if num == 0 || den == 0 {
        None
    } else {
        Some((num, den))
    }
}

/// 解析用户输入的时间点：90 / 1:30 / 00:01:30 / 1:30.5。
pub(super) fn parse_timecode(text: &str) -> Result<f64> {
    let s = text.trim();
    if s.is_empty() {
        return Err(anyhow!("请填写切割时间点。"));
    }
    let s = s.replace('：', ":").replace('\u{3000}', " ");
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() > 3 {
        return Err(anyhow!("时间格式不对：{text}（最多 时:分:秒）"));
    }
    let mut nums = Vec::with_capacity(parts.len());
    for part in parts {
        let piece = part.trim();
        if piece.is_empty() {
            nums.push(0.0);
            continue;
        }
        match piece.parse::<f64>() {
            Ok(v) if v.is_finite() => nums.push(v),
            _ => return Err(anyhow!("时间格式不对：{text}（应形如 1:30 或 90）")),
        }
    }
    let mut total = 0.0;
    let mut multiplier = 1.0;
    for value in nums.iter().rev() {
        total += value * multiplier;
        multiplier *= 60.0;
    }
    if total <= 0.0 {
        return Err(anyhow!("时间点必须大于 0。"));
    }
    Ok(total)
}

/// 秒数 → 时:分:秒.毫秒 的展示形式。
pub(super) fn format_timecode(seconds: f64) -> String {
    let seconds = if seconds.is_finite() && seconds > 0.0 {
        seconds
    } else {
        0.0
    };
    let h = (seconds / 3600.0).floor() as u64;
    let m = ((seconds % 3600.0) / 60.0).floor() as u64;
    let s = seconds % 60.0;
    if h > 0 {
        format!("{}:{:02}:{:06.3}", h, m, s)
    } else {
        format!("{}:{:06.3}", m, s)
    }
}

/// 用 ffmpeg -i 的 stderr 获取完整输入信息。
pub(super) fn probe_media_raw(ffmpeg: &Path, path: &Path) -> Result<ParsedMedia> {
    util::ensure_file(path, "文件")?;
    util::ensure_file(ffmpeg, "ffmpeg")?;

    let mut cmd = util::command(ffmpeg);
    cmd.arg("-hide_banner")
        .args(["-protocol_whitelist", "file,pipe", "-i"])
        .arg(path);
    let (ok, stdout, stderr) = util::run_command(cmd, Some(Duration::from_secs(60)))?;
    let text = format!("{stderr}\n{stdout}");
    if text.trim().is_empty() {
        return Err(anyhow!("ffmpeg 没有输出任何信息，可能不是有效的媒体文件"));
    }
    let parsed = parse_ffmpeg_stderr(&text);
    if parsed.streams.is_empty() {
        let lower = text.to_ascii_lowercase();
        if !ok || lower.contains("invalid data") || lower.contains("no such file") {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            return Err(anyhow!("无法解析该文件，可能不是有效媒体：{name}"));
        }
    }
    Ok(parsed)
}

/// 探测视频（或图片）并整理成与原引擎一致的 MediaInfo。
pub(super) fn probe_video(ffmpeg: &Path, path: &Path) -> Result<MediaInfo> {
    let parsed = probe_media_raw(ffmpeg, path)?;
    let vs = parsed
        .streams
        .iter()
        .find(|s| s.codec_type == "video")
        .ok_or_else(|| {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            anyhow!("该文件不包含视频轨道：{name}")
        })?;

    let mut fps_num = 25_u32;
    let mut fps_den = 1_u32;
    if let Some((num, den)) = parse_ratio(&vs.r_frame_rate) {
        fps_num = num;
        fps_den = den;
    } else if let Some((num, den)) = parse_ratio(&vs.avg_frame_rate) {
        fps_num = num;
        fps_den = den;
    }
    let fps = if fps_den == 0 {
        25.0
    } else {
        fps_num as f64 / fps_den as f64
    };

    let duration = if vs.duration > 0.0 {
        vs.duration
    } else {
        parsed.duration
    };
    let mut frame_count = vs.nb_frames;
    if frame_count == 0 && duration > 0.0 {
        frame_count = ((duration * fps).round() as u64).max(1);
    }

    let size_bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let audio_stream = parsed.streams.iter().find(|s| s.codec_type == "audio");
    let container = parsed
        .format_name
        .split(',')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    Ok(MediaInfo {
        stream_id: vs.index,
        path: path.to_path_buf(),
        width: vs.width,
        height: vs.height,
        fps_num,
        fps_den,
        frame_count,
        frame_count_exact: false,
        duration,
        has_audio: audio_stream.is_some(),
        vcodec: vs.codec_name.clone(),
        acodec: audio_stream
            .map(|s| s.codec_name.clone())
            .unwrap_or_default(),
        pix_fmt: vs.pix_fmt.clone(),
        sar: if vs.sar.is_empty() {
            "1:1".to_string()
        } else {
            vs.sar.clone()
        },
        rotation: vs.rotation.rem_euclid(360),
        bit_rate: parsed.bit_rate,
        container,
        size_bytes,
    })
}

/// 通过 ffmpeg 解码到空输出统计视频帧数（无 ffprobe 时的路径）。
pub(super) fn exact_frame_count(ffmpeg: &Path, path: &Path) -> Result<u64> {
    let mut cmd = util::command(ffmpeg);
    cmd.args([
        "-hide_banner",
        "-v",
        "error",
        "-progress",
        "pipe:1",
        "-nostats",
        "-protocol_whitelist",
        "file,pipe",
        "-i",
    ])
    .arg(path)
    .args(["-map", "0:v:0", "-f", "null", "-"]);
    let (ok, out, err) = util::run_command(cmd, Some(Duration::from_secs(1800)))?;
    anyhow::ensure!(ok, "统计视频帧失败 {}", util::tail(&err, 180));
    out.lines()
        .rev()
        .find_map(|s| s.strip_prefix("frame=")?.trim().parse::<u64>().ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| anyhow!("未能取得有效的视频帧数"))
}
pub(super) fn ensure_frame_count(ffmpeg: &Path, info: &MediaInfo) -> Result<MediaInfo> {
    let mut out = info.clone();
    if !out.frame_count_exact || out.frame_count == 0 {
        out.frame_count = exact_frame_count(ffmpeg, &info.path)?;
        out.frame_count_exact = true;
    }
    Ok(out)
}

/// 探测音频轨道信息（供音乐/音频工具复用）。
#[derive(Debug, Clone)]
pub(super) struct AudioProbe {
    pub(super) path: PathBuf,
    pub(super) duration: f64,
    pub(super) codec: String,
    pub(super) bitrate: u64,
    pub(super) sample_rate: u32,
    pub(super) channels: u32,
    pub(super) channel_layout: String,
    pub(super) stream_index: usize,
    pub(super) title: String,
}

pub(super) fn probe_audio(ffmpeg: &Path, path: &Path, stream_index: usize) -> Result<AudioProbe> {
    let parsed = probe_media_raw(ffmpeg, path)?;
    let audios: Vec<&StreamInfo> = parsed
        .streams
        .iter()
        .filter(|s| s.codec_type == "audio")
        .collect();
    if audios.is_empty() {
        return Err(anyhow!(
            "这个文件里没有找到音频轨道。可能它是纯视频（无声），或者音频轨被加密了。"
        ));
    }
    let stream = audios
        .get(stream_index)
        .ok_or_else(|| anyhow!("指定的音频轨道不存在（共 {} 条音频轨）", audios.len()))?;
    let duration = if stream.duration > 0.0 {
        stream.duration
    } else {
        parsed.duration
    };
    let bitrate = if stream.bit_rate > 0 {
        stream.bit_rate
    } else {
        parsed.bit_rate
    };
    Ok(AudioProbe {
        path: path.to_path_buf(),
        duration,
        codec: stream.codec_name.to_ascii_lowercase(),
        bitrate,
        sample_rate: stream.sample_rate,
        channels: stream.channels,
        channel_layout: stream.channel_layout.clone(),
        stream_index,
        title: stream.title.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'demo.mp4':
  Metadata:
    major_brand     : isom
  Duration: 00:00:30.05, start: 0.000000, bitrate: 1065 kb/s
    Stream #0:0(und): Video: h264 (High) (avc1 / 0x31637661), yuv420p, 1920x1080 [SAR 1:1 DAR 16:9], 1000 kb/s, 29.97 fps, 29.97 tbr, 15360 tbn, 60 tbc (default)
    Metadata:
      title           : 测试视频
    Side data:
      displaymatrix: rotation of -90.00 degrees
    Stream #0:1(und): Audio: aac (LC), 44100 Hz, stereo, fltp, 128 kb/s (default)
Output #0, null, to 'pipe:':
Stream #0:0: Video: wrapped_avframe, yuv420p, 1920x1080, 29.97 fps
Stream mapping:
  Stream #0:0 -> #0:0 (h264 (native) -> wrapped_avframe (native))
"#;

    #[test]
    fn parses_ffmpeg_stderr_without_output_streams() {
        let parsed = parse_ffmpeg_stderr(SAMPLE);
        assert!((parsed.duration - 30.05).abs() < 0.001);
        assert_eq!(parsed.bit_rate, 1065000);
        assert_eq!(parsed.format_name, "mov,mp4,m4a,3gp,3g2,mj2");
        assert_eq!(parsed.streams.len(), 2);
        let v = &parsed.streams[0];
        assert_eq!(v.codec_type, "video");
        assert_eq!(v.codec_name, "h264");
        assert_eq!((v.width, v.height), (1920, 1080));
        assert_eq!(v.r_frame_rate, "30000/1001");
        assert_eq!(v.pix_fmt, "yuv420p");
        assert_eq!(v.title, "测试视频");
        assert_eq!(v.rotation, 270);
        let a = &parsed.streams[1];
        assert_eq!(a.codec_type, "audio");
        assert_eq!(a.codec_name, "aac");
        assert_eq!(a.sample_rate, 44100);
        assert_eq!(a.channels, 2);
        assert_eq!(a.channel_layout, "stereo");
        assert_eq!(a.bit_rate, 128000);
    }

    #[test]
    fn frame_rate_ratio_keeps_integer_and_ntsc_distinct() {
        assert_eq!(fps_to_ratio(30.0), "30/1");
        assert_eq!(fps_to_ratio(29.97), "30000/1001");
        assert_eq!(fps_to_ratio(23.976), "24000/1001");
        assert_eq!(fps_to_ratio(25.0), "25/1");
        assert_eq!(fps_to_ratio(12.5), "12500/1000");
    }

    #[test]
    fn timecode_parsing_and_errors() {
        assert!((parse_timecode("90").unwrap() - 90.0).abs() < 1e-9);
        assert!((parse_timecode("1:30").unwrap() - 90.0).abs() < 1e-9);
        assert!((parse_timecode("00:01:30.5").unwrap() - 90.5).abs() < 1e-9);
        assert!((parse_timecode("1：30").unwrap() - 90.0).abs() < 1e-9);
        assert!(parse_timecode("").is_err());
        assert!(parse_timecode("1:2:3:4").is_err());
        assert!(parse_timecode("abc").is_err());
        assert!(parse_timecode("0").is_err());
        assert_eq!(format_timecode(0.0), "0:00.000");
        assert_eq!(format_timecode(90.5), "1:30.500");
        assert_eq!(format_timecode(3661.0), "1:01:01.000");
    }
}
