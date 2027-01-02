use super::*;

#[cfg(any(windows, target_os = "linux"))]
fn environment(p: &mut ProcessInfo, entry: &str) {
    if let Some((key, v)) = entry.split_once('=') {
        let key = key.to_ascii_uppercase();
        if matches!(
            key.as_str(),
            "OSMINIAI_MANAGED" | "OSMINIAI_BOT" | "OSMINIAI_AGENT"
        ) {
            p.env.insert(key, v.into());
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::fs::MetadataExt,
    };
    fn basic(pid: u32) -> Option<ProcessInfo> {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let (head, tail) = stat.rsplit_once(')')?;
        Some(ProcessInfo {
            pid,
            ppid: tail.split_whitespace().nth(1)?.parse().ok()?,
            name: head.split_once('(')?.1.into(),
            ..Default::default()
        })
    }
    pub fn list() -> Vec<ProcessInfo> {
        fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| basic(e.file_name().to_str()?.parse().ok()?))
            .collect()
    }
    pub fn details(p: &mut ProcessInfo) {
        let path = PathBuf::from(format!("/proc/{}", p.pid));
        let link = |s: &str| {
            fs::read_link(path.join(s))
                .ok()
                .map(|v| v.to_string_lossy().into_owned())
        };
        p.exe = link("exe");
        p.cwd = link("cwd");
        if let Ok(data) = fs::read(path.join("cmdline")) {
            // Preserve argv boundaries for redaction, even for unquoted spaces.
            p.cmdline = String::from_utf8_lossy(&data).into_owned();
        }
        if let Ok(data) = fs::read(path.join("environ")) {
            for entry in data.split(|x| *x == 0) {
                if let Ok(s) = std::str::from_utf8(entry) {
                    environment(p, s)
                }
            }
        }
    }
    pub struct Target(OwnedFd);
    impl Target {
        pub fn open(p: &ProcessInfo) -> Option<Self> {
            // A pidfd keeps the target stable even if the process exits during notification.
            unsafe {
                let fd = libc::syscall(libc::SYS_pidfd_open, p.pid, 0);
                if fd < 0 {
                    return None;
                }
                let fd = OwnedFd::from_raw_fd(fd as i32);
                let uid = libc::geteuid();
                if uid == 0 || fs::metadata(format!("/proc/{}", p.pid)).ok()?.uid() != uid {
                    return None;
                }
                let current = basic(p.pid)?;
                (current.name == p.name && current.ppid == p.ppid).then_some(Self(fd))
            }
        }
        pub fn stop(self) -> bool {
            unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    self.0.as_raw_fd(),
                    libc::SIGKILL,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                ) == 0
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        mem::{size_of, zeroed},
        ptr::null_mut,
    };
    use windows_sys::Wdk::System::Threading::{
        NtQueryInformationProcess, ProcessBasicInformation, ProcessWow64Information,
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
        Security::*,
        System::{
            Diagnostics::{Debug::ReadProcessMemory, ToolHelp::*},
            Threading::*,
        },
    };
    pub struct Target(HANDLE);
    impl Drop for Target {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    pub fn list() -> Vec<ProcessInfo> {
        let mut out = vec![];
        unsafe {
            let h = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if h == INVALID_HANDLE_VALUE {
                return out;
            }
            let h = Target(h);
            let mut e: PROCESSENTRY32W = zeroed();
            e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let mut ok = Process32FirstW(h.0, &mut e);
            while ok != 0 {
                let n = e
                    .szExeFile
                    .iter()
                    .position(|&x| x == 0)
                    .unwrap_or(e.szExeFile.len());
                out.push(ProcessInfo {
                    pid: e.th32ProcessID,
                    ppid: e.th32ParentProcessID,
                    name: String::from_utf16_lossy(&e.szExeFile[..n]),
                    ..Default::default()
                });
                ok = Process32NextW(h.0, &mut e);
            }
        }
        out
    }
    fn path(h: HANDLE) -> Option<String> {
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        (unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) } != 0)
            .then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
    fn read_bytes(h: HANDLE, addr: usize, buf: &mut [u8]) -> bool {
        let mut got = 0;
        unsafe {
            ReadProcessMemory(h, addr as _, buf.as_mut_ptr().cast(), buf.len(), &mut got) != 0
                && got == buf.len()
        }
    }
    fn pointer(h: HANDLE, addr: usize, width: usize) -> Option<usize> {
        let mut bytes = [0; 8];
        read_bytes(h, addr, &mut bytes[..width]).then(|| u64::from_le_bytes(bytes) as usize)
    }
    fn wide(bytes: &[u8]) -> String {
        String::from_utf16_lossy(
            &bytes
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect::<Vec<_>>(),
        )
    }
    fn parameters(h: HANDLE, p: &mut ProcessInfo) -> Option<()> {
        let mut info: PROCESS_BASIC_INFORMATION = unsafe { zeroed() };
        if unsafe {
            NtQueryInformationProcess(
                h,
                ProcessBasicInformation,
                (&mut info as *mut PROCESS_BASIC_INFORMATION).cast(),
                size_of::<PROCESS_BASIC_INFORMATION>() as u32,
                null_mut(),
            )
        } < 0
        {
            return None;
        }
        let mut peb = info.PebBaseAddress as usize;
        let mut width = size_of::<usize>();
        // ProcessWow64Information returns the 32-bit PEB for WOW64 processes.
        if width == 8 {
            let mut wow = 0usize;
            if unsafe {
                NtQueryInformationProcess(
                    h,
                    ProcessWow64Information,
                    (&mut wow as *mut usize).cast(),
                    8,
                    null_mut(),
                )
            } >= 0
                && wow != 0
            {
                width = 4;
                peb = wow
            }
        }
        // Offsets for ProcessParameters, CurrentDirectory.DosPath, CommandLine, Environment.
        let (params, cwd, cmd, env) = if width == 8 {
            (0x20, 0x38, 0x70, 0x80)
        } else {
            (0x10, 0x24, 0x40, 0x48)
        };
        let base = pointer(h, peb.checked_add(params)?, width)?;
        let unicode = |offset: usize| -> Option<String> {
            let addr = base.checked_add(offset)?;
            let len = pointer(h, addr, width)? & 0xffff;
            let mut buf = vec![0; len];
            let data = pointer(h, addr.checked_add(width)?, width)?;
            read_bytes(h, data, &mut buf).then(|| wide(&buf))
        };
        p.cmdline = unicode(cmd).unwrap_or_default();
        p.cwd = unicode(cwd);
        let mut addr = pointer(h, base.checked_add(env)?, width)?;
        let mut bytes = vec![];
        for _ in 0..64 {
            let mut buf = vec![0; 4096 - addr % 4096];
            if !read_bytes(h, addr, &mut buf) {
                break;
            }
            addr = addr.checked_add(buf.len())?;
            bytes.extend_from_slice(&buf);
            if bytes.windows(4).step_by(2).any(|s| s == [0; 4]) {
                break;
            }
        }
        for s in wide(&bytes).split('\0').take_while(|s| !s.is_empty()) {
            environment(p, s)
        }
        Some(())
    }
    pub fn details(p: &mut ProcessInfo) {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, p.pid);
            if h.is_null() {
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, p.pid);
                if !h.is_null() {
                    p.exe = path(Target(h).0)
                }
                return;
            }
            let h = Target(h);
            p.exe = path(h.0);
            parameters(h.0, p);
        }
    }
    fn user(h: HANDLE) -> Option<Vec<usize>> {
        unsafe {
            let mut token = null_mut();
            if OpenProcessToken(h, TOKEN_QUERY, &mut token) == 0 {
                return None;
            }
            let token = Target(token);
            let mut buf = vec![0usize; 128];
            let mut len = 0;
            (GetTokenInformation(
                token.0,
                TokenUser,
                buf.as_mut_ptr().cast(),
                (buf.len() * size_of::<usize>()) as u32,
                &mut len,
            ) != 0)
                .then_some(buf)
        }
    }
    impl Target {
        pub fn open(p: &ProcessInfo) -> Option<Self> {
            unsafe {
                let h = OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                    0,
                    p.pid,
                );
                if h.is_null() {
                    return None;
                }
                let h = Target(h);
                let mut critical = 1;
                let exe = path(h.0)?;
                let owner = user(h.0)?;
                let me = user(GetCurrentProcess())?;
                if IsProcessCritical(h.0, &mut critical) == 0
                    || critical != 0
                    || EqualSid(owner[0] as _, me[0] as _) == 0
                    || IsWellKnownSid(owner[0] as _, WinLocalSystemSid) != 0
                    || exe.to_lowercase().contains("\\windows\\")
                    || p.exe.as_ref() != Some(&exe)
                {
                    return None;
                }
                Some(h)
            }
        }
        pub fn created(&self) -> Option<u64> {
            unsafe {
                let (mut start, mut exit, mut kernel, mut user) =
                    (zeroed(), zeroed(), zeroed(), zeroed());
                (GetProcessTimes(self.0, &mut start, &mut exit, &mut kernel, &mut user) != 0).then(
                    || (u64::from(start.dwHighDateTime) << 32) | u64::from(start.dwLowDateTime),
                )
            }
        }
        pub fn stop(self) -> bool {
            unsafe { TerminateProcess(self.0, 1) != 0 }
        }
    }
}
#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use super::*;
    pub fn list() -> Vec<ProcessInfo> {
        vec![]
    }
    pub fn details(_: &mut ProcessInfo) {}
    pub struct Target;
    impl Target {
        pub fn open(_: &ProcessInfo) -> Option<Self> {
            None
        }
        pub fn stop(self) -> bool {
            false
        }
    }
}

