//! 把主面板挂到 Windows 桌面层（Progman / WorkerW），让它像桌面格子一样
//! 只在查看桌面时可见：其他程序打开时位于它们下方，按 Win+D 显示桌面时保留。
use tauri::WebviewWindow;
use windows_sys::{
    core::w,
    Win32::{
        Foundation::{HWND, POINT, RECT},
        Graphics::Gdi::MapWindowPoints,
        UI::WindowsAndMessaging::{
            EnumWindows, FindWindowExW, FindWindowW, GetParent, GetWindowLongPtrW, GetWindowRect,
            SendMessageTimeoutW, SetParent, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, GWL_STYLE,
            HWND_TOP, SMTO_NORMAL, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
            WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
        },
    },
};

/// 0x052C：让 Progman 在 Windows 10/11 上准备好宿主桌面图标的 WorkerW。
const WM_SPAWN_WORKER: u32 = 0x052C;

unsafe extern "system" fn enum_desktop_host(top: HWND, lparam: isize) -> i32 {
    // 找到带 SHELLDLL_DefView（桌面图标层）的顶层窗口：通常是 Progman，
    // Windows 11 上也可能是某个 WorkerW。把面板挂到它下面并置顶，
    // 面板就与桌面图标同层，随桌面一起显示/隐藏，而不会浮在其他程序上面。
    let shell = FindWindowExW(top, std::ptr::null_mut(), w!("SHELLDLL_DefView"), std::ptr::null());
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
        // 触发 Explorer 创建/整理桌面 WorkerW，使窗口可以被桌面层接收。
        let mut result: usize = 0;
        SendMessageTimeoutW(progman, WM_SPAWN_WORKER, 0, 0, SMTO_NORMAL, 1000, &mut result);
        let mut host: HWND = std::ptr::null_mut();
        EnumWindows(Some(enum_desktop_host), &mut host as *mut HWND as isize);
        if !host.is_null() {
            host
        } else {
            progman
        }
    }
}

/// 将窗口挂到桌面层；重复调用是幂等的。返回是否已处于桌面层。
/// 注意：必须在 tao 的 show/unminimize 之后调用，因为 tao 显示窗口时会按缓存
/// 样式重刷窗口标志，清掉 WS_CHILD 并让窗口脱离桌面宿主。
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
        if GetParent(hwnd) == host {
            return true;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return false;
        }
        // 先去掉置顶扩展样式，避免子窗口仍被当作 topmost 盖在其他程序上方。
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_TOPMOST as isize));
        // SetParent 前把屏幕坐标换算为宿主客户区坐标，多屏/负坐标下位置也不会跳。
        let mut origin = POINT {
            x: rect.left,
            y: rect.top,
        };
        MapWindowPoints(std::ptr::null_mut(), host, &mut origin, 1);
        SetParent(hwnd, host);
        // SetParent 不会自动改样式；必须显式设为 WS_CHILD（并清掉 WS_POPUP），
        // 子窗口才能正常收到真实鼠标/键盘消息、参与桌面宿主的命中测试与焦点。
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let child_style = (style & !(WS_POPUP as isize))
            | (WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN | WS_VISIBLE) as isize;
        SetWindowLongPtrW(hwnd, GWL_STYLE, child_style);
        // 置顶于桌面宿主内的子窗口，位于桌面图标层之上，但仍在所有普通程序之下。
        SetWindowPos(
            hwnd,
            HWND_TOP,
            origin.x,
            origin.y,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        GetParent(hwnd) == host
    }
}

/// 以屏幕物理坐标设置主面板位置（WS_CHILD 的窗口位置相对父窗口客户区，
/// 需要先 MapWindowPoints 换算，否则多屏或宿主原点不为 0 时会偏移）。
pub fn set_position(window: &WebviewWindow, x: i32, y: i32) -> bool {
    let Ok(handle) = window.hwnd() else {
        return false;
    };
    unsafe {
        let hwnd = handle.0;
        let parent = GetParent(hwnd);
        let mut point = POINT { x, y };
        if !parent.is_null() {
            MapWindowPoints(std::ptr::null_mut(), parent, &mut point, 1);
        }
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            point.x,
            point.y,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
        ) != 0
    }
}