# 开发与打包

[English](development.md) · 简体中文

## 1. 本地开发与运行

需要安装 Xcode Command Line Tools、Rust 稳定版和 Python 3；音频与本机模型测试需安装 `brew install ffmpeg uv`。

```sh
# 桌面窗口模式（与打包 App 同一套窗口）
cargo run --locked

# 无窗口服务模式
cargo run --locked -- --no-open
```

控制台、OBS 舞台与弹幕接口共用同一个仅本机可访问的端口。模型权重、导入音频与上传角色图均保存在本机。

### 常用环境变量

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| `VORELA_PORT` | `19848` | 本机 HTTP / 舞台 / 弹幕接入端口 |
| `VORELA_DATA_DIR` | `~/Library/Application Support/Vorela` | 数据目录；显式设置时，中英文曲名映射也从 `<VORELA_DATA_DIR>/avatars/` 读取 |
| `VORELA_SIGN_IDENTITY` | 本地临时签名 | 打包脚本签名身份 |
| `HF_ENDPOINT` | Hugging Face 官方源 | 语音模型下载 `auto` 模式优先沿用的镜像/源地址 |

---

## 2. 代码结构导览

| 要改的行为 | 从这里读 |
| --- | --- |
| 启动、退出、原生窗口 | `src/main.rs` 启动本机 Axum 服务；`src/desktop.rs` 调用 `native/desktop/` 的 AppKit 窗口。 |
| 控制台、设置、舞台 | `web/index.html`、`web/settings.html` 组成控制台，`web/stage.html` 是独立舞台；`src/server.rs` 将前端资源嵌入二进制，修改后需重新编译。 |
| 弹幕、点歌、礼物答谢 | `src/douyin/` 与 YouTube 接收端将事件送往 `src/audience.rs`，再交给 `src/speech.rs` 排队；演唱流程在 `src/speech/song.rs`。 |
| Vidu 连线与 OBS 推流 | `src/session.rs` 管理会话生命周期，`src/vidu.rs` 和 `src/wire.rs` 对接 Vidu；`src/obs.rs` 操作 OBS，`web/stage.js` 接收 RTC 画面。 |
| HTTP 接口与配置 | `src/api.rs` 注册路由，`src/server.rs` 检查权限；`src/config.rs` 校验和保存配置，`src/paths.rs` 解析数据路径。 |
| 话术与本机模型 | `prompts/defaults/` 存放中英文默认话术；`runtime/models/` 脚本由 `src/services.rs` 嵌入并在模型启动时释放到数据目录。 |
| 打包 | `scripts/build-macos.sh` 构建并签名 App，`packaging/` 存放图标与 `Info.plist`。 |

---

## 3. 测试与提交前检查

```sh
cargo fmt --all -- --check
cargo test --locked
python3 scripts/check-i18n.py
```

- **Rust 单元测试**：随模块存放。抖音模块额外对照 4,006 条上游 Go 输出，更新方式见 [scripts/douyin/README.md](https://github.com/JASON-QWeb/Live3D/blob/main/scripts/douyin/README.md)。
- **浏览器端到端测试**：运行 `uv run tests/browser/studio_controls.py`，使用本机 Chrome 与临时数据目录验证曲库播放、凭据保存和输入字数（需要 FFmpeg）。

---

## 4. 核心接口与运行时行为

### 跨窗口保存设置与字幕并发控制

- **完整替换设置**：先 `GET /api/config`，修改 `settings` 后连同 `revision` 一起 `PUT /api/config`。收到 HTTP `409` 时重新拉取最新快照、重新应用修改后再提交。仅修改部分字段可直接 `PATCH /api/config`；无版本的旧客户端 `PUT` 仍执行显式替换。
- **直播中切换字幕**：`POST /api/live-controls` 可同时提交 `subtitles`、`subtitle_revision`（来自设置快照、状态轮询或写入回执）与单次操作的 UUID `edit_id`（网络重试沿用原版本与 UUID）。收到 `409` 时用响应中的当前值和版本同步开关，操作员再次点击即可提交；服务重启后需重新读取版本。

### 语音模型下载与切源

`POST /api/voice` 支持空请求体，或传入仅本次启动生效的 JSON 参数，例如：

```json
{"source": "auto", "max_retries": 2, "read_timeout": 30}
```

- `source`：`auto`（默认，优先 Hugging Face 官方源或 `HF_ENDPOINT`，网络失败原源重试一次后切换至 HF-Mirror 同版本；限流优先按 `Retry-After` 等待）、`official` 或 `mirror`。
- `max_retries`：`0–5`（默认 `2`；`0` 关闭应用层重试与切源）。
- `read_timeout`：`1–300` 秒（省略沿用下载库默认配置）。停止本机 MLX 会立即中止下载与重试等待。

### 会话日志与延迟口径

- Vidu 确认结束会话后，`sessions.jsonl` 记录首帧时间、已发送的 PCM 音频字节数以及平台返回的结算字段。
- 控制台显示的「首段音频等待时间」指从台词入队到第一段 PCM 进入发送队列的耗时；观众侧端到端延迟需通过直播录像实测。

---

## 5. 打包与发布

### 构建 App、ZIP 与 DMG

```sh
cargo test --locked
./scripts/build-macos.sh          # 生成并签名 dist/Vorela.app
open "dist/Vorela.app"

./scripts/build-macos.sh --zip    # 生成可分发的 dist/Vorela.zip（末尾可加自定义输出目录）
./scripts/build-dmg.sh            # 生成当前架构的 DMG
```

### 数据目录与资源打包规则

- `target/`、`dist/`、`.env`、`avatars/`、`design/` 和 `output/` 均由 Git 忽略。
- 打包脚本只会收入明确列出的可选角色文本（中英文知识库与曲名映射），缺少这些文件时仍可正常构建。
- **运行路径差异**：在仓库目录内运行 `dist/Vorela.app` 时，默认沿用项目下的角色文件和 `.env`；将 App 移出仓库独立安装后，首次启动会将缺少的角色文本补入应用数据目录的 `avatars/`，并从应用数据目录读取 `.env`。

### GitHub Actions 自动发布

- 主分支推送和 PR 会自动运行测试并构建 Apple Silicon DMG。
- 发版时更新 `Cargo.toml` 和 `Cargo.lock` 中的版本号，并推送同名 `vX.Y.Z` 标签；标签构建通过后，工作流会自动将 DMG 附加到对应的 GitHub Release。

---

## 6. 实测基准记录

- **本机推流压测**（Apple M4 / macOS 26.6.2 / OBS 32.0.4）：验证了本机中文问答与语音、控制台播放、OBS 建场录制及 WebRTC H.264 解码；独立 OBS 配置向本机 RTMP 连续推流 `1,805.333` 秒，解出 `54,160` 帧（`720 × 1280`，平均 `30 fps`），7 段中文试音全部完整收录。
- **Vidu S2 联测**（约 5 分钟非公开测试，公版[人物照片](https://www.metmuseum.org/art/collection/search/267426)与[道具照片](https://www.metmuseum.org/art/collection/search/49831)）：首帧 `33.6` 秒，OBS 录制 `5m 03s`，Vidu 确认计费 `264` 秒；打断长句后约 `2.25` 秒出新台词，重载 OBS 舞台后约 `1.21` 秒恢复画面；确认移除道具后杯沿与手部残影约 `20` 秒；本机弹幕测试触发自动回复成功。
- **待验收项**：正式角色 + 目标直播间真实弹幕验收，以及 30 分钟公网实播。
