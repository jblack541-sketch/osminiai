use crate::error::{OsMiniError, Result};
use parking_lot::{Mutex, RwLock};
use redb::{Database, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

const TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("memory");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub namespace: String,
    pub key: String,
    pub value: Value,
    pub tags: Vec<String>,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub expires_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BusEvent {
    pub topic: String,
    pub payload: Value,
    pub timestamp_ms: u64,
    pub source: Option<String>,
}

#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<BusEvent>,
}

impl EventBus {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(1024);
        Self { tx }
    }

    pub fn publish(&self, event: BusEvent) {
        let _ = self.tx.send(event);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<BusEvent> {
        self.tx.subscribe()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

enum Persist {
    Memory,
    Disk {
        path: PathBuf,
        db: Mutex<Option<Database>>,
    },
}

pub struct MemoryStore {
    entries: RwLock<HashMap<String, MemoryEntry>>,
    persist: Persist,
    pub bus: EventBus,
}

impl MemoryStore {
    pub fn open(path: Option<&Path>) -> Result<Self> {
        let persist = match path {
            Some(path) => {
                // Open lazily if the database file does not exist yet so short-lived
                // CLI commands that never touch memory avoid creating/fsyncing redb.
                let db = if path.exists() {
                    Some(Database::create(path).map_err(|e| OsMiniError::Other(e.to_string()))?)
                } else {
                    None
                };
                Persist::Disk {
                    path: path.to_path_buf(),
                    db: Mutex::new(db),
                }
            }
            None => Persist::Memory,
        };
        let store = Self {
            entries: RwLock::new(HashMap::new()),
            persist,
            bus: EventBus::new(),
        };
        store.load()?;
        Ok(store)
    }

    pub fn set(
        &self,
        namespace: &str,
        key: &str,
        value: Value,
        tags: Vec<String>,
        ttl_ms: Option<u64>,
    ) -> Result<MemoryEntry> {
        let now = now_ms();
        let expires_ms = ttl_ms.map(|ttl| now.saturating_add(ttl));
        let id = composite(namespace, key);
        let mut map = self.entries.write();
        let created_ms = map.get(&id).map(|e| e.created_ms).unwrap_or(now);
        let entry = MemoryEntry {
            namespace: namespace.to_string(),
            key: key.to_string(),
            value,
            tags,
            created_ms,
            updated_ms: now,
            expires_ms,
        };
        map.insert(id.clone(), entry.clone());
        drop(map);
        self.persist_entry(&id, &entry)?;
        self.bus.publish(BusEvent {
            topic: format!("memory.{namespace}"),
            payload: serde_json::json!({"op":"set","key": key, "entry": entry}),
            timestamp_ms: now,
            source: None,
        });
        Ok(entry)
    }

    pub fn get(&self, namespace: &str, key: &str) -> Result<MemoryEntry> {
        self.expire_if_needed(namespace, key)?;
        self.entries
            .read()
            .get(&composite(namespace, key))
            .cloned()
            .ok_or_else(|| OsMiniError::NotFound(format!("{namespace}/{key}")))
    }

    pub fn delete(&self, namespace: &str, key: &str) -> Result<bool> {
        let id = composite(namespace, key);
        let removed = self.entries.write().remove(&id).is_some();
        if removed {
            self.delete_persisted(&id)?;
            self.bus.publish(BusEvent {
                topic: format!("memory.{namespace}"),
                payload: serde_json::json!({"op":"delete","key": key}),
                timestamp_ms: now_ms(),
                source: None,
            });
        }
        Ok(removed)
    }

    pub fn search(
        &self,
        namespace: Option<&str>,
        query: Option<&str>,
        tag: Option<&str>,
    ) -> Result<Vec<MemoryEntry>> {
        self.expire_all()?;
        let map = self.entries.read();
        let mut out: Vec<MemoryEntry> = map
            .values()
            .filter(|e| namespace.map(|n| e.namespace == n).unwrap_or(true))
            .filter(|e| tag.map(|t| e.tags.iter().any(|x| x == t)).unwrap_or(true))
            .filter(|e| {
                query
                    .map(|q| {
                        e.key.contains(q)
                            || e.value.to_string().contains(q)
                            || e.tags.iter().any(|t| t.contains(q))
                    })
                    .unwrap_or(true)
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| a.namespace.cmp(&b.namespace).then(a.key.cmp(&b.key)));
        Ok(out)
    }

    pub fn publish(&self, topic: &str, payload: Value, source: Option<String>) -> BusEvent {
        let event = BusEvent {
            topic: topic.to_string(),
            payload,
            timestamp_ms: now_ms(),
            source,
        };
        self.bus.publish(event.clone());
        event
    }

    fn expire_if_needed(&self, namespace: &str, key: &str) -> Result<()> {
        let id = composite(namespace, key);
        let expired = {
            let map = self.entries.read();
            map.get(&id)
                .and_then(|e| e.expires_ms)
                .map(|exp| exp <= now_ms())
                .unwrap_or(false)
        };
        if expired {
            self.delete(namespace, key)?;
        }
        Ok(())
    }

    fn expire_all(&self) -> Result<()> {
        let now = now_ms();
        let expired: Vec<(String, String)> = self
            .entries
            .read()
            .values()
            .filter(|e| e.expires_ms.map(|exp| exp <= now).unwrap_or(false))
            .map(|e| (e.namespace.clone(), e.key.clone()))
            .collect();
        for (ns, key) in expired {
            self.delete(&ns, &key)?;
        }
        Ok(())
    }

    fn persist_entry(&self, id: &str, entry: &MemoryEntry) -> Result<()> {
        if let Persist::Disk { path, db } = &self.persist {
            let mut guard = db.lock();
            if guard.is_none() {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                *guard = Some(
                    Database::create(path).map_err(|e| OsMiniError::Other(e.to_string()))?,
                );
            }
            let db = guard.as_ref().expect("initialized");
            let bytes = serde_json::to_vec(entry)?;
            let txn = db
                .begin_write()
                .map_err(|e| OsMiniError::Other(e.to_string()))?;
            {
                let mut table = txn
                    .open_table(TABLE)
                    .map_err(|e| OsMiniError::Other(e.to_string()))?;
                table
                    .insert(id, bytes.as_slice())
                    .map_err(|e| OsMiniError::Other(e.to_string()))?;
            }
            txn.commit()
                .map_err(|e| OsMiniError::Other(e.to_string()))?;
        }
        Ok(())
    }

    fn delete_persisted(&self, id: &str) -> Result<()> {
        if let Persist::Disk { db, .. } = &self.persist {
            let guard = db.lock();
            let Some(db) = guard.as_ref() else {
                return Ok(());
            };
            let txn = db
                .begin_write()
                .map_err(|e| OsMiniError::Other(e.to_string()))?;
            {
                let mut table = txn
                    .open_table(TABLE)
                    .map_err(|e| OsMiniError::Other(e.to_string()))?;
                table
                    .remove(id)
                    .map_err(|e| OsMiniError::Other(e.to_string()))?;
            }
            txn.commit()
                .map_err(|e| OsMiniError::Other(e.to_string()))?;
        }
        Ok(())
    }

    fn load(&self) -> Result<()> {
        if let Persist::Disk { db, .. } = &self.persist {
            let guard = db.lock();
            let Some(db) = guard.as_ref() else {
                return Ok(());
            };
            let txn = db
                .begin_read()
                .map_err(|e| OsMiniError::Other(e.to_string()))?;
            let table = match txn.open_table(TABLE) {
                Ok(table) => table,
                Err(_) => return Ok(()),
            };
            let mut map = self.entries.write();
            for item in table
                .iter()
                .map_err(|e| OsMiniError::Other(e.to_string()))?
            {
                let (k, v) = item.map_err(|e| OsMiniError::Other(e.to_string()))?;
                if let Ok(entry) = serde_json::from_slice::<MemoryEntry>(v.value()) {
                    map.insert(k.value().to_string(), entry);
                }
            }
        }
        Ok(())
    }
}

fn composite(namespace: &str, key: &str) -> String {
    format!("{namespace}\u{1f}{key}")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub type SharedMemory = Arc<MemoryStore>;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn kv_ttl_search() {
        let store = MemoryStore::open(None).unwrap();
        store
            .set(
                "agents",
                "plan",
                json!({"step": 1}),
                vec!["todo".into()],
                None,
            )
            .unwrap();
        let got = store.get("agents", "plan").unwrap();
        assert_eq!(got.value["step"], 1);
        let hits = store
            .search(Some("agents"), Some("plan"), Some("todo"))
            .unwrap();
        assert_eq!(hits.len(), 1);
        store
            .set("agents", "temp", json!("x"), vec![], Some(1))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(store.get("agents", "temp").is_err());
    }

    #[tokio::test]
    async fn pubsub_delivers() {
        let store = MemoryStore::open(None).unwrap();
        let mut rx = store.bus.subscribe();
        store.publish("coord", json!({"hello": true}), Some("a1".into()));
        let event = rx.recv().await.unwrap();
        assert_eq!(event.topic, "coord");
    }

    #[test]
    fn lazy_disk_open_defers_file_creation_until_first_write() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("memory.redb");
        let store = MemoryStore::open(Some(&db_path)).unwrap();
        assert!(!db_path.exists(), "should not create redb before any write");
        assert!(store.get("ns", "k").is_err());
        store
            .set("ns", "k", json!({"ok": true}), vec![], None)
            .unwrap();
        assert!(db_path.exists(), "redb should be created on first write");
        drop(store);

        let reopened = MemoryStore::open(Some(&db_path)).unwrap();
        assert_eq!(reopened.get("ns", "k").unwrap().value["ok"], true);
    }
}
