//! The sole Android boundary used by the Rust engine. Implementations must
//! validate operations independently. Never proxy the web UI into this trait.
use crate::net;
use anyhow::{ensure, Context, Result};
use reqwest::{blocking::RequestBuilder, header::COOKIE};
use serde_json::{json, Value};

pub trait Host: Send + Sync {
    /// Hosts with a regular, directly writable destination need no export.
    fn default_destination(&self) -> Result<Value> {
        Ok(Value::Null)
    }
    fn invoke(&self, operation: &str, args: &Value) -> Result<Value>;
}
pub const SITES: &[&str] = &["douyin.com", "iesdouyin.com"];
/// Query the platform's own scoped browser store for this *specific* HTTPS
/// origin. A redirect-free client is required when sending these requests.
pub(crate) fn session(host: &dyn Host, url: &str) -> Result<String> {
    let u = net::trusted(url, SITES)?;
    let value = host.invoke("session", &json!({"url":u.as_str()}))?;
    let s = value.as_str().context("未能读取该站点的登录状态")?;
    ensure!(!s.contains(['\r', '\n']), "站点登录信息无效");
    Ok(s.to_owned())
}
pub fn signed_in_request(host: &dyn Host, url: &str, b: RequestBuilder) -> Result<RequestBuilder> {
    let cookies = session(host, url)?;
    if cookies.is_empty() {
        Ok(b)
    } else {
        Ok(b.header(COOKIE, cookies))
    }
}
pub fn web_open(host: &dyn Host, url: &str, owner: &str) -> Result<Value> {
    let u = net::trusted(url, SITES)?;
    // Let the official home page initialise the browser before opening "我的".
    // The deep link is retained only for an explicit alternative/retry.
    host.invoke(
        "webOpen",
        &json!({"home":u.join("/")?.as_str(),"url":u.as_str(),"owner":owner,"desktopAgent":net::UA_WEB}),
    )
}
pub fn web_close(host: &dyn Host, owner: &str) -> Result<Value> {
    host.invoke("webClose", &json!({"owner":owner}))
}
#[cfg(test)]
pub(crate) mod test {
    use super::*;
    pub struct Offline;
    impl Host for Offline {
        fn invoke(&self, op: &str, _: &Value) -> Result<Value> {
            match op {
                "session" => Ok(json!("")),
                _ => anyhow::bail!("离线环境无法调用 {op}"),
            }
        }
    }
    #[test]
    fn remote_page_cannot_select_another_site_for_session() {
        assert!(session(&Offline, "https://www.douyin.com/b")
            .unwrap()
            .is_empty());
        assert!(session(&Offline, "https://douyin.com.not.example.com").is_err());
        assert!(session(&Offline, "http://www.douyin.com").is_err());
        assert!(session(&Offline, "file:///etc/hosts").is_err());
    }
}
