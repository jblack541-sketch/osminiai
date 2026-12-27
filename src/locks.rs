//! Cooperative leases outside the workspace. Hold a shared OS lock through
//! each mutation so a competing process cannot acquire mid-write.
use crate::{host, vfs::Vfs, Kernel, OsMiniError as E, Result};
use fd_lock::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Serialize, Deserialize)]
struct Lease {
    owner: String,
    path: Option<String>,
    expires_at_ms: u64,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn overlaps(a: Option<&str>, b: Option<&str>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return true;
    };
    // Use one conservative comparison even on case-sensitive hosts.
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    Path::new(&a).starts_with(&b) || Path::new(&b).starts_with(&a)
}

impl Vfs {
    fn sidecar(&self, name: &str) -> Result<PathBuf> {
        host::checked(
            &self.workspace().parent().unwrap().canonicalize()?,
            Path::new(name),
        )
    }
    pub(crate) fn lease_gate(&self) -> Result<RwLock<File>> {
        let file = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.sidecar("leases.guard")?)?;
        Ok(RwLock::new(file))
    }
    fn leases(&self) -> Result<Vec<Lease>> {
        let mut items: Vec<Lease> = match fs::read(self.sidecar("leases.json")?) {
            Ok(data) => serde_json::from_slice(&data)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
            Err(e) => return Err(e.into()),
        };
        let time = now();
        items.retain(|l| l.expires_at_ms > time);
        Ok(items)
    }
    fn lock_path(&self, path: &str) -> Result<String> {
        let rel = crate::vfs::sanitize_rel(path)?;
        let text = rel
            .iter()
            .map(|part| part.to_str().unwrap())
            .collect::<Vec<_>>()
            .join("/");
        crate::transfer::validate(&text)?;
        if crate::mounts::MountTable::is_mount_path(&text) {
            return Err(E::Invalid("workspace only".into()));
        }
        let file = host::checked(&self.sidecar("workspace")?, Path::new(&text))?;
        crate::transfer::reject_hardlinks(&file)?;
        Ok(text)
    }
    pub(crate) fn check_leases(&self, path: Option<&str>, owner: Option<&str>) -> Result<()> {
        let leases = self.leases()?;
        if leases.is_empty() {
            return Ok(());
        }
        let path = path.map(|p| self.lock_path(p)).transpose()?;
        if leases.iter().any(|l| {
            Some(l.owner.as_str()) != owner && overlaps(path.as_deref(), l.path.as_deref())
        }) {
            return Err(E::Conflict("workspace or file locked".into()));
        }
        Ok(())
    }
}

pub(crate) fn invoke(k: &Kernel, session: &str, name: &str, args: &Value) -> Result<Value> {
    let s = k.session(session)?;
    if !s.caps.vfs_write {
        return Err(E::Permission("vfs_write required".into()));
    }
    let v = s.vfs;
    let mut gate = v.lease_gate()?;
    let _exclusive = gate.write()?;
    let mut leases = v.leases()?;
    if name == "lock_list" {
        return Ok(json!({"locks":leases}));
    }
    let owner = args["owner"]
        .as_str()
        .filter(|o| !o.trim().is_empty() && o.len() <= 128)
        .ok_or_else(|| E::Invalid("owner required (1-128 bytes)".into()))?;
    let path = args
        .get("path")
        .map(|p| {
            v.lock_path(
                p.as_str()
                    .ok_or_else(|| E::Invalid("invalid path".into()))?,
            )
        })
        .transpose()?;
    let same = |l: &Lease| l.owner == owner && l.path == path;
    let result = if name == "lock_release" {
        let index = leases
            .iter()
            .position(same)
            .ok_or_else(|| E::Conflict("no matching lock for owner".into()))?;
        leases.remove(index);
        json!({"released":true})
    } else {
        let ttl = args
            .get("ttl_secs")
            .map_or(Some(300), Value::as_u64)
            .filter(|t| (1..=86400).contains(t))
            .ok_or_else(|| E::Invalid("ttl_secs must be 1..86400".into()))?;
        if leases
            .iter()
            .any(|l| l.owner != owner && overlaps(path.as_deref(), l.path.as_deref()))
        {
            return Err(E::Conflict("workspace or file locked".into()));
        }
        leases.retain(|l| !same(l));
        if leases.len() >= 1024 {
            return Err(E::Limit("too many locks".into()));
        }
        leases.push(Lease {
            owner: owner.into(),
            path,
            expires_at_ms: now() + ttl * 1000,
        });
        json!(leases.last())
    };
    host::save(&v.sidecar("leases.json")?, &leases)?;
    Ok(result)
}
