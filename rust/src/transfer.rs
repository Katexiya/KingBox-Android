//! Streaming downloads with resumable partial files. A server may ignore a
//! Range request. In that case only a new, complete 200 response may restart it.
use crate::disk;
use anyhow::{bail, ensure, Context, Result};
use reqwest::{
    blocking::Client,
    header::{
        HeaderMap, ACCEPT_ENCODING, CONTENT_RANGE, CONTENT_TYPE, ETAG, IF_RANGE, LAST_MODIFIED,
        RANGE,
    },
    StatusCode, Url,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

pub const BUF_SIZE: usize = 128 * 1024;
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Content {
    Media,
    File,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Identity {
    validator: Option<String>,
    total: Option<u64>,
}

pub fn suffix(p: &Path, ext: &str) -> PathBuf {
    let mut name = p.as_os_str().to_owned();
    name.push(ext);
    PathBuf::from(name)
}
pub fn valid_url(input: &str) -> Result<Url> {
    let url = Url::parse(input).context("无效的资源地址")?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none(),
        "仅支持 HTTP/HTTPS 资源"
    );
    Ok(url)
}
pub fn filename(s: &str) -> String {
    let mut out = String::new();
    for c in s.trim().chars() {
        if out.len() + c.len_utf8() > 180 {
            break;
        }
        out.push(if c.is_control() || "<>:/\\\"|?*".contains(c) {
            '_'
        } else {
            c
        });
    }
    let mut cleaned = out.trim_matches([' ', '.']).to_string();
    let stem = cleaned.split('.').next().unwrap_or("").to_ascii_uppercase();
    if cleaned.is_empty() {
        return "文件".into();
    }
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
    {
        cleaned.insert(0, '_');
    }
    cleaned
}

/// Reserve a new name only when the complete stream is ready. Never replace a
/// user's earlier file, even when a second task finishes at the same instant.
pub fn publish(temp: &Path, dest: &Path) -> Result<()> {
    ensure!(fs::metadata(temp)?.len() > 0, "没有可保存的内容");
    let reservation = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)
        .with_context(|| format!("保存位置已被占用或不可写 {}", dest.display()))?;
    drop(reservation);
    if let Err(e) = fs::rename(temp, dest) {
        if fs::metadata(dest)?.len() == 0 {
            fs::remove_file(dest)?;
        }
        return Err(e).context("不能移动下载文件");
    }
    Ok(())
}

