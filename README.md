<h1 align="center">Quota</h1>
<p align="center"><strong>A local-first AI quota &amp; usage desktop tool for Windows</strong></p>

<p align="center">
  <a href="#features">Features</a> ·
  <a href="#install">Install</a> ·
  <a href="#build-from-source">Build</a> ·
  <a href="#security">Security</a> ·
  <a href="./README-zh.md">中文</a>
</p>

Monitor the quota and usage of 30+ AI coding providers in a single always-on desktop panel — CLI logs, browser sessions (CDP), API keys and accounts, right on your desktop without opening a browser tab.

<img src="assets/screenshots/screenshot-1.png" alt="Quota on the desktop" width="720"/>
<img src="assets/screenshots/screenshot-2.png" alt="Quota on the desktop 面板" width="460"/>
<img src="assets/screenshots/screenshot-3.png" alt="Quota on the desktop 详情" width="460"/>

*Desktop-layer floating panel — sits below normal windows, visible when you view the desktop.*


---

## Features

- **Online quota for 30+ providers** — API key, cookie, browser-session (CDP) and custom JSON mappings, with multiple accounts and profiles. Readings refresh immediately after signing in or testing a connection. Sensitive fields live only in the Windows Credential Manager — never in config files or the frontend.
- **Desktop panel** — a 460×612 desktop-layer floating window that behaves like a desktop widget: it stays below ordinary windows and is visible when you peek at the desktop. Draggable, pin-lockable position, and an ✕ button (or Alt+F4) that quits the app entirely — no system-tray icon.
- **Alerts** — desktop notifications (low-quota thresholds, quiet hours, recovery reminders) and Webhooks; platform announcements, peak/valley and usage forecasts.
- **Local statistics** — aggregates logs from 16 CLI/desktop tools (Codex, Claude Code, Gemini CLI, Antigravity, Qwen Code, ZCode desktop/CLI, DeepSeek Harness, Qoder CN, CodeBuddy Code, Kimi, MiniMax, MiMo, TRAE, Doubao CLI, DeepCode) by day / project / model / minute, with paging and Excel export.
- **Automatic updates** — installs new versions from GitHub Releases with SHA-256 verification.

## Install

Download the latest installer from the [Releases](https://github.com/luci-www/Quota/releases) page:

- `Quota-Setup-v0.0.6-x64.exe` — Inno Setup installer for x64 Windows
- `SHA256SUMS.txt` — checksums for the release assets

The app checks for updates automatically (toggle in settings).

## Build from source

Prerequisites: [Rust](https://rustup.rs/), [Node.js](https://nodejs.org/) and [Inno Setup](https://jrsoftware.org/isinfo.php) (for the installer).

```powershell
# frontend
npm install
npm run build

# Rust backend
cd src-tauri
cargo test --offline
cargo tauri build --debug --no-bundle -- --locked   # artifact: src-tauri/target/debug/Quota.exe

# installer
npm run package
```

Set `QUOTA_RELEASE_REPO=owner/name` at build time to point auto-update at your own GitHub Releases.

## Data & compatibility

- Data directory: `%APPDATA%\Quota` (`quota.json`, `monitor-v2.db`, …). First launch migrates legacy `TokenSpider` directories and `tokenmeter-v2.json` automatically.
- Credential namespace: Windows Credential Manager `Quota/v1/{account}/{revision}/{field}`; legacy credential prefixes are read-compatible.
- Auto-update: built with `QUOTA_RELEASE_REPO=owner/name` pointing to GitHub Releases; without it, the update check explains the configuration instead of failing silently.

## Security

- **Credential storage** — API keys and cookies are stored only in the Windows Credential Manager, never in config or the frontend. The Credential Manager isolates by user: it protects against other Windows users and disk backup leaks, **but any process running as the same user can still read them** (by design of Windows Credential Manager and DPAPI). It defends against "other people / backups", not against hostile software on your own machine — don't run untrusted software on this machine.
- **Browser-session cookies** — login cookies used for CDP identity lookup are stored in the account profile directory under `%APPDATA%\Quota`, encrypted at rest with Windows DPAPI since v0.0.6 (decryptable by this user only), with a session renewal cap of **30 days**, after which re-authorization is required.
- **Webhook** — URLs are restricted to public http/https addresses; loopback, private ranges (10/8, 172.16/12, 192.168/16, …), link-local and reserved addresses are refused, preventing alerting requests with credential headers from being sent to internal services.

## License

Quota merges two upstream lines: the MIT-licensed **TokenMeter v2.0.3** as the desktop shell and local-statistics base, plus the multi-provider quota capabilities of **QuotaPanel (Apache-2.0)**. Attribution and licenses live in [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).