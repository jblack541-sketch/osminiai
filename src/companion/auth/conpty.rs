use std::{
    fs::File,
    io,
    mem::{size_of, zeroed},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::WAIT_TIMEOUT,
    System::{Console::*, JobObjects::*, Pipes::CreatePipe, Threading::*},
};

struct Console(HPCON);
impl Drop for Console {
    fn drop(&mut self) {
        unsafe { ClosePseudoConsole(self.0) }
    }
}
pub(super) struct Session(OwnedHandle, #[allow(dead_code)] Console, OwnedHandle);
impl super::Running for Session {
    fn exited(&mut self) -> Option<bool> {
        let process = self.2.as_raw_handle();
        let mut code = 1;
        unsafe {
            match WaitForSingleObject(process, 0) {
                WAIT_TIMEOUT => None,
                _ => Some(GetExitCodeProcess(process, &mut code) != 0 && code == 0),
            }
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            TerminateJobObject(self.0.as_raw_handle(), 1);
        }
    }
}
fn pipe() -> io::Result<(File, File)> {
    let (mut r, mut w) = (null_mut(), null_mut());
    // CreatePipe transfers both handles to us on success.
    unsafe {
        if CreatePipe(&mut r, &mut w, null(), 0) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((File::from_raw_handle(r), File::from_raw_handle(w)))
    }
}
pub(super) fn open(cmd: &std::process::Command) -> io::Result<(Session, File, File)> {
    let (input, writer) = pipe()?;
    let (reader, output) = pipe()?;
    use std::os::windows::ffi::OsStrExt;
    // CreateProcessW bypasses Command::spawn, so carry over OPENCODE_DB too.
    let mut env = std::env::vars_os().collect::<Vec<_>>();
    for (key, value) in cmd.get_envs() {
        env.retain(|(k, _)| !k.eq_ignore_ascii_case(key));
        if let Some(v) = value {
            env.push((key.into(), v.into()));
        }
    }
    env.sort_by_cached_key(|(k, _)| k.to_string_lossy().to_uppercase());
    let mut block = Vec::new();
    for (key, value) in env {
        block.extend(key.encode_wide());
        block.push('=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    // Resolved paths and fixed arguments only, never shell input.
    let args = std::iter::once(cmd.get_program()).chain(cmd.get_args());
    let mut line: Vec<u16> = args
        .map(|p| format!("\"{}\"", p.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(" ")
        .encode_utf16()
        .chain([0])
        .collect();
    unsafe {
        // Assign the suspended launcher before it can spawn any workers.
        let job = CreateJobObjectW(null(), null());
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(job);
        let mut pc = 0;
        let hr = CreatePseudoConsole(
            COORD { X: 2000, Y: 40 },
            input.as_raw_handle(),
            output.as_raw_handle(),
            0,
            &mut pc,
        );
        if hr < 0 {
            return Err(io::Error::from_raw_os_error(hr));
        }
        let console = Console(pc);
        let mut size = 0;
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
        let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        if InitializeProcThreadAttributeList(list, 1, 0, &mut size) == 0 {
            return Err(io::Error::last_os_error());
        }
        // Storage and console remain live through CreateProcessW.
        let mut si: STARTUPINFOEXW = zeroed();
        si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        // Null standard handles. Without this a parent with redirected output hands
        // its own pipes to the child and the pseudoconsole stays empty.
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        si.lpAttributeList = list;
        let mut info: PROCESS_INFORMATION = zeroed();
        let ok = UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            pc as _,
            size_of::<HPCON>(),
            null_mut(),
            null(),
        ) != 0
            && CreateProcessW(
                null(),
                line.as_mut_ptr(),
                null(),
                null(),
                0,
                CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                block.as_ptr().cast(),
                null(),
                &si.StartupInfo,
                &mut info,
            ) != 0;
        let error = io::Error::last_os_error();
        DeleteProcThreadAttributeList(list);
        if !ok {
            return Err(error);
        }
        let _thread = OwnedHandle::from_raw_handle(info.hThread);
        let process = OwnedHandle::from_raw_handle(info.hProcess);
        if AssignProcessToJobObject(job.as_raw_handle(), info.hProcess) == 0
            || ResumeThread(info.hThread) == u32::MAX
        {
            let error = io::Error::last_os_error();
            TerminateProcess(info.hProcess, 1);
            return Err(error);
        }
        Ok((Session(job, console, process), reader, writer))
    }
}
