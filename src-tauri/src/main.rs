// 始终使用 Windows 子系统（仅测试构建保留控制台），避免 debug 构建弹出命令行窗口。
#![cfg_attr(not(test), windows_subsystem = "windows")]
mod desktop;
mod updates;
use updates::{cancel_download, check_update, install_update};
mod monitor;
use monitor::{refresh, snapshots, SharedMonitor};
mod cc_switch;
mod google_local;
mod login;
mod notices;
mod providers;
mod proxy;
mod quota;
mod settings;
mod storage;
mod surface;
mod usage;
mod vault;
use settings::{
    account_options, configuration, remove_connection, save_connection, save_preferences,
};
use usage::report::{export_usage, local_report, scan_usage, SharedScanner};

use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, WindowEvent,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS},
    System::Threading::CreateMutexW,
};

#[tauri::command]
fn panel_visible(app: AppHandle) -> bool {
    app.get_webview_window("main")
        .is_some_and(|w| w.is_visible().unwrap_or(false))
}

/// 关闭整个程序（桌面面板右上角叉号、Alt+F4 与托盘退出走同一路径）。
#[tauri::command]
fn close_program(app: AppHandle) {
    app.exit(0);
}

#[tauri::command]
fn panel_set_position(app: AppHandle, x: i32, y: i32) {
    if let Some(window) = app.get_webview_window("main") {
        desktop::set_position(&window, x, y);
    }
}

#[tauri::command]
fn show_panel(app: AppHandle, page: Option<String>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        // 必须在 show/unminimize 之后设置桌面所有者：tao 显示窗口时会按缓存样式
        // 重刷窗口标志，放在后面可确保 owner 与工具窗口样式生效且不再触发样式回滚。
        desktop::attach(&window);
        let _ = window.emit_to("main", "panel-shown", ());
        if let Some(page) = page {
            let _ = window.emit("navigate", page);
        }
    }
}

struct TrayItems([MenuItem<tauri::Wry>; 5]);

#[tauri::command]
fn localize_tray(app: AppHandle, titles: [String; 5]) {
    if let Some(items) = app.try_state::<TrayItems>() {
        for (entry, title) in items.0.iter().zip(titles) {
            let _ = entry.set_text(title);
        }
    }
}
#[tauri::command]
fn holiday_notice(language: String) -> Result<(), String> {
    let url=match language.as_str(){
        "zh-cn"=>"https://www.gov.cn/yaowen/liebiao/202511/content_7047099.htm",
        "zh-tw"=>"https://big5.www.gov.cn/gate/big5/www.gov.cn/yaowen/liebiao/202511/content_7047099.htm",
        _=>"https://english.www.gov.cn/policies/featured/202511/04/content_WS6909c915c6d00ca5f9a074f7.html",
    };
    std::process::Command::new("explorer.exe")
        .arg(url)
        .spawn()
        .map(|_| ())
        .map_err(|_| "无法打开通知".into())
}
#[tauri::command]
fn provider_home(provider: String) -> Result<(), String> {
    let url = match provider.as_str() {
        "claude" => "https://claude.ai/settings/usage",
        "antigravity" => "https://antigravity.google/docs/cli/commands/usage/",
        "openai" => "https://platform.openai.com/home",
        "workbuddy" => "https://www.workbuddy.cn/profile/plans-usage",
        _ => return Err("未知平台".into()),
    };
    std::process::Command::new("explorer.exe")
        .arg(url)
        .spawn()
        .map(|_| ())
        .map_err(|_| "无法打开平台页面".into())
}
#[tauri::command]
fn project_home() -> Result<(), String> {
    // 决策：新仓库/开源待定，不保留上游 TokenMeter 项目主页外链。
    return Err("项目主页将在新仓库发布后提供".into());
    #[allow(unreachable_code)]
    std::process::Command::new("explorer.exe")
        .spawn()
        .map(|_| ())
        .map_err(|_| "无法打开平台页面".into())
}
fn toggle_window(app: &AppHandle) {
    if panel_visible(app.clone()) {
        // 托盘仅切换桌面面板显隐；关闭程序请使用面板右上角叉号或托盘“退出”。
        if let Some(main) = app.get_webview_window("main") {
            let _ = main.hide();
        }
    } else {
        show_panel(app.clone(), None);
    }
}
fn app_icon() -> tauri::Result<tauri::image::Image<'static>> {
    // 直接内嵌新版 PNG，避免 Windows 图标资源/缓存导致托盘仍显示旧图标。
    tauri::image::Image::from_bytes(include_bytes!("../../assets/icon-48.png"))
}

