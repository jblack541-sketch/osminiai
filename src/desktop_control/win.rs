use super::{
    now,
    policy::{eligible, Operation},
    Result, E,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::{
    mem::{size_of, zeroed},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    Security::*,
    Storage::Packaging::Appx::GetPackageFamilyName,
    System::{StationsAndDesktops::*, SystemInformation::GetSystemDirectoryW, Threading::*},
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

fn blocked() -> E {
    E::Permission("desktop unavailable, expired, or target unsafe or changed".into())
}
pub(super) struct PhysicalPixels(DPI_AWARENESS_CONTEXT);
impl PhysicalPixels {
    pub(super) fn enter() -> Result<Self> {
        unsafe {
            let old = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            if old.is_null() {
                return Err(blocked());
            }
            Ok(Self(old))
        }
    }
}
impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        unsafe {
            SetThreadDpiAwarenessContext(self.0);
        }
    }
}

unsafe fn default_desktop(d: HDESK) -> bool {
    let mut buf = [0u16; 64];
    let mut used = 0;
    !d.is_null()
        && GetUserObjectInformationW(d, UOI_NAME, buf.as_mut_ptr().cast(), 128, &mut used) != 0
        && String::from_utf16_lossy(&buf[..8]).eq_ignore_ascii_case("default\0")
}
unsafe fn interactive() -> bool {
    let d = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
    if d.is_null() {
        return false;
    }
    let ok = default_desktop(d) && default_desktop(GetThreadDesktop(GetCurrentThreadId()));
    CloseDesktop(d);
    ok
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

unsafe fn application(pid: u32, apps: &[PathBuf]) -> Option<(String, bool, bool)> {
    let process = Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid));
    if process.0.is_null() {
        return None;
    }
    let mut token = null_mut();
    if OpenProcessToken(process.0, TOKEN_QUERY, &mut token) == 0 {
        return None;
    }
    let token = Handle(token);
    let mut elevation: TOKEN_ELEVATION = zeroed();
    let mut used = 0;
    if GetTokenInformation(
        token.0,
        TokenElevation,
        (&mut elevation as *mut TOKEN_ELEVATION).cast(),
        size_of::<TOKEN_ELEVATION>() as u32,
        &mut used,
    ) == 0
    {
        return None;
    }
    let mut buf = [0u16; 1024];
    let mut n = buf.len() as u32;
    if QueryFullProcessImageNameW(process.0, 0, buf.as_mut_ptr(), &mut n) == 0 {
        return None;
    }
    let image = String::from_utf16(&buf[..n as usize]).ok()?;
    let raw = Path::new(&image);
    if super::forbidden(raw) {
        return None;
    }
    if !apps.is_empty() {
        if let Ok(path) = raw.canonicalize() {
            if super::custom_allowed(&path, apps) {
                crate::native::check_executable(&path).ok()?;
                return Some((
                    path.to_str()?.to_owned(),
                    true,
                    elevation.TokenIsElevated != 0,
                ));
            }
        }
    }
    let path = image.to_ascii_lowercase();
    let (dir, exe) = path.rsplit_once('\\')?;
    let family = match exe {
        "notepad.exe" => "Microsoft.WindowsNotepad_8wekyb3d8bbwe",
        "mspaint.exe" => "Microsoft.Paint_8wekyb3d8bbwe",
        _ => return None,
    };
    let len = GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) as usize;
    if len == 0 || len >= buf.len() {
        return None;
    }
    if !dir.eq_ignore_ascii_case(&String::from_utf16(&buf[..len]).ok()?) {
        n = buf.len() as u32;
        if GetPackageFamilyName(process.0, &mut n, buf.as_mut_ptr()) != 0
            || n == 0
            || String::from_utf16(&buf[..n as usize - 1]).ok()? != family
        {
            return None;
        }
    }
    Some((exe.into(), false, elevation.TokenIsElevated != 0))
}

