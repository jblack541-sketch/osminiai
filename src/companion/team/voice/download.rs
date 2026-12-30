use flate2::read::DeflateDecoder;
use reqwest::{
    blocking::Client,
    header::{CONTENT_RANGE, RANGE},
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

struct Asset {
    name: &'static str,
    url: &'static str,
    size: u64,
    hash: &'static str,
    // Raw deflate stream inside the Windows distribution ZIP.
    member: Option<(u64, u64)>,
}
const MODEL: Asset = Asset {
    name: "kokoro-v1.0.int8.onnx",
    url: "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/kokoro-v1.0.int8.onnx",
    size: 92361271,
    hash: "6e742170d309016e5891a994e1ce1559c702a2ccd0075e67ef7157974f6406cb",
    member: None,
};
const DLL: Asset = Asset {
    name: "onnxruntime.dll",
    url: "https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/onnxruntime-win-x64-1.32.0.zip",
    size: 20602168,
    hash: "348c3d29d6995eee37e3451825eaddb7ea7400be3afda6ca2286b12bc775f042",
    member: Some((237627, 7019906)),
};

#[cfg(any(target_os = "linux", test))]
struct LinuxArchive {
    name: &'static str,
    url: &'static str,
    size: u64,
    hash: &'static str,
    member: &'static str,
}

#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
const LINUX_ORT_X86_64: LinuxArchive = LinuxArchive {
    name: "libonnxruntime.so",
    url: "https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/onnxruntime-linux-x64-1.32.0.tgz",
    size: 13425244,
    hash: "bb169b7e374731730d2ae406fb39de7be4b315f413a9132efe896261c31bb503",
    member: "onnxruntime-linux-x64-1.32.0/lib/libonnxruntime.so.1.32.0",
};

#[cfg(any(all(target_os = "linux", target_arch = "aarch64"), test))]
const LINUX_ORT_AARCH64: LinuxArchive = LinuxArchive {
    name: "libonnxruntime.so",
    url: "https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/onnxruntime-linux-aarch64-1.32.0.tgz",
    size: 11167120,
    hash: "81a46251dd90da4122f4b9ceb4433f836fbc79ee1eddffca7c09033af81a1939",
    member: "onnxruntime-linux-aarch64-1.32.0/lib/libonnxruntime.so.1.32.0",
};

#[cfg(target_os = "linux")]
fn linux_runtime_archive() -> Option<&'static LinuxArchive> {
    #[cfg(target_arch = "x86_64")]
    {
        Some(&LINUX_ORT_X86_64)
    }
    #[cfg(target_arch = "aarch64")]
    {
        Some(&LINUX_ORT_AARCH64)
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        None
    }
}

fn verify_sha256(path: &Path, expected_size: u64, expected_hash: &str) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    if !file.metadata().is_ok_and(|m| m.len() == expected_size) {
        return false;
    }
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash).is_ok() && hex::encode(hash.finalize()) == expected_hash
}

fn fetch_range(client: &Client, url: &str, start: u64, end: u64) -> io::Result<Box<dyn Read>> {
    let response = client
        .get(url)
        .header(RANGE, format!("bytes={start}-{end}"))
        .send()
        .map_err(io::Error::other)?;
    let partial = response.status() == 206
        && response.headers().get(CONTENT_RANGE).is_some_and(|v| {
            v.as_bytes()
                .starts_with(format!("bytes {start}-{end}/").as_bytes())
        });
    if !(partial || start == 0 && response.status() == 200) {
        return Err(io::Error::other("range unsupported"));
    }
    Ok(Box::new(response))
}

#[cfg(any(target_os = "linux", test))]
fn is_valid_elf(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    if !file.metadata().is_ok_and(|m| m.is_file() && m.len() >= 4) {
        return false;
    }
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).is_ok() && &magic == b"\x7fELF"
}

#[cfg(any(target_os = "linux", test))]
fn extract_elf_from_tgz(
    archive_path: &Path,
    member: &str,
    dir: &Path,
    dest: &Path,
) -> io::Result<()> {
    use flate2::read::GzDecoder;
    use tar::Archive;

    let file = File::open(archive_path)?;
    let decoder = GzDecoder::new(file);
    let mut archive = Archive::new(decoder);
    let expected = Path::new(member);

    for entry_res in archive.entries()? {
        let mut entry = entry_res?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let matches = {
            let entry_path = entry.path()?;
            let raw_path: &Path = &entry_path;
            let normalized = raw_path.strip_prefix("./").unwrap_or(raw_path);
            normalized == expected
        };
        if !matches {
            continue;
        }
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        let written = io::copy(&mut entry, &mut tmp)?;
        tmp.flush()?;
        if written < 4 || !is_valid_elf(tmp.path()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "extracted runtime library is empty or not a valid ELF binary",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o755))?;
        }
        tmp.persist(dest).map_err(|e| e.error)?;
        return Ok(());
    }

    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "runtime library member not found in archive",
    ))
}