fn range(s: &str, offset: u64, len: Option<u64>) -> Result<(u64, u64)> {
    let s = s
        .trim()
        .strip_prefix("bytes ")
        .context("服务器返回无效的分段单位")?;
    let (span, total) = s.split_once('/').context("分段总长度缺失")?;
    let (start, end) = span.split_once('-').context("分段范围缺失")?;
    let (start, end, total) = (
        start.parse::<u64>()?,
        end.parse::<u64>()?,
        total.parse::<u64>()?,
    );
    ensure!(
        start == offset && end >= start && total > end,
        "服务器分段与本地进度不符，未追加数据"
    );
    let size = end - start + 1;
    if let Some(len) = len {
        ensure!(len == size, "分段标记与长度不符");
    }
    Ok((total, size))
}
fn identity(headers: &HeaderMap) -> Option<String> {
    let tag = headers
        .get(ETAG)
        .and_then(|h| h.to_str().ok())
        .filter(|v| !v.starts_with("W/"));
    tag.or_else(|| headers.get(LAST_MODIFIED).and_then(|h| h.to_str().ok()))
        .map(str::to_string)
}
fn clean_if_exists(file: &Path) -> Result<()> {
    match fs::remove_file(file) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Progress returns an error to cooperatively stop, leaving a resumable file.
pub fn fetch(
    client: &Client,
    url: &str,
    headers: &HeaderMap,
    dest: &Path,
    content: Content,
    progress: &dyn Fn(u64, Option<u64>) -> Result<()>,
) -> Result<u64> {
    let uri = valid_url(url)?;
    let part = suffix(dest, ".part");
    let meta = suffix(&part, ".json");
    ensure!(!dest.try_exists()?, "目标文件已存在，未覆盖");
    if let Some(folder) = dest.parent() {
        fs::create_dir_all(folder)?;
    }
    if part.try_exists()? {
        ensure!(
            part.symlink_metadata()?.file_type().is_file(),
            "临时路径不是常规文件"
        );
    }
    let mut state: Identity = if part.try_exists()? {
        disk::read(&meta, Identity::default)?
    } else {
        Identity::default()
    };
    let mut at = if part.try_exists()? {
        fs::metadata(&part)?.len()
    } else {
        0
    };
    let mut retries = 0;
    loop {
        progress(at, state.total)?;
        let mut request = client
            .get(uri.clone())
            .headers(headers.clone())
            .header(ACCEPT_ENCODING, "identity")
            .timeout(Duration::from_secs(2 * 60 * 60));
        if at > 0 {
            request = request.header(RANGE, format!("bytes={at}-"));
            if let Some(validator) = &state.validator {
                request = request.header(IF_RANGE, validator);
            }
        }
        let mut response = request
            .send()
            .map_err(reqwest::Error::without_url)
            .context("连接资源失败")?;
        let status = response.status();
        let tag = identity(response.headers());
        let cr = response
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if status == StatusCode::RANGE_NOT_SATISFIABLE && at > 0 {
            let total = cr
                .strip_prefix("bytes */")
                .and_then(|v| v.parse::<u64>().ok());
            if total == Some(at)
                && state.total.is_none_or(|t| t == at)
                && !(state.validator.is_some() && tag.is_some() && state.validator != tag)
            {
                break;
            }
            ensure!(retries == 0, "服务端拒绝了断点位置");
            // Do not touch old data until we have a usable replacement response.
            at = 0;
            retries += 1;
            continue;
        }
        ensure!(
            matches!(status, StatusCode::OK | StatusCode::PARTIAL_CONTENT),
            "下载服务器返回 HTTP {}",
            status.as_u16()
        );
        let ty = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if content == Content::Media
            && (ty.starts_with("text/") || ty.contains("json") || ty.contains("html"))
        {
            bail!("下载返回了网页或错误信息，未保存为媒体");
        }
        let (start, total, expected) = if status == StatusCode::PARTIAL_CONTENT {
            let (total, size) = range(cr, at, response.content_length())?;
            if at > 0 {
                ensure!(
                    state.total.is_none_or(|v| v == total),
                    "资源长度已变化，请重新下载"
                );
                ensure!(
                    !(state.validator.is_some() && tag.is_some() && state.validator != tag),
                    "资源版本已变化，未拼接不一致的数据"
                );
            }
            (at, Some(total), Some(size))
        } else {
            (0, response.content_length(), response.content_length())
        };
        ensure!(expected != Some(0), "服务器返回空文件");
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(start == 0)
            .append(start > 0)
            .write(true)
            .open(&part)?;
        ensure!(
            file.metadata()?.len() == start,
            "下载临时文件已被其他程序修改"
        );
        state = Identity {
            validator: if start == 0 {
                tag
            } else {
                tag.or(state.validator)
            },
            total,
        };
        disk::save(&meta, &state)?;
        let mut buf = vec![0; BUF_SIZE];
        at = start;
        let received = (|| -> Result<()> {
            loop {
                let n = response.read(&mut buf).context("读取下载数据失败")?;
                if n == 0 {
                    break;
                }
                if at == 0 && content == Content::Media {
                    let prefix = String::from_utf8_lossy(&buf[..n.min(128)])
                        .trim_start()
                        .to_ascii_lowercase();
                    ensure!(
                        !prefix.starts_with("<!doctype")
                            && !prefix.starts_with("<html")
                            && !prefix.starts_with("{\""),
                        "收到非媒体内容"
                    );
                }
                if let Some(size) = expected {
                    ensure!(at - start + n as u64 <= size, "内容超过声明的分段长度");
                }
                file.write_all(&buf[..n])?;
                at += n as u64;
                progress(at, total)?;
            }
            Ok(())
        })();
        file.sync_data()?;
        drop(file);
        received?;
        ensure!(
            at > start && expected.is_none_or(|n| at - start == n),
            "下载中断，已保留进度"
        );
        if total.is_none_or(|n| at == n) {
            break;
        }
    }
    progress(at, Some(at))?;
    publish(&part, dest)?;
    clean_if_exists(&meta)?;
    Ok(at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        thread,
    };
    fn server(raw: &'static str) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/local", listener.local_addr().unwrap());
        let job = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            sock.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
            let mut header = String::new();
            let mut reader = BufReader::new(&sock);
            loop {
                let mut l = String::new();
                if reader.read_line(&mut l).unwrap() == 0 || l == "\r\n" {
                    break;
                }
                header.push_str(&l);
            }
            sock.write_all(raw.as_bytes()).unwrap();
            header.to_ascii_lowercase()
        });
        (url, job)
    }
    fn client() -> Client {
        Client::builder().no_proxy().build().unwrap()
    }
    #[test]
    fn resumes_or_restarts_without_duplicate_bytes() {
        for reply in [
           "HTTP/1.1 206 Partial Content\r\nContent-Length: 3\r\nContent-Range: bytes 3-5/6\r\n\r\ndef",
           "HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nabcdef"
        ]{
            let tmp=tempfile::tempdir().unwrap();
            let dest=tmp.path().join("clip");
            fs::write(suffix(&dest,".part"),b"abc").unwrap();
            let (url,server)=server(reply);
            assert_eq!(fetch(&client(),&url,&HeaderMap::new(),&dest,Content::File,&|_,_|Ok(())).unwrap(),6);
            assert!(server.join().unwrap().contains("range: bytes=3-"));
            assert_eq!(fs::read(dest).unwrap(),b"abcdef");
        }
    }
    #[test]
    fn bad_offset_or_mime_keeps_the_old_part() {
        for r in ["HTTP/1.1 206 Partial Content\r\nContent-Length: 2\r\nContent-Range: bytes 0-1/8\r\n\r\nxx",
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\n\r\nxx"]{
            let d=tempfile::tempdir().unwrap();
            let p=d.path().join("a.mp4");
            let part=suffix(&p,".part");
            fs::write(&part,b"abc").unwrap();
            let (url,s)=server(r);
            assert!(fetch(&client(),&url,&HeaderMap::new(),&p,Content::Media,&|_,_|Ok(())).is_err());
            s.join().unwrap();
            assert!(!p.exists());
            assert_eq!(fs::read(part).unwrap(),b"abc");
        }
    }
    #[test]
    fn interruption_saves_data_and_range_416_can_confirm_completion() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f");
        let (url, s) = server("HTTP/1.1 200 OK\r\nContent-Length: 3\r\nETag: \"v1\"\r\n\r\nabc");
        assert!(fetch(
            &client(),
            &url,
            &HeaderMap::new(),
            &p,
            Content::File,
            &|n, _| {
                ensure!(n == 0, "pause");
                Ok(())
            }
        )
        .is_err());
        s.join().unwrap();
        assert_eq!(fs::read(suffix(&p, ".part")).unwrap(), b"abc");
        let (url, s) =
            server("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */3\r\n\r\n");
        assert_eq!(
            fetch(
                &client(),
                &url,
                &HeaderMap::new(),
                &p,
                Content::File,
                &|_, _| Ok(())
            )
            .unwrap(),
            3
        );
        assert!(s.join().unwrap().contains("if-range: \"v1\""));
        assert_eq!(fs::read(p).unwrap(), b"abc");
    }
    #[test]
    fn refuses_short_streams_and_documents_are_not_replaced() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f");
        let (url, h) = server("HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nshort");
        assert!(fetch(
            &client(),
            &url,
            &HeaderMap::new(),
            &p,
            Content::File,
            &|_, _| Ok(())
        )
        .is_err());
        h.join().unwrap();
        assert!(!p.exists());
        let part = suffix(&p, ".part");
        fs::write(&part, "partial").unwrap();
        fs::write(&p, "user").unwrap();
        assert!(publish(&part, &p).is_err());
        assert_eq!(fs::read(&p).unwrap(), b"user");
    }
    #[test]
    fn filenames_and_bounds() {
        assert_eq!(filename(".."), "文件");
        assert_eq!(filename("CON.mp3"), "_CON.mp3");
        assert!(!filename("../a/b:hi").contains('/'));
        assert!(filename(&"长".repeat(90)).len() <= 180);
        assert!(range("bytes 2-1/0", 2, None).is_err());
        assert!(range("bytes 2-3/4", 2, Some(1)).is_err());
        assert!(valid_url("file:///system").is_err());
        assert!(valid_url("http://name:pw@example.org/").is_err());
    }
}
