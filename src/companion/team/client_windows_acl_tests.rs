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
            0,
            "build test ACL: {}",
            std::io::Error::last_os_error()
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
        assert_eq!(
            status,
            0,
            "GetNamedSecurityInfoW({}): {}",
            path.display(),
            std::io::Error::from_raw_os_error(status as i32)
        );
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
        let units = std::slice::from_raw_parts(text, len as usize);
        let end = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
        let result = String::from_utf16_lossy(&units[..end]);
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
        "protected DACL required for {}: {actual}",
        path.display()
    );
    assert_eq!(format!("({aces}"), expected_aces, "ACL for {}", path.display());
}

#[test]
fn credential_staging_windows_acl_is_private_before_writing() {
    let root = tempfile::tempdir().unwrap();
    make_shared(root.path());
    let mut tmp = private_credential_tmp(root.path())
        .unwrap_or_else(|e| panic!("create and secure empty credential staging file: {e}"));
    assert_eq!(tmp.as_file().metadata().unwrap().len(), 0);
    assert_private_file(tmp.path());
    use std::io::{Read, Seek, SeekFrom, Write};
    tmp.write_all(b"test-only-placeholder")
        .expect("write staging file");
    tmp.as_file().sync_all().expect("sync staging file");
    tmp.seek(SeekFrom::Start(0)).expect("rewind staging file");
    let mut bytes = Vec::new();
    tmp.read_to_end(&mut bytes).expect("read staging file");
    assert_eq!(bytes, b"test-only-placeholder");
    let path = root.path().join("saved.txt");
    tmp.persist(&path).expect("persist secured staging file");
    assert_private_file(&path);
}

#[test]
fn shared_private_helper_windows_acl_leaves_existing_directories_unchanged() {
    let root = tempfile::tempdir().unwrap();
    make_shared(root.path());
    let before = actual_dacl(root.path());
    crate::adapters::login::private(root.path()).expect("private on existing shared directory");
    assert_eq!(actual_dacl(root.path()), before);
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
        save_private_secret(&path, "test-only-placeholder")
            .unwrap_or_else(|e| panic!("first wake secret save ({name}): {e}"));
        assert_private_file(&path);
        // Replacing a preexisting broad file must also result in a private ACL.
        make_shared(&path);
        save_private_secret(&path, "replacement-placeholder")
            .unwrap_or_else(|e| panic!("replace broad wake secret ({name}): {e}"));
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
    assert!(
        commit_connection(&path, &c, std::slice::from_ref(&hub), &hub, false)
            .unwrap_or_else(|e| panic!("first Team connection commit in existing shared directory: {e}"))
            .is_none()
    );
    assert_private_file(&path);
    assert_private_acl(&dir, "(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)");
    let rejoined = Connection {
        token: "same-hub-rejoin-placeholder".into(),
        ..c.clone()
    };
    assert!(commit_connection(
        &path,
        &rejoined,
        std::slice::from_ref(&hub),
        &hub,
        false
    )
    .unwrap_or_else(|e| panic!("same-hub rejoin after first connection: {e}"))
    .is_none());
    assert_private_file(&path);
    assert_eq!(
        fs::read(&path).unwrap(),
        serde_json::to_vec_pretty(&rejoined).unwrap()
    );
    // Preserve custom formatting and trailing newline byte-for-byte in backup.
    let mut exact_bytes = serde_json::to_vec(&rejoined).unwrap();
    exact_bytes.push(b'\n');
    fs::write(&path, &exact_bytes).unwrap();
    make_shared(&path);
    let replacement = Connection {
        url: "https://other-team.example.invalid".into(),
        token: "replacement-placeholder".into(),
        ..Default::default()
    };
    let replacement_hub = normalize_hub_url(&replacement.url).unwrap();
    let backup = commit_connection(
        &path,
        &replacement,
        std::slice::from_ref(&replacement_hub),
        &replacement_hub,
        true,
    )
    .unwrap_or_else(|e| panic!("replace Team connection and secure backup: {e}"))
    .expect("replacement must return backup path");
    assert_private_file(&path);
    assert_private_file(&backup);
    assert_eq!(fs::read(&backup).unwrap(), exact_bytes);
    assert_eq!(
        fs::read(&path).unwrap(),
        serde_json::to_vec_pretty(&replacement).unwrap()
    );
    assert_eq!(actual_dacl(root.path()), before);
}

