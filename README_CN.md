<div align="center">

<img src="web/mark.png" width="96" height="96" alt="Vorela 图标" />

# Vorela

**用一张照片开启 AI 数字人直播——唱歌、互动、带货、实时回复弹幕**

[English](README.md) · 简体中文

[直播操作手册](docs/live-guide-cn.md) · [开发与打包](docs/development-cn.md) · [来源与授权](NOTICE_CN.md)

</div>

<p align="center">
  <img src="assets/demo/studio-live-desk-zh.gif" width="800" alt="Vorela 中文直播控制台：左上角监看美妆主播，操作员将观众的唇釉提问填入 AI 回复并加入播出队列" />
</p>

<p align="center"><sub>Vorela 直播控制台 — 实时监看画面、选中弹幕一键 AI 回复，台词、点歌与控场尽在一屏（支持中英文界面）。</sub></p>

## 直播效果

YouTube、TikTok、抖音等横屏、竖屏均支持——吉他弹唱、游戏互动、美妆带货、日常聊天都能开播。

<p align="center">
  <img src="assets/demo/youtube-acoustic.gif" width="640" alt="YouTube 横屏直播中，主播边弹吉他边唱歌，右侧聊天栏随演唱滚动" />
</p>
<p align="center">
  <img src="assets/demo/tiktok-gaming.gif" width="250" alt="TikTok 游戏主播看向镜头，观众在弹幕里讨论刚才那一枪" />
  &nbsp;&nbsp;
  <img src="assets/demo/douyin-heart-wink.gif" width="250" alt="抖音直播中，小柔抬手比心，对镜头眨眼后放下双手" />
</p>

## 能做什么

**无需建模** 上传一张单人照片（或填写账户里的形象 ID），即可通过 Vidu 生成实时口型与表情动作；对话与语音直接在 Apple Silicon Mac 本地运行，接入 OBS 即可推流或录制。

- **实时接弹幕**　内置抖音直连，支持 YouTube 与 TikTok / 本机事件接入；弹幕可仅监看，也可开启自动朗读、AI 回复与礼物答谢。
- **唱歌、跳舞、带货控场**　支持观众点歌与定时轮播（唱歌期间的礼物会在曲终统一答谢），可一键切入舞蹈视频，也能通过实时手持参考图与自定义话术展示商品、回答提问。
- **本地先试播，满意再开播**　对话与语音在 Mac 本地运行，连线前就能试听台词和 AI 回复，用 OBS 先录一段确认声音与口型，不花冤枉钱。

## 安装

适用于 Apple Silicon Mac（**macOS 14 或更新版本**）。

### 交给 Agent 快速安装

```text
请按这份指南帮我在这台 Mac 上安装 Vorela，并验证应用可以打开。
https://raw.githubusercontent.com/JASON-QWeb/Vorela/main/docs/ai-install.md
```

### 手动安装

1. 前往 [GitHub Releases](https://github.com/JASON-QWeb/Vorela/releases/latest) 下载最新版 DMG，打开后把 **Vorela** 拖入「应用程序」。
   > 首次启动若被系统拦截，可在「系统设置 → 隐私与安全性」确认打开。
2. 安装音频处理所需的 FFmpeg 和本机模型所需的 uv：

```sh
brew install ffmpeg uv
```

## 从源码运行

在 Apple Silicon Mac 安装 Xcode Command Line Tools、Rust 稳定版和 Python 3：

```sh
brew install ffmpeg uv
cargo run --locked
```

要生成可双击的应用，在仓库根目录运行 `./scripts/build-macos.sh`，然后打开 `dist/Vorela.app`。打包分发和服务模式见[开发文档](docs/development-cn.md)。

## 第一次开播

1. **本机排练**　在「设置」里启动本机 MLX 和本机对话服务。等模型就绪后，在「直播台」输入一句台词，点「本机试听」。
2. **接入 OBS**　打开 OBS Studio 28 或更新版本，启用 WebSocket 服务器。在 Vorela 的「设置」里点「建立 Vorela 场景」，再用「舞台试音」检查录制结果。
3. **连线开播**　保存 Vidu 密钥和角色图（或形象 ID），点「开始连线」并核对时限和费用。需要推流时，在 OBS 设置栏填写直播平台提供的地址和推流码，点「开始直播」。

> **下播后记得结束 Vidu 连线。** OBS 停止推流后，Vidu 会继续计费，直到你点「结束连线」或达到设定时限。默认时限为 5 分钟，费用以平台结算为准。详见[直播操作手册](docs/live-guide-cn.md#2-三步开播)。

## 许可证

Vorela 使用 [MIT 许可证](LICENSE)。抖音协议移植、模型和 SDK 的来源见 [NOTICE_CN.md](NOTICE_CN.md)。
