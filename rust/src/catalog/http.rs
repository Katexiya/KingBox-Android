//! 目录模块共用的 HTTP / JSON 小工具。

use std::time::Duration;

use anyhow::{anyhow, Result};
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, ACCEPT_LANGUAGE, REFERER, USER_AGENT};
use serde_json::Value;

pub(crate) use crate::net::UA_WEB;

/// 近似 Python `urllib.parse.quote` 的编码（默认只保留字母数字与 `_.-~/`）。
pub(crate) fn percent_encode(input: &str, safe_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(b, b'_' | b'.' | b'-' | b'~')
            || (safe_slash && b == b'/');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

pub(crate) fn parse_json_text(text: &str) -> Result<Value> {
    serde_json::from_str::<Value>(text).map_err(|e| {
        let snippet: String = text.chars().take(200).collect();
        anyhow!("接口返回非 JSON 内容：{}（{}）", e, snippet)
    })
}

fn short_error(err: &reqwest::Error) -> String {
    let kind = if err.is_timeout() {
        "Timeout"
    } else if err.is_connect() {
        "ConnectError"
    } else {
        "RequestError"
    };
    kind.to_string()
}

/// GET 文本。默认带浏览器 UA / 中文语言头，失败按旧逻辑重试一次。
pub(crate) fn get_text(
    client: &Client,
    url: &str,
    referer: Option<&str>,
    timeout_secs: u64,
    retries: usize,
) -> Result<String> {
    let mut last = String::new();
    for attempt in 0..=retries {
        let mut req = client
            .get(url)
            .header(USER_AGENT, UA_WEB)
            .header(ACCEPT, "*/*")
            .header(ACCEPT_LANGUAGE, "zh-CN,zh;q=0.9")
            .timeout(Duration::from_secs(timeout_secs));
        if let Some(r) = referer {
            if !r.is_empty() {
                req = req.header(REFERER, r);
            }
        }
        match req.send() {
            Ok(resp) => {
                let status = resp.status();
                if status.is_success() {
                    match crate::net::read_response(resp, 16 * 1024 * 1024) {
                        Ok(raw) => {
                            return Ok(String::from_utf8_lossy(&raw).into_owned());
                        }
                        Err(e) => last = e.to_string(),
                    }
                } else {
                    last = format!("HTTP {}", status.as_u16());
                }
            }
            Err(e) => last = short_error(&e),
        }
        if attempt < retries {
            std::thread::sleep(Duration::from_millis(600));
        }
    }
    // URL 包含查询词、歌单链接等私密信息，不纳入错误链。
    Err(anyhow!("请求失败：{last}"))
}

pub(crate) fn get_json(
    client: &Client,
    url: &str,
    referer: Option<&str>,
    timeout_secs: u64,
) -> Result<Value> {
    let text = get_text(client, url, referer, timeout_secs, 1)?;
    parse_json_text(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 百分号编码与旧实现一致() {
        assert_eq!(
            percent_encode("告白气球", true),
            "%E5%91%8A%E7%99%BD%E6%B0%94%E7%90%83"
        );
        assert_eq!(percent_encode("a b/c&d", true), "a%20b/c%26d");
        assert_eq!(percent_encode("{\"req\":1}", true), "%7B%22req%22%3A1%7D");
    }

    #[test]
    fn 非_json_响应给出明确错误() {
        let err = parse_json_text("<html>bad</html>").unwrap_err();
        assert!(err.to_string().contains("接口返回非 JSON 内容"));
        assert!(err.to_string().contains("<html>bad</html>"));
    }
}
