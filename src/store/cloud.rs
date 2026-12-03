use super::*;
use crate::cloud_sync::{Push, Record, Records, SyncState};
use crate::provider_profiles::NamedProvider;

const COMMON: &str = "project:common";
const CALENDAR: &str = "calendar";

pub(super) fn migrate(db: &Connection) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS cloud_sync_states (scope TEXT PRIMARY KEY, data TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS cloud_sync_binding (scope TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS cloud_sync_dirty (scope TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS cloud_sync_ids (
            kind TEXT NOT NULL, local_id INTEGER NOT NULL, remote_id TEXT NOT NULL UNIQUE,
            PRIMARY KEY(kind, local_id)
        );
        INSERT OR IGNORE INTO cloud_sync_ids VALUES ('project', 2, 'project:common');
    ",
    )?;
    for table in ["entries", "projects", "todos", "settings"] {
        for (event, suffix) in [
            ("INSERT", "insert"),
            ("UPDATE", "update"),
            ("DELETE", "delete"),
        ] {
            let when = match (table, event) {
                ("settings", "UPDATE") => "WHEN NEW.key = 'profile' AND
                    (json_extract(OLD.data, '$.timezone') IS NOT json_extract(NEW.data, '$.timezone')
                    OR json_extract(OLD.data, '$.calendar') IS NOT json_extract(NEW.data, '$.calendar'))",
                ("settings", "DELETE") => "WHEN OLD.key = 'profile'",
                ("settings", _) => "WHEN NEW.key = 'profile'",
                _ => "",
            };
            tx.execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS cloud_{table}_{suffix} AFTER {event} ON {table} {when}
                 BEGIN
                    INSERT INTO cloud_sync_dirty
                    SELECT scope FROM cloud_sync_binding
                    WHERE scope NOT IN (SELECT scope FROM cloud_sync_dirty);
                 END;"
            ))?;
        }
    }
    tx.pragma_update(None, "user_version", 7)?;
    tx.commit()?;
    Ok(())
}

fn scope(profile: &NamedProvider) -> Result<String> {
    Ok(format!(
        "{}:{}",
        profile.id,
        profile
            .custom_sync_url()
            .context("Select a Custom HTTP profile.")?
    ))
}

pub(super) fn detach_if_changed(db: &Connection, profiles: &ProviderProfiles) -> Result<()> {
    let active = profiles
        .active(ProviderKind::Cloud)
        .and_then(|profile| scope(profile).ok());
    db.execute(
        "DELETE FROM cloud_sync_binding WHERE scope IS NOT ?",
        [active],
    )?;
    Ok(())
}

fn state(db: &Connection, scope: &str) -> Result<SyncState> {
    let data: Option<String> = db
        .query_row(
            "SELECT data FROM cloud_sync_states WHERE scope = ?",
            [scope],
            |row| row.get(0),
        )
        .optional()?;
    Ok(data
        .map(|data| serde_json::from_str(&data))
        .transpose()?
        .unwrap_or_default())
}

fn require_active(db: &Connection, profile: &NamedProvider) -> Result<()> {
    let profiles = read_provider_profiles(db)?;
    ensure!(
        profiles.active(ProviderKind::Cloud) == Some(profile),
        "The active cloud profile changed. Start sync again."
    );
    Ok(())
}

fn save_state(db: &Connection, scope: &str, state: &SyncState) -> Result<()> {
    db.execute("INSERT INTO cloud_sync_states VALUES (?,?) ON CONFLICT(scope) DO UPDATE SET data=excluded.data",
        params![scope, serde_json::to_string(state)?])?;
    Ok(())
}

