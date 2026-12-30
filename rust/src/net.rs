//! HTTP traffic with the user's session is scoped to a fixed service.
//! Redirects are explicit on authentication endpoints. Never expose a full
//! request URL (it can include a session ticket) in a UI error.
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{
    blocking::{Client, RequestBuilder, Response},
    redirect::Policy,
    Url,
};
use serde_json::Value;
use std::{io::Read, time::Duration};

/// The desktop layout used by the original embedded browser and the catalogue.
pub(crate) const UA_WEB: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

pub fn client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent(concat!("KingBox/", env!("CARGO_PKG_VERSION"), " (Android)"))
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(30))
        .redirect(Policy::none())
        .pool_idle_timeout(Duration::from_secs(30))
        .build()?)
}

/// Streaming requests and catalogue calls need redirects. reqwest strips
/// sensitive headers on cross-origin redirects. Reject a TLS downgrade too.
pub fn redirects() -> Result<Client> {
    Ok(Client::builder()
        .user_agent(concat!("KingBox/", env!("CARGO_PKG_VERSION"), " (Android)"))
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(30))
        .pool_idle_timeout(Duration::from_secs(30))
        .redirect(Policy::custom(|a| {
            if a.previous().len() >= 7 {
                return a.error("跳转次数太多");
            }
            let u = a.url();
            if !matches!(u.scheme(), "https" | "http")
                || !u.username().is_empty()
                || u.password().is_some()
                || (u.scheme() != "https" && a.previous().iter().any(|u| u.scheme() == "https"))
            {
                return a.error("已阻止不安全的重定向");
            }
            a.follow()
        }))
        .build()?)
}
pub fn domain(host: &str, domains: &[&str]) -> bool {
    domains
        .iter()
        .any(|d| host == *d || host.strip_suffix(*d).is_some_and(|s| s.ends_with('.')))
}
pub fn trusted(input: &str, domains: &[&str]) -> Result<Url> {
    let u = crate::transfer::valid_url(input)?;
    ensure!(
        u.scheme() == "https"
            && u.port().is_none()
            && u.host_str().is_some_and(|s| domain(s, domains)),
        "链接域名或协议与平台不匹配"
    );
    Ok(u)
}
pub fn send(req: RequestBuilder) -> Result<Response> {
    req.send()
        .map_err(|e| e.without_url())
        .context("网络请求失败")
}
pub fn read_response(res: Response, limit: usize) -> Result<Vec<u8>> {
    let st = res.status();
    ensure!(st.is_success(), "服务器返回 HTTP {}", st.as_u16());
    let mut data = vec![];
    res.take(limit as u64 + 1)
        .read_to_end(&mut data)
        .context("读取服务器响应失败")?;
    ensure!(data.len() <= limit, "服务器响应超出大小限制");
    Ok(data)
}
pub fn json(req: RequestBuilder) -> Result<Value> {
    let bytes = read_response(send(req)?, 8 * 1024 * 1024)?;
    serde_json::from_slice(&bytes).context("平台返回的数据格式有误，请检查网络或登录状态")
}
pub fn string<'a>(v: &'a Value, name: &str) -> &'a str {
    v.get(name).and_then(Value::as_str).unwrap_or("").trim()
}
pub fn int(v: &Value) -> i64 {
    v.as_i64()
        .or_else(|| v.as_str()?.trim().parse().ok())
        .unwrap_or_default()
}
pub fn rows(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
pub fn display_time(seconds: i64) -> String {
    if seconds < 0 {
        return String::new();
    }
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds % 3600 / 60,
            seconds % 60
        )
    } else {
        format!("{:02}:{:02}", seconds / 60, seconds % 60)
    }
}
pub fn qr(text: &str) -> Result<String> {
    use qrcode::{Color, QrCode};
    if text.trim().is_empty() {
        bail!("二维码内容为空")
    }
    let code = QrCode::new(text.as_bytes()).context("生成二维码失败")?;
    let n = code.width();
    let scale = usize::max(4, 300 / (n + 8));
    let size = (n + 8) * scale;
    let mut bits = vec![255; size * size];
    for y in 0..n {
        for x in 0..n {
            if code[(x, y)] == Color::Dark {
                for j in (y + 4) * scale..(y + 5) * scale {
                    let i = j * size + (x + 4) * scale;
                    bits[i..i + scale].fill(0);
                }
            }
        }
    }
    let mut img = vec![];
    {
        let mut enc = png::Encoder::new(&mut img, size as u32, size as u32);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header()?;
        wr.write_image_data(&bits)?;
        wr.finish()?;
    }
    Ok(STANDARD.encode(img))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_domain_and_scheme() {
        for x in [
            "https://api.bilibili.com.a.b/",
            "https://notbilibili.com",
            "http://bilibili.com",
            "https://x@bilibili.com",
            "https://bilibili.com:8080",
        ] {
            assert!(trusted(x, &["bilibili.com"]).is_err(), "{x}");
        }
        assert!(trusted("https://m.bilibili.com/a", &["bilibili.com"]).is_ok());
    }
    #[test]
    fn qr_has_quiet_zone() {
        let bytes = STANDARD
            .decode(qr("https://example.invalid/scan").unwrap())
            .unwrap();
        let mut reader = png::Decoder::new(&bytes[..]).read_info().unwrap();
        let mut data = vec![0; reader.output_buffer_size()];
        let size = reader.next_frame(&mut data).unwrap();
        assert_eq!(size.width, size.height);
        assert!(data[..size.width as usize * 4].iter().all(|&v| v == 255));
        assert!(data.contains(&0));
        assert!(qr("").is_err());
    }
}
