<h1 align="center">Quota</h1>
<p align="center"><strong>面向 Windows 的本地优先 AI 额度与用量桌面工具</strong></p>

Quota 融合了两条上游思路：以 MIT 许可的 TokenMeter v2.0.3 为桌面外壳与本地统计起点，并入了
QuotaPanel（Apache-2.0）的多供应商额度接入能力。上游归属与许可详见 `LICENSE` 与 `NOTICE`。

## 功能

- **在线额度**：29 家供应商（API Key / Cookie / 浏览器会话 CDP / 自定义 JSON 映射），多账户与档案；敏感字段存 Windows 凭据管理器，额度历史存 SQLite。
- **界面**：透明置顶主面板 460×612、悬浮球 / 贴边细环、托盘、Billing / Analytics / ActivityChart 图表。
- **提醒**：桌面通知（低额度阈值、静默时段、恢复提醒）与 Webhook，支持平台公告、峰谷与消耗预测。
- **本机统计**：16 家 CLI / 桌面端日志（Codex、Claude Code、Gemini CLI、Antigravity、Qwen Code、ZCode 桌面端/CLI、DeepSeek Harness、Qoder CN、CodeBuddy Code、Kimi、MiniMax、MiMo、TRAE、豆包 CLI、DeepCode），按日 / 项目 / 模型 / 分钟聚合、分页、Excel 导出。
- **桌宠**：可选独立 WPF 宿主扩展；支持导入 DyberPet 主题素材 zip（自动转换为 APNG 动画角色）。

## 开发与测试

```powershell
# 前端
npm run build
npx playwright test

# Rust 后端
cd src-tauri
cargo test --offline
cargo tauri build --debug --no-bundle -- --locked   # 产物 src-tauri/target/debug/Quota.exe

# 桌宠宿主（离线扩展包）
dotnet build pet_host\Quota.Pet.csproj -c Release
powershell -File scripts\build_pet_local.ps1      # 产出 build/pet-host/Quota-Pet-Host-win-x64.zip
```

## 数据与兼容

- 数据目录：`%APPDATA%\Quota`（`quota.json` + `quota.db` 等）；首次启动会把旧版 `TokenSpider` 目录与 `tokenmeter-v2.json` 自动迁移读取。
- 凭据命名空间：Windows 凭据管理器 `Quota/v1/{account}/{revision}/{field}`。
- 自动更新：构建时设置 `QUOTA_RELEASE_REPO=owner/name` 指向 GitHub Releases；未配置时更新与在线角色下载不可用。