impl Store {
    pub(crate) fn cloud_info(&self, profile: &NamedProvider) -> Result<(SyncState, bool, bool)> {
        let scope = scope(profile)?;
        let bound: bool = self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM cloud_sync_binding WHERE scope = ?)",
            [&scope],
            |r| r.get(0),
        )?;
        let dirty: bool = self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM cloud_sync_dirty WHERE scope = ?)",
            [&scope],
            |r| r.get(0),
        )?;
        Ok((state(&self.0, &scope)?, bound, dirty))
    }

    pub(crate) fn cloud_snapshot(&mut self) -> Result<Records> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let local = snapshot(&tx)?;
        tx.commit()?;
        Ok(local)
    }

    pub(crate) fn stage_cloud(
        &mut self,
        profile: &NamedProvider,
        expected: &SyncState,
        before: &Records,
        mut cloud: SyncState,
        desired: &Records,
    ) -> Result<SyncState> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        require_active(&tx, profile)?;
        let scope = scope(profile)?;
        ensure!(
            state(&tx, &scope)? == *expected,
            "This profile synced elsewhere. Start sync again."
        );
        ensure!(
            snapshot(&tx)? == *before,
            "Local records changed during review. Start sync again."
        );
        apply_records(&tx, before, desired)?;
        ensure!(
            snapshot(&tx)? == *desired,
            "The cloud returned records this version of Worklog cannot represent."
        );
        let operation_id = random_id(&tx)?;
        cloud.pending = Push::new(operation_id, &cloud, desired);
        if cloud.pending.is_none() {
            cloud.last_sync = Some(Utc::now());
        }
        save_state(&tx, &scope, &cloud)?;
        tx.execute("DELETE FROM cloud_sync_binding", [])?;
        tx.execute("INSERT INTO cloud_sync_binding VALUES (?)", [&scope])?;
        set_dirty(&tx, &scope, cloud.pending.is_some())?;
        tx.commit()?;
        Ok(cloud)
    }

    pub(crate) fn acknowledge_cloud(
        &mut self,
        profile: &NamedProvider,
        sent: &SyncState,
        cursor: String,
    ) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let scope = scope(profile)?;
        ensure!(
            state(&tx, &scope)? == *sent,
            "Sync state changed before the server response arrived."
        );
        let mut confirmed = sent.clone();
        confirmed.acknowledge(cursor);
        let still_bound: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM cloud_sync_binding WHERE scope = ?)",
            [&scope],
            |row| row.get(0),
        )?;
        if still_bound {
            set_dirty(&tx, &scope, snapshot(&tx)? != confirmed.records)?;
        }
        save_state(&tx, &scope, &confirmed)?;
        tx.commit()?;
        Ok(())
    }
}

fn set_dirty(db: &Connection, scope: &str, dirty: bool) -> Result<()> {
    if dirty {
        db.execute("INSERT OR IGNORE INTO cloud_sync_dirty VALUES (?)", [scope])?;
    } else {
        db.execute("DELETE FROM cloud_sync_dirty WHERE scope = ?", [scope])?;
    }
    Ok(())
}

fn random_id(db: &Connection) -> Result<String> {
    Ok(db.query_row("SELECT lower(hex(randomblob(16)))", [], |row| row.get(0))?)
}

fn snapshot(db: &Connection) -> Result<Records> {
    db.execute("INSERT OR IGNORE INTO cloud_sync_ids SELECT 'project', id, 'project:' || lower(hex(randomblob(16))) FROM projects", [])?;
    db.execute("INSERT OR IGNORE INTO cloud_sync_ids SELECT 'todo', id, 'todo:' || lower(hex(randomblob(16))) FROM todos", [])?;
    let mut records = Records::new();
    let mut project_keys = BTreeMap::new();
    let mut projects = db.prepare("SELECT p.id, s.remote_id, p.name FROM projects p JOIN cloud_sync_ids s ON s.kind='project' AND s.local_id=p.id")?;
    for row in projects.query_map([], |row| {
        Ok((
            usize::from(row.get::<_, u16>(0)?),
            row.get::<_, String>(1)?,
            row.get(2)?,
        ))
    })? {
        let (id, key, name) = row?;
        project_keys.insert(id, key.clone());
        records.insert(key, Record::Project { name });
    }
    let mut days = db.prepare("SELECT date,data FROM entries")?;
    for row in days.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (date, data) = row?;
        let mut timing: Entry = serde_json::from_str(&data)?;
        let allocations: BTreeMap<_, _> = std::mem::take(&mut timing.allocations)
            .into_iter()
            .enumerate()
            .filter(|(_, item)| item.is_filled())
            .map(|(id, item)| {
                Ok((
                    project_keys
                        .get(&id)
                        .context("A timesheet entry refers to an unavailable project.")?
                        .clone(),
                    item,
                ))
            })
            .collect::<Result<_>>()?;
        if timing != Entry::default() || !allocations.is_empty() {
            records.insert(
                format!("day:{date}"),
                Record::Day {
                    timing,
                    allocations,
                },
            );
        }
    }
    let mut todos = db.prepare("SELECT s.remote_id, t.data FROM todos t JOIN cloud_sync_ids s ON s.kind='todo' AND s.local_id=t.id")?;
    for row in todos.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (key, data) = row?;
        let Todo {
            title,
            project,
            due,
            notes,
            status,
            ..
        } = serde_json::from_str(&data)?;
        let project = project_keys
            .get(&project)
            .context("A task refers to an unavailable project.")?
            .clone();
        records.insert(
            key,
            Record::Todo {
                title,
                project,
                due,
                notes,
                status,
            },
        );
    }
    let profile = read_profile(db)?;
    records.insert(
        CALENDAR.into(),
        Record::Calendar {
            timezone: profile.timezone,
            calendar: profile.calendar,
        },
    );
    Ok(records)
}

