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

impl Asset {
    fn valid(&self, path: &Path) -> bool {
        let Ok(mut file) = File::open(path) else {
            return false;
        };
        if !file.metadata().is_ok_and(|m| m.len() == self.size) {
            return false;
        }
        let mut hash = Sha256::new();
        io::copy(&mut file, &mut hash).is_ok() && hex::encode(hash.finalize()) == self.hash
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
                |start, end| {
                    let response = client
                        .get(self.url)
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
                },
                update,
            );
            if result.is_ok() {
                return Ok(path);
            }
        }
        Err("voice download or verification failed")
    }
}

pub(super) fn prepare(
    dir: &Path,
    allowed: impl Fn() -> bool,
    progress: impl Fn(String),
) -> Result<super::kokoro::Engine, &'static str> {
    let library = if cfg!(windows) {
        DLL.ensure(dir, &allowed, &progress)?
    } else {
        std::env::var_os("OSMINIAI_ORT_DYLIB")
            .ok_or("system default")
            .map(PathBuf::from)?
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
