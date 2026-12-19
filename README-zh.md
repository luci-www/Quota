<h1 align="center">Quota</h1>
<p align="center"><strong>面向 Windows 的本地优先 AI 额度与用量桌面工具</strong></p>

<p align="center">
  <a href="#功能">功能</a> ·
  <a href="#安装">安装</a> ·
  <a href="#从源码构建">从源码构建</a> ·
  <a href="#安全说明">安全说明</a> ·
  <a href="./README.md">English</a>
</p>

把 30+ 家 AI 编程平台的额度和用量汇到一个常驻桌面面板：CLI 日志、浏览器会话（CDP）、API Key、多账号，不用开浏览器标签页就能随时看到。

<img src="assets/screenshots/screenshot-1.png" alt="桌面上的 Quota" width="720"/>
<img src="assets/screenshots/screenshot-2.png" alt="桌面上的 Quota 面板" width="460"/>
<img src="assets/screenshots/screenshot-3.png" alt="桌面上的 Quota 详情" width="460"/>

*桌面层浮窗——位于普通窗口之下，在桌面可见时浮现。*


---

## 功能

- **在线额度**：30+ 家供应商（API Key / Cookie / 浏览器会话 CDP / 自定义 JSON 映射），多账户与档案；登录或测试连接完成后立即刷新额度读数；敏感字段仅存 Windows 凭据管理器，不写入配置或前端。
- **桌面面板**：460×612 的桌面级浮窗，像桌面格子一样位于普通窗口之下、仅查看桌面时可见；支持拖动、图钉锁定位置，右上角叉号或 Alt+F4 直接退出程序，无系统托盘图标。
- **提醒**：桌面通知（低额度阈值、静默时段、恢复提醒）与 Webhook，支持平台公告、峰谷与消耗预测。
- **本机统计**：聚合 16 家 CLI / 桌面端日志（Codex、Claude Code、Gemini CLI、Antigravity、Qwen Code、ZCode 桌面端/CLI、DeepSeek Harness、Qoder CN、CodeBuddy Code、Kimi、MiniMax、MiMo、TRAE、豆包 CLI、DeepCode），按日 / 项目 / 模型 / 分钟聚合、分页、Excel 导出。
- **自动更新**：从 GitHub Releases 安装新版本，SHA-256 校验。

## 安装

从 [Releases](https://github.com/luci-www/Quota/releases) 页面下载最新安装包：

- `Quota-Setup-v0.0.6-x64.exe` — x64 Windows 的 Inno Setup 安装包
- `SHA256SUMS.txt` — release 资产校验和

应用会自动检查更新（可在设置中开关）。

## 从源码构建

前置依赖：[Rust](https://rustup.rs/)、[Node.js](https://nodejs.org/)、[Inno Setup](https://jrsoftware.org/isinfo.php)（仅打安装包需要）。

```powershell
# 前端
npm install
npm run build

# Rust 后端
cd src-tauri
cargo test --offline
cargo tauri build --debug --no-bundle -- --locked   # 产物 src-tauri/target/debug/Quota.exe

# 安装包
npm run package
```

构建时设置 `QUOTA_RELEASE_REPO=owner/name` 可让自动更新指向你自己的 GitHub Releases。

## 数据与兼容

- 数据目录：`%APPDATA%\Quota`（`quota.json`、`monitor-v2.db` 等）；首次启动会把旧版 `TokenSpider` 目录与 `tokenmeter-v2.json` 自动迁移读取。
- 凭据命名空间：Windows 凭据管理器 `Quota/v1/{account}/{revision}/{field}`，旧版凭据前缀只读兼容。
- 自动更新：构建时设置 `QUOTA_RELEASE_REPO=owner/name` 指向 GitHub Releases；未配置时检查更新会给出明确提示。

## 安全说明

- **凭据存储**：API Key / Cookie 等敏感字段仅保存在 Windows 凭据管理器（`Quota/v1/...`），配置文件与前端不落盘。凭据管理器按用户隔离：可防止其他 Windows 用户读取与磁盘备份泄露，但**同用户运行的任意进程仍可读**（Windows 凭据管理器与 DPAPI 的设计使然），因此它防的是"他人/备份"，不是"本机恶意程序"——不要把本机交给不信任的软件。
- **浏览器会话 Cookie**：用于 CDP 查询身份的登录态 cookie 存于 `%APPDATA%\Quota` 账号 profile 目录，自 v0.0.6 起以 Windows DPAPI 加密落盘（仅本用户可解密），且会话续期上限为 **30 天**，过期后需重新登录授权。
- **Webhook**：地址仅允许 http/https 公网地址，本机回环、私网（10/8、172.16/12、192.168/16 等）、链路本地与保留地址一律拒绝，避免告警把带凭据头的请求误发到内网服务。

## 许可证

Quota 融合了两条上游思路：以 MIT 许可的 TokenMeter v2.0.3 为桌面外壳与本地统计起点，并入了 QuotaPanel（Apache-2.0）的多供应商额度接入能力。上游归属与许可详见 [`LICENSE`](LICENSE) 与 [`NOTICE`](NOTICE)。