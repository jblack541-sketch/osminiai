#![cfg(windows)]

use super::assets::TRAY_ICO;
use super::frame::FrameRenderer;
use super::hub::CompanionHub;
use super::png_codec::decode_png;
use crate::kernel::Kernel;
use crate::updater::UpdateHub;
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::thread::{self, JoinHandle};
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
    HBITMAP, HDC,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics,
    GetWindowRect, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW,
    SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, TrackPopupMenu, TranslateMessage,
    UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, HMENU, IDC_ARROW, MF_CHECKED, MF_DISABLED,
    MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON,
    ULW_ALPHA, WM_APP, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const CLASS_NAME: &[u16] = &[
    b'O' as u16,
    b'S' as u16,
    b'm' as u16,
    b'i' as u16,
    b'n' as u16,
    b'i' as u16,
    b'A' as u16,
    b'I' as u16,
    b'M' as u16,
    b'i' as u16,
    b'n' as u16,
    b'i' as u16,
    0,
];
const WINDOW_TITLE: &[u16] = &[
    b'O' as u16,
    b'S' as u16,
    b'm' as u16,
    b'i' as u16,
    b'n' as u16,
    b'i' as u16,
    b'A' as u16,
    b'I' as u16,
    0,
];
const TRAY_MSG: u32 = WM_APP + 1;
const TIMER_ID: usize = 1;
const MENU_SPEAK: usize = 1012;
const MENU_TALKING: usize = 1011;
const MENU_HEADER: usize = 1000;
const MENU_AGENTS: usize = 1020;
const MENU_OPEN: usize = 1001;
const MENU_BUBBLE: usize = 1002;
const MENU_MINI: usize = 1003;
const MENU_QUIT: usize = 1004;
const MENU_CHECK_UPDATE: usize = 1005;
const MENU_AUTO_UPDATE: usize = 1006;
const MENU_APPROVE: usize = 1007;
const MENU_DENY: usize = 1008;
const MENU_UNDO: usize = 1009;
const MENU_APPROVALS: usize = 1010;
const DRAG_THRESHOLD: i32 = 4;

static HOST_HWND: AtomicIsize = AtomicIsize::new(0);

struct HostState {
    hub: CompanionHub,
    updater: UpdateHub,
    kernel: Kernel,
    renderer: FrameRenderer,
    picture:Option<String>,
    dragging: bool,
    moved: bool,
    drag_dx: i32,
    drag_dy: i32,
    down_x: i32,
    down_y: i32,
    hovering: bool,
    last_tick: std::time::Instant,
    taskbar_created: u32,
    tray_added: bool,
    icon: windows_sys::Win32::UI::WindowsAndMessaging::HICON,
}

pub struct DesktopHost {
    thread: Option<JoinHandle<()>>,
}

impl DesktopHost {
    pub fn start(
        hub: CompanionHub,
        kernel: Kernel,
        updater: UpdateHub,
    ) -> crate::error::Result<Self> {
        hub.mark_launched();
        let thread = thread::Builder::new()
            .name("osminiai-mini".into())
            .spawn(move || {
                if let Err(err) = run_message_loop(hub, kernel, updater) {
                    eprintln!("osminiai: desktop Mini could not start ({err})");
                }
            })
            .map_err(|e| crate::error::OsMiniError::Other(e.to_string()))?;
        Ok(Self {
            thread: Some(thread),
        })
    }

