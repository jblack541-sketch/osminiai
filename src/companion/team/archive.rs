use super::*;

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct AutoClear {
    pub(super) enabled: bool,
    older_than_days: Option<u32>,
    keep_last: Option<usize>,
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    bot: Option<String>,
    run: Option<String>,
    id: Option<String>,
    archive: Option<String>,
    #[serde(default)]
    all: bool,
    before: Option<String>,
    keep: Option<usize>,
    #[serde(default)]
    confirm_permanent: bool,
    #[serde(default)]
    include_archived: bool,
    #[serde(default)]
    copy: bool,
}
fn cutoff(date: &str) -> Result<i64> {
    chrono::DateTime::parse_from_rfc3339(date)
        .map(|d| d.timestamp())
        .or_else(|_| {
            chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
                .map(|d| d.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp())
        })
        .map_err(|_| BAD)
}
impl Team {
    pub(super) fn archived(&self, id: &str) -> Result<PathBuf> {
        Uuid::parse_str(id).map_err(|_| IO)?;
        Ok(self.dir().join("archive").join(format!("{id}.json")))
    }
    // Each record is self-contained, including file bytes. The history rename
    // commits membership only after every record has been saved.
    fn pack(&self, mut row: Value) -> Result<Value> {
        if let Some(files) = row.get_mut("files").and_then(Value::as_array_mut) {
            for file in files {
                let id = file["id"].as_str().ok_or(IO)?;
                Uuid::parse_str(id).map_err(|_| IO)?;
                let path = self.dir().join(id);
                let meta = path.symlink_metadata().map_err(|_| IO)?;
                if !meta.is_file() || file["size"].as_u64() != Some(meta.len()) {
                    return Err(IO);
                }
                file["data"] = json!(STANDARD.encode(fs::read(path).map_err(|_| IO)?));
            }
        }
        Ok(row)
    }
    fn active_rows(log: &Log, run: Option<&str>) -> Vec<Value> {
        let mut rows: Vec<_> = log
            .messages
            .iter()
            .filter(|m| run.is_none_or(|r| m.run.as_deref().unwrap_or_default() == r))
            .map(|m| json!(m))
            .chain(
                log.posts
                    .iter()
                    .filter(|_| run.unwrap_or_default().is_empty())
                    .map(|p| json!(p)),
            )
            .collect();
        rows.sort_by_key(|v| v["at"].as_u64());
        rows
    }
    fn clear_rows(&self, log: &mut Log, filter: &Filter, before: Option<i64>) -> Result<Value> {
        let mut rows = Self::active_rows(log, filter.run.as_deref());
        rows.retain(|r| filter.bot.as_deref().is_none_or(|b| r["bot"] == b));
        rows.truncate(rows.len().saturating_sub(filter.keep.unwrap_or_default()));
        rows.retain(|r| before.is_none_or(|t| r["at"].as_i64().unwrap_or_default() < t));
        self.archive_rows(log, rows, filter.copy)
    }
    fn archive_rows(&self, log: &mut Log, rows: Vec<Value>, copy: bool) -> Result<Value> {
        if !rows.is_empty() {
            let dir = self.dir().join("archive");
            if dir.is_symlink() {
                return Err(IO);
            }
            crate::adapters::login::private(&dir).map_err(|_| IO)?;
        }
        let mut ids = HashSet::new();
        let mut items = vec![];
        for row in rows {
            let row = self.pack(row)?;
            let mid = row["id"].as_str().ok_or(IO)?.to_owned();
            let path = self.archived(&mid)?;
            host::save(&path, &row).map_err(|_| IO)?;
            log.archive.insert(
                mid.clone(),
                (
                    row["bot"].as_str().ok_or(IO)?.to_owned(),
                    row["run"].as_str().map(str::to_owned),
                ),
            );
            ids.insert(mid);
            if copy {
                items.push(row)
            }
        }
        log.messages.retain(|m| !ids.contains(&m.id));
        log.posts.retain(|p| !ids.contains(&p.id));
        Ok(json!({"count":ids.len(),"items":items}))
    }
    pub(super) fn maintain(&self, log: &mut Log) -> Result<()> {
        if !log.overflow.is_empty() {
            let rows = std::mem::take(&mut log.overflow);
            self.archive_rows(log, rows, false)?;
        }
        let cfg = &log.auto_clear;
        if cfg.enabled && !log.skip_auto {
            let before = cfg
                .older_than_days
                .map(|d| now() as i64 - i64::from(d) * 86400);
            let filter = Filter {
                keep: cfg.keep_last,
                ..Default::default()
            };
            self.clear_rows(log, &filter, before)?;
        }
        log.skip_auto = false;
        Ok(())
    }
    fn restore_files(&self, row: &Value, files: &[Attachment]) -> Result<()> {
        for (i, file) in files.iter().enumerate() {
            Uuid::parse_str(&file.id).map_err(|_| IO)?;
            let bytes = STANDARD
                .decode(row["files"][i]["data"].as_str().ok_or(IO)?)
                .map_err(|_| IO)?;
            if bytes.len() != file.size {
                return Err(IO);
            }
            let mut tmp = tempfile::NamedTempFile::new_in(self.dir()).map_err(|_| IO)?;
            std::io::Write::write_all(&mut tmp, &bytes).map_err(|_| IO)?;
            tmp.persist(self.dir().join(&file.id)).map_err(|_| IO)?;
        }
        Ok(())
    }
    fn recover_row(&self, log: &mut Log, row: &Value) -> Result<()> {
        let mid = row["id"].as_str().ok_or(IO)?;
        if log.messages.iter().any(|m| m.id == mid) || log.posts.iter().any(|p| p.id == mid) {
            return Ok(());
        }
        if row.get("text").is_some() {
            // Older archive writers inserted null when packing a text-only row.
            let mut saved = row.clone();
            if saved["files"].is_null() {
                saved["files"] = json!([]);
            }
            let mut m: Message = serde_json::from_value(saved).map_err(|_| IO)?;
            m.lease = None;
            m.wake = None;
            self.restore_files(row, &m.files)?;
            log.messages.push(m);
        } else {
            let p: Update = serde_json::from_value(row.clone()).map_err(|_| IO)?;
            self.restore_files(row, &p.files)?;
            log.posts.push(p)
        }
        Ok(())
    }
    fn manage(&self, log: &mut Log, op: &str, q: Value, external: bool) -> Result<Value> {
        if op == "auto-clear" {
            if !q.is_null() {
                let cfg: AutoClear = serde_json::from_value(q).map_err(|_| BAD)?;
                if cfg.enabled && cfg.keep_last.is_none() && cfg.older_than_days.is_none() {
                    return Err(BAD);
                }
                log.auto_clear = cfg;
            }
            return Ok(json!(log.auto_clear));
        }
        let mut f: Filter = serde_json::from_value(q).map_err(|_| BAD)?;
        // A Team feed token never grants access to local run conversations.
        if external {
            f.run = Some(String::new());
        }
        if f.bot.as_deref().is_some_and(|b| !valid_bot(b)) || f.all && f.bot.is_some() {
            return Err(BAD);
        }
        if op == "clear" {
            if !f.all && f.bot.is_none() && f.before.is_none() && f.keep.is_none() {
                return Err(BAD);
            }
            return self.clear_rows(log, &f, f.before.as_deref().map(cutoff).transpose()?);
        }
        let mut items = vec![];
        match op {
            "purge" if !f.confirm_permanent => return Err(BAD),
            "purge" | "restore" => {
                if !f.all && f.bot.is_none() && f.id.is_none() && f.archive.is_none() {
                    return Err(BAD);
                }
                log.skip_auto = true;
            }
            "active" => return Ok(json!({"items":Self::active_rows(log,f.run.as_deref())})),
            "archive" => {}
            "export" => {
                for row in Self::active_rows(log, f.run.as_deref()) {
                    if f.bot.as_ref().is_none_or(|b| row["bot"] == *b) {
                        items.push(self.pack(row)?)
                    }
                }
                if !f.include_archived {
                    return Ok(json!({"items":items}));
                }
            }
            _ => return Err(BAD),
        }
        let mut size = 0;
        let mut count = 0;
        for (mid, (bot, run)) in log.archive.clone() {
            if f.run
                .as_ref()
                .is_some_and(|r| r != run.as_deref().unwrap_or_default())
            {
                continue;
            }
            let name = format!("{mid}.json");
            if f.bot.as_ref().is_some_and(|b| b != &bot)
                || f.id.as_ref().is_some_and(|i| i != &mid)
                || f.archive.as_ref().is_some_and(|a| a != &name)
            {
                continue;
            }
            let path = self.archived(&mid)?;
            if op != "purge" {
                let data = fs::read(path).map_err(|_| IO)?;
                size += data.len();
                let mut row: Value = serde_json::from_slice(&data).map_err(|_| IO)?;
                if row["id"] != mid {
                    return Err(IO);
                }
                if op == "restore" {
                    self.recover_row(log, &row)?
                } else {
                    if op == "archive" {
                        if let Some(files) = row.get_mut("files").and_then(Value::as_array_mut) {
                            for file in files {
                                file.as_object_mut().ok_or(IO)?.remove("data");
                            }
                        }
                    }
                    row["archive"] = json!(name);
                    items.push(row);
                }
            }
            if matches!(op, "restore" | "purge") {
                log.archive.remove(&mid);
                log.removed_archive.push(mid);
            }
            count += 1;
        }
        if op == "restore" {
            log.messages.sort_by_key(|m| m.at);
            log.posts.sort_by_key(|p| p.at);
        }
        items.sort_by_key(|r| r["at"].as_u64());
        Ok(json!({"items":items,"size_bytes":size,"count":count}))
    }
}
async fn read(team: Team, op: String, q: Value, headers: axum::http::HeaderMap) -> Reply {
    tokio::task::spawn_blocking(move || {
        team.refresh();
        let guard = team.log.lock();
        let _lock = if team.dir().exists() {
            Some(team.lock_file()?)
        } else {
            None
        };
        let mut log = team.latest(&guard)?;
        if headers.contains_key(header::AUTHORIZATION) {
            authorized(&log, &headers)?
        }
        Ok(Json(team.manage(
            &mut log,
            &op,
            q,
            headers.contains_key(header::AUTHORIZATION),
        )?))
    })
    .await
    .map_err(|_| IO)?
}
pub(crate) async fn active(
    State(s): State<DashboardState>,
    axum::extract::Query(query): axum::extract::Query<std::collections::HashMap<String, String>>,
    headers: axum::http::HeaderMap,
) -> Reply {
    let team = s.companion.team();
    let response = read(team.clone(), "active".into(), json!({}), headers).await?;
    if let Some(bot) = query.get("bot") {
        team.touch(bot).await?;
    }
    Ok(response)
}
pub(crate) async fn list(
    State(s): State<DashboardState>,
    Path(op): Path<String>,
    axum::extract::Query(query): axum::extract::Query<std::collections::HashMap<String, String>>,
    headers: axum::http::HeaderMap,
) -> Reply {
    let q = match op.as_str() {
        "archive" => json!({}),
        "auto-clear" => Value::Null,
        _ => return Err(BAD),
    };
    let team = s.companion.team();
    let response = read(team.clone(), op, q, headers).await?;
    if let Some(bot) = query.get("bot") {
        team.touch(bot).await?;
    }
    Ok(response)
}
pub(crate) async fn action(
    State(s): State<DashboardState>,
    Path(op): Path<String>,
    headers: axum::http::HeaderMap,
    Json(q): Json<Value>,
) -> Reply {
    let team = s.companion.team().clone();
    if matches!(op.as_str(), "active" | "export" | "archive") {
        return read(team, op, q, headers).await;
    }
    let t = team.clone();
    let result = team
        .write(move |log| {
            if headers.contains_key(header::AUTHORIZATION) {
                authorized(log, &headers)?
            }
            t.manage(log, &op, q, headers.contains_key(header::AUTHORIZATION))
        })
        .await?;
    Ok(Json(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn archive_with_picture_and_automatic_age_limit() {
        let home = tempfile::tempdir().unwrap();
        let team = Team::new(home.path().into());
        let picture = b"GIF89apicture";
        let receipt = team
            .add(Post {
                dedupe_key: None,
                bot: "bot".into(),
                doing: "picture".into(),
                using_osminiai: None,
                usage: None,
                links: vec![],
                files: vec![Upload {
                    name: "test.gif".into(),
                    data: STANDARD.encode(picture),
                }],
                reply_to: None,
                ..Default::default()
            })
            .unwrap();
        let mid = receipt["message_id"].as_str().unwrap();
        let request = |op: &str, q: Value| team.change(|log| team.manage(log, op, q, false));
        let log = team.log.lock().clone().unwrap();
        let path = team.dir().join(&log.posts[0].files[0].id);
        assert_eq!(fs::read(&path).unwrap(), picture);
        let copy = request("clear", json!({"bot":"bot","copy":true})).unwrap();
        assert_eq!(
            copy["items"][0]["files"][0]["data"],
            STANDARD.encode(picture)
        );
        assert!(!path.exists());
        assert!(team.log.lock().as_ref().unwrap().posts.is_empty());
        let file = team.archived(mid).unwrap();
        assert_eq!(
            request("archive", json!({})).unwrap()["size_bytes"],
            file.metadata().unwrap().len()
        );
        assert_eq!(
            request("restore", json!({"archive":format!("{mid}.json")})).unwrap()["count"],
            1
        );
        assert_eq!(fs::read(&path).unwrap(), picture);
        assert!(!file.exists());
        team.change(|log| {
            log.posts[0].at = 1;
            Ok(())
        })
        .unwrap();
        request("auto-clear", json!({"enabled":true,"older_than_days":1})).unwrap();
        let reopened = Team::new(home.path().into());
        assert!(reopened.log.lock().as_ref().unwrap().auto_clear.enabled);
        assert!(file.exists());
        assert!(!path.exists());
        assert_eq!(request("purge", json!({"bot":"bot"})), Err(BAD));
        assert!(file.exists());
        request("purge", json!({"bot":"bot","confirm_permanent":true})).unwrap();
        assert!(!file.exists());
    }
    #[tokio::test]
    async fn archive_message_picture() {
        let home = tempfile::tempdir().unwrap();
        let state = super::super::tests::state(home.path()).await;
        let team = state.companion.team();
        let input=serde_json::from_value(json!({"bot":"bot","text":"","files":[{"name":"a.gif","data":STANDARD.encode(b"GIF89a")}]})).unwrap();
        let Json(sent) = send(State(state.clone()), Json(input)).await.unwrap();
        let request = |op: &str, q: Value| team.change(|log| team.manage(log, op, q, false));
        let copy = request("clear", json!({"bot":"bot","copy":true})).unwrap();
        let path = team
            .dir()
            .join(copy["items"][0]["files"][0]["id"].as_str().unwrap());
        assert!(!path.exists());
        request(
            "restore",
            json!({"archive":format!("{}.json",sent["id"].as_str().unwrap())}),
        )
        .unwrap();
        team.clean_files();
        assert_eq!(fs::read(path).unwrap(), b"GIF89a");
    }
    #[test]
    fn shared_feed_cannot_access_local_runs() {
        let home = tempfile::tempdir().unwrap();
        let team = Team::new(home.path().into());
        let local = Message {
            files: vec![],
            id: id(),
            bot: "bot".into(),
            run: Some(id()),
            text: "private".into(),
            at: now(),
            status: "finished".into(),
            replies: vec![],
            wake: None,
            lease: None,
            reply_to: None,
        };
        team.change(|log| log.append(local.clone())).unwrap();
        let request = |op: &str, remote: bool| {
            team.change(|log| {
                team.manage(
                    log,
                    op,
                    json!({"all":true,"confirm_permanent":true}),
                    remote,
                )
            })
        };
        assert_eq!(request("active", true).unwrap()["items"], json!([]));
        assert_eq!(request("clear", true).unwrap()["count"], 0);
        assert_eq!(request("clear", false).unwrap()["count"], 1);
        for op in ["archive", "restore", "purge"] {
            assert_eq!(request(op, true).unwrap()["count"], 0);
        }
        team.change(|log| log.append(local)).unwrap();
        assert_eq!(request("restore", false).unwrap()["count"], 1);
        assert_eq!(team.log.lock().as_ref().unwrap().messages.len(), 1);
    }
    #[tokio::test]
    async fn expired_pending_message_is_archived_before_delivery() {
        let home = tempfile::tempdir().unwrap();
        let state = super::super::tests::state(home.path()).await;
        let team = state.companion.team();
        team.change(|log| {
            log.auto_clear = AutoClear {
                enabled: true,
                older_than_days: Some(1),
                keep_last: None,
            };
            log.skip_auto = true;
            log.append(Message {
                files: vec![],
                id: id(),
                bot: "bot".into(),
                run: None,
                text: "old".into(),
                at: 1,
                status: "pending".into(),
                replies: vec![],
                wake: None,
                lease: None,
                reply_to: None,
            })
        })
        .unwrap();
        let Json(rows) = deliver(
            state.clone(),
            None,
            Inbox {
                bot: "bot".into(),
                wait: 0,
                ack: vec![],
            },
        )
        .await
        .unwrap();
        assert_eq!(rows, json!([]));
        assert_eq!(team.log.lock().as_ref().unwrap().archive.len(), 1);
    }
    #[test]
    fn failed_copy_preserves_active_history() {
        let home = tempfile::tempdir().unwrap();
        let team = Team::new(home.path().into());
        team.add(Post {
            dedupe_key: None,
            bot: "bot".into(),
            doing: "file".into(),
            using_osminiai: None,
            usage: None,
            links: vec![],
            files: vec![Upload {
                name: "missing".into(),
                data: STANDARD.encode("test"),
            }],
            reply_to: None,
            ..Default::default()
        })
        .unwrap();
        let path = team
            .dir()
            .join(&team.log.lock().as_ref().unwrap().posts[0].files[0].id);
        fs::remove_file(path).unwrap();
        assert_eq!(
            team.change(|log| team.manage(log, "clear", json!({"all":true}), false)),
            Err(IO)
        );
        assert_eq!(
            Team::new(home.path().into())
                .log
                .lock()
                .as_ref()
                .unwrap()
                .posts
                .len(),
            1
        );
    }
}
