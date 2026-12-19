//! 桌面主面板使用“系统模糊 + 前景着色”，并提供面板材质查询命令。
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use tauri::WebviewWindow;
use windows_sys::{
    core::{s, w},
    Win32::{
        Foundation::{HWND, RECT},
        Graphics::{
            Dwm::{
                DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE,
                DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
            },
            Gdi::{CreateRoundRectRgn, DeleteObject, SetWindowRgn},
        },
        System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
        UI::WindowsAndMessaging::{GetSystemMetrics, GetWindowRect, SM_REMOTESESSION},
    },
};

#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    gradient: u32,
    animation: u32,
}
#[repr(C)]
struct Composition {
    attribute: u32,
    data: *mut c_void,
    size: usize,
}

fn acrylic(hwnd: HWND, enable: bool) -> bool {
    // 较新的 Tauri Acrylic 会使用带系统底色的 transient backdrop。
    // 沿用 Qt 版的零色值策略，只让系统模糊后景，深浅色和透明度由界面绘制。
    type SetComposition = unsafe extern "system" fn(HWND, *const Composition) -> i32;
    let mut policy = AccentPolicy {
        state: if enable { 4 } else { 0 },
        flags: 0,
        gradient: 0,
        animation: 0,
    };
    let data = Composition {
        attribute: 19,
        data: std::ptr::from_mut(&mut policy).cast(),
        size: size_of::<AccentPolicy>(),
    };
    unsafe {
        let module = GetModuleHandleW(w!("user32.dll"));
        let Some(ptr) = GetProcAddress(module, s!("SetWindowCompositionAttribute")) else {
            return false;
        };
        let apply =
            std::mem::transmute::<unsafe extern "system" fn() -> isize, SetComposition>(ptr);
        apply(hwnd, &data) != 0
    }
}

fn dwm(hwnd: HWND, key: i32, value: u32) -> bool {
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            key as u32,
            std::ptr::from_ref(&value).cast(),
            size_of::<u32>() as u32,
        ) >= 0
    }
}

// WebView 的 CSS 裁剪不影响系统命中测试，原生窗口也按同一圆角裁剪。
fn clip(hwnd: HWND, scale: f64) -> bool {
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        return false;
    }
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    if width <= 0 || height <= 0 {
        return false;
    }
    let diameter = (16. * scale).round() as i32;
    let region = unsafe { CreateRoundRectRgn(0, 0, width + 1, height + 1, diameter, diameter) };
    if region.is_null() {
        return false;
    }
    // SetWindowRgn 成功时所有权转移给系统，失败才释放。
    if unsafe { SetWindowRgn(hwnd, region, 1) } == 0 {
        unsafe {
            DeleteObject(region);
        }
        return false;
    }
    true
}

#[tauri::command]
pub fn apply_surface(window: WebviewWindow, glass: bool) -> &'static str {
    let Ok(handle) = window.hwnd() else {
        return "basic";
    };
    let hwnd = handle.0;
    let scale = window.scale_factor().unwrap_or(1.);
    let shaped = clip(hwnd, scale);
    let supported = dwm(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND as u32)
        && unsafe { GetSystemMetrics(SM_REMOTESESSION) } == 0;
    dwm(hwnd, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE);
    if supported && shaped && glass && acrylic(hwnd, true) {
        return "glass";
    }
    acrylic(hwnd, false);
    if !shaped {
        unsafe {
            SetWindowRgn(hwnd, null_mut(), 1);
        }
    }
    if supported && !glass {
        "solid"
    } else {
        "basic"
    }
}
