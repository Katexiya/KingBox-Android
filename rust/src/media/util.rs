//! 媒体模块的内部工具：进程调用、文件名净化、唯一路径和临时文件保护。

use anyhow::{anyhow, Context, Result};
use rand::Rng;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// 创建带平台适配的 ffmpeg 命令（Windows 下隐藏子进程控制台）。
pub(super) fn command(ffmpeg: &Path) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new(ffmpeg);
        cmd.creation_flags(0x0800_0000);
        cmd
    }
    #[cfg(not(windows))]
    Command::new(ffmpeg)
}

/// 校验某个输入路径确实是存在的普通文件。
pub(super) fn ensure_file(path: &Path, label: &str) -> Result<()> {
    if !path.is_file() {
        return Err(anyhow!("{label}不存在：{}", path.display()));
    }
    Ok(())
}

const MAX_LOG: usize = 1024 * 1024;
pub(super) fn clean(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(anyhow!("清理临时文件 {} 失败 {e}", path.display())),
    }
}
fn drain(
    mut pipe: impl Read,
    notify: Option<std::sync::mpsc::SyncSender<String>>,
) -> std::io::Result<String> {
    let mut recent = Vec::new();
    let mut line = Vec::new();
    let mut block = [0u8; 16384];
    loop {
        let n = pipe.read(&mut block)?;
        if n == 0 {
            break;
        }
        if let Some(tx) = &notify {
            for &b in &block[..n] {
                if b == b'\n' {
                    // Progress events are advisory. Drop stale updates if the UI can't keep up.
                    match tx.try_send(String::from_utf8_lossy(&line).into_owned()) {
                        Ok(()) | Err(std::sync::mpsc::TrySendError::Full(_)) => {}
                        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                            return Err(std::io::ErrorKind::BrokenPipe.into())
                        }
                    }
                    line.clear();
                } else if line.len() < 2048 {
                    line.push(b);
                }
            }
        }
        if recent.len() + n > MAX_LOG {
            recent.drain(..MAX_LOG / 2);
        }
        recent.extend_from_slice(&block[..n]);
    }
    Ok(String::from_utf8_lossy(&recent).into_owned())
}
pub(super) fn run_command(
    cmd: Command,
    timeout: Option<Duration>,
) -> Result<(bool, String, String)> {
    run_progress(cmd, timeout, &mut |_| {})
}
pub(super) fn run_progress(
    mut cmd: Command,
    timeout: Option<Duration>,
    notify: &mut dyn FnMut(&str),
) -> Result<(bool, String, String)> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| anyhow!("启动 FFmpeg 失败 {e}"))?;
    let stdout = child.stdout.take().context("未建立 FFmpeg 输出通道")?;
    let stderr = child.stderr.take().context("未建立 FFmpeg 错误通道")?;
    let (tx, rx) = std::sync::mpsc::sync_channel::<String>(128);
    let output = std::thread::spawn(move || drain(stdout, Some(tx)));
    let errors = std::thread::spawn(move || drain(stderr, None));
    let started = Instant::now();
    let status = loop {
        for line in rx.try_iter() {
            notify(&line);
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if !timeout.is_some_and(|t| started.elapsed() >= t) => {
                std::thread::sleep(Duration::from_millis(18))
            }
            other => {
                let why = match other {
                    Err(e) => e.to_string(),
                    _ => "已超时".into(),
                };
                let killed = child.kill();
                let waited = child.wait();
                if let Err(e) = killed {
                    if waited.is_err() {
                        break Err(anyhow!("无法终止 FFmpeg {e}"));
                    }
                }
                waited.context("无法回收 FFmpeg 进程")?;
                break Err(anyhow!("FFmpeg 执行失败 {why}"));
            }
        }
    };
    let out = output
        .join()
        .map_err(|_| anyhow!("FFmpeg 输出线程异常"))??;
    let err = errors
        .join()
        .map_err(|_| anyhow!("FFmpeg 错误线程异常"))??;
    for line in rx.try_iter() {
        notify(&line);
    }
    Ok((status?.success(), out, err))
}

/// 取错误文本末尾，避免把整段 ffmpeg 日志塞进用户可见错误。
pub(super) fn tail(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.trim().to_string();
    }
    let start = chars.len() - max_chars;
    chars[start..].iter().collect::<String>().trim().to_string()
}

