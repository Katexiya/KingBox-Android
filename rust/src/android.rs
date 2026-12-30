//! JNI has a single application-scoped owner. It holds no Activity or
//! WebView references. Paths come from Android, never from a remote page.
use crate::{engine::Engine, platform::Host, ui::controller::Controller};
use anyhow::{bail, ensure, Context, Result};
use jni::{
    objects::{GlobalRef, JObject, JString, JValue},
    sys::jboolean,
    JNIEnv, JavaVM,
};
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
};
static APP: OnceLock<Arc<Controller>> = OnceLock::new();
struct Android {
    vm: JavaVM,
    platform: GlobalRef,
}
impl Host for Android {
    fn default_destination(&self) -> Result<Value> {
        self.invoke("destination", &serde_json::json!({}))
    }
    fn invoke(&self, operation: &str, args: &Value) -> Result<Value> {
        let mut env = self.vm.attach_current_thread()?;
        let result = env.with_local_frame(12, |env| -> Result<Value> {
            let op = env.new_string(operation)?;
            let payload = env.new_string(serde_json::to_string(args)?)?;
            let object = env
                .call_method(
                    self.platform.as_obj(),
                    "invoke",
                    "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
                    &[JValue::Object(&op), JValue::Object(&payload)],
                )?
                .l()?;
            ensure!(!object.is_null(), "系统操作没有返回结果");
            let text: String = env.get_string(&JString::from(object))?.into();
            let mut out: Value = serde_json::from_str(&text).context("系统操作返回格式无效")?;
            if out["ok"] != true {
                bail!("{}", out["error"].as_str().unwrap_or("系统操作失败"))
            }
            Ok(out["data"].take())
        });
        if env.exception_check()? {
            env.exception_clear()?;
            bail!("Android 调用失败 {operation}")
        }
        result
    }
}
fn boundary<F: FnOnce(&mut JNIEnv) -> Result<()>>(env: &mut JNIEnv, f: F) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(env)))
        .unwrap_or_else(|_| Err(anyhow::anyhow!("Rust 引擎发生异常")));
    if let Err(e) = result {
        if env.exception_check().unwrap_or(true) {
            return;
        }
        if let Err(report) = env.throw_new("java/lang/IllegalStateException", format!("{e:#}")) {
            eprintln!("JNI 无法报告错误 {report}");
        }
    }
}
#[no_mangle]
pub extern "system" fn Java_com_kingbox_app_KingBox_initEngine(
    mut env: JNIEnv,
    owner: JObject,
    files: JString,
    downloads: JString,
    ffmpeg: JString,
) {
    boundary(&mut env, |env| {
        let from_java = |env: &mut JNIEnv, s: &JString| -> Result<PathBuf> {
            let text: String = env.get_string(s)?.into();
            Ok(text.into())
        };
        let files = from_java(env, &files)?;
        let dir = from_java(env, &downloads)?;
        let ffmpeg = from_java(env, &ffmpeg)?;
        let host = Arc::new(Android {
            vm: env.get_java_vm()?,
            platform: env.new_global_ref(&owner)?,
        });
        let core = Engine::open(&files, dir, ffmpeg, host)?;
        let app = Controller::new(core)?;
        APP.set(app).map_err(|_| anyhow::anyhow!("引擎已经启动"))?;
        Ok(())
    });
}
#[no_mangle]
pub extern "system" fn Java_com_kingbox_app_KingBox_sendEvent(
    mut env: JNIEnv,
    _owner: JObject,
    from_device: jboolean,
    raw: JString,
) {
    boundary(&mut env, |env| {
        let text: String = env.get_string(&raw)?.into();
        ensure!(text.len() <= 2 * 1024 * 1024, "界面请求过大");
        let event: Value = serde_json::from_str(&text).context("无法识别界面事件")?;
        APP.get()
            .context("应用尚未启动")?
            .dispatch(from_device != 0, &event)
    });
}