#[test]
fn wake_secret_windows_acl_failure_saves_nothing() {
    let root = tempfile::tempdir().unwrap();
    // Keep directory read/delete/WRITE_DAC, but omit FILE_ADD_FILE so staging
    // creation fails deterministically for a normal, non-elevated owner.
    let no_create = "D:P(A;;0x170089;;;OW)(A;OICIIO;FRFWSD;;;OW)(A;OICI;FA;;;SY)";
    set_dacl(root.path(), no_create);
    let path = root.path().join("wake-secret-test.txt");
    let error = save_private_secret(&path, "must-never-be-saved").unwrap_err();
    assert!(
        error
            .to_string()
            .contains("create private credential staging file"),
        "expected staging-file creation failure, got: {error}"
    );
    assert!(!path.exists());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    make_shared(root.path());
    fs::write(&path, b"existing-placeholder").unwrap();
    set_dacl(root.path(), no_create);
    let error = save_private_secret(&path, "must-never-replace").unwrap_err();
    assert!(
        error
            .to_string()
            .contains("create private credential staging file"),
        "expected replacement staging-file creation failure, got: {error}"
    );
    assert_eq!(fs::read(&path).unwrap(), b"existing-placeholder");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    make_shared(root.path());
}

#[test]
fn saved_wake_secret_windows_acl_refuses_private_creation_under_restrictive_inheritance() {
    let root = tempfile::tempdir().unwrap();
    // Windows permits ordinary inherited file creation here, but refuses
    // creation with our explicit protected private DACL (Access denied).
    // Saving must fail closed rather than fall back to an inherited DACL.
    set_dacl(
        root.path(),
        "D:P(A;;FA;;;OW)(A;OICIIO;FRFWSD;;;OW)(A;OICI;FA;;;SY)",
    );
    let before = actual_dacl(root.path());
    let error = private_credential_tmp(root.path()).unwrap_err();
    assert!(
        error.to_string().contains("os error 5"),
        "expected private creation to be denied, got: {error}"
    );
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    let path = root.path().join("wake-secret-test.txt");
    for preexisting in [false, true] {
        let file_acl = if preexisting {
            // Ordinary creation succeeds with this parent's inherited rights.
            fs::write(&path, b"existing-placeholder\n").unwrap();
            Some(actual_dacl(&path))
        } else {
            None
        };
        let error = save_private_secret(&path, "must-never-be-saved").unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("create private credential staging file")
                && message.contains("os error 5"),
            "expected private staging creation to be denied, got: {error}"
        );
        if let Some(file_acl) = file_acl {
            assert_eq!(fs::read(&path).unwrap(), b"existing-placeholder\n");
            assert_eq!(actual_dacl(&path), file_acl, "existing file ACL changed");
        } else {
            assert!(!path.exists(), "failed save must not create the secret file");
        }
        assert_eq!(
            fs::read_dir(root.path()).unwrap().count(),
            usize::from(preexisting),
            "failed save must not leave staging files"
        );
        assert_eq!(actual_dacl(root.path()), before, "parent ACL changed");
    }
}

#[test]
fn credential_windows_acl_reports_set_security_info_failure() {
    let root = tempfile::tempdir().unwrap();
    set_dacl(
        root.path(),
        "D:P(A;;FA;;;OW)(A;OICIIO;FRFWSD;;;OW)(A;OICI;FA;;;SY)",
    );
    let tmp = tempfile::NamedTempFile::new_in(root.path()).expect("create ordinary read/write tempfile");
    let error = crate::adapters::login::private_windows_handle(tmp.as_file(), false)
        .expect_err("read/write handle must not allow changing the DACL");
    assert!(
        error.to_string().contains("SetSecurityInfo"),
        "native failure context: {error}"
    );
    assert_eq!(tmp.as_file().metadata().unwrap().len(), 0);
}