fn tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "打开 Quota", true, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "显示/隐藏", true, None::<&str>)?;
    let sync = MenuItem::with_id(app, "refresh", "立即刷新", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "设置", true, None::<&str>)?;
    let exit = MenuItem::with_id(app, "exit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &toggle, &sync, &settings, &exit])?;
    app.manage(TrayItems([open, toggle, sync, settings, exit]));
    TrayIconBuilder::with_id("quota")
        .icon(app_icon()?)
        .tooltip("Quota")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_panel(app.clone(), None),
            "toggle" => toggle_window(app),
            "settings" => show_panel(app.clone(), Some("settings".into())),
            "refresh" => {
                let _ = app.emit_to("main", "refresh", ());
            }
            "exit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                toggle_window(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

struct Smoke(std::sync::atomic::AtomicU8);
#[tauri::command]
fn rendered(app: AppHandle, window: tauri::WebviewWindow, ok: bool, echoed: bool) -> bool {
    let Some(smoke) = app.try_state::<Smoke>() else {
        return false;
    };
    if !ok {
        app.exit(2);
        return true;
    }
    // 自检也要经过实际定向事件路径，避免页面挂载成功但后续收不到后台读数。
    if !echoed {
        if app.emit_to(window.label(), "render-check", ()).is_err() {
            app.exit(2)
        }
        return true;
    }
    if window.label() != "main" {
        return false;
    }
    smoke.0.store(1, std::sync::atomic::Ordering::SeqCst);
    println!("WebView rendered");
    // 当前 IPC 仍持有 WebView，等回调返回后再逐窗释放，避免提前退出事件循环。
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(150));
        for view in handle.webview_windows().values() {
            let _ = view.destroy();
        }
    });
    true
}

fn main() {
    let smoke = std::env::args().any(|a| a == "--smoke-test");
    // 与 1.x 共用互斥量，阻止不同版本并发写同一数据目录。
    let name: Vec<_> = if smoke {
        format!("Local\\Quota.Smoke.{}\0", std::process::id())
    } else {
        "Local\\Quota.SingleInstance\0".into()
    }
    .encode_utf16()
    .collect();
    let lock = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if lock.is_null() {
        std::process::exit(1);
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            CloseHandle(lock);
        }
        return;
    }
    // 自检使用纯内存设置，不访问现有用户数据、登录态、启动项或外部网络。
    let store = if smoke {
        std::sync::Arc::new(settings::Store {
            dir: std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()),
            config: Default::default(),
        })
    } else {
        settings::Store::open().expect("无法打开 Quota 设置")
    };
    crate::quota::runtime::init(store.dir.clone());
    let result = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .manage(SharedScanner::default())
        .manage(SharedMonitor::default())
        .manage(std::sync::Mutex::new(notices::Notices::default()))
        .manage(store)
        .invoke_handler({
            let dispatch: fn(tauri::ipc::Invoke<tauri::Wry>) -> bool = tauri::generate_handler![
                localize_tray,
                project_home,
                provider_home,
                login::start_login,
                login::cancel_login,
                login::finish_login,
                login::test_connection,
                show_panel,
                panel_set_position,
                close_program,
                panel_visible,
                surface::apply_surface,
                surface::window_dragging,
                rendered,
                scan_usage,
                local_report,
                providers::billing::billing_history,
                providers::billing::clear_history,
                export_usage,
                configuration,
                notices::notices,
                notices::merge_holidays,
                holiday_notice,
                cc_switch::connect_cc,
                storage::data_location,
                storage::move_data,
                save_preferences,
                save_connection,
                remove_connection,
                account_options,
                refresh,
                snapshots,
                check_update,
                install_update,
                cancel_download,
                quota::commands::quota_catalog,
                quota::commands::quota_test_connection,
                quota::commands::quota_browser_open,
                quota::commands::quota_browser_complete,
                quota::commands::quota_browser_state,
                quota::commands::quota_history,
                quota::commands::quota_webhook_test
            ];
            move |call: tauri::ipc::Invoke<tauri::Wry>| {
                // 第三方登录页面不属于本地面板，拒绝它们调用自定义桌面命令。
                let label = call.message.webview().label().to_owned();
                label == "main" && dispatch(call)
            }
        })
        .setup(move |app| {
            if smoke {
                app.manage(Smoke(Default::default()));
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(25));
                    handle.exit(3);
                });
                return Ok(());
            }
            tray(app.handle())?;
            // 主面板初始隐藏创建，等前端调用 show_panel 时先 show 再挂到桌面层。
            if let Some(main) = app.get_webview_window("main") {
                if let Ok(icon) = app_icon() {
                    let _ = main.set_icon(icon);
                }
            }
            monitor::start(app.handle().clone());
            notices::start(app.handle().clone());
            cc_switch::start(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            let label = window.label();
            // 登录页由自身生命周期管理，关闭即销毁临时窗口。
            if label.starts_with("login-") {
                return;
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                // 仅保留桌面面板一种窗口；关闭请求（Alt+F4/系统关闭）等同退出程序。
                api.prevent_close();
                window.app_handle().exit(0);
            }
        })
        .build(tauri::generate_context!())
        .expect("Quota startup failed");
    result.run(move |_app, event| {
        if matches!(event, tauri::RunEvent::Exit) {
            unsafe {
                CloseHandle(lock);
            }
        }
    });
}
