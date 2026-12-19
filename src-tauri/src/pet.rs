use crate::{
    monitor::{SharedMonitor, Status},
    settings::{Config, Shared},
    updates,
};
use semver::Version;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::windows::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, State};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const HOST: &str = "Quota.Pet.exe";
const ROLES: [&str; 4] = ["vpet", "whale", "bailong", "custom"];
/// v0.0.5 内置桌宠角色：由 Quota 主程序直接创建原生透明窗口，无需下载或安装扩展宿主。
const BUILTIN: [&str; 3] = ["bean", "cat", "whale"];
pub(crate) fn builtin(role: &str) -> bool {
    BUILTIN.contains(&role)
}
/// 自定义 DyberPet 角色标识：`dyber:<id>`，由 pet_custom 导入到本地数据目录。
pub(crate) fn valid_custom_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}
pub(crate) fn custom_role(role: &str) -> bool {
    role.strip_prefix("dyber:").is_some_and(valid_custom_id)
}
/// 原生 Tauri 透明窗口渲染的桌宠（内置 SVG + 已导入的 DyberPet 帧动画）。
pub(crate) fn native_role(role: &str) -> bool {
    builtin(role) || custom_role(role)
}
pub(crate) fn valid_role(role: &str) -> bool {
    native_role(role) || ROLES.contains(&role)
}
/// 需要接收配置/读数事件的主程序窗口（主面板、悬浮窗、详情卡与全部内置桌宠窗口）。
pub(crate) fn targets(app: &AppHandle) -> Vec<String> {
    let mut labels: Vec<String> = ["main", "floating", "ring-details"]
        .into_iter()
        .map(String::from)
        .collect();
    labels.extend(
        app.webview_windows()
            .into_keys()
            .filter(|label| label.starts_with("pet-")),
    );
    labels
}
/// 旧版 WPF 角色统一迁移为内置角色，确保升级后桌宠立即可用；自定义 `dyber:<id>` 原样保留。
pub(crate) fn normalize_role(role: &str) -> String {
    if builtin(role) || custom_role(role) {
        return role.to_owned();
    }
    "bean".to_owned()
}
type Result<T> = std::result::Result<T, String>;
fn folder(role: &str) -> &str {
    if role == "vpet" {
        "vup"
    } else {
        role
    }
}
fn manifest(root: &Path) -> Option<Value> {
    let data = crate::providers::read(root.join("extension.json"), 1024 * 1024).ok()?;
    let version = Version::parse(updates::VERSION).ok()?;
    if data["protocol"] != 1 || data["platform"] != "win-x64" {
        return None;
    }
    if let Some(min) = data["min_app_version"].as_str() {
        if Version::parse(min).ok()? > version {
            return None;
        }
    }
    if let Some(max) = data["max_app_version"].as_str() {
        if Version::parse(max).ok()? <= version {
            return None;
        }
    }
    if !root.join("VPet-Simulator.Core.dll").is_file() {
        return None;
    }
    // 同时接受 Quota 命名宿主与旧版 TokenMeter 命名宿主（升级兼容）。
    let complete = |prefix: &str, exe: &str| {
        root.join(exe).is_file()
            && root.join(format!("{prefix}.dll")).is_file()
            && root.join(format!("{prefix}.deps.json")).is_file()
            && root.join(format!("{prefix}.runtimeconfig.json")).is_file()
    };
    if !complete("Quota.Pet", HOST) && !complete("TokenMeter.Pet", "TokenMeter.Pet.exe") {
        return None;
    }
    Some(data)
}
/// 宿主可执行文件：优先 Quota.Pet.exe，旧版安装回退 TokenMeter.Pet.exe。
fn host_exe(root: &Path) -> Option<PathBuf> {
    [HOST, "TokenMeter.Pet.exe"]
        .into_iter()
        .map(|name| root.join(name))
        .find(|p| p.is_file())
}
fn installed(root: &Path) -> Vec<String> {
    if manifest(root).is_none() {
        return vec![];
    }
    let resources = root.join("resources/pet");
    ROLES
        .into_iter()
        .filter(|role| {
            let role = folder(role);
            resources.join(format!("{role}.lps")).is_file() && resources.join(role).is_dir()
        })
        .map(String::from)
        .collect()
}
pub(crate) fn payload_dir(dir: &Path) -> PathBuf {
    payload(dir)
}
pub(crate) fn host_installed(dir: &Path) -> bool {
    manifest(&payload(dir)).is_some()
}
fn payload(dir: &Path) -> PathBuf {
    dir.join("extensions/vpet")
}
fn linked(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_attributes() & 0x400 != 0)
}
fn validate_path(path: &Path) -> Result<()> {
    if path.ancestors().any(linked) {
        return Err("桌宠目录包含链接，已停止操作".into());
    }
    Ok(())
}
fn extract(archive: &Path, dest: &Path) -> Result<()> {
    let file = fs::File::open(archive).map_err(|_| "无法打开桌宠压缩包")?;
    let mut zip = zip::ZipArchive::new(file).map_err(|_| "无效的桌宠压缩包")?;
    let mut bytes = 0u64;
    if zip.len() > 100000 {
        return Err("文件数量超限".into());
    }
    for index in 0..zip.len() {
        let mut item = zip.by_index(index).map_err(|_| "桌宠文件损坏")?;
        let name = item.enclosed_name().ok_or("桌宠文件路径错误")?;
        // Windows 还需排除 NTFS 数据流和链接，解压仅面向全新的暂存目录。
        if item.is_symlink()
            || item.name().map_err(|_| "桌宠文件路径错误")?.contains(':')
            || name
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err("不支持的桌宠文件路径".into());
        }
        if item.is_dir() {
            continue;
        }
        bytes = bytes.saturating_add(item.size());
        if bytes > 3 * 1024 * 1024 * 1024 {
            return Err("解压大小超限".into());
        }
        let path = dest.join(name);
        fs::create_dir_all(path.parent().unwrap()).map_err(|_| "无法创建扩展目录")?;
        let mut out = fs::File::create_new(path).map_err(|_| "扩展内存在重复文件")?;
        let len = item.size();
        if std::io::copy(&mut item.by_ref().take(len + 1), &mut out).map_err(|_| "桌宠资源损坏")?
            != len
        {
            return Err("桌宠文件大小错误".into());
        }
    }
    Ok(())
}
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    for item in walkdir::WalkDir::new(from).follow_root_links(false) {
        let entry = item.map_err(|_| "无法读取原桌宠")?;
        let path = entry.path();
        if linked(path) {
            return Err("原桌宠含链接，无法安全复制".into());
        }
        let dst = to.join(path.strip_prefix(from).map_err(|_| "无效资源路径")?);
        if entry.file_type().is_dir() {
            fs::create_dir_all(dst).map_err(|_| "无法创建资源目录")?;
        } else {
            fs::copy(path, dst).map_err(|_| "无法复制已安装资源")?;
        }
    }
    Ok(())
}
fn replace(dir: &Path, stage: &Path, remove_all: bool) -> Result<()> {
    let root = payload(dir);
    let backup = root.with_file_name(".vpet-previous");
    validate_path(&root)?;
    validate_path(&backup)?;
    if backup.exists() {
        return Err("上次桌宠更新未完成，请重启".into());
    }
    if root.exists() {
        fs::rename(&root, &backup).map_err(|_| "桌宠文件被占用，请稍后重试")?;
    }
    if !remove_all && fs::rename(stage, &root).is_err() {
        if backup.exists() {
            let _ = fs::rename(&backup, &root);
        }
        return Err("切换桌宠版本失败".into());
    }
    if backup.exists() {
        fs::remove_dir_all(&backup).map_err(|_| "桌宠已切换，清理旧文件失败")?
    }
    Ok(())
}
fn change(app: &AppHandle, dir: &Path, role: &str, remove: bool, preview: bool) -> Result<()> {
    if !ROLES.contains(&role) {
        return Err("未知角色".into());
    }
    if role == "custom" && !remove {
        return Err("自定义桌宠请通过「导入 dyberpet 素材」安装".into());
    }
    let root = payload(dir);
    validate_path(&root)?;
    if root.exists() && manifest(&root).is_none() {
        return Err("原桌宠目录异常，已保留原文件".into());
    }
    let parent = root.parent().unwrap();
    fs::create_dir_all(parent).map_err(|_| "无法创建扩展目录")?;
    let temp = tempfile::tempdir_in(parent).map_err(|_| "无法暂存桌宠")?;
    let stage = temp.path().join("stage");
    let mut roles = installed(&root);
    if remove {
        if !roles.iter().any(|r| r == role) {
            return Err("尚未安装这个角色".into());
        }
        roles.retain(|r| r != role);
        if roles.is_empty() {
            return replace(dir, &stage, true);
        }
        copy_tree(&root, &stage)?;
        let path = stage.join("resources/pet").join(folder(role));
        fs::remove_file(path.with_extension("lps"))
            .and_then(|_| fs::remove_dir_all(path))
            .map_err(|_| "无法移除角色")?;
    } else {
        let (zip, version) = updates::pet_download(app, temp.path(), folder(role), preview)?;
        extract(&zip, &stage)?;
        let info = manifest(&stage).ok_or("桌宠版本不兼容")?;
        if info["version"] != version.to_string() || !installed(&stage).iter().any(|v| v == role) {
            return Err("桌宠资源不完整".into());
        }
        // 同版本的其它角色保留原资源。跨版本需逐个核对同一发布批次，不能混用宿主和旧动画。
        for other in roles.iter().filter(|r| r.as_str() != role) {
            let key = folder(other);
            let source = if manifest(&root).is_some_and(|m| m["version"] == info["version"]) {
                root.clone()
            } else {
                let (zip, other_version) = updates::pet_download(app, temp.path(), key, preview)?;
                if other_version != version {
                    return Err("下载期间桌宠版本变化，请重试".into());
                }
                let other_stage = temp.path().join(key);
                extract(&zip, &other_stage)?;
                other_stage
            };
            let from = source.join("resources/pet").join(key);
            let to = stage.join("resources/pet").join(key);
            copy_tree(&from, &to)?;
            fs::copy(from.with_extension("lps"), to.with_extension("lps"))
                .map_err(|_| "无法保留其他角色")?;
        }
        if !roles.iter().any(|r| r == role) {
            roles.push(role.into())
        }
    }
    let mut info = manifest(&stage).ok_or("桌宠安装包不完整")?;
    info["installed_characters"] = json!(roles.iter().map(|r| folder(r)).collect::<Vec<_>>());
    fs::write(stage.join("extension.json"), info.to_string()).map_err(|_| "无法写入扩展清单")?;
    replace(dir, &stage, false)
}