#[derive(serde::Serialize)]
pub(super) struct Window {
    hwnd: usize,
    pid: u32,
    thread: u32,
    exe: String,
    title: String,
    bounds: [i32; 4],
    target: String,
}
unsafe fn inspect(h: HWND, apps: &[PathBuf]) -> Option<Window> {
    if IsWindowVisible(h) == 0
        || IsIconic(h) != 0
        || IsWindowEnabled(h) == 0
        || !GetWindow(h, GW_OWNER).is_null()
    {
        return None;
    }
    let mut pid = 0;
    let thread = GetWindowThreadProcessId(h, &mut pid);
    if thread == 0 || pid == std::process::id() {
        return None;
    }
    let (exe, custom, elevated) = application(pid, apps)?;
    let mut buf = [0u16; 1024];
    let n = GetClassNameW(h, buf.as_mut_ptr(), 1024);
    let class = String::from_utf16(&buf[..n as usize]).ok()?;
    let n = GetWindowTextW(h, buf.as_mut_ptr(), 1024);
    if n >= 1023 {
        return None;
    }
    let title = String::from_utf16(&buf[..n as usize]).ok()?;
    if !eligible(
        &exe,
        custom,
        &class,
        &title,
        pid == std::process::id(),
        elevated,
        default_desktop(GetThreadDesktop(thread)),
    ) {
        return None;
    }
    let mut r = zeroed();
    if GetWindowRect(h, &mut r) == 0 {
        return None;
    }
    let mut w = Window {
        hwnd: h as usize,
        pid,
        thread,
        exe,
        title,
        bounds: [r.left, r.top, r.right, r.bottom],
        target: String::new(),
    };
    w.target = crate::host::digest(&serde_json::to_vec(&w).ok()?);
    Some(w)
}
struct Survey<'a> {
    apps: &'a [PathBuf],
    list: Vec<Window>,
}
unsafe extern "system" fn visit(h: HWND, data: LPARAM) -> BOOL {
    let survey = &mut *(data as *mut Survey);
    if let Some(w) = inspect(h, survey.apps) {
        survey.list.push(w)
    }
    1
}
pub(super) fn windows(apps: &[PathBuf]) -> Result<Vec<Window>> {
    let mut survey = Survey {
        apps,
        list: Vec::new(),
    };
    unsafe {
        if !interactive() || EnumWindows(Some(visit), (&mut survey as *mut Survey) as isize) == 0 {
            return Err(blocked());
        }
    }
    Ok(survey.list)
}
pub(super) fn find(id: &str, apps: &[PathBuf]) -> Result<Window> {
    windows(apps)?
        .into_iter()
        .find(|w| w.target == id)
        .ok_or_else(blocked)
}

// Compare processes, not threads: Windows 11 Notepad hosts its edit control on
// a different thread from the top-level window.
unsafe fn process_of(h: HWND) -> u32 {
    let mut pid = 0;
    GetWindowThreadProcessId(h, &mut pid);
    pid
}

unsafe fn check(w: &Window, apps: &[PathBuf], point: Option<POINT>, expiry: u64) -> Result<()> {
    let h = w.hwnd as HWND;
    let mut info: GUITHREADINFO = zeroed();
    info.cbSize = size_of::<GUITHREADINFO>() as u32;
    if !interactive()
        || !inspect(h, apps).is_some_and(|current| current.target == w.target)
        || GetGUIThreadInfo(w.thread, &mut info) == 0
        || info.hwndActive != h
        || !info.hwndCapture.is_null()
        || info.flags & !GUI_CARETBLINKING != 0
        || GetAncestor(info.hwndFocus, GA_ROOT) != h
        || process_of(info.hwndFocus) != w.pid
        || [
            VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN, VK_LBUTTON, VK_RBUTTON, VK_MBUTTON,
        ]
        .iter()
        .any(|&k| GetAsyncKeyState(k as i32) < 0)
    {
        return Err(blocked());
    }
    if let Some(p) = point {
        let child = WindowFromPoint(p);
        if GetAncestor(child, GA_ROOT) != h || process_of(child) != w.pid {
            return Err(blocked());
        }
    }
    if now() >= expiry || GetForegroundWindow() != h {
        return Err(blocked());
    }
    Ok(())
}

