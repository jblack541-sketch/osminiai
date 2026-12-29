//! These tests inspect on-disk Windows security descriptors, not Rust mode bits.
use super::*;
use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW,
            ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
            SE_FILE_OBJECT,
        },
        SetFileSecurityW, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    },
};

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn make_shared(path: &Path) {
    // Reproduce C:\AI: Users read/execute, Authenticated Users modify.
    set_dacl(
        path,
        "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)(A;OICI;GRGX;;;BU)(A;OICI;0x1301bf;;;AU)",
    );
}

fn set_dacl(path: &Path, sddl: &str) {
    let sddl: Vec<_> = sddl.encode_utf16().chain([0]).collect();
    unsafe {
        let mut sd = std::ptr::null_mut();
        assert_ne!(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut sd,
                std::ptr::null_mut(),
            ),
            0
        );
        let ok = SetFileSecurityW(
            wide(path).as_ptr(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            sd,
        );
        let error = std::io::Error::last_os_error();
        LocalFree(sd);
        assert_ne!(ok, 0, "shared test ACL: {error}");
    }
}

fn actual_dacl(path: &Path) -> String {
    unsafe {
        let mut sd = std::ptr::null_mut();
        let status = GetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sd,
        );
        assert_eq!(status, 0, "read actual file ACL");
        let mut text = std::ptr::null_mut();
        let mut len = 0;
        let ok = ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            &mut len,
        );
        if ok == 0 {
            LocalFree(sd);
            panic!("convert actual file ACL: {}", std::io::Error::last_os_error());
        }
        let result = String::from_utf16_lossy(std::slice::from_raw_parts(text, len as usize - 1));
        LocalFree(text.cast());
        LocalFree(sd);
        result
    }
}

fn assert_private_file(path: &Path) {
    // Exact DACL: protected, no inherited ACEs, no broad trustees, full access
    // only for OWNER RIGHTS and SYSTEM. This also catches an empty/null DACL.
    assert_private_acl(path, "(A;;FA;;;OW)(A;;FA;;;SY)");
}

fn assert_private_acl(path: &Path, expected_aces: &str) {
    let actual = actual_dacl(path);
    let (flags, aces) = actual.split_once('(').expect("nonempty DACL");
    assert!(
        flags.starts_with("D:") && flags.contains('P'),
        "protected DACL required"
    );
    assert_eq!(format!("({aces}"), expected_aces);
}

#[test]
fn saved_wake_secrets_have_private_windows_acls_in_shared_directories() {
    let root = tempfile::tempdir().unwrap();
    make_shared(root.path());
    let root_acl = actual_dacl(root.path());
    for (name, preexisting) in [("fresh", false), ("existing", true), ("custom", true)] {
        let parent = if name == "custom" {
            root.path().join("custom-save-directory")
        } else {
            root.path().join(name).join("team-client")
        };
        let before = if preexisting {
            fs::create_dir_all(&parent).unwrap();
            make_shared(&parent);
            Some(actual_dacl(&parent))
        } else {
            None
        };
        let path = parent.join("wake-secret-test.txt");
        save_private_secret(&path, "test-only-placeholder").unwrap();
        assert_private_file(&path);
        // Replacing a preexisting broad file must also result in a private ACL.
        make_shared(&path);
        save_private_secret(&path, "replacement-placeholder").unwrap();
        assert_private_file(&path);
        if let Some(before) = before {
            assert_eq!(actual_dacl(&parent), before, "save directory ACL changed");
        }
        assert_eq!(
            fs::read_dir(&parent).unwrap().count(),
            1,
            "no staging files left"
        );
    }
    assert_eq!(actual_dacl(root.path()), root_acl);
}

#[test]
fn team_connection_windows_acls_secure_existing_directory_and_backups() {
    let root = tempfile::tempdir().unwrap();
    make_shared(root.path());
    let before = actual_dacl(root.path());
    let dir = root.path().join("team-client");
    fs::create_dir(&dir).unwrap();
    make_shared(&dir);
    let path = dir.join("connection.json");
    let c = Connection {
        url: "https://team.example.invalid".into(),
        token: "test-only-placeholder".into(),
        ..Default::default()
    };
    let hub = normalize_hub_url(&c.url).unwrap();
    commit_connection(&path, &c, std::slice::from_ref(&hub), &hub, false).unwrap();
    assert_private_file(&path);
    assert_private_acl(&dir, "(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)");
    make_shared(&path);
    let backup = commit_connection(&path, &c, std::slice::from_ref(&hub), &hub, true)
        .unwrap()
        .unwrap();
    assert_private_file(&path);
    assert_private_file(&backup);
    assert_eq!(actual_dacl(root.path()), before);
}

#[test]
fn wake_secret_windows_acl_failure_saves_nothing() {
    let root = tempfile::tempdir().unwrap();
    // The directory owner can create files, but child OWNER RIGHTS explicitly
    // omit WRITE_DAC. This makes the native protection call fail deterministically.
    set_dacl(
        root.path(),
        "D:P(A;;FA;;;OW)(A;OICIIO;FRFWSD;;;OW)(A;OICI;FA;;;SY)",
    );
    let path = root.path().join("wake-secret-test.txt");
    assert!(save_private_secret(&path, "must-never-be-saved").is_err());
    assert!(!path.exists());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    fs::write(&path, b"existing-placeholder").unwrap();
    assert!(save_private_secret(&path, "must-never-replace").is_err());
    assert_eq!(fs::read(&path).unwrap(), b"existing-placeholder");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}