#[cfg(any(target_os = "linux", test))]
impl LinuxArchive {
    fn install(
        &self,
        dir: &Path,
        fetch: impl FnOnce(u64, u64) -> io::Result<Box<dyn Read>>,
        progress: impl Fn(u64),
    ) -> io::Result<()> {
        let part = dir.join(format!("{}.tgz.part", self.name));
        let dest = dir.join(self.name);
        let total = self.size;
        if total == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // Never resume through a link or truncate a file belonging to another download.
        if fs::symlink_metadata(&part).is_ok_and(|m| !m.is_file()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut file = OpenOptions::new().append(true).create(true).open(&part)?;
        let mut offset = file.metadata()?.len();
        if offset > total {
            drop(file);
            fs::remove_file(part)?;
            return Err(io::ErrorKind::InvalidData.into());
        }
        if offset < total {
            let mut reader = fetch(offset, total - 1)?;
            let mut buf = [0u8; 32768];
            while offset < total {
                let len = buf.len().min((total - offset) as usize);
                let n = reader.read(&mut buf[..len])?;
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                file.write_all(&buf[..n])?;
                offset += n as u64;
                progress(offset * 100 / total);
            }
        }
        drop(file);
        if !verify_sha256(&part, self.size, self.hash) {
            let _ = fs::remove_file(&part);
            return Err(io::ErrorKind::InvalidData.into());
        }
        let extracted = extract_elf_from_tgz(&part, self.member, dir, &dest);
        let _ = fs::remove_file(&part);
        extracted
    }

    #[cfg(target_os = "linux")]
    fn ensure(
        &self,
        dir: &Path,
        allowed: &impl Fn() -> bool,
        progress: &impl Fn(String),
    ) -> Result<PathBuf, &'static str> {
        let path = dir.join(self.name);
        if is_valid_elf(&path) {
            return Ok(path);
        }
        if !allowed() {
            return Err("voice files missing or invalid");
        }
        fs::create_dir_all(dir).map_err(|_| "cannot create voice directory")?;
        let client = Client::builder()
            .no_gzip()
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(|_| "HTTP client unavailable")?;
        for delay in [0, 1, 3, 9] {
            std::thread::sleep(Duration::from_secs(delay));
            if !allowed() {
                return Err("download paused");
            }
            let update =
                |pct| progress(format!("Downloading Mini's voice… {pct}% ({})", self.name));
            update(0);
            let result = self.install(
                dir,
                |start, end| fetch_range(&client, self.url, start, end),
                update,
            );
            if result.is_ok() {
                return Ok(path);
            }
        }
        Err("voice download or verification failed")
    }
}