    pub fn stop(&mut self) {
        let hwnd = HOST_HWND.load(Ordering::SeqCst);
        if hwnd != 0 {
            unsafe {
                PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0);
            }
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for DesktopHost {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_message_loop(
    hub: CompanionHub,
    kernel: Kernel,
    updater: UpdateHub,
) -> crate::error::Result<()> {
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let cursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: std::ptr::null_mut(),
            hCursor: cursor,
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: CLASS_NAME.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        if RegisterClassExW(&class) == 0 {
            return Err(crate::error::OsMiniError::Other(
                "could not register Mini window class".into(),
            ));
        }

        let renderer = FrameRenderer::load()?;
        let show_bubble = hub.bubble();
        let (width, height) = FrameRenderer::window_size(show_bubble);
        let (x, y) = default_or_saved_position(&hub, width as i32, height as i32);
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CLASS_NAME.as_ptr(),
            WINDOW_TITLE.as_ptr(),
            WS_POPUP,
            x,
            y,
            width as i32,
            height as i32,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err(crate::error::OsMiniError::Other(
                "could not create Mini window".into(),
            ));
        }
        HOST_HWND.store(hwnd as isize, Ordering::SeqCst);

        let icon = load_tray_icon();
        let state = Box::new(HostState {
            hub: hub.clone(),
            updater,
            kernel,
            renderer,
            picture:None,
            dragging: false,
            moved: false,
            drag_dx: 0,
            drag_dy: 0,
            down_x: 0,
            down_y: 0,
            hovering: false,
            last_tick: std::time::Instant::now(),
            taskbar_created: windows_sys::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW(
                to_wide("TaskbarCreated").as_ptr(),
            ),
            tray_added: false,
            icon,
        });
        let state_ptr = Box::into_raw(state);
        windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            state_ptr as isize,
        );

        add_tray_icon(hwnd, &mut *state_ptr);
        if hub.visible() {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        } else {
            ShowWindow(hwnd, SW_HIDE);
        }
        paint_layered(hwnd, &mut *state_ptr);
        SetTimer(hwnd, TIMER_ID, 33, None);

        let mut msg = MSG {
            hwnd: std::ptr::null_mut(),
            message: 0,
            wParam: 0,
            lParam: 0,
            time: 0,
            pt: POINT { x: 0, y: 0 },
        };
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = Box::from_raw(state_ptr);
        HOST_HWND.store(0, Ordering::SeqCst);
        Ok(())
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ptr = windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
        hwnd,
        windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
    ) as *mut HostState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &mut *ptr;
    match msg {
        id if id != 0 && id == state.taskbar_created => {
            state.tray_added = false;
            add_tray_icon(hwnd, state);
            0
        }
        WM_TIMER => {
            state.hub.refresh_from_kernel(&state.kernel);
            apply_visibility(hwnd, state);
            update_tray_tip(hwnd, state);
            if state.hub.visible() {
                paint_layered(hwnd, state);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            GetWindowRect(hwnd, &mut rect);
            state.dragging = true;
            state.moved = false;
            state.down_x = pt.x;
            state.down_y = pt.y;
            state.drag_dx = pt.x - rect.left;
            state.drag_dy = pt.y - rect.top;
            state.picture=state.renderer.picture_at(state.drag_dx,state.drag_dy);
            SetCapture(hwnd);
            0
        }
        WM_MOUSEMOVE => {
            if !state.hovering {
                state.hovering = true;
                state.renderer.animator_mut().set_hovering(true);
                state.hub.pulse_highlight();
            }
            if state.dragging {
                let mut pt = POINT { x: 0, y: 0 };
                GetCursorPos(&mut pt);
                if (pt.x - state.down_x).abs() > DRAG_THRESHOLD
                    || (pt.y - state.down_y).abs() > DRAG_THRESHOLD
                {
                    state.moved = true;
                }
                if state.moved {
                    let x = pt.x - state.drag_dx;
                    let y = pt.y - state.drag_dy;
                    SetWindowPos(
                        hwnd,
                        std::ptr::null_mut(),
                        x,
                        y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            0
        }
        WM_LBUTTONUP => {
            if state.dragging {
                state.dragging = false;
                ReleaseCapture();
                let mut rect = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                GetWindowRect(hwnd, &mut rect);
                state.hub.set_position(rect.left, rect.top);
                if !state.moved {
                    state.renderer.animator_mut().trigger_wink();
                    let handled=if let Some(id)=state.picture.take(){
                        state.hub.team().show(serde_json::json!({"picture":id}));
                        state.hub.request_dashboard_focus(false)
                    }else if state.hub.focus(super::hub::Focus::Chat(rect.left,rect.top,rect.right,rect.bottom)){
                        true
                    }else{
                        state.hub.team().show(serde_json::json!({"chat":true}));
                        false
                    };
                    // Without the desktop app, an open dashboard page handles the click.
                    // If there is none, open the dashboard as a click did before.
                    let page_open=state.hub.team().voice.page.lock().is_some_and(|t|t.elapsed().as_secs()<10);
                    if !handled && !page_open {
                        open_dashboard(state.hub.port(), false);
                    }
                }
            }
            0
        }
        WM_RBUTTONUP => {
            show_menu(hwnd, state);
            0
        }
        TRAY_MSG => {
            let mouse = (lparam as u32) & 0xFFFF;
            if mouse == WM_RBUTTONUP || mouse == WM_LBUTTONUP {
                match super::tray_click(mouse == WM_LBUTTONUP) {
                    super::TrayAction::ToggleMini => state.hub.set_visible(!state.hub.visible()),
                    super::TrayAction::Menu => show_menu(hwnd, state),
                }
            }
            0
        }
        WM_COMMAND => {
            match wparam & 0xFFFF {
                MENU_AGENTS => open_dashboard(state.hub.port(), true),
                MENU_OPEN => open_dashboard(state.hub.port(), false),
                MENU_SPEAK => state.hub.set_speak_team_replies(!state.hub.prefs().speak_team_replies),
                MENU_TALKING => state.hub.set_talking_summary(!state.hub.talking_summary()),
                MENU_BUBBLE => state.hub.set_bubble(!state.hub.bubble()),
                MENU_MINI => state.hub.set_visible(!state.hub.visible()),
                MENU_CHECK_UPDATE => state.updater.request_check_from_ui(),
                MENU_AUTO_UPDATE => state.updater.set_auto_update(!state.updater.auto_update()),
                MENU_APPROVE => {
                    let _ = state
                        .kernel
                        .approvals()
                        .decide_latest(crate::approvals::ApprovalDecision::Allow);
                }
                MENU_DENY => {
                    let _ = state
                        .kernel
                        .approvals()
                        .decide_latest(crate::approvals::ApprovalDecision::Deny);
                }
                MENU_UNDO => {
                    let _ = state
                        .kernel
                        .approvals()
                        .decide_latest(crate::approvals::ApprovalDecision::Undo);
                    if let Some((session, snap)) = state.kernel.approvals().last_snapshot() {
                        let _ = state.kernel.snapshot_rollback(&session, &snap);
                    }
                }
                MENU_APPROVALS => {
                    let enabled = !state.kernel.approvals().config().enabled;
                    let _ = state.kernel.approvals().set_enabled(enabled);
                }
                MENU_QUIT => {
                    state.hub.request_shutdown();
                    DestroyWindow(hwnd);
                }
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_ID);
            remove_tray_icon(hwnd, state);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn apply_visibility(hwnd: HWND, state: &mut HostState) {
    if state.hub.visible() {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    } else {
        ShowWindow(hwnd, SW_HIDE);
        state.hovering = false;
        state.renderer.animator_mut().set_hovering(false);
    }
}

unsafe fn paint_layered(hwnd: HWND, state: &mut HostState) {
    let now = std::time::Instant::now();
    let dt = now.duration_since(state.last_tick).as_secs_f32();
    state.last_tick = now;
    let status = state.hub.desktop_status();
    let show_bubble = state.hub.bubble();
    let frame = state.renderer.render(
        dt.max(0.016),
        &status,
        show_bubble,
        state.hub.highlighted() || state.hovering,
    );
    let (width, height) = (frame.width, frame.height);
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    GetWindowRect(hwnd, &mut rect);
    if (rect.right - rect.left) != width as i32 || (rect.bottom - rect.top) != height as i32 {
        rect.top = rect.bottom - height as i32;
        use windows_sys::Win32::Graphics::Gdi::{MonitorFromWindow,GetMonitorInfoW,MONITORINFO,MONITOR_DEFAULTTONEAREST};
        let mut info:MONITORINFO=std::mem::zeroed();
        info.cbSize=std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(MonitorFromWindow(hwnd,MONITOR_DEFAULTTONEAREST),&mut info)!=0{
            rect.top=rect.top.max(info.rcWork.top);
        }
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            rect.left,
            rect.top,
            width as i32,
            height as i32,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }

    let screen_dc = GetDC(std::ptr::null_mut());
    let mem_dc = CreateCompatibleDC(screen_dc);
    let mut bits: *mut c_void = std::ptr::null_mut();
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [windows_sys::Win32::Graphics::Gdi::RGBQUAD {
            rgbBlue: 0,
            rgbGreen: 0,
            rgbRed: 0,
            rgbReserved: 0,
        }],
    };
    let bitmap: HBITMAP = CreateDIBSection(
        mem_dc,
        &bmi,
        DIB_RGB_COLORS,
        &mut bits,
        std::ptr::null_mut(),
        0,
    );
    if bitmap.is_null() || bits.is_null() {
        DeleteDC(mem_dc);
        ReleaseDC(std::ptr::null_mut(), screen_dc);
        return;
    }
    let old = SelectObject(mem_dc, bitmap);
    let bgra = super::compositor::premultiply_bgra(&frame);
    std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());

    let dst = POINT {
        x: rect.left,
        y: rect.top,
    };
    let size = SIZE {
        cx: width as i32,
        cy: height as i32,
    };
    let src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    UpdateLayeredWindow(
        hwnd, screen_dc, &dst, &size, mem_dc, &src, 0, &blend, ULW_ALPHA,
    );
    SelectObject(mem_dc, old);
    DeleteObject(bitmap);
    DeleteDC(mem_dc);
    ReleaseDC(std::ptr::null_mut(), screen_dc);
}

unsafe fn add_tray_icon(hwnd: HWND, state: &mut HostState) {
    let mut data = tray_data(hwnd, state);
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    if Shell_NotifyIconW(NIM_ADD, &data) != 0 {
        state.tray_added = true;
    }
}

unsafe fn update_tray_tip(hwnd: HWND, state: &mut HostState) {
    if !state.tray_added {
        add_tray_icon(hwnd, state);
        return;
    }
    let mut data = tray_data(hwnd, state);
    data.uFlags = NIF_TIP | NIF_ICON;
    Shell_NotifyIconW(NIM_MODIFY, &data);
}

unsafe fn remove_tray_icon(hwnd: HWND, state: &mut HostState) {
    if !state.tray_added {
        return;
    }
    let data = tray_data(hwnd, state);
    Shell_NotifyIconW(NIM_DELETE, &data);
    state.tray_added = false;
}

unsafe fn tray_data(hwnd: HWND, state: &HostState) -> NOTIFYICONDATAW {
    let mut data: NOTIFYICONDATAW = std::mem::zeroed();
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = 1;
    data.uCallbackMessage = TRAY_MSG;
    data.hIcon = state.icon;
    let status = state.hub.desktop_status();
    let tip = if status.talking_summary {
        format!("OSminiAI - {}", status.speech_text)
    } else {
        status.header_text
    };
    write_wide(&mut data.szTip, &tip);
    data
}

unsafe fn show_menu(hwnd: HWND, state: &mut HostState) {
    let menu: HMENU = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let status = state.hub.desktop_status();
    append_menu(
        menu,
        MF_STRING | MF_DISABLED | MF_GRAYED,
        MENU_HEADER,
        &status.header_text,
    );
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    append_menu(menu, MF_STRING, MENU_OPEN, "Open Dashboard");
    append_menu(menu, MF_STRING, MENU_AGENTS, "Agents…");
    let checked = if state.hub.talking_summary() { MF_CHECKED } else { 0 };
    append_menu(menu, MF_STRING | checked, MENU_TALKING, "Talking Summary");
    let checked=if state.hub.prefs().speak_team_replies {MF_CHECKED}else{0};
    append_menu(menu, MF_STRING | checked, MENU_SPEAK, "Speak Team replies");
    if state.hub.bubble() {
        append_menu(menu, MF_STRING, MENU_BUBBLE, "Hide Status Bubble");
    } else {
        append_menu(menu, MF_STRING, MENU_BUBBLE, "Show Status Bubble");
    }
    if state.hub.visible() {
        append_menu(menu, MF_STRING, MENU_MINI, "Hide Mini");
    } else {
        append_menu(menu, MF_STRING, MENU_MINI, "Show Mini");
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    append_menu(menu, MF_STRING, MENU_CHECK_UPDATE, "Check for Updates");
    let auto_flags = if state.updater.auto_update() {
        MF_STRING | MF_CHECKED
    } else {
        MF_STRING
    };
    append_menu(menu, auto_flags, MENU_AUTO_UPDATE, "Auto-update");
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    if !state.kernel.approvals().pending().is_empty() {
        append_menu(menu, MF_STRING, MENU_APPROVE, "Approve Latest");
        append_menu(menu, MF_STRING, MENU_DENY, "Deny Latest");
        append_menu(menu, MF_STRING, MENU_UNDO, "Undo Last Snapshot");
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    } else {
        append_menu(menu, MF_STRING, MENU_UNDO, "Undo Last Snapshot");
    }
    let approval_flags = if state.kernel.approvals().config().enabled {
        MF_STRING | MF_CHECKED
    } else {
        MF_STRING
    };
    append_menu(menu, approval_flags, MENU_APPROVALS, "Ask before risky actions");
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    append_menu(menu, MF_STRING, MENU_QUIT, "Quit OSminiAI");
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        std::ptr::null(),
    );
    DestroyMenu(menu);
}

unsafe fn append_menu(menu: HMENU, flags: u32, id: usize, text: &str) {
    let wide = to_wide(text);
    AppendMenuW(menu, flags, id, wide.as_ptr());
}

fn default_or_saved_position(hub: &CompanionHub, width: i32, height: i32) -> (i32, i32) {
    if let (Some(x), Some(y)) = hub.position() {
        return (x, y);
    }
    unsafe {
        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        let x = (screen_w - width - 24).max(0);
        let y = (screen_h - height - 72).max(0);
        (x, y)
    }
}

fn open_dashboard(port: u16, agents: bool) {
    let hwnd = HOST_HWND.load(Ordering::SeqCst);
    if hwnd != 0 {
        unsafe {
            let ptr = windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
                hwnd as HWND,
                windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            ) as *mut HostState;
            if !ptr.is_null() && (*ptr).hub.request_dashboard_focus(agents) {
                return;
            }
        }
    }
    let fragment = if agents { "#agents" } else { "" };
    let url = format!("http://127.0.0.1:{port}/ui{fragment}");
    let mut open = std::process::Command::new("cmd");
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut open, 0x0800_0000); // no console window
    let _ = open.args(["/C", "start", "", &url]).spawn();
}

fn load_tray_icon() -> windows_sys::Win32::UI::WindowsAndMessaging::HICON {
    if let Some(icon) = icon_from_ico(TRAY_ICO) {
        return icon;
    }
    if let Ok(image) = decode_png(super::assets::TRAY_PNG) {
        if let Some(icon) = icon_from_rgba(&image) {
            return icon;
        }
    }
    std::ptr::null_mut()
}

fn icon_from_ico(bytes: &[u8]) -> Option<windows_sys::Win32::UI::WindowsAndMessaging::HICON> {
    if bytes.len() < 6 {
        return None;
    }
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    if count == 0 || bytes.len() < 6 + count * 16 {
        return None;
    }
    let mut best: Option<(u32, usize, usize)> = None;
    for i in 0..count {
        let entry = 6 + i * 16;
        let width = if bytes[entry] == 0 {
            256
        } else {
            bytes[entry] as u32
        };
        let size = u32::from_le_bytes(bytes[entry + 8..entry + 12].try_into().ok()?) as usize;
        let offset = u32::from_le_bytes(bytes[entry + 12..entry + 16].try_into().ok()?) as usize;
        if offset + size > bytes.len() {
            continue;
        }
        let score = width.abs_diff(32);
        if best.map(|b| score < b.0).unwrap_or(true) {
            best = Some((score, offset, size));
        }
    }
    let (_, offset, size) = best?;
    let icon = unsafe {
        CreateIconFromResourceEx(
            bytes[offset..].as_ptr(),
            size as u32,
            1,
            0x0003_0000,
            0,
            0,
            0,
        )
    };
    if icon.is_null() {
        None
    } else {
        Some(icon)
    }
}

fn icon_from_rgba(
    image: &super::png_codec::RgbaImage,
) -> Option<windows_sys::Win32::UI::WindowsAndMessaging::HICON> {
    use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, ICONINFO};
    unsafe {
        let w = image.width as i32;
        let h = image.height as i32;
        let screen = GetDC(std::ptr::null_mut());
        let mem = CreateCompatibleDC(screen);
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [windows_sys::Win32::Graphics::Gdi::RGBQUAD {
                rgbBlue: 0,
                rgbGreen: 0,
                rgbRed: 0,
                rgbReserved: 0,
            }],
        };
        let color = CreateDIBSection(
            mem,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if color.is_null() || bits.is_null() {
            DeleteDC(mem);
            ReleaseDC(std::ptr::null_mut(), screen);
            return None;
        }
        let bgra = super::compositor::premultiply_bgra(image);
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
        let mask = CreateBitmap(w, h, 1, 1, std::ptr::null());
        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&info);
        DeleteObject(color);
        DeleteObject(mask);
        DeleteDC(mem);
        ReleaseDC(std::ptr::null_mut(), screen);
        if icon.is_null() {
            None
        } else {
            Some(icon)
        }
    }
}

fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn write_wide(dest: &mut [u16], text: &str) {
    dest.fill(0);
    for (i, unit) in text
        .encode_utf16()
        .take(dest.len().saturating_sub(1))
        .enumerate()
    {
        dest[i] = unit;
    }
}

#[allow(dead_code)]
fn _keep_bool(_: BOOL, _: HDC) {}