struct Instance {
    process: Child,
    rx: mpsc::Receiver<Value>,
    ready: bool,
    started: Instant,
    source: String,
    path: PathBuf,
    last: String,
    balance_scope: String,
    menu: String,
}
impl Instance {
    fn spawn(dir: &Path, role: &str, slot: usize) -> Result<Self> {
        let root = payload(dir);
        validate_path(&root)?;
        if !installed(&root).iter().any(|v| v == role) {
            return Err("请先安装桌宠角色".into());
        }
        let path = if slot == 0 {
            dir.join("vpet")
        } else {
            dir.join("vpet/instances").join(format!("{role}-{slot}"))
        };
        fs::create_dir_all(&path).map_err(|_| "桌宠数据目录不可用")?;
        let host = host_exe(&root).ok_or("桌宠宿主缺失，请重新导入桌宠扩展包")?;
    let mut command = Command::new(host);
        command
            .current_dir(&root)
            .arg("--data-dir")
            .arg(&path)
            .arg("--parent-pid")
            .arg(std::process::id().to_string());
        if slot == 0 {
            // 主实例由布局选择角色，保留托盘菜单切换能力；仅额外实例固定角色和编号。
            let layout_path = path.join("layout.json");
            let mut layout =
                crate::providers::read(layout_path.clone(), 1048576).unwrap_or_else(|_| json!({}));
            if !layout.is_object() {
                layout = json!({})
            }
            if layout["character"] != role {
                layout["character"] = json!(role);
                let tmp = path.join("layout.json.tmp");
                fs::write(&tmp, layout.to_string())
                    .and_then(|_| fs::rename(tmp, layout_path))
                    .map_err(|_| "桌宠角色设置无法保存")?;
            }
        } else {
            command
                .arg("--character")
                .arg(role)
                .arg("--slot")
                .arg(slot.to_string());
        }
        let mut process = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|_| "无法启动桌宠")?;
        let mut output = BufReader::new(process.stdout.take().unwrap());
        let (tx, rx) = mpsc::sync_channel(32);
        thread::spawn(move || loop {
            let mut line = Vec::new();
            match output.by_ref().take(65537).read_until(b'\n', &mut line) {
                Ok(1..=65536) => {
                    if let Ok(value) = serde_json::from_slice(&line) {
                        if tx.send(value).is_err() {
                            break;
                        }
                    }
                }
                _ => break,
            }
        });
        let source = crate::providers::read(path.join("display-source.json"), 16384)
            .ok()
            .and_then(|v| v["source"].as_str().map(String::from))
            .unwrap_or_default();
        Ok(Self {
            process,
            rx,
            ready: false,
            started: Instant::now(),
            source,
            path,
            last: String::new(),
            balance_scope: String::new(),
            menu: String::new(),
        })
    }
    fn send(&mut self, message: &str) -> bool {
        self.process
            .stdin
            .as_mut()
            .is_some_and(|input| writeln!(input, "{message}").is_ok())
    }
    fn tick(&mut self, app: &AppHandle, config: &Config, slot: usize) -> bool {
        if !matches!(self.process.try_wait(), Ok(None))
            || (!self.ready && self.started.elapsed().as_secs() > 120)
        {
            return false;
        }
        let choices: Vec<_> = config
            .accounts
            .iter()
            .filter(|a| config.enabled(a))
            .collect();
        while let Ok(event) = self.rx.try_recv() {
            match event["event"].as_str().unwrap_or_default() {
                "ready" => self.ready = true,
                "error" => return false,
                "open_panel" => crate::show_panel(app.clone(), None),
                "open_settings" => crate::show_panel(app.clone(), Some("settings".into())),
                "quit" => app.exit(0),
                "select_source" => {
                    let Some(index) = event["source"]
                        .as_str()
                        .and_then(|v| v.strip_prefix('s'))
                        .and_then(|v| v.parse::<usize>().ok())
                    else {
                        continue;
                    };
                    self.source = if index == 0 {
                        String::new()
                    } else if let Some(a) = choices.get(index - 1) {
                        a.id.clone()
                    } else {
                        continue;
                    };
                    let _ = fs::write(
                        self.path.join("display-source.json"),
                        json!({"source":self.source}).to_string(),
                    );
                    self.last.clear();
                }
                action @ ("disable_pet" | "close_pet" | "add_pet_vpet" | "add_pet_whale"
                | "add_pet_bailong" | "add_pet_custom") => {
                    let store = app.state::<Shared>();
                    let _ = store.update(app, |state| {
                        let list = &mut state.prefs.pets;
                        if action == "disable_pet" {
                            list.clear()
                        } else if action == "close_pet" {
                            if slot < list.len() {
                                list.remove(slot);
                            }
                        } else if list.len() < 36 {
                            list.push(action.trim_start_matches("add_pet_").into())
                        }
                        Ok(())
                    });
                }
                _ => {}
            }
        }
        if !self.ready {
            return true;
        }
        let index = choices.iter().position(|a| a.id == self.source);
        let mut menu = vec![json!({"id":"s0","name":"跟随当前平台"})];
        for (i, a) in choices.iter().enumerate() {
            menu.push(json!({"id":format!("s{}",i+1),"name":if a.name.is_empty(){&a.provider}else{&a.name}}));
        }
        let menu=json!({"type":"display_sources","sources":menu,"selected":format!("s{}",index.map_or(0,|i|i+1))}).to_string();
        if self.menu != menu {
            if !self.send(&menu) {
                return false;
            }
            self.menu = menu;
        }
        let account = index.map(|i| choices[i]).or_else(|| {
            choices
                .iter()
                .copied()
                .find(|a| a.id == config.prefs.active)
        });
        let status = account.and_then(|a| {
            app.state::<SharedMonitor>()
                .status(&a.id)
                .filter(|s| s.revision == a.revision)
        });
        let scope = account
            .filter(|a| a.provider == "deepseek")
            .map(|a| a.revision.clone())
            .unwrap_or_default();
        let reset = self.balance_scope != scope;
        self.balance_scope = scope;
        let mut body = usage(
            account.map(|a| a.provider.as_str()).unwrap_or("Quota"),
            status.as_ref(),
            config,
        );
        // 切换账号时余额差不能算作消费，通知宿主重新建立基数。
        if reset {
            if let Ok(mut value) = serde_json::from_str::<Value>(&body) {
                value["balance_reset"] = json!(true);
                body = value.to_string();
            }
        }
        if self.last != body {
            if !self.send(&body) {
                return false;
            }
            self.last = body;
        }
        true
    }
}
impl Drop for Instance {
    fn drop(&mut self) {
        // 先让宿主保存位置，仅在超时后终止当前实例自己创建的子进程。
        self.send(r#"{"type":"shutdown"}"#);
        self.process.stdin.take();
        for _ in 0..40 {
            if self.process.try_wait().ok().flatten().is_some() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
fn usage(provider: &str, status: Option<&Status>, config: &Config) -> String {
    let reading = status.and_then(|s| s.data.as_ref());
    let mut primary = "—".to_owned();
    let mut secondary = String::new();
    let mut warning = status.is_some_and(|s| !s.error.is_empty());
    let mut label = provider.to_owned();
    if let Some(r) = reading {
        if let Some(w) = r.windows.first() {
            label = format!("{provider} · {}", w.title);
            primary = format!("剩余 {:.0}%", w.remaining);
            if let Some(at) = w.reset.and_then(|t| chrono::DateTime::from_timestamp(t, 0)) {
                secondary = at
                    .with_timezone(&chrono::Local)
                    .format("%m-%d %H:%M 重置")
                    .to_string();
            }
            warning |= config.prefs.alerts
                && w.remaining <= config.prefs.threshold as f64
                && !crate::monitor::silent(
                    &config.prefs,
                    &chrono::Local::now().format("%H:%M").to_string(),
                );
        } else if let Some(b) = r.balance {
            primary = format!("{b:.2} {}", r.currency)
        }
    }
    // 只发允许展示的字段，禁止把账户对象、请求和凭据发送给扩展进程。
    let mut msg = json!({"type":"usage","provider":label,"primary":primary,"secondary":secondary,"warning":warning,
        "status":if status.is_some_and(|s|!s.error.is_empty()){"用量更新失败"}else if warning{"剩余额度不足"}else{""}});
    if let Some(r) = reading.filter(|_| provider == "deepseek") {
        if config.prefs.pricing.enabled {
            msg["pricing_peak"] = json!(config.prefs.pricing.peak(chrono::Utc::now()));
        }
        if let Some(b) = r.balance {
            msg["balance_amount"] = json!(b.to_string())
        }
        if let Some(n) = r.metrics.get("total_cost") {
            msg["total_cost_amount"] = json!(n.to_string())
        }
    }
    msg.to_string()
}
#[derive(Default)]
pub struct Hosts {
    running: Mutex<BTreeMap<(usize, String), Instance>>,
    native_ready: Mutex<BTreeSet<usize>>,
    busy: Mutex<()>,
    stopping: std::sync::atomic::AtomicBool,
}
pub type SharedHosts = Arc<Hosts>;
#[derive(Serialize)]
pub struct PetState {
    roles: Vec<String>,
    version: String,
    active: bool,
    custom_name: String,
}
fn open_native(app: &AppHandle, slot: usize) {
    let label = format!("pet-{slot}");
    if app.get_webview_window(&label).is_some() {
        return;
    }
    let _ = tauri::WebviewWindowBuilder::new(
        app,
        label,
        tauri::WebviewUrl::App("index.html#pet".into()),
    )
    .title("Quota Pet")
    .inner_size(250., 300.)
    .decorations(false)
    .transparent(true)
    .no_redirection_bitmap(true)
    .shadow(false)
    .visible(false)
    .skip_taskbar(true)
    .always_on_top(true)
    .resizable(false)
    .maximizable(false)
    .minimizable(false)
    .focused(false)
    .build();
}
/// 桌宠窗口完成定位并显示后报到；主线程据此隐藏悬浮球并记录激活状态。
#[tauri::command]
pub fn pet_ready(hosts: State<SharedHosts>, slot: usize) {
    hosts.native_ready.lock().unwrap().insert(slot);
}
#[tauri::command]
pub fn pet_state(store: State<Shared>, hosts: State<SharedHosts>) -> PetState {
    let root = payload(&store.dir);
    let mut roles: Vec<String> = BUILTIN.iter().map(|r| String::from(*r)).collect();
    for role in installed(&root) {
        if !roles.contains(&role) {
            roles.push(role);
        }
    }
    let active = !hosts.native_ready.lock().unwrap().is_empty()
        || hosts.running.lock().unwrap().values().any(|p| p.ready);
    PetState {
        roles,
        version: manifest(&root)
            .and_then(|v| v["version"].as_str().map(String::from))
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned()),
        active,
        custom_name: crate::pet_import::custom_theme_name(&store.dir),
    }
}
#[tauri::command]
pub async fn change_pet(
    app: AppHandle,
    store: State<'_, Shared>,
    hosts: State<'_, SharedHosts>,
    role: String,
    remove: bool,
) -> Result<()> {
    let (store, hosts) = (store.inner().clone(), hosts.inner().clone());
    tauri::async_runtime::spawn_blocking(move || {
        let _lock = hosts.busy.try_lock().map_err(|_| "桌宠正在更新")?;
        hosts.running.lock().unwrap().clear();
        hosts.native_ready.lock().unwrap().clear();
        let _ = app.emit("pet_active", false);
        let preview = store.snapshot().prefs.pet_preview;
        change(&app, &store.dir, &role, remove, preview)?;
        if remove {
            store.update(&app, |config| {
                config.prefs.pets.retain(|r| r != &role);
                Ok(())
            })?
        }
        Ok(())
    })
    .await
    .map_err(|_| "操作失败")?
}
/// 导入本地桌宠扩展包（zip，独立 WPF 宿主）：校验清单后整体替换 `extensions/vpet`，并清理已不存在的角色。
#[tauri::command]
pub async fn import_pet_host(
    app: AppHandle,
    store: State<'_, Shared>,
    hosts: State<'_, SharedHosts>,
    path: String,
) -> Result<String> {
    let (store, hosts) = (store.inner().clone(), hosts.inner().clone());
    let dir = store.dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lock = hosts.busy.try_lock().map_err(|_| "桌宠正在更新")?;
        hosts.running.lock().unwrap().clear();
        hosts.native_ready.lock().unwrap().clear();
        let _ = app.emit("pet_active", false);
        let root = payload(&dir);
        let parent = root.parent().ok_or("桌宠目录异常")?;
        fs::create_dir_all(parent).map_err(|_| "无法创建扩展目录")?;
        let tmp = tempfile::tempdir_in(parent).map_err(|_| "无法创建临时目录")?;
        let stage = tmp.path().join("stage");
        fs::create_dir_all(&stage).map_err(|_| "无法创建扩展目录")?;
        extract(Path::new(&path), &stage)?;
        let info = manifest(&stage).ok_or("桌宠扩展包不兼容或缺少宿主文件")?;
        let version = info["version"].as_str().unwrap_or("").to_string();
        // 升级宿主时保留已导入的自定义角色资源（新包未自带 custom 时沿用旧 resources/pet）。
        let old_res = root.join("resources").join("pet");
        let new_res = stage.join("resources").join("pet");
        fs::create_dir_all(&new_res).map_err(|_| "无法创建扩展目录")?;
        if old_res.is_dir() && !new_res.join("custom.lps").is_file() {
            for entry in walkdir::WalkDir::new(&old_res).follow_root_links(false) {
                let entry = entry.map_err(|_| "读取旧角色失败")?;
                let rel = entry.path().strip_prefix(&old_res).map_err(|_| "读取旧角色失败")?;
                if rel.as_os_str().is_empty() {
                    continue;
                }
                let target = new_res.join(rel);
                if entry.file_type().is_dir() {
                    fs::create_dir_all(&target).map_err(|_| "保留旧角色失败")?;
                } else if entry.file_type().is_file() {
                    fs::copy(entry.path(), &target).map_err(|_| "保留旧角色失败")?;
                }
            }
        }
        replace(&dir, &stage, false)?;
        store.update(&app, |config| {
            let installed_roles = installed(&payload(&dir));
            config
                .prefs
                .pets
                .retain(|r| installed_roles.contains(r) || custom_role(r));
            Ok(())
        })?;
        Ok(version)
    })
    .await
    .map_err(|_| "操作失败".to_string())?
}

pub fn stop(app: &AppHandle) {
    let hosts = app.state::<SharedHosts>();
    hosts
        .stopping
        .store(true, std::sync::atomic::Ordering::SeqCst);
    hosts.native_ready.lock().unwrap().clear();
    hosts.running.lock().unwrap().clear();
}
pub fn start(app: AppHandle) {
    thread::spawn(move || {
        let store = app.state::<Shared>();
        let hosts = app.state::<SharedHosts>();
        let root = payload(&store.dir);
        let backup = root.with_file_name(".vpet-previous");
        if !root.exists() && manifest(&backup).is_some() && validate_path(&backup).is_ok() {
            let _ = fs::rename(backup, &root);
        }
        let mut active = false;
        let mut failed = Vec::new();
        let mut native: Vec<usize> = Vec::new();
        let mut tick = 0u32;
        loop {
            thread::sleep(Duration::from_millis(500));
            let Ok(_lock) = hosts.busy.try_lock() else {
                active = false;
                continue;
            };
            let config = store.snapshot();
            if hosts.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            // 内置桌宠：每个 prefs.pets 槽位对应一个透明置顶 Tauri 窗口（pet-{slot}）。
            let desired: Vec<usize> = config
                .prefs
                .pets
                .iter()
                .enumerate()
                .filter(|(_, role)| native_role(role))
                .map(|(slot, _)| slot)
                .collect();
            for slot in native.iter().copied().filter(|s| !desired.contains(s)) {
                hosts.native_ready.lock().unwrap().remove(&slot);
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || {
                    if let Some(window) = handle.get_webview_window(&format!("pet-{slot}")) {
                        let _ = window.close();
                    }
                });
            }
            for slot in desired.iter().copied().filter(|s| !native.contains(s)) {
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || open_native(&handle, slot));
            }
            native = desired;
            hosts
                .native_ready
                .lock()
                .unwrap()
                .retain(|slot| native.contains(slot));
            tick = tick.wrapping_add(1);
            // 窗口被系统意外关闭时兜底重建；open_native 对已存在窗口是幂等的。
            if tick % 4 == 0 {
                for slot in native.iter().copied() {
                    let handle = app.clone();
                    let _ = app.run_on_main_thread(move || open_native(&handle, slot));
                }
            }
            // 兼容旧版 WPF 宿主角色（仅当用户仍保留 vpet/bailong/custom 配置且已安装扩展时启动）。
            let mut running = hosts.running.lock().unwrap();
            let valid = |(slot, role): &(usize, String)| {
                config.prefs.pets.get(*slot) == Some(role) && !native_role(role)
            };
            running.retain(|key, _| valid(key));
            failed.retain(|k| valid(k));
            for (slot, role) in config.prefs.pets.iter().enumerate() {
                if native_role(role) {
                    continue;
                }
                let key = (slot, role.clone());
                if failed.contains(&key) {
                    continue;
                }
                if !running.contains_key(&key) {
                    if let Ok(instance) = Instance::spawn(&store.dir, role, slot) {
                        running.insert(key.clone(), instance);
                    }
                }
                if !running
                    .get_mut(&key)
                    .is_some_and(|p| p.tick(&app, &config, slot))
                {
                    running.remove(&key);
                    failed.push(key);
                    let _ = app.emit("pet_error", "桌宠启动失败，请检查角色安装后重新启用");
                }
            }
            let visible_native = !hosts.native_ready.lock().unwrap().is_empty();
            let visible = visible_native || running.values().any(|p| p.ready);
            if visible != active {
                active = visible;
                let _ = app.emit("pet_active", active);
            }
        }
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "需先构建本地桌宠完整包和可用的 Windows 桌面"]
    fn packaged_host_roundtrip() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let info: Value =
            serde_json::from_str(include_str!("../../pet_host/extension.json")).unwrap();
        let name = format!(
            "Quota-Pet-v{}-x64.zip",
            info["version"].as_str().unwrap()
        );
        let tmp = tempfile::tempdir().unwrap();
        let dest = payload(tmp.path());
        extract(&root.join("dist-pet").join(name), &dest).unwrap();
        assert_eq!(installed(&dest), ROLES);
        for (slot, role) in ROLES.into_iter().enumerate() {
            let mut instance = Instance::spawn(tmp.path(), role, slot).unwrap();
            let event = instance.rx.recv_timeout(Duration::from_secs(105)).unwrap();
            assert_eq!(event["event"], "ready", "{role} did not become ready");
            assert!(event["animations"].as_u64().is_some_and(|n| n > 0));
            assert!(instance.send(&usage("example", None, &Config::default())));
            assert!(instance.send(r#"{"type":"shutdown"}"#));
            for _ in 0..100 {
                if instance.process.try_wait().unwrap().is_some() {
                    break;
                }
                thread::sleep(Duration::from_millis(50))
            }
            assert!(instance
                .process
                .try_wait()
                .unwrap()
                .is_some_and(|status| status.success()));
            println!(
                "{role} ready, {} animations, clean shutdown",
                event["animations"]
            );
        }
    }
    #[test]
    fn builtin_roles_are_valid_and_legacy_roles_normalize() {
        for role in ["bean", "cat", "whale"] {
            assert!(builtin(role), "{role} should be a built-in native pet");
            assert!(valid_role(role));
        }
        assert!(!builtin("vpet"));
        assert!(valid_role("vpet"));
        assert!(!valid_role("unknown"));
        assert!(custom_role("dyber:pet-abc123"));
        assert!(valid_role("dyber:pet-abc123"));
        assert!(!custom_role("dyber:../x"));
        assert!(!valid_role("dyber:../x"));
        assert_eq!(normalize_role("dyber:pet-abc123"), "dyber:pet-abc123");
        assert_eq!(normalize_role("vpet"), "bean");
        assert_eq!(normalize_role("bailong"), "bean");
        assert_eq!(normalize_role("custom"), "bean");
        assert_eq!(normalize_role("whale"), "whale");
        assert_eq!(normalize_role("cat"), "cat");
        assert_eq!(normalize_role("bean"), "bean");
    }
    #[test]
    fn message_excludes_source_identity() {
        let status = Status {
            revision: "sensitive-revision".into(),
            data: Some(crate::providers::Reading {
                balance: Some(18.),
                currency: "CNY".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let msg = usage("deepseek", Some(&status), &Config::default());
        assert!(!msg.contains("sensitive-revision"));
        assert!(msg.contains("18.00 CNY"))
    }
    #[test]
    fn rejects_parent_archive_path() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("bad.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        zip.start_file("../outside.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.finish().unwrap();
        assert!(extract(&path, &tmp.path().join("stage")).is_err());
        assert!(!tmp.path().join("outside.txt").exists());
    }
}