impl Asset {
    fn valid(&self, path: &Path) -> bool {
        verify_sha256(path, self.size, self.hash)
    }
    fn install(
        &self,
        dir: &Path,
        fetch: impl FnOnce(u64, u64) -> io::Result<Box<dyn Read>>,
        progress: impl Fn(u64),
    ) -> io::Result<()> {
        let part = dir.join(format!("{}.part", self.name));
        let dest = dir.join(self.name);
        let (base, total) = self.member.unwrap_or((0, self.size));
        // Never resume through a link or truncate a file belonging to another download.
        if fs::symlink_metadata(&part).is_ok_and(|m| !m.is_file()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut file = OpenOptions::new().append(true).create(true).open(&part)?;
        let mut offset = file.metadata()?.len();
        if offset > total {
            drop(file);
            fs::remove_file(part)?;
            return Err(io::ErrorKind::InvalidData.into());
        }
        if offset < total {
            let mut reader = fetch(base + offset, base + total - 1)?;
            let mut buf = [0; 32768];
            while offset < total {
                let len = buf.len().min((total - offset) as usize);
                let n = reader.read(&mut buf[..len])?;
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                file.write_all(&buf[..n])?;
                offset += n as u64;
                progress(offset * 100 / total);
            }
        }
        drop(file);
        if self.member.is_some() {
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            let mut stream = DeflateDecoder::new(File::open(&part)?).take(self.size + 1);
            if io::copy(&mut stream, &mut tmp).is_ok() && self.valid(tmp.path()) {
                tmp.persist(dest)?;
                let _ = fs::remove_file(part);
                return Ok(());
            }
        } else if self.valid(&part) {
            return fs::rename(part, dest);
        }
        fs::remove_file(part)?;
        Err(io::ErrorKind::InvalidData.into())
    }
    fn ensure(
        &self,
        dir: &Path,
        allowed: &impl Fn() -> bool,
        progress: &impl Fn(String),
    ) -> Result<PathBuf, &'static str> {
        let path = dir.join(self.name);
        if self.valid(&path) {
            return Ok(path);
        }
        if !allowed() {
            return Err("voice files missing or invalid");
        }
        fs::create_dir_all(dir).map_err(|_| "cannot create voice directory")?;
        let client = Client::builder()
            .no_gzip()
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(|_| "HTTP client unavailable")?;
        for delay in [0, 1, 3, 9] {
            std::thread::sleep(Duration::from_secs(delay));
            if !allowed() {
                return Err("download paused");
            }
            let update =
                |pct| progress(format!("Downloading Mini's voice… {pct}% ({})", self.name));
            update(0);
            let result = self.install(
                dir,
                |start, end| fetch_range(&client, self.url, start, end),
                update,
            );
            if result.is_ok() {
                return Ok(path);
            }
        }
        Err("voice download or verification failed")
    }
}

fn explicit_env_dylib() -> Option<PathBuf> {
    std::env::var_os("OSMINIAI_ORT_DYLIB")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_file())
}

fn resolve_runtime_library_path(dir: &Path, env_dylib: Option<&Path>) -> Option<PathBuf> {
    if cfg!(windows) {
        let p = dir.join("onnxruntime.dll");
        return p.is_file().then_some(p);
    }
    if let Some(p) = env_dylib.filter(|p| !p.as_os_str().is_empty() && p.is_file()) {
        return Some(p.to_path_buf());
    }
    if cfg!(target_os = "linux") {
        let p = dir.join("libonnxruntime.so");
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

pub(crate) fn runtime_library_path(dir: &Path) -> Option<PathBuf> {
    let env_dylib = std::env::var_os("OSMINIAI_ORT_DYLIB").map(PathBuf::from);
    resolve_runtime_library_path(dir, env_dylib.as_deref())
}

pub(crate) fn auto_runtime_supported() -> bool {
    cfg!(windows)
        || cfg!(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))
}

pub(super) fn prepare(
    dir: &Path,
    allowed: impl Fn() -> bool,
    progress: impl Fn(String),
) -> Result<super::kokoro::Engine, &'static str> {
    let library = if cfg!(windows) {
        DLL.ensure(dir, &allowed, &progress)?
    } else {
        #[cfg(target_os = "linux")]
        {
            if let Some(path) = explicit_env_dylib() {
                path
            } else if let Some(archive) = linux_runtime_archive() {
                archive.ensure(dir, &allowed, &progress)?
            } else if let Some(path) = runtime_library_path(dir) {
                path
            } else {
                return Err("system default");
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            explicit_env_dylib().ok_or("system default")?
        }
    };
    let model = MODEL.ensure(dir, &allowed, &progress)?;
    progress("Loading Mini's voice…".into());
    super::kokoro::Engine::load(&model, &library)
}

#[test]
fn resume_and_verify() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(MODEL.name);
    let part = dir.path().join(format!("{}.part", MODEL.name));
    let asset = Asset {
        size: 3,
        hash: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ..MODEL
    };
    let send = |bytes: &'static [u8]| {
        asset.install(
            dir.path(),
            |start, end| {
                assert_eq!((start, end), ((3 - bytes.len()) as u64, 2));
                Ok(Box::new(bytes))
            },
            |_| {},
        )
    };
    fs::write(&path, b"old").unwrap();
    assert!(send(b"bad").is_err());
    assert!(!part.exists());
    assert_eq!(fs::read(&path).unwrap(), b"old");
    assert!(asset
        .install(dir.path(), |_, _| Ok(Box::new(&b"a"[..])), |_| {})
        .is_err());
    assert!(!asset.valid(&part));
    send(b"bc").unwrap();
    assert!(asset.valid(&path));
}