/// 进度回调统一夹到 0..100，防止 ffmpeg 的异常输出破坏进度条。
pub(super) fn emit_progress(callback: &dyn Fn(f64, &str), pct: f64, msg: &str) {
    let value = if pct.is_finite() {
        pct.clamp(0.0, 100.0)
    } else {
        0.0
    };
    callback(value, msg);
}

pub(super) fn random_token() -> String {
    let mut rng = rand::thread_rng();
    format!("{:016x}", rng.gen::<u64>())
}

fn truncate_preserving_ext(name: &str, max_len: usize) -> String {
    if max_len == 0 {
        return String::new();
    }
    if name.chars().count() <= max_len {
        return name.to_string();
    }
    if let Some(dot) = name.rfind('.') {
        let stem = &name[..dot];
        let ext = &name[dot..];
        let ext_len = ext.chars().count();
        if dot > 0 && ext_len <= 16 && ext_len < max_len {
            let keep = max_len - ext_len;
            let short_stem: String = stem.chars().take(keep).collect();
            let short_stem = short_stem.trim_end_matches([' ', '.']);
            if !short_stem.is_empty() {
                return format!("{short_stem}{ext}");
            }
        }
    }
    name.chars()
        .take(max_len)
        .collect::<String>()
        .trim_end_matches([' ', '.'])
        .to_string()
}

fn is_windows_reserved(name: &str) -> bool {
    let dot = name.find('.').unwrap_or(name.len());
    let stem = name[..dot].to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let bytes = stem.as_bytes();
    bytes.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && bytes[3].is_ascii_digit()
}

/// 净化为单个安全文件名：去掉目录前缀，替换非法字符，保留中文并截断。
pub(super) fn sanitize_filename(name: &str, max_len: usize, fallback: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let mut cleaned = String::new();
    let mut prev_space = false;
    for ch in base.chars() {
        let mapped = if ch.is_control()
            || matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        {
            '_'
        } else {
            ch
        };
        if mapped.is_whitespace() {
            if !prev_space && !cleaned.is_empty() {
                cleaned.push(' ');
            }
            prev_space = true;
        } else {
            cleaned.push(mapped);
            prev_space = false;
        }
    }

    let mut trimmed = cleaned.trim_matches([' ', '.']).to_string();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        let fb = fallback.rsplit(['/', '\\']).next().unwrap_or(fallback);
        trimmed = fb.trim_matches([' ', '.']).to_string();
        if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
            trimmed = "file".to_string();
        }
    }

    let mut result = truncate_preserving_ext(&trimmed, max_len);
    result = result.trim_matches([' ', '.']).to_string();
    if result.is_empty() {
        result = "file".to_string();
    }
    if is_windows_reserved(&result) {
        result.insert(0, '_');
    }
    result
}

/// 生成目录内不冲突的路径；绝不返回已存在的文件，也不接受带分隔符的名字。
pub(super) fn unique_output_path(directory: &Path, filename: &str) -> Result<PathBuf> {
    if filename.is_empty()
        || filename == "."
        || filename == ".."
        || filename.contains('/')
        || filename.contains('\\')
        || filename.contains('\0')
        || Path::new(filename).components().count() != 1
    {
        return Err(anyhow!("非法输出文件名：{filename}"));
    }
    fs::create_dir_all(directory)
        .map_err(|e| anyhow!("创建输出目录失败（{}）：{e}", directory.display()))?;

    let (stem, ext) = match filename.rfind('.') {
        Some(idx) if idx > 0 && idx + 1 < filename.len() => (&filename[..idx], &filename[idx..]),
        _ => (filename, ""),
    };
    let mut candidate = directory.join(filename);
    if fs::symlink_metadata(&candidate).is_err() {
        return Ok(candidate);
    }
    for i in 1..=9999 {
        candidate = directory.join(format!("{stem}_{i}{ext}"));
        if fs::symlink_metadata(&candidate).is_err() {
            return Ok(candidate);
        }
    }
    Err(anyhow!("目录中没有可用的输出文件名：{filename}"))
}

/// 比较两个路径是否指向同一位置（目标可以尚不存在）。
pub(super) fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return ca == cb;
    }
    normalized_path(a) == normalized_path(b)
}