fn apply_records(db: &Connection, before: &Records, desired: &Records) -> Result<()> {
    ensure!(
        matches!(desired.get(COMMON), Some(Record::Project { .. })),
        "The Common project cannot be removed by sync."
    );
    let Some(Record::Calendar { timezone, calendar }) = desired.get(CALENDAR) else {
        anyhow::bail!("The reporting calendar cannot be removed by sync.");
    };
    ensure!(
        (0..=1440).contains(&calendar.daily_target) && (0..=180).contains(&calendar.swipe_break),
        "The cloud reporting calendar contains invalid minutes."
    );
    let mut project_ids = BTreeMap::new();
    let mut project_names = BTreeSet::new();
    for (key, record) in desired {
        if let Record::Project { name } = record {
            ensure!(
                key == COMMON || valid_key(key, "project:"),
                "The cloud returned an invalid project ID."
            );
            ensure!(
                !name.is_empty()
                    && name.trim() == name
                    && name.chars().count() <= 60
                    && !name.chars().any(char::is_control),
                "The cloud returned an invalid project name."
            );
            ensure!(
                project_names.insert(name.to_ascii_lowercase()),
                "Two projects have the name “{name}”. Rename one before syncing."
            );
            let id = local_id(db, key)?;
            let id = if before.get(key) == Some(record) {
                id.context("A synced project is missing from this device.")?
            } else {
                let placeholder = format!("~worklog-sync-{}", random_id(db)?);
                if let Some(id) = id {
                    db.execute(
                        "UPDATE projects SET name=? WHERE id=?",
                        params![placeholder, id],
                    )?;
                    id
                } else {
                    db.execute("INSERT INTO projects(name) VALUES (?)", [placeholder])?;
                    let id = db.last_insert_rowid();
                    ensure!(
                        u16::try_from(id).is_ok(),
                        "This device has too many projects."
                    );
                    db.execute(
                        "INSERT INTO cloud_sync_ids VALUES ('project', ?, ?)",
                        params![id, key],
                    )?;
                    id
                }
            };
            project_ids.insert(key.as_str(), usize::try_from(id)?);
        }
    }
    let mut dropped_projects = Vec::new();
    for (key, record) in before.iter().filter(|(key, _)| !desired.contains_key(*key)) {
        match record {
            Record::Day { .. } => {
                let date = day_key(key)?.to_string();
                requeue_unallocated_drafts(db, &date, &Entry::default())?;
                db.execute("DELETE FROM entries WHERE date=?", [date])?;
            }
            Record::Todo { .. } => {
                if let Some(id) = local_id(db, key)? {
                    db.execute("UPDATE punches SET task_id=NULL WHERE task_id=?", [id])?;
                    db.execute("DELETE FROM todos WHERE id=?", [id])?;
                    db.execute("DELETE FROM cloud_sync_ids WHERE remote_id=?", [key])?;
                }
            }
            Record::Project { .. } => {
                let id =
                    local_id(db, key)?.context("A synced project is missing from this device.")?;
                db.execute(
                    "UPDATE projects SET name=? WHERE id=?",
                    params![format!("~worklog-sync-{}", random_id(db)?), id],
                )?;
                dropped_projects.push((key, id));
            }
            Record::Calendar { .. } => {}
        }
    }
    for (key, record) in desired {
        match record {
            Record::Project { name } if before.get(key) != Some(record) => {
                db.execute(
                    "UPDATE projects SET name=? WHERE id=?",
                    params![name, u16::try_from(project_ids[key.as_str()])?],
                )?;
            }
            Record::Project { .. } => {}
            Record::Day {
                timing,
                allocations,
            } => {
                let date = day_key(key)?;
                ensure!(
                    timing.allocations.is_empty(),
                    "The cloud returned invalid allocation IDs."
                );
                let mut entry = timing.clone();
                for (project, allocation) in allocations {
                    let id = project_ids
                        .get(project.as_str())
                        .context("A cloud day refers to an unavailable project.")?;
                    *entry.allocation_mut(*id) = allocation.clone();
                }
                if before.get(key) != Some(record) {
                    write_entry(db, date, &entry)?;
                    requeue_unallocated_drafts(db, &date.to_string(), &entry)?;
                }
            }
            Record::Todo {
                title,
                project,
                due,
                notes,
                status,
            } => {
                ensure!(
                    valid_key(key, "todo:") && !title.trim().is_empty(),
                    "The cloud returned an invalid task."
                );
                let project = *project_ids
                    .get(project.as_str())
                    .context("A cloud task refers to an unavailable project.")?;
                if before.get(key) != Some(record) {
                    let id = if let Some(id) = local_id(db, key)? {
                        id
                    } else {
                        db.execute("INSERT INTO todos(data) VALUES ('{}')", [])?;
                        let id = db.last_insert_rowid();
                        db.execute(
                            "INSERT INTO cloud_sync_ids VALUES ('todo',?,?)",
                            params![id, key],
                        )?;
                        id
                    };
                    write_todo(
                        db,
                        &Todo {
                            id,
                            title: title.clone(),
                            project,
                            due: *due,
                            notes: notes.clone(),
                            status: *status,
                        },
                    )?;
                }
            }
            Record::Calendar { .. } => ensure!(
                key == CALENDAR,
                "The cloud returned an invalid calendar ID."
            ),
        }
    }
    for (key, id) in dropped_projects {
        let referenced: bool = db.query_row(
            "SELECT
            EXISTS(SELECT 1 FROM repositories WHERE json_extract(data, '$.project')=?1)
            OR EXISTS(SELECT 1 FROM punches WHERE project=?1)
            OR EXISTS(SELECT 1 FROM drafts WHERE project=?1)",
            [id],
            |row| row.get(0),
        )?;
        ensure!(
            !referenced,
            "A cloud project deletion would remove a project used by local history."
        );
        db.execute("DELETE FROM projects WHERE id=?", [id])?;
        db.execute("DELETE FROM cloud_sync_ids WHERE remote_id=?", [key])?;
    }
    if before.get(CALENDAR) != desired.get(CALENDAR) {
        let profile = Profile {
            timezone: *timezone,
            calendar: calendar.clone(),
            ..read_profile(db)?
        };
        write_profile(db, &profile)?;
    }
    Ok(())
}

fn local_id(db: &Connection, key: &str) -> Result<Option<i64>> {
    Ok(db
        .query_row(
            "SELECT local_id FROM cloud_sync_ids WHERE remote_id=?",
            [key],
            |row| row.get(0),
        )
        .optional()?)
}

fn valid_key(key: &str, prefix: &str) -> bool {
    key.strip_prefix(prefix)
        .is_some_and(|part| part.len() == 32 && part.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn day_key(key: &str) -> Result<NaiveDate> {
    let value = key
        .strip_prefix("day:")
        .context("The cloud returned an invalid date key.")?;
    let date = NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .context("The cloud returned an invalid date.")?;
    ensure!(
        date.to_string() == value,
        "The cloud returned an invalid date key."
    );
    Ok(date)
}