#[test]
fn resume_inside_zip_member() {
    use flate2::{write::DeflateEncoder, Compression};
    let dir = tempfile::tempdir().unwrap();
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(b"abc").unwrap();
    let compressed = encoder.finish().unwrap();
    let asset = Asset {
        size: 3,
        hash: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        member: Some((123, compressed.len() as u64)),
        ..DLL
    };
    fs::write(dir.path().join("onnxruntime.dll.part"), &compressed[..2]).unwrap();
    asset
        .install(
            dir.path(),
            |start, end| {
                assert_eq!((start, end), (125, 122 + compressed.len() as u64));
                Ok(Box::new(io::Cursor::new(compressed[2..].to_vec())))
            },
            |_| {},
        )
        .unwrap();
    assert!(asset.valid(&dir.path().join(DLL.name)));
}

#[test]
fn linux_pinned_assets_metadata() {
    assert_eq!(LINUX_ORT_X86_64.name, "libonnxruntime.so");
    assert_eq!(
        LINUX_ORT_X86_64.url,
        "https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/onnxruntime-linux-x64-1.32.0.tgz"
    );
    assert_eq!(LINUX_ORT_X86_64.size, 13425244);
    assert_eq!(
        LINUX_ORT_X86_64.hash,
        "bb169b7e374731730d2ae406fb39de7be4b315f413a9132efe896261c31bb503"
    );
    assert_eq!(
        LINUX_ORT_X86_64.member,
        "onnxruntime-linux-x64-1.32.0/lib/libonnxruntime.so.1.32.0"
    );

    assert_eq!(LINUX_ORT_AARCH64.name, "libonnxruntime.so");
    assert_eq!(
        LINUX_ORT_AARCH64.url,
        "https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/onnxruntime-linux-aarch64-1.32.0.tgz"
    );
    assert_eq!(LINUX_ORT_AARCH64.size, 11167120);
    assert_eq!(
        LINUX_ORT_AARCH64.hash,
        "81a46251dd90da4122f4b9ceb4433f836fbc79ee1eddffca7c09033af81a1939"
    );
    assert_eq!(
        LINUX_ORT_AARCH64.member,
        "onnxruntime-linux-aarch64-1.32.0/lib/libonnxruntime.so.1.32.0"
    );
}

