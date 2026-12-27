//! Values never enter host.json or the host settings response.
use crate::{host, OsMiniError as E, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::Path, sync::Arc};

#[derive(Serialize, Deserialize)]
struct Entry {
    kind: String,
    target: String,
    key: String,
    value: String,
}
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Store(BTreeMap<String, Entry>);

pub(crate) fn update(
    home: &Path,
    name: String,
    setting: Option<(String, String, String, String)>,
) -> Result<Value> {
    let mut store = Store::load(home)?;
    let invalid = || E::Invalid("invalid secret name, target, key or value".into());
    host::name(&name)?;
    if let Some((kind, mut target, key, value)) = setting {
        if value.is_empty() || value.len() > 4096 || value.contains(['\0', '\r', '\n']) {
            return Err(invalid());
        }
        match kind.as_str() {
            "wake" if matches!(key.as_str(), "url" | "auth") => {}
            "env" => {
                target = host::name(&target)?;
                if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                    return Err(invalid());
                }
            }
            "header" => {
                let url = reqwest::Url::parse(&target).map_err(|_| invalid())?;
                if !matches!(url.scheme(), "http" | "https")
                    || url.path() != "/"
                    || url.query().is_some()
                    || url.fragment().is_some()
                    || !url.username().is_empty()
                    || url.password().is_some()
                {
                    return Err(invalid());
                }
                target = url.origin().ascii_serialization();
                reqwest::header::HeaderName::from_bytes(key.as_bytes()).map_err(|_| invalid())?;
                reqwest::header::HeaderValue::from_str(&value).map_err(|_| invalid())?;
                if matches!(
                    key.to_ascii_lowercase().as_str(),
                    "host" | "content-length" | "transfer-encoding" | "connection"
                ) {
                    return Err(invalid());
                }
            }
            _ => return Err(invalid()),
        }
        store.0.insert(
            name,
            Entry {
                kind,
                target,
                key,
                value,
            },
        );
    } else {
        store.0.remove(&name);
    }
    let dir = host::checked(&home.canonicalize()?, Path::new("private-secrets"))?;
    crate::adapters::login::private(&dir)?;
    host::save(&dir.join("store.json"), &store)?;
    Ok(json!({"secrets":store.names()}))
}

impl Store {
    pub(crate) fn wake(&self, name: &str, bot: &str, key: &str) -> Option<&str> {
        self.0
            .get(name)
            .filter(|e| e.kind == "wake" && e.target == bot && e.key == key)
            .map(|e| e.value.as_str())
    }
    /// Also redact active access tokens. The added entries use names that the
    /// store never accepts, and this copy is never saved.
    pub(crate) fn with_tokens(mut self, tokens: impl IntoIterator<Item = Option<String>>) -> Self {
        for (i, value) in tokens.into_iter().flatten().enumerate() {
            if !value.is_empty() {
                let entry = Entry {
                    kind: "token".into(),
                    target: String::new(),
                    key: String::new(),
                    value,
                };
                self.0.insert(format!("\0token{i}"), entry);
            }
        }
        self
    }
    pub fn names(&self) -> Vec<&String> {
        self.0.keys().collect()
    }
    pub fn load(home: &Path) -> Result<Self> {
        if !home.join("private-secrets").try_exists()? {
            return Ok(Self::default());
        }
        let path = host::checked(
            &home.canonicalize()?,
            Path::new("private-secrets/store.json"),
        )?;
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        let invalid = || E::Policy("invalid secret store".into());
        let store: Self = serde_json::from_slice(&std::fs::read(path)?).map_err(|_| invalid())?;
        if store.0.values().any(|entry| entry.value.is_empty()) {
            return Err(invalid());
        }
        Ok(store)
    }
    pub fn bindings<'a>(
        &'a self,
        kind: &'a str,
        target: &'a str,
    ) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.0
            .values()
            .filter(move |e| e.kind == kind && e.target == target)
            .map(|e| (e.key.as_str(), e.value.as_str()))
    }
    pub fn clean(&self, v: &mut Value) {
        if self.0.is_empty() {
            return;
        }
        match v {
            Value::String(s) => *s = self.text(s),
            Value::Array(a) => {
                for item in a {
                    self.clean(item)
                }
            }
            Value::Object(o) => {
                for (k, mut item) in std::mem::take(o) {
                    self.clean(&mut item);
                    o.insert(self.text(&k), item);
                }
            }
            _ => {}
        }
    }
    pub fn text(&self, s: &str) -> String {
        if self.0.is_empty() {
            return s.to_owned();
        }
        String::from_utf8(self.filter(&mut s.as_bytes().to_vec(), true))
            .expect("UTF-8 replacements")
    }
    // Hold any suffix that might begin a secret until the next read.
    // Only filtered bytes reach the bounded ring, even during live polling.
    pub fn filter(&self, pending: &mut Vec<u8>, end: bool) -> Vec<u8> {
        if self.0.is_empty() {
            return std::mem::take(pending);
        }
        let mut i = 0;
        let mut out = Vec::new();
        while i < pending.len() {
            let tail = &pending[i..];
            if !end
                && self
                    .0
                    .values()
                    .any(|e| e.value.len() > tail.len() && e.value.as_bytes().starts_with(tail))
            {
                break;
            }
            if let Some(n) = self
                .0
                .values()
                .filter(|e| tail.starts_with(e.value.as_bytes()))
                .map(|e| e.value.len())
                .max()
            {
                out.extend_from_slice(b"[REDACTED]");
                i += n;
            } else {
                out.push(tail[0]);
                i += 1
            }
        }
        pending.drain(..i);
        out
    }
}

pub(crate) fn scrub(home: &Path, mut v: Value) -> Value {
    match Store::load(home) {
        Ok(s) => s.clean(&mut v),
        Err(_) => return Value::Null,
    }
    v
}
pub(crate) type Shared = Arc<Store>;
