# KingBox Android

> 轻量、高颜值的 Android 多平台音视频解析、下载与音乐播放客户端（Rust 核心引擎 + 原生 Android WebView UI）。

![Platform](https://img.shields.io/badge/Platform-Android%207.0%2B-3DDC84)
![Core](https://img.shields.io/badge/Engine-Rust%20%2B%20JNI-orange)
![Version](https://img.shields.io/badge/Version-2.4.17-blue)
![License](https://img.shields.io/badge/License-MIT-green)

## 主要特性

- **视频解析与下载**
  - 支持哔哩哔哩（含分 P、扫码登录、画质选择）与抖音（公开作品解析、网页登录查看喜欢/收藏/历史）。
  - 支持「仅音频」模式：独立音轨直下或通过本机 FFmpeg 无损提取 / 导出 M4A。
  - 支持系统分享直达解析、自定义保存目录（SAF `DocumentTree`）与断点续传。
- **聚合音乐搜索、播放与下载**
  - 聚合网易云音乐、酷狗、酷我、QQ 音乐搜索与歌单导入，自动过滤试听片段。
  - 内置锁屏/通知栏 `MediaSession` 播放控制与专辑封面显示、倍速播放、定时关闭、收藏与播放历史（持久化最近 100 首）。
  - 支持四档音质选择与单曲/批量下载、音频分享。
- **下载历史与文件管理**
  - 统一管理下载队列与历史记录，支持按状态筛选、关键词搜索、单条或批量删除记录（可选保留或同步删除源文件）。
- **视觉与交互**
  - 「山海 / 印刷 / 流光」三套日夜双版插画与 8 种主题色，支持深浅模式切换。
  - 底部三栏（视频｜下载｜音乐）支持左右滑动切页，底栏随迷你播放条自动避让。

## 架构概览

```text
├── app/                 # Android 原生壳（Java）、WebView 前端界面（HTML/CSS/JS）、媒体服务与 SAF 存储
├── rust/                # 核心业务逻辑、多平台解析引擎、下载调度器与 UI 状态机（编译为 libkingbox.so）
├── tools/               # 本地测试、工具链辅助、APK 完整性验签与插画生成脚本
├── build.gradle         # Gradle 工程配置
├── build.ps1            # Windows 一键编译脚本
└── settings.gradle
```

- **核心引擎（`rust/`）**：负责网络请求、音视频解析、下载队列、任务持久化与声明式 UI 指令生成，经 JNI 暴露给 Android 层，并内置 200+ 项 Rust 单元测试。
- **原生壳与界面（`app/`）**：`MainActivity` 承载 WebView 声明式渲染，`MusicPlaybackService` 与 `DownloadService` 分别提供后台音频播放（含锁屏封面控制）与下载前台通知。

## 构建说明

### 环境要求

- **JDK 17**
- **Android SDK**（Compile / Target SDK 34，Min SDK 24）与 **Android NDK**
- **Rust Toolchain**（含 `aarch64-linux-android`、`x86_64-linux-android` target）与 [`cargo-ndk`](https://github.com/bbqsrc/cargo-ndk)
- **Gradle 8.5+**

### 关于 FFmpeg 原生库

仓库不包含体积较大的预编译 FFmpeg `.so` 二进制文件。自行构建 APK 前，请将对应架构的 FFmpeg 动态库放入以下路径：

- `app/src/main/jniLibs/arm64-v8a/libffmpeg.so`
- `app/src/main/jniLibs/x86_64/libffmpeg_x86_64.so`

### 运行测试与构建

```powershell
# 运行 Rust 单元测试
powershell -NoProfile -File .\tools\test-rust.ps1

# 运行 Clippy 静态检查
powershell -NoProfile -File .\tools\test-rust.ps1 -Check

# 编译 arm64-v8a 与 x86_64 APK
powershell -NoProfile -File .\build.ps1
```

如果你只想直接体验应用，可以直接在 [Releases](https://github.com/Katexiya/KingBox-Android/releases) 页面下载已构建好的 ARM64 APK 安装。

## 隐私与安全说明

- 应用内所有平台登录态（Cookie）、收藏、播放历史与下载记录均**仅保存在本机设备本地**，不上传至任何作者服务器。
- 本仓库不包含任何个人凭据、签名密钥或用户数据。

## 免责声明

本项目仅供个人技术学习、Rust + Android 混合架构研究与交流使用：

- 请严格遵守相关音视频平台的服务条款与著作权法律法规，**请勿用于任何商业用途或侵权分发**。
- 涉及第三方公开接口的功能仅用于技术演示，接口可用性取决于第三方服务状态，作者不对第三方内容承担责任。
- 请于下载后 24 小时内删除测试文件；若认为本项目涉及您的合法权益，请附带有效权属证明通过 [GitHub Issues](https://github.com/Katexiya/KingBox-Android/issues) 或 GitHub 官方渠道联系处理，核实后将及时移除相关内容。

## 反馈与交流

欢迎通过 [GitHub Issues](https://github.com/Katexiya/KingBox-Android/issues) 提交使用过程中遇到的 Bug、功能建议或编译问题。

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。