#[test]
fn linux_runtime_discovery() {
    let dir = tempfile::tempdir().unwrap();
    let missing_env = dir.path().join("missing-ort.so");
    let explicit_env = dir.path().join("custom-ort.so");
    fs::write(&explicit_env, b"\x7fELFcustom").unwrap();

    assert_eq!(resolve_runtime_library_path(dir.path(), None), None);
    assert_eq!(
        resolve_runtime_library_path(dir.path(), Some(&missing_env)),
        None
    );

    #[cfg(target_os = "linux")]
    {
        let local_so = dir.path().join("libonnxruntime.so");
        assert_eq!(
            resolve_runtime_library_path(dir.path(), Some(&explicit_env)),
            Some(explicit_env.clone())
        );
        fs::write(&local_so, b"\x7fELFlocal").unwrap();
        assert_eq!(
            resolve_runtime_library_path(dir.path(), None),
            Some(local_so.clone())
        );
        assert_eq!(
            resolve_runtime_library_path(dir.path(), Some(&missing_env)),
            Some(local_so.clone())
        );
        assert_eq!(
            resolve_runtime_library_path(dir.path(), Some(Path::new(""))),
            Some(local_so.clone())
        );
        assert_eq!(
            resolve_runtime_library_path(dir.path(), Some(&explicit_env)),
            Some(explicit_env)
        );
        if std::env::var_os("OSMINIAI_ORT_DYLIB").is_none() {
            assert_eq!(runtime_library_path(dir.path()), Some(local_so));
        }
    }

    #[cfg(windows)]
    {
        let dll = dir.path().join("onnxruntime.dll");
        fs::write(&dll, b"MZfake").unwrap();
        assert_eq!(
            resolve_runtime_library_path(dir.path(), Some(&explicit_env)),
            Some(dll)
        );
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    {
        fs::write(dir.path().join("libonnxruntime.so"), b"\x7fELFlocal").unwrap();
        assert_eq!(resolve_runtime_library_path(dir.path(), None), None);
        assert_eq!(
            resolve_runtime_library_path(dir.path(), Some(&explicit_env)),
            Some(explicit_env)
        );
    }
}

#[cfg(test)]
fn build_test_tgz(entries: &[(&str, &[u8])]) -> Vec<u8> {
    use flate2::{write::GzEncoder, Compression};
    let enc = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = tar::Builder::new(enc);
    for (path, data) in entries {
        let mut hdr = tar::Header::new_gnu();
        hdr.set_entry_type(tar::EntryType::Regular);
        hdr.set_size(data.len() as u64);
        hdr.set_mode(0o755);
        hdr.set_cksum();
        builder.append_data(&mut hdr, *path, *data).unwrap();
    }
    let enc = builder.into_inner().unwrap();
    enc.finish().unwrap()
}

#[test]
fn extract_linux_runtime_from_tgz_and_resume() {
    let dir = tempfile::tempdir().unwrap();
    let elf_payload = b"\x7fELF\x02\x01\x01\x00fake-onnxruntime-1.32.0";
    let member = LINUX_ORT_X86_64.member;
    let tgz = build_test_tgz(&[
        ("onnxruntime-linux-x64-1.32.0/LICENSE", b"MIT License"),
        (member, elf_payload),
    ]);
    let good_hash: &'static str = Box::leak(hex::encode(Sha256::digest(&tgz)).into_boxed_str());

    // 1. Checksum mismatch is rejected and removes .tgz.part without touching dest.
    let bad_asset = LinuxArchive {
        size: tgz.len() as u64,
        hash: "0000000000000000000000000000000000000000000000000000000000000000",
        ..LINUX_ORT_X86_64
    };
    let dest = dir.path().join(bad_asset.name);
    let part = dir.path().join(format!("{}.tgz.part", bad_asset.name));
    assert!(bad_asset
        .install(
            dir.path(),
            |start, end| {
                assert_eq!((start, end), (0, tgz.len() as u64 - 1));
                Ok(Box::new(io::Cursor::new(tgz.clone())))
            },
            |_| {},
        )
        .is_err());
    assert!(!part.exists());
    assert!(!dest.exists());

    // 2. Partial download resumes, verifies SHA-256, extracts ELF atomically, and cleans up .part.
    let good_asset = LinuxArchive {
        size: tgz.len() as u64,
        hash: good_hash,
        ..LINUX_ORT_X86_64
    };
    let split = 16.min(tgz.len() - 1);
    fs::write(&part, &tgz[..split]).unwrap();
    good_asset
        .install(
            dir.path(),
            |start, end| {
                assert_eq!((start, end), (split as u64, tgz.len() as u64 - 1));
                Ok(Box::new(io::Cursor::new(tgz[split..].to_vec())))
            },
            |_| {},
        )
        .unwrap();
    assert!(!part.exists());
    assert!(is_valid_elf(&dest));
    assert_eq!(fs::read(&dest).unwrap(), elf_payload);

    // 3. Non-ELF payload inside a checksum-valid archive is rejected.
    let non_elf_dir = tempfile::tempdir().unwrap();
    let non_elf_tgz = build_test_tgz(&[(member, b"NOT_AN_ELF_BINARY")]);
    let non_elf_hash: &'static str =
        Box::leak(hex::encode(Sha256::digest(&non_elf_tgz)).into_boxed_str());
    let non_elf_asset = LinuxArchive {
        size: non_elf_tgz.len() as u64,
        hash: non_elf_hash,
        ..LINUX_ORT_X86_64
    };
    assert!(non_elf_asset
        .install(
            non_elf_dir.path(),
            |_, _| Ok(Box::new(io::Cursor::new(non_elf_tgz.clone()))),
            |_| {},
        )
        .is_err());
    assert!(!non_elf_dir.path().join(non_elf_asset.name).exists());

    // 4. Archive missing the expected member is rejected.
    let missing_dir = tempfile::tempdir().unwrap();
    let missing_tgz = build_test_tgz(&[("onnxruntime-linux-x64-1.32.0/README.md", b"hi")]);
    let missing_hash: &'static str =
        Box::leak(hex::encode(Sha256::digest(&missing_tgz)).into_boxed_str());
    let missing_asset = LinuxArchive {
        size: missing_tgz.len() as u64,
        hash: missing_hash,
        ..LINUX_ORT_X86_64
    };
    assert!(missing_asset
        .install(
            missing_dir.path(),
            |_, _| Ok(Box::new(io::Cursor::new(missing_tgz.clone()))),
            |_| {},
        )
        .is_err());
    assert!(!missing_dir.path().join(missing_asset.name).exists());
}