fn normalized_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = fs::canonicalize(path) {
        return canonical;
    }
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    let name = path.file_name();
    if let (Some(parent), Some(name)) = (parent, name) {
        if let Ok(canon_parent) = fs::canonicalize(parent) {
            return canon_parent.join(name);
        }
        let abs_parent = if parent.is_absolute() {
            parent.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(parent))
                .unwrap_or_else(|_| parent.to_path_buf())
        };
        return abs_parent.join(name);
    }
    path.to_path_buf()
}

/// 临时文件守卫：未被接管时在离开作用域后删除文件。
pub(super) struct TempPath {
    path: PathBuf,
    keep: bool,
}

impl TempPath {
    pub(super) fn new(path: PathBuf) -> Self {
        Self { path, keep: false }
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// 明确保留该文件（用于极端失败路径下保住用户原文件）。
    pub(super) fn disarm(&mut self) {
        self.keep = true;
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        if !self.keep {
            if let Err(e) = clean(&self.path) {
                eprintln!("{e}");
            }
        }
    }
}

/// 在指定目录创建一个唯一临时文件，并用 create_new 占位防并发重名。
pub(super) fn create_temp_in(parent: &Path, kind: &str, ext: &str) -> Result<(PathBuf, TempPath)> {
    let directory = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    fs::create_dir_all(directory)
        .map_err(|e| anyhow!("创建临时文件目录失败（{}）：{e}", directory.display()))?;
    for _ in 0..32 {
        let name = format!(".kb-{}-{}{}", kind, random_token(), ext);
        let path = directory.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => {
                drop(file);
                return Ok((path.clone(), TempPath::new(path)));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(anyhow!("创建临时文件失败：{e}")),
        }
    }
    Err(anyhow!("无法创建唯一的临时文件"))
}

/// 生成与某个文件同目录、同扩展名的临时文件（保证 ffmpeg 能按扩展名推断格式）。
pub(super) fn create_temp_sibling(like: &Path, kind: &str) -> Result<(PathBuf, TempPath)> {
    let parent = like
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let ext_raw = like.extension().and_then(|e| e.to_str()).unwrap_or("");
    let ext_clean: String = ext_raw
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
    let ext_clean = ext_clean.trim_matches('.');
    let ext = if ext_clean.is_empty() {
        String::new()
    } else {
        format!(".{ext_clean}")
    };
    create_temp_in(parent, kind, &ext)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_traversal_and_bad_chars() {
        assert_eq!(sanitize_filename("../evil.mp4", 80, "fallback"), "evil.mp4");
        assert_eq!(sanitize_filename("a/b\\c", 80, "fallback"), "c");
        assert_eq!(sanitize_filename("..", 80, "fallback"), "fallback");
        assert_eq!(sanitize_filename("  .  ", 80, ""), "file");
        assert!(!sanitize_filename("a\u{0}b", 80, "fallback").contains('\0'));
        let long = format!("{}.mp4", "中".repeat(200));
        let short = sanitize_filename(&long, 30, "fallback");
        assert!(short.chars().count() <= 30);
        assert!(short.ends_with(".mp4"));
    }

    #[test]
    fn unique_path_never_overwrites_and_rejects_separator() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("a.mp4");
        fs::write(&first, b"keep").unwrap();
        let picked = unique_output_path(dir.path(), "a.mp4").unwrap();
        assert_eq!(picked.file_name().unwrap(), "a_1.mp4");
        assert_eq!(fs::read(&first).unwrap(), b"keep");
        let nested = unique_output_path(dir.path(), "../x.mp4");
        assert!(nested.is_err());
    }

    #[test]
    fn temp_file_is_unique_and_cleaned() {
        let dir = tempfile::tempdir().unwrap();
        let like = dir.path().join("song.flac");
        let (p1, guard1) = create_temp_sibling(&like, "tag").unwrap();
        let (p2, guard2) = create_temp_sibling(&like, "tag").unwrap();
        assert_ne!(p1, p2);
        assert!(p1.is_file());
        assert_eq!(p1.extension().and_then(|e| e.to_str()), Some("flac"));
        drop(guard1);
        drop(guard2);
        assert!(!p1.exists());
        assert!(!p2.exists());
    }
}
