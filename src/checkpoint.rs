//! Undo uses a private, byte-for-byte image. Git additionally gets a durable ref.
use crate::{host::checked, OsMiniError as E, Result};
use dunce::simplified;
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use uuid::Uuid;
use walkdir::WalkDir;

fn files(root: &Path) -> Result<BTreeSet<PathBuf>> {
    let mut out = BTreeSet::new();
    for e in WalkDir::new(root)
        .min_depth(1)
        .into_iter()
        .filter_entry(|e| !e.file_name().eq_ignore_ascii_case(".git"))
    {
        let e = e?;
        let rel = e.path().strip_prefix(root).unwrap();
        if e.file_type().is_symlink() {
            continue;
        }
        checked(root, rel)?;
        if e.file_type().is_file() {
            out.insert(rel.to_owned());
        }
    }
    Ok(out)
}
fn git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // no console window
    c.current_dir(simplified(dir))
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            if cfg!(windows) {
                "core.hooksPath=NUL"
            } else {
                "core.hooksPath=/dev/null"
            },
            "-c",
            "core.autocrlf=false",
        ]);
    #[cfg(windows)]
    for k in ["SystemRoot", "PATH", "TEMP"] {
        if let Some(v) = std::env::var_os(k) {
            c.env(k, v);
        }
    }
    c
}
fn run(c: &mut Command) -> Result<String> {
    let out = c.output()?;
    if !out.status.success() {
        return Err(E::Other(format!(
            "checkpoint failed: {}",
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    String::from_utf8(out.stdout).map_err(|_| E::Invalid("non UTF-8 git output".into()))
}
fn selected(root: &Path) -> Result<(bool, BTreeSet<PathBuf>)> {
    let repo = root.join(".git");
    if !repo.try_exists()? {
        return Ok((false, files(root)?));
    }
    if !repo.is_dir() || repo.canonicalize()? != repo {
        return Err(E::Invalid("expected a standalone git repository".into()));
    }
    let paths = run(git(root).args([
        "ls-files",
        "--cached",
        "--others",
        "--exclude-standard",
        "-z",
    ]))?;
    let mut out = BTreeSet::new();
    for s in paths.split_terminator('\0') {
        let rel = Path::new(s);
        let path = root.join(rel);
        if path.is_symlink() {
            continue;
        }
        if checked(root, rel)?.is_file() {
            out.insert(rel.to_owned());
        }
    }
    Ok((true, out))
}
fn git_ref(root: &Path, image: &Path, id: &str) -> Result<String> {
    // Use an isolated repository so add cannot invoke project filters or hooks.
    let repo = root.join(".git");
    let objects = checked(&repo, Path::new("objects"))?;
    let refs = checked(&repo, Path::new("refs/osminiai"))?;
    let tmp = tempfile::tempdir_in(image.parent().unwrap())?;
    run(git(image)
        .args(["init", "--bare", "--template="])
        .arg(simplified(tmp.path())))?;
    let cmd = || {
        let mut c = git(image);
        c.env("GIT_DIR", simplified(tmp.path()))
            .env("GIT_INDEX_FILE", simplified(&tmp.path().join("checkpoint-index")))
            .env("GIT_WORK_TREE", simplified(image))
            .env("GIT_OBJECT_DIRECTORY", simplified(&objects));
        for role in ["AUTHOR", "COMMITTER"] {
            c.env(format!("GIT_{role}_NAME"), "OSminiAI")
                .env(format!("GIT_{role}_EMAIL"), "checkpoint@localhost");
        }
        c
    };
    run(cmd().args(["add", "-f", "--all", "--", "."]))?;
    let tree = run(cmd().arg("write-tree"))?;
    let commit = run(cmd().args(["commit-tree", tree.trim(), "-m", "OSminiAI checkpoint"]))?;
    fs::create_dir_all(&refs)?;
    use std::io::Write;
    fs::File::create_new(refs.join(id))?.write_all(commit.as_bytes())?;
    Ok(format!("refs/osminiai/{id}"))
}
pub fn take(home: &Path, root: &Path) -> Result<String> {
    let (is_git, paths) = selected(root)?;
    let base = home.canonicalize()?.join("checkpoints");
    fs::create_dir_all(&base)?;
    let tmp = tempfile::tempdir_in(&base)?;
    let image = tmp.path().join("files");
    fs::create_dir(&image)?;
    let mut total = 0u64;
    for rel in paths {
        let src = checked(root, &rel)?;
        let len = src.metadata()?.len();
        if len > 32 * 1024 * 1024 || total + len > 256 * 1024 * 1024 {
            return Err(E::Limit(
                "checkpoint exceeds 32 MiB/file or 256 MiB total".into(),
            ));
        }
        let dest = image.join(rel);
        fs::create_dir_all(dest.parent().unwrap())?;
        total += fs::copy(src, dest)?;
    }
    let id = Uuid::new_v4().to_string();
    let reference = if is_git {
        Some(git_ref(root, &image, &id)?)
    } else {
        None
    };
    let meta = json!({"root":root,"id":id,"git":reference,"time":std::time::SystemTime::now(),"bytes":total});
    fs::write(tmp.path().join("meta.json"), serde_json::to_vec(&meta)?)?;
    fs::rename(tmp.path(), base.join(&id))?;
    Ok(id)
}
pub fn list(home: &Path) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    let dir = home.join("checkpoints");
    if dir.exists() {
        for item in fs::read_dir(dir)? {
            let item = item?;
            if Uuid::parse_str(&item.file_name().to_string_lossy()).is_ok() {
                out.push(serde_json::from_slice::<Value>(&fs::read(
                    item.path().join("meta.json"),
                )?)?);
            }
        }
    }
    out.sort_by_key(|v| std::cmp::Reverse(v["time"]["secs_since_epoch"].as_u64()));
    Ok(out)
}
fn move_aside(src: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest.parent().unwrap())?;
    match fs::rename(src, dest) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            let mut output = fs::File::create_new(dest)?;
            std::io::copy(&mut fs::File::open(src)?, &mut output)?;
            output.sync_all()?;
            fs::remove_file(src)?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}
pub fn undo(home: &Path, root: &Path, id: &str) -> Result<Value> {
    let uuid = Uuid::parse_str(id).map_err(|_| E::Invalid("checkpoint id".into()))?;
    let dir = home.join("checkpoints").join(uuid.to_string());
    let meta: Value = serde_json::from_slice(&fs::read(dir.join("meta.json"))?)?;
    let (git, current) = selected(root)?;
    if meta["root"] != json!(root) || meta["git"].is_string() != git {
        return Err(E::Policy("checkpoint project mismatch".into()));
    }
    let image = dir.join("files").canonicalize()?;
    let mut restore = files(&image)?;
    let trash = home.join("trash").join(Uuid::new_v4().to_string());
    // Leave unchanged files in place, including their inode and timestamps.
    let mut unchanged = BTreeSet::new();
    for rel in current.intersection(&restore) {
        let src = checked(root, rel)?;
        let saved = image.join(rel);
        let now = src.metadata()?;
        let old = saved.metadata()?;
        if now.len() == old.len()
            && now.permissions() == old.permissions()
            && fs::read(src)? == fs::read(saved)?
        {
            unchanged.insert(rel.clone());
        }
    }
    restore.retain(|p| !unchanged.contains(p));
    // Include paths that became ignored since the snapshot if restoring over them.
    for rel in current.union(&restore).filter(|p| !unchanged.contains(*p)) {
        let src = checked(root, rel)?;
        if src.is_file() {
            move_aside(&src, &trash.join(rel))?;
        }
    }
    for rel in restore {
        let dest = checked(root, &rel)?;
        if dest.is_dir() {
            fs::remove_dir(&dest)?
        }
        fs::create_dir_all(dest.parent().unwrap())?;
        let mut output = fs::File::create_new(dest)?;
        let mut src = fs::File::open(image.join(rel))?;
        std::io::copy(&mut src, &mut output)?;
        output.set_permissions(src.metadata()?.permissions())?;
    }
    Ok(json!({"restored":id,"trash":trash}))
}