pub fn snapshot(c: &WatchdogConfig) -> Vec<ProcessInfo> {
    let mut all = platform::list();
    let idx: HashMap<_, _> = all.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
    let mut needed = HashSet::new();
    for p in &all {
        if c.rules.iter().any(|r| named(&r.process_names, p)) {
            let mut pid = p.pid;
            while let Some(&i) = idx.get(&pid) {
                if !needed.insert(pid) {
                    break;
                }
                pid = all[i].ppid;
            }
        }
    }
    for p in &mut all {
        if needed.contains(&p.pid) {
            platform::details(p)
        }
    }
    all
}

pub fn tree(all: &[ProcessInfo], pid: u32) -> Option<Vec<platform::Target>> {
    let mut queue = vec![pid];
    let mut targets = vec![];
    let mut i = 0;
    while i < queue.len() {
        let mut p = all.iter().find(|p| p.pid == queue[i])?.clone();
        if i != 0 {
            platform::details(&mut p)
        }
        if p.pid <= 4
            || p.managed(std::process::id())
            || matches!(
                p.name.to_ascii_lowercase().as_str(),
                "explorer.exe"
                    | "system"
                    | "systemd"
                    | "init"
                    | "launchd"
                    | "services.exe"
                    | "lsass.exe"
                    | "winlogon.exe"
                    | "csrss.exe"
                    | "svchost.exe"
            )
        {
            return None;
        }
        targets.push(platform::Target::open(&p)?);
        // Windows retains the creator PID after exit. A newer process with
        // that PID cannot be the parent of this child.
        #[cfg(windows)]
        if i != 0 {
            let parent = queue[..i].iter().position(|&pid| pid == p.ppid)?;
            if targets[parent].created()? > targets[i].created()? {
                return None;
            }
        }
        for child in all.iter().filter(|c| c.ppid == p.pid) {
            if queue.contains(&child.pid) {
                return None;
            }
            queue.push(child.pid)
        }
        i += 1;
    }
    Some(targets)
}
