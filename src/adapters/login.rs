use crate::{host, Result};
use std::path::{Path, PathBuf};

// The lease lives one level above Chrome data so forget can remove the
// entire user-data directory while holding the same interprocess lock.
pub(super) fn directory(home: &Path, session: &str) -> Result<PathBuf> {
    let root = home.canonicalize()?;
    let name = format!("browser-login-{}", host::digest(session.as_bytes()));
    let path = host::checked(&root, Path::new(&name))?;
    private(&path)?;
    host::checked(&root, Path::new(&name))
}

#[cfg(unix)]
pub(crate) fn private(path: &Path) -> Result<()> {
    use std::fs;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    if !path.try_exists()? {
        fs::DirBuilder::new().mode(0o700).create(path)?
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(windows)]
pub(crate) fn private(path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::CreateDirectoryW,
    };
    if path.try_exists()? {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
        // Only called for application-owned private directories, never arbitrary
        // --save-secret parents. WRITE_DAC is sufficient to replace the ACL.
        let dir = std::fs::OpenOptions::new()
            .access_mode(0x0004_0000) // WRITE_DAC
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        return private_windows_handle(&dir, true);
    }
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // Protected, inheritable ACL for owner and SYSTEM.
    let acl: Vec<_> = "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)\0"
        .encode_utf16()
        .collect();
    unsafe {
        let mut sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: 0,
        };
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            acl.as_ptr(),
            1,
            &mut sa.lpSecurityDescriptor,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let ok = CreateDirectoryW(name.as_ptr(), &sa);
        let err = std::io::Error::last_os_error();
        LocalFree(sa.lpSecurityDescriptor);
        if ok == 0 {
            return Err(err.into());
        }
    }
    Ok(())
}

/// Replace the DACL on the already-open object, before writing any credentials.
/// A protected DACL removes broad inherited access even in a shared directory.
#[cfg(windows)]
pub(crate) fn private_windows_handle(file: &std::fs::File, directory: bool) -> Result<()> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SetSecurityInfo, SE_FILE_OBJECT,
            },
            GetSecurityDescriptorDacl, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        },
        Storage::FileSystem::{ReOpenFile, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE},
    };
    let sddl = if directory {
        "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)\0"
    } else {
        "D:P(A;;FA;;;OW)(A;;FA;;;SY)\0"
    };
    let sddl: Vec<_> = sddl.encode_utf16().collect();
    unsafe {
        // tempfile's read/write handle does not request WRITE_DAC. Reopen the
        // same file object (not its replaceable pathname) with that right.
        let reopened = if directory {
            None
        } else {
            let handle = ReOpenFile(
                file.as_raw_handle(),
                0x0004_0000, // WRITE_DAC
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                0,
            );
            if handle == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
                return Err(std::io::Error::last_os_error().into());
            }
            Some(std::fs::File::from_raw_handle(handle))
        };
        let handle = reopened.as_ref().unwrap_or(file).as_raw_handle();
        let mut descriptor = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut present = 0;
        let mut defaulted = 0;
        let mut dacl = std::ptr::null_mut();
        let result = if GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted)
            == 0
        {
            Err(std::io::Error::last_os_error())
        } else {
            let status = SetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dacl,
                std::ptr::null(),
            );
            if status == 0 {
                Ok(())
            } else {
                Err(std::io::Error::from_raw_os_error(status as i32))
            }
        };
        LocalFree(descriptor);
        result?;
    }
    Ok(())
}

pub(super) async fn close(child: &mut tokio::process::Child, port: u16) {
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let ws = super::cdp::discover_browser_ws(port).await?;
        let mut client = super::cdp::CdpClient::connect(&ws).await?;
        let _ = client.call("Browser.close", serde_json::json!({})).await;
        child.wait().await?;
        Ok::<_, crate::OsMiniError>(())
    })
    .await;
}
