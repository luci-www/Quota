//! 让主面板像桌面格子一样停在 Windows 桌面层：
//! 不置顶、不挂成子窗口，而是把桌面宿主（Progman / 含 SHELLDLL_DefView 的 WorkerW）
//! 设为窗口的所有者（GWLP_HWNDPARENT）。这样面板是正常顶层窗口，真实鼠标/键盘输入
//! 可以正常工作；同时它始终位于桌面宿主之上、普通程序窗口之下，只在查看桌面时露出。
//! 说明：WS_CHILD + SetParent 方案会让真实鼠标消息无法送达 WebView2（点击/拖动失效），
//! 因此改用 owner（所有者）关系而不是子窗口关系。
use tauri::WebviewWindow;
use windows_sys::{
    core::w,
    Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{
            EnumWindows, FindWindowExW, FindWindowW, GetParent, GetWindowLongPtrW, SetParent,
            SetWindowLongPtrW, SetWindowPos, GWLP_HWNDPARENT, GWL_EXSTYLE, SWP_FRAMECHANGED,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_CHILD, WS_EX_APPWINDOW,
            WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
        },
    },
};

unsafe extern "system" fn enum_desktop_host(top: HWND, lparam: isize) -> i32 {
    // 找到带 SHELLDLL_DefView（桌面图标层）的顶层窗口：通常是 Progman，
    // Windows 11 上有时是某个 WorkerW。
    let shell = FindWindowExW(
        top,
        std::ptr::null_mut(),
        w!("SHELLDLL_DefView"),
        std::ptr::null(),
    );
    if !shell.is_null() {
        *(lparam as *mut HWND) = top;
        return 0;
    }
    1
}

fn find_desktop_host() -> HWND {
    unsafe {
        let progman = FindWindowW(w!("Progman"), std::ptr::null());
        if progman.is_null() {
            return std::ptr::null_mut();
        }
        let mut host: HWND = std::ptr::null_mut();
        EnumWindows(Some(enum_desktop_host), &mut host as *mut HWND as isize);
        if !host.is_null() {
            host
        } else {
            progman
        }
    }
}

/// 把窗口设为桌面宿主的所有者窗口；重复调用是幂等的。
/// 必须在 tao 的 show/unminimize 之后调用，避免显示窗口时样式被重刷。
pub fn attach(window: &WebviewWindow) -> bool {
    let Ok(handle) = window.hwnd() else {
        return false;
    };
    attach_hwnd(handle.0)
}

pub fn attach_hwnd(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    unsafe {
        let host = find_desktop_host();
        if host.is_null() {
            return false;
        }
        // 清理旧 WS_CHILD 方案可能留下的子窗口状态，恢复为正常顶层窗口。
        if !GetParent(hwnd).is_null() {
            SetParent(hwnd, std::ptr::null_mut());
            let style = GetWindowLongPtrW(hwnd, -16);
            SetWindowLongPtrW(hwnd, -16, style & !(WS_CHILD as isize));
        }
        // 去掉置顶/任务栏/穿透样式，加上工具窗口样式：不出现在任务栏与 Alt+Tab。
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let cleaned = (ex
            & !(WS_EX_TOPMOST as isize | WS_EX_APPWINDOW as isize | WS_EX_TRANSPARENT as isize))
            | WS_EX_TOOLWINDOW as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, cleaned);
        // 关键：owner 设为桌面宿主（不是 SetParent 子窗口），输入仍然正常。
        let current_owner = GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT);
        if current_owner != host as isize {
            SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, host as isize);
        }
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT) == host as isize
    }
}

/// 以屏幕物理坐标设置主面板位置（owner 方案下窗口仍是顶层窗口，直接使用屏幕坐标）。
pub fn set_position(window: &WebviewWindow, x: i32, y: i32) -> bool {
    let Ok(handle) = window.hwnd() else {
        return false;
    };
    unsafe {
        let hwnd = handle.0;
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
        ) != 0
    }
}