pub(super) fn input(op: &Operation, apps: &[PathBuf], permit: &super::Permit<'_>) -> Result<Value> {
    let w = find(op.target().ok_or_else(blocked)?, apps)?;
    let h = w.hwnd as HWND;
    unsafe {
        let expiry = permit.expiry;
        permit.run(|| Ok(()))?;
        if !interactive() || (GetForegroundWindow() != h && SetForegroundWindow(h) == 0) {
            return Err(blocked());
        }
        permit.run(|| {
            let mut events = Vec::new();
            if let Some((x, y)) = op.point() {
                let p = POINT { x, y };
                if x < 0
                    || y < 0
                    || x >= GetSystemMetrics(SM_CXSCREEN)
                    || y >= GetSystemMetrics(SM_CYSCREEN)
                {
                    return Err(blocked());
                }
                check(&w, apps, Some(p), expiry)?;
                if SetCursorPos(x, y) == 0 {
                    return Err(blocked());
                }
                let (flags, data): (&[u32], u32) = match op {
                    Operation::Scroll { steps, .. } => {
                        (&[MOUSEEVENTF_WHEEL], (i32::from(*steps) * 120) as u32)
                    }
                    Operation::Right { .. } => (&[MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP], 0),
                    Operation::Double { .. } => (
                        &[
                            MOUSEEVENTF_LEFTDOWN,
                            MOUSEEVENTF_LEFTUP,
                            MOUSEEVENTF_LEFTDOWN,
                            MOUSEEVENTF_LEFTUP,
                        ],
                        0,
                    ),
                    Operation::Click { .. } => (&[MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP], 0),
                    _ => return Err(blocked()),
                };
                for &flags in flags {
                    let mut event: INPUT = zeroed();
                    event.r#type = INPUT_MOUSE;
                    event.Anonymous.mi.dwFlags = flags;
                    event.Anonymous.mi.mouseData = data;
                    events.push(event);
                }
                check(&w, apps, Some(p), expiry)?;
                let mut actual = zeroed();
                if GetCursorPos(&mut actual) == 0 || actual.x != x || actual.y != y {
                    return Err(blocked());
                }
            } else {
                if let Operation::Key { key, .. } = op {
                    let (vk, ctrl, extended) = match key.as_str() {
                        "Enter" => (VK_RETURN, false, false),
                        "Tab" => (VK_TAB, false, false),
                        "Escape" => (VK_ESCAPE, false, false),
                        "Backspace" => (VK_BACK, false, false),
                        "Delete" => (VK_DELETE, false, true),
                        "Left" => (VK_LEFT, false, true),
                        "Right" => (VK_RIGHT, false, true),
                        "Up" => (VK_UP, false, true),
                        "Down" => (VK_DOWN, false, true),
                        "Home" => (VK_HOME, false, true),
                        "End" => (VK_END, false, true),
                        "PageUp" => (VK_PRIOR, false, true),
                        "PageDown" => (VK_NEXT, false, true),
                        "Ctrl+A" | "Ctrl+C" | "Ctrl+V" | "Ctrl+X" | "Ctrl+S" | "Ctrl+Z"
                        | "Ctrl+Y" => (key.as_bytes()[5] as u16, true, false),
                        _ => return Err(blocked()),
                    };
                    let mut push = |code, flags| {
                        let mut event: INPUT = zeroed();
                        event.r#type = INPUT_KEYBOARD;
                        event.Anonymous.ki.wVk = code;
                        event.Anonymous.ki.dwFlags = flags;
                        events.push(event);
                    };
                    let flags = if extended { KEYEVENTF_EXTENDEDKEY } else { 0 };
                    if ctrl {
                        push(VK_CONTROL, 0)
                    }
                    push(vk, flags);
                    push(vk, flags | KEYEVENTF_KEYUP);
                    if ctrl {
                        push(VK_CONTROL, KEYEVENTF_KEYUP)
                    }
                } else if let Operation::Type { text, .. } = op {
                    check(&w, apps, None, expiry)?;
                    // One character per call with a short pause: Windows 11 Notepad
                    // turns a batched Unicode burst into repeats of its last character.
                    // The title changes while typing, so recheck focus, not identity.
                    for ch in text.chars() {
                        if now() >= expiry || GetForegroundWindow() != h {
                            return Err(E::msg("input failed or only partially delivered"));
                        }
                        let mut burst: Vec<INPUT> = Vec::new();
                        for &unit in ch.encode_utf16(&mut [0; 2]).iter() {
                            for flags in [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP] {
                                let mut event: INPUT = zeroed();
                                event.r#type = INPUT_KEYBOARD;
                                event.Anonymous.ki.wScan = unit;
                                event.Anonymous.ki.dwFlags = flags;
                                burst.push(event);
                            }
                        }
                        if SendInput(
                            burst.len() as u32,
                            burst.as_ptr(),
                            size_of::<INPUT>() as i32,
                        ) != burst.len() as u32
                        {
                            return Err(E::msg("input failed or only partially delivered"));
                        }
                        std::thread::sleep(std::time::Duration::from_millis(15));
                    }
                    return Ok(json!({"type":"text","text":"Input submitted"}));
                } else {
                    return Err(blocked());
                }
                check(&w, apps, None, expiry)?;
            }
            if SendInput(
                events.len() as u32,
                events.as_ptr(),
                size_of::<INPUT>() as i32,
            ) != events.len() as u32
            {
                return Err(E::msg("input failed or only partially delivered"));
            }
            Ok(json!({"type":"text","text":"Input submitted"}))
        })
    }
}

pub(super) fn capture(permit: &super::Permit<'_>) -> Result<Value> {
    let (width, height, mut pixels) = permit.run(|| unsafe {
        let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 33_554_432 || !interactive() {
            return Err(blocked());
        }
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return Err(blocked());
        }
        let dc = CreateCompatibleDC(screen);
        let mut info: BITMAPINFO = zeroed();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(screen, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let old = SelectObject(dc, bitmap);
        let data = if !dc.is_null()
            && !bitmap.is_null()
            && !bits.is_null()
            && !old.is_null()
            && now() < permit.expiry
            && BitBlt(dc, 0, 0, w, h, screen, 0, 0, SRCCOPY | CAPTUREBLT) != 0
            && GdiFlush() != 0
        {
            Some(std::slice::from_raw_parts(bits.cast::<u8>(), (w * h * 4) as usize).to_vec())
        } else {
            None
        };
        DeleteDC(dc);
        DeleteObject(bitmap);
        ReleaseDC(null_mut(), screen);
        Ok((w as u32, h as u32, data.ok_or_else(blocked)?))
    })?;
    for px in pixels.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
    let mut data = Vec::new();
    let mut encoder = png::Encoder::new(&mut data, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut w| w.write_image_data(&pixels))
        .map_err(|_| E::msg("PNG encoding failed"))?;
    Ok(json!({"type":"image","mimeType":"image/png","data":STANDARD.encode(data)}))
}
