use std::{collections::{BTreeMap, BTreeSet}, fs, path::Path, time::Duration};

use anyhow::{Context, Result, ensure};
use chrono::{Datelike, DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::{ai::Provider, evidence::{Draft, Repository}, swipes::SwipeDay, timesheet::{Entry, Project, WorkCalendar, reporting_day_bounds}};
use crate::provider_profiles::{Connection as ProviderConnection, ProviderKind, ProviderProfiles};

pub struct Store(Connection);
mod cloud;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub timezone: Tz,
    #[serde(default)]
    pub theme: ThemePreference,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    #[serde(default)]
    pub calendar: WorkCalendar,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            timezone: chrono_tz::Asia::Kolkata,
            theme: ThemePreference::System,
            sidebar_collapsed: false,
            calendar: WorkCalendar::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskStatus {
    #[default]
    Todo,
    InProgress,
    Done,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Todo {
    pub id: i64,
    pub title: String,
    pub project: usize,
    pub due: Option<NaiveDate>,
    pub notes: String,
    pub status: TaskStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Punch {
    pub id: i64,
    pub project: usize,
    pub task_title: Option<String>,
    pub start: DateTime<Utc>,
    pub end: Option<DateTime<Utc>>,
}

pub struct PunchCorrection {
    pub before: [DateTime<Utc>; 2],
    pub after: [DateTime<Utc>; 2],
    pub changed: DateTime<Utc>,
}

#[derive(Clone, Debug)]
pub struct SavedDraft {
    pub id: i64,
    pub draft: Draft,
}

pub struct AppliedDraft {
    pub saved: SavedDraft,
    pub can_undo: bool,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let db = Self(Connection::open(path)?);
        db.0.busy_timeout(Duration::from_secs(2))?;
        db.0.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
        let version: i32 = db.0.pragma_query_value(None, "user_version", |row| row.get(0))?;
        ensure!(version <= 7, "This database requires a newer release of Worklog.");
        if version == 0 {
            let tx = db.0.unchecked_transaction()?;
            tx.execute_batch("
                CREATE TABLE IF NOT EXISTS entries (date TEXT PRIMARY KEY, data TEXT NOT NULL);
                CREATE TABLE IF NOT EXISTS repositories (path TEXT PRIMARY KEY, data TEXT NOT NULL);
                CREATE TABLE IF NOT EXISTS drafts (
                    id INTEGER PRIMARY KEY, date TEXT NOT NULL, project INTEGER NOT NULL,
                    identity TEXT NOT NULL, data TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'pending',
                    UNIQUE(date, project, identity)
                );
                CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, data TEXT NOT NULL);
                CREATE TABLE IF NOT EXISTS todos (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
                CREATE TABLE IF NOT EXISTS punches (
                    id INTEGER PRIMARY KEY, project INTEGER NOT NULL, task_id INTEGER REFERENCES todos(id),
                    task_title TEXT, start TEXT NOT NULL, end TEXT
                );
                CREATE UNIQUE INDEX IF NOT EXISTS one_open_punch ON punches ((1)) WHERE end IS NULL;
                PRAGMA user_version = 1;
            ")?;
            tx.commit()?;
        }
        if version < 2 {
            db.0.execute_batch("
                BEGIN IMMEDIATE;
                CREATE TABLE IF NOT EXISTS swipe_evidence (date TEXT PRIMARY KEY, raw TEXT NOT NULL);
                PRAGMA user_version = 2;
                COMMIT;
            ")?;
        }
        if version < 3 {
            db.0.execute_batch("
                BEGIN IMMEDIATE;
                CREATE TABLE IF NOT EXISTS projects (
                    id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE COLLATE NOCASE
                );
                INSERT OR IGNORE INTO projects(id, name) VALUES (2, 'Common');
                WITH legacy_ids(id) AS (
                    SELECT CAST(item.key AS INTEGER) FROM entries, json_each(entries.data, '$.allocations') item
                    WHERE json_extract(item.value, '$.minutes') != 0
                       OR json_extract(item.value, '$.activity') != ''
                       OR json_extract(item.value, '$.others') != ''
                    UNION SELECT json_extract(data, '$.project') FROM repositories
                    UNION SELECT project FROM drafts
                    UNION SELECT json_extract(data, '$.project') FROM todos
                    UNION SELECT project FROM punches
                )
                INSERT OR IGNORE INTO projects(id, name)
                SELECT id, 'Imported project ' || (id + 1) FROM legacy_ids WHERE id IN (0, 1);
                PRAGMA user_version = 3;
                COMMIT;
            ")?;
        }
        if version < 4 {
            db.0.execute_batch("
                BEGIN IMMEDIATE;
                CREATE TABLE IF NOT EXISTS punch_corrections (
                    id INTEGER PRIMARY KEY,
                    punch_id INTEGER NOT NULL REFERENCES punches(id),
                    previous_start TEXT NOT NULL, previous_end TEXT NOT NULL,
                    new_start TEXT NOT NULL, new_end TEXT NOT NULL,
                    changed TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS punch_corrections_by_punch ON punch_corrections(punch_id, id);
                PRAGMA user_version = 4;
                COMMIT;
            ")?;
        }
        if version < 5 {
            db.0.execute_batch("
                BEGIN IMMEDIATE;
                CREATE TABLE IF NOT EXISTS draft_applications (
                    draft_id INTEGER PRIMARY KEY REFERENCES drafts(id),
                    before_activity TEXT NOT NULL,
                    after_activity TEXT NOT NULL
                );
                PRAGMA user_version = 5;
                COMMIT;
            ")?;
        }
        if version < 6 {
            let tx = db.0.unchecked_transaction()?;
            let dates: Vec<String> = {
                let mut query = tx.prepare("SELECT DISTINCT date FROM drafts WHERE state = 'applied'")?;
                query.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?
            };
            for date in dates {
                let saved: Option<String> = tx.query_row("SELECT data FROM entries WHERE date = ?", [&date], |row| row.get(0)).optional()?;
                let entry = saved.map(|data| serde_json::from_str(&data)).transpose()?.unwrap_or_default();
                requeue_unallocated_drafts(&tx, &date, &entry)?;
            }
            tx.pragma_update(None, "user_version", 6)?;
            tx.commit()?;
        }
        if version < 7 {
            cloud::migrate(&db.0)?;
        }
        Ok(db)
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        read_projects(&self.0)
    }

    pub fn save_settings(&mut self, profile: &Profile, changes: &[(Option<usize>, String)]) -> Result<Vec<Project>> {
        let tx = self.0.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = read_projects(&tx)?;
        let mut renamed = BTreeSet::new();
        for (id, name) in changes {
            let name = name.trim();
            ensure!(!name.is_empty() && name.chars().count() <= 60 && !name.chars().any(char::is_control),
                "Enter a project name between 1 and 60 characters.");
            if let Some(id) = id {
                ensure!(current.iter().any(|project| project.id == *id) && renamed.insert(*id),
                    "This project changed. Reopen the project editor and try again.");
            }
        }
        let mut available_names: BTreeSet<_> = current.iter()
            .filter(|project| !renamed.contains(&project.id))
            .map(|project| project.name.to_ascii_lowercase()).collect();
        for (_, name) in changes {
            ensure!(available_names.insert(name.trim().to_ascii_lowercase()), "A project already uses the name “{}”.", name.trim());
        }
        available_names.extend(current.iter().map(|project| project.name.to_ascii_lowercase()));
        // Vacate old names together to support swaps under SQLite's unique
        // constraint. The intermediate names live only in this transaction.
        for id in renamed {
            let mut temporary = format!("~worklog-project-{id}~");
            while !available_names.insert(temporary.clone()) {
                temporary.push('~');
            }
            tx.execute("UPDATE projects SET name=? WHERE id=?", params![temporary, id as i64])?;
        }
        for (id, name) in changes {
            if let Some(id) = id {
                tx.execute("UPDATE projects SET name=? WHERE id=?", params![name.trim(), *id as i64])?;
            } else {
                tx.execute("INSERT INTO projects(name) VALUES (?)", [name.trim()])?;
            }
        }
        write_profile(&tx, profile)?;
        let projects = read_projects(&tx)?;
        tx.commit()?;
        Ok(projects)
    }

    pub fn month(&self, month: NaiveDate) -> Result<Vec<(NaiveDate, Entry)>> {
        let first = month.with_day(1).context("Invalid report month.")?;
        let mut rows = Vec::with_capacity(31);
        for date in first.iter_days().take_while(|date| date.month() == first.month()) {
            rows.push((date, self.entry(date)?));
        }
        Ok(rows)
    }

    fn entry(&self, date: NaiveDate) -> Result<Entry> {
        let data: Option<String> = self.0.query_row("SELECT data FROM entries WHERE date = ?", [date.to_string()], |row| row.get(0)).optional()?;
        Ok(data.map(|data| serde_json::from_str(&data)).transpose()?.unwrap_or_default())
    }

    pub fn save_entry(&mut self, date: NaiveDate, entry: &Entry) -> Result<usize> {
        let tx = self.0.transaction_with_behavior(TransactionBehavior::Immediate)?;
        write_entry(&tx, date, entry)?;
        let requeued = requeue_unallocated_drafts(&tx, &date.to_string(), entry)?;
        tx.commit()?;
        Ok(requeued)
    }

    pub fn save_leave(&mut self, entries: &[(NaiveDate, Entry)]) -> Result<()> {
        let tx = self.0.transaction()?;
        for (date, entry) in entries {
            write_entry(&tx, *date, entry)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn import_swipes(&mut self, days: &[SwipeDay]) -> Result<usize> {
        let tx = self.0.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let calendar = read_profile(&tx)?.calendar;
        let mut count = 0;
        for day in days {
            let Some(entry) = &day.entry else { continue };
            let existing: Option<String> = tx.query_row("SELECT data FROM entries WHERE date=?", [day.date.to_string()], |row| row.get(0)).optional()?;
            let mut existing: Entry = existing.map(|data| serde_json::from_str(&data)).transpose()?.unwrap_or_default();
            if existing.login.is_some() || existing.logout.is_some() || calendar.is_full_day_leave(day.date, &existing) || existing.additions > 0 { continue; }
            existing.login = entry.login;
            existing.logout = entry.logout;
            existing.breaks = entry.breaks;
            existing.estimated_logout = entry.estimated_logout;
            write_entry(&tx, day.date, &existing)?;
            tx.execute("INSERT INTO swipe_evidence(date,raw) VALUES (?,?)",
                params![day.date.to_string(), serde_json::to_string(&day.evidence)?])?;
            count += 1;
        }
        tx.commit()?;
        Ok(count)
    }

    pub fn repositories(&self) -> Result<Vec<Repository>> {
        self.objects("SELECT data FROM repositories ORDER BY path")
    }

    pub fn add_repository(&self, repo: &Repository) -> Result<()> {
        let inserted = self.0.execute(
            "INSERT INTO repositories(path, data)
             SELECT ?1, ?2 WHERE EXISTS (SELECT 1 FROM projects WHERE id = ?3)
             ON CONFLICT(path) DO NOTHING",
            params![repo.path, serde_json::to_string(repo)?, repo.project as i64],
        )?;
        ensure!(inserted == 1, "This path is already connected or the project is unavailable.");
        Ok(())
    }

    pub fn move_repository(&self, repo: &Repository, destination: usize) -> Result<()> {
        let updated = self.0.execute(
            "UPDATE repositories SET data = json_set(data, '$.project', ?1)
             WHERE path = ?2 AND json_extract(data, '$.project') = ?3
               AND EXISTS (SELECT 1 FROM projects WHERE id = ?1)",
            params![destination as i64, repo.path, repo.project as i64],
        )?;
        ensure!(updated == 1, "The repository mapping or destination project changed. Reopen Change project.");
        Ok(())
    }

    pub fn disconnect_repository(&self, repo: &Repository) -> Result<()> {
        let deleted = self.0.execute(
            "DELETE FROM repositories
             WHERE path = ?1 AND json_extract(data, '$.project') = ?2",
            params![repo.path, repo.project as i64],
        )?;
        ensure!(deleted == 1, "The repository was already disconnected or reassigned.");
        Ok(())
    }

    pub fn pending(&self) -> Result<Vec<SavedDraft>> {
        let mut query = self.0.prepare("SELECT id,data FROM drafts WHERE state='pending' ORDER BY date DESC,id")?;
        let rows = query.query_map([], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))?;
        rows.map(|row| {
            let (id, data) = row?;
            Ok(SavedDraft { id, draft: serde_json::from_str(&data)? })
        }).collect()
    }

    pub fn applied_drafts(&self) -> Result<Vec<AppliedDraft>> {
        let mut query = self.0.prepare(
            "SELECT drafts.id, drafts.data, draft_applications.draft_id IS NOT NULL
             FROM drafts LEFT JOIN draft_applications ON draft_applications.draft_id = drafts.id
             WHERE drafts.state = 'applied' ORDER BY drafts.date DESC, drafts.id DESC",
        )?;
        query.query_map([], |row| Ok((row.get(0)?, row.get::<_, String>(1)?, row.get(2)?)))?.map(|row| {
            let (id, data, can_undo) = row?;
            Ok(AppliedDraft { saved: SavedDraft { id, draft: serde_json::from_str(&data)? }, can_undo })
        }).collect()
    }

    pub fn add_drafts(&mut self, drafts: &[Draft]) -> Result<usize> {
        let tx = self.0.transaction()?;
        let mut queued = 0;
        for draft in drafts {
            queued += tx.execute(
                "INSERT INTO drafts(date,project,identity,data) VALUES (?,?,?,?)
                 ON CONFLICT(date,project,identity) DO UPDATE SET state = 'pending'
                 WHERE drafts.state = 'dismissed'",
                params![draft.work_date.to_string(), draft.project as i64, draft.identity, serde_json::to_string(draft)?],
            )?;
        }
        tx.commit()?;
        Ok(queued)
    }

    pub fn dismiss_draft(&self, id: i64) -> Result<()> {
        self.0.execute("UPDATE drafts SET state='dismissed' WHERE id=? AND state='pending'", [id])?;
        Ok(())
    }

    pub fn apply_draft(&mut self, id: i64, activity: &str) -> Result<()> {
        ensure!(!activity.trim().is_empty(), "Enter an activity description.");
        let tx = self.0.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let data: String = tx.query_row("SELECT data FROM drafts WHERE id=? AND state='pending'", [id], |row| row.get(0))
            .context("This draft is no longer pending.")?;
        let draft: Draft = serde_json::from_str(&data)?;
        let existing: Option<String> = tx.query_row("SELECT data FROM entries WHERE date=?", [draft.work_date.to_string()], |row| row.get(0)).optional()?;
        let mut entry: Entry = existing.map(|data| serde_json::from_str(&data)).transpose()?.unwrap_or_default();
        ensure!(!read_profile(&tx)?.calendar.is_full_day_leave(draft.work_date, &entry),
            "Remove leave before applying an activity to this day.");
        let allocation = entry.allocation_mut(draft.project);
        let before = allocation.activity.clone();
        if allocation.activity.trim().is_empty() {
            allocation.activity = activity.trim().to_owned();
        } else if allocation.activity.trim() != activity.trim() {
            allocation.activity.push('\n');
            allocation.activity.push_str(activity.trim());
        }
        tx.execute(
            "INSERT INTO draft_applications(draft_id,before_activity,after_activity) VALUES (?,?,?)",
            params![id, before, allocation.activity],
        )?;
        write_entry(&tx, draft.work_date, &entry)?;
        tx.execute("UPDATE drafts SET state='applied' WHERE id=?", [id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn undo_draft(&mut self, id: i64) -> Result<()> {
        let tx = self.0.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (data, before, after): (String, String, String) = tx.query_row(
            "SELECT drafts.data, before_activity, after_activity
             FROM draft_applications JOIN drafts ON drafts.id = draft_id
             WHERE drafts.id = ? AND drafts.state = 'applied'",
            [id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).context("This draft has no undo record. Open the timesheet entry to edit its activity.")?;
        let draft: Draft = serde_json::from_str(&data)?;
        let data: String = tx.query_row(
            "SELECT data FROM entries WHERE date = ?", [draft.work_date.to_string()], |row| row.get(0),
        ).context("The timesheet entry changed. Open it to edit the activity.")?;
        let mut entry: Entry = serde_json::from_str(&data)?;
        let allocation = entry.allocation_mut(draft.project);
        ensure!(allocation.activity == after,
            "The activity changed after this draft was applied. Undo newer drafts first or edit the timesheet entry.");
        allocation.activity = before.clone();
        write_entry(&tx, draft.work_date, &entry)?;
        requeue_draft(&tx, id, Some((&before, &after)))?;
        tx.commit()?;
        Ok(())
    }

    pub fn profile(&self) -> Result<Profile> {
        read_profile(&self.0)
    }

    pub fn save_profile(&self, profile: &Profile) -> Result<()> {
        write_profile(&self.0, profile)
    }

    pub fn ai_provider(&self) -> Result<Option<Provider>> {
        let profiles = self.provider_profiles()?;
        if !profiles.ai_enabled() {
            return Ok(None);
        }
        Ok(profiles.active(ProviderKind::Ai).and_then(|profile| match &profile.connection {
            ProviderConnection::Ai(provider) => Some(provider.clone()),
            _ => None,
        }))
    }

    pub fn provider_profiles(&self) -> Result<ProviderProfiles> {
        read_provider_profiles(&self.0)
    }

    pub fn update_provider_profiles(&mut self, edit: impl FnOnce(&mut ProviderProfiles) -> Result<()>) -> Result<ProviderProfiles> {
        let tx = self.0.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut profiles = read_provider_profiles(&tx)?;
        edit(&mut profiles)?;
        cloud::detach_if_changed(&tx, &profiles)?;
        tx.execute(
            "INSERT INTO settings(key,data) VALUES ('provider_profiles',?)
             ON CONFLICT(key) DO UPDATE SET data=excluded.data",
            [serde_json::to_string(&profiles)?],
        )?;
        tx.commit()?;
        Ok(profiles)
    }

    pub fn apply_month_fill(
        &mut self,
        changes: &[(NaiveDate, Entry, Entry)],
        reviewed_punches: &BTreeMap<NaiveDate, &[Punch]>,
        profile: &Profile,
    ) -> Result<()> {
        let tx = self.0.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current_profile = read_profile(&tx)?;
        ensure!(current_profile.timezone == profile.timezone && current_profile.calendar == profile.calendar,
            "The reporting calendar changed. Generate a fresh month draft.");
        for (date, before, after) in changes {
            if let Some(punches) = reviewed_punches.get(date) {
                let (start, end) = reporting_day_bounds(*date, profile.timezone)?;
                ensure!(read_closed_punches(&tx, start, end)? == *punches,
                    "Recorded punch sessions for {date} changed. Generate a fresh month draft.");
            }
            let saved: Option<String> = tx.query_row(
                "SELECT data FROM entries WHERE date=?", [date.to_string()], |row| row.get(0),
            ).optional()?;
            let saved: Entry = saved.map(|data| serde_json::from_str(&data)).transpose()?.unwrap_or_default();
            ensure!(&saved == before, "The entry for {date} changed. Generate a fresh month draft.");
            ensure!(!current_profile.calendar.is_full_day_leave(*date, &saved), "{date} is a full day of leave.");
            write_entry(&tx, *date, after)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn todos(&self) -> Result<Vec<Todo>> {
        self.objects("SELECT data FROM todos ORDER BY id DESC")
    }

    pub fn add_todo(&mut self, mut todo: Todo) -> Result<()> {
        let tx = self.0.transaction()?;
        tx.execute("INSERT INTO todos(data) VALUES ('{}')", [])?;
        todo.id = tx.last_insert_rowid();
        write_todo(&tx, &todo)?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_todo_status(&mut self, id: i64, status: TaskStatus) -> Result<bool> {
        let tx = self.0.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let data: String = tx.query_row("SELECT data FROM todos WHERE id=?", [id], |row| row.get(0))
            .context("Could not load the task to move it.")?;
        let mut task: Todo = serde_json::from_str(&data)?;
        if task.status == status {
            return Ok(false);
        }
        task.status = status;
        write_todo(&tx, &task)?;
        tx.commit()?;
        Ok(true)
    }

    pub fn punch_in(&mut self, project: usize, task_id: Option<i64>) -> Result<()> {
        let tx = self.0.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = task_id.map(|id| {
            let data: String = tx.query_row("SELECT data FROM todos WHERE id=?", [id], |row| row.get(0))?;
            serde_json::from_str::<Todo>(&data).map_err(anyhow::Error::from)
        }).transpose()?;
        let project = task.as_ref().map_or(project, |task| task.project);
        ensure!(!tx.query_row("SELECT EXISTS(SELECT 1 FROM punches WHERE end IS NULL)", [], |row| row.get::<_, bool>(0))?,
            "Punch out of the current session before starting another.");
        if let Some(mut task) = task {
            ensure!(task.status != TaskStatus::Done, "Move the task back to To do before tracking it.");
            tx.execute("INSERT INTO punches(project,task_id,task_title,start) VALUES (?,?,?,?)",
                params![project as i64, task_id, task.title, Utc::now().to_rfc3339()])?;
            task.status = TaskStatus::InProgress;
            write_todo(&tx, &task)?;
        } else {
            tx.execute("INSERT INTO punches(project,start) VALUES (?,?)", params![project as i64, Utc::now().to_rfc3339()])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn punch_out(&self) -> Result<()> {
        ensure!(self.0.execute("UPDATE punches SET end=? WHERE end IS NULL", [Utc::now().to_rfc3339()])? == 1, "No session is running.");
        Ok(())
    }

    pub fn closed_punches_between(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<Punch>> {
        read_closed_punches(&self.0, start, end)
    }

    pub fn punches(&self) -> Result<Vec<Punch>> {
        let mut query = self.0.prepare("SELECT id,project,task_title,start,end FROM punches ORDER BY id DESC LIMIT 100")?;
        read_punches(&mut query, [])
    }

    pub fn correct_punch(&mut self, punch: &Punch, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<()> {
        let old_end = punch.end.context("Punch out before editing this session.")?;
        let now = Utc::now();
        ensure!(start < end && end <= now, "Use a start before the end and keep both times in the past.");
        if [punch.start, old_end] == [start, end] { return Ok(()); }
        let tx = self.0.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let old_start = punch.start.to_rfc3339();
        let old_end = old_end.to_rfc3339();
        let start = start.to_rfc3339();
        let end = end.to_rfc3339();
        let overlap: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM punches WHERE id <> ?1
             AND julianday(start) < julianday(?3)
             AND (end IS NULL OR julianday(end) > julianday(?2)))",
            params![punch.id, start, end], |row| row.get(0),
        )?;
        ensure!(!overlap, "The corrected time overlaps another punch session.");
        let updated = tx.execute(
            "UPDATE punches SET start=?1, end=?2 WHERE id=?3 AND start=?4 AND end=?5",
            params![start, end, punch.id, old_start, old_end],
        )?;
        ensure!(updated == 1, "The session changed. Reopen it to review the latest times.");
        tx.execute(
            "INSERT INTO punch_corrections(punch_id, previous_start, previous_end, new_start, new_end, changed)
             VALUES (?,?,?,?,?,?)",
            params![punch.id, old_start, old_end, start, end, now.to_rfc3339()],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn punch_corrections(&self, id: i64) -> Result<Vec<PunchCorrection>> {
        let mut query = self.0.prepare(
            "SELECT previous_start, previous_end, new_start, new_end, changed
             FROM punch_corrections WHERE punch_id=? ORDER BY id DESC",
        )?;
        let rows = query.query_map([id], |row| {
            Ok([row.get::<_, String>(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?])
        })?;
        rows.map(|row| {
            let [old_start, old_end, start, end, changed] = row?;
            Ok(PunchCorrection {
                before: [old_start.parse()?, old_end.parse()?],
                after: [start.parse()?, end.parse()?],
                changed: changed.parse()?,
            })
        }).collect()
    }

    fn objects<T: serde::de::DeserializeOwned>(&self, sql: &str) -> Result<Vec<T>> {
        let mut query = self.0.prepare(sql)?;
        let rows = query.query_map([], |row| row.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }
}

fn read_closed_punches(db: &Connection, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<Vec<Punch>> {
    let mut query = db.prepare(
        "SELECT id, project, task_title, start, end FROM punches
         WHERE julianday(start) <= julianday(?2) AND julianday(end) >= julianday(?1)
         ORDER BY id",
    )?;
    read_punches(&mut query, [start.to_rfc3339(), end.to_rfc3339()])
}

fn read_punches(query: &mut rusqlite::Statement<'_>, parameters: impl rusqlite::Params) -> Result<Vec<Punch>> {
    let rows = query.query_map(parameters, |row| {
        Ok((row.get(0)?, row.get::<_, u16>(1)?, row.get(2)?, row.get::<_, String>(3)?, row.get::<_, Option<String>>(4)?))
    })?;
    rows.map(|row| {
        let (id, project, task_title, start, end) = row?;
        Ok(Punch { id, project: usize::from(project), task_title, start: start.parse()?, end: end.map(|value| value.parse()).transpose()? })
    }).collect()
}

fn read_projects(db: &Connection) -> Result<Vec<Project>> {
    let mut query = db.prepare("SELECT id,name FROM projects ORDER BY id")?;
    let rows = query.query_map([], |row| {
        Ok(Project { id: usize::from(row.get::<_, u16>(0)?), name: row.get(1)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn write_profile(db: &Connection, profile: &Profile) -> Result<()> {
    db.execute("INSERT INTO settings(key,data) VALUES ('profile',?) ON CONFLICT(key) DO UPDATE SET data=excluded.data",
        [serde_json::to_string(profile)?])?;
    Ok(())
}

fn read_profile(db: &Connection) -> Result<Profile> {
    let data: Option<String> = db.query_row("SELECT data FROM settings WHERE key='profile'", [], |row| row.get(0)).optional()?;
    Ok(data.map(|data| serde_json::from_str(&data)).transpose()?.unwrap_or_default())
}

fn read_provider_profiles(db: &Connection) -> Result<ProviderProfiles> {
    let saved: Option<String> = db.query_row(
        "SELECT data FROM settings WHERE key='provider_profiles'", [], |row| row.get(0),
    ).optional()?;
    if let Some(saved) = saved {
        return Ok(serde_json::from_str(&saved)?);
    }
    let legacy: Option<String> = db.query_row(
        "SELECT data FROM settings WHERE key='ai_month_provider'", [], |row| row.get(0),
    ).optional()?;
    Ok(ProviderProfiles::from_legacy(legacy.map(|data| serde_json::from_str(&data)).transpose()?))
}

fn write_todo(db: &Connection, todo: &Todo) -> Result<()> {
    ensure!(db.execute("UPDATE todos SET data=? WHERE id=?", params![serde_json::to_string(todo)?, todo.id])? == 1, "Task was removed.");
    Ok(())
}

fn write_entry(db: &Connection, date: NaiveDate, entry: &Entry) -> Result<()> {
    entry.validate()?;
    db.execute("INSERT INTO entries(date,data) VALUES (?,?) ON CONFLICT(date) DO UPDATE SET data=excluded.data",
        params![date.to_string(), serde_json::to_string(entry)?])?;
    Ok(())
}

fn requeue_unallocated_drafts(db: &Connection, date: &str, entry: &Entry) -> Result<usize> {
    let mut query = db.prepare(
        "SELECT drafts.id, drafts.project, before_activity, after_activity
         FROM drafts LEFT JOIN draft_applications ON draft_applications.draft_id = drafts.id
         WHERE drafts.date = ? AND drafts.state = 'applied'",
    )?;
    let removed = query.query_map([date], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, Option<String>>(2)?, row.get::<_, Option<String>>(3)?))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    drop(query);
    let mut count = 0;
    for (id, project, before, after) in removed {
        let project = usize::try_from(project).context("Invalid draft project.")?;
        if !entry.allocations.get(project).is_some_and(|allocation| allocation.is_filled()) {
            requeue_draft(db, id, before.as_deref().zip(after.as_deref()))?;
            count += 1;
        }
    }
    Ok(count)
}

fn requeue_draft(db: &Connection, id: i64, application: Option<(&str, &str)>) -> Result<()> {
    let reviewed = application.and_then(|(before, after)| {
        if before.trim().is_empty() || before == after {
            Some(after.trim())
        } else {
            after.strip_prefix(before)?.strip_prefix('\n').map(str::trim)
        }
    }).filter(|activity| !activity.is_empty());
    if let Some(activity) = reviewed {
        db.execute("UPDATE drafts SET state = 'pending', data = json_set(data, '$.reviewed_activity', ?) WHERE id = ?",
            params![activity, id])?;
    } else {
        db.execute("UPDATE drafts SET state = 'pending' WHERE id = ?", [id])?;
    }
    db.execute("DELETE FROM draft_applications WHERE draft_id = ?", [id])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removing_an_allocation_requeues_only_its_applied_drafts_and_recovers_older_removals() -> Result<()> {
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
        fs::create_dir_all(&target)?;
        let directory = tempfile::tempdir_in(target)?;
        let path = directory.path().join("worklog.sqlite3");
        let date = NaiveDate::from_ymd_opt(2026, 12, 1).context("Test date")?;
        let later = date.succ_opt().context("Test date")?;
        let draft = |day: NaiveDate, project, identity| serde_json::from_value::<Draft>(serde_json::json!({
            "project": project, "work_date": day, "commit_date": "2026-12-01T10:00:00+05:30",
            "repository": "Repository", "author": "Author", "commit": identity, "identity": identity,
            "files": [], "activity": "Commit subject"
        }));
        {
            let mut store = Store::open(&path)?;
            let projects = store.save_settings(&Profile::default(), &[(None, "Other project".into())])?;
            let first = projects.iter().find(|project| project.name == "Common").context("Missing Common project")?.id;
            let other = projects.iter().find(|project| project.name == "Other project").context("Missing test project")?.id;
            store.add_drafts(&[
                draft(date, first, "first")?, draft(date, first, "second")?,
                draft(date, first, "dismissed")?, draft(date, other, "other-project")?,
                draft(later, first, "later")?,
            ])?;
            for saved in store.pending()? {
                if saved.draft.identity == "dismissed" {
                    store.dismiss_draft(saved.id)?;
                } else {
                    store.apply_draft(saved.id, &format!("Reviewed {}.", saved.draft.identity))?;
                }
            }
            let mut entry = store.entry(date)?;
            *entry.allocation_mut(first) = Default::default();
            assert_eq!(store.save_entry(date, &entry)?, 2);
            assert_eq!(store.applied_drafts()?.len(), 2);
            let pending = store.pending()?;
            assert_eq!(pending.len(), 2);
            assert_eq!(pending[0].draft.reviewed_activity.as_deref(), Some("Reviewed first."));
            assert_eq!(pending[1].draft.reviewed_activity.as_deref(), Some("Reviewed second."));
            store.apply_draft(pending[0].id, pending[0].draft.reviewed_activity.as_deref().context("Missing review text")?)?;
            assert_eq!(store.entry(date)?.allocations[first].activity, "Reviewed first.");
            assert_eq!(store.entry(date)?.allocations[other].activity, "Reviewed other-project.");

            // Simulate an older build saving the entry without reopening its draft.
            write_entry(&store.0, later, &Entry::default())?;
            store.0.pragma_update(None, "user_version", 5)?;
        }
        let store = Store::open(&path)?;
        let pending = store.pending()?;
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].draft.identity, "later");
        assert_eq!(pending[0].draft.reviewed_activity.as_deref(), Some("Reviewed later."));
        Ok(())
    }

    #[test]
    fn moving_a_tracked_task_back_to_todo_keeps_its_details_and_session() -> Result<()> {
        let mut store = Store::open(Path::new(":memory:"))?;
        let project = store.projects()?[0].id;
        let due = NaiveDate::from_ymd_opt(2026, 12, 15);
        store.add_todo(Todo {
            id: 0, title: "Review design".into(), project, due,
            notes: "Confirm the layout".into(), status: TaskStatus::Todo,
        })?;
        let id = store.todos()?[0].id;
        store.punch_in(project, Some(id))?;
        assert_eq!(store.todos()?[0].status, TaskStatus::InProgress);
        assert!(store.set_todo_status(id, TaskStatus::Todo)?);
        assert!(!store.set_todo_status(id, TaskStatus::Todo)?);
        let tasks = store.todos()?;
        let task = &tasks[0];
        assert_eq!(task.status, TaskStatus::Todo);
        assert_eq!((task.project, task.due, task.notes.as_str()), (project, due, "Confirm the layout"));
        assert!(store.punches()?.iter().any(|punch| punch.end.is_none() && punch.task_title.as_deref() == Some("Review design")));
        Ok(())
    }

    #[test]
    fn legacy_ai_selection_and_named_cloud_profiles_are_independent() -> Result<()> {
        use crate::provider_profiles::CloudKind;

        let mut store = Store::open(Path::new(":memory:"))?;
        let ai = Provider::new("https://ai.example.invalid/v1", "test-model")?;
        store.0.execute("INSERT INTO settings(key,data) VALUES ('ai_month_provider',?)",
            [serde_json::to_string(&ai)?])?;
        assert_eq!(store.ai_provider()?, Some(ai.clone()));

        store.update_provider_profiles(|profiles| {
            profiles.save(None, "Company", ProviderConnection::cloud(CloudKind::Supabase, "https://cloud.example.invalid")?, "")?;
            profiles.save(None, "Custom", ProviderConnection::cloud(CloudKind::CustomHttp, "https://sync.example.invalid")?, "")?;
            let id = profiles.list(ProviderKind::Cloud).find(|profile| profile.name == "Custom").map(|profile| profile.id);
            profiles.select(ProviderKind::Cloud, id)
        })?;
        assert_eq!(store.ai_provider()?, Some(ai.clone()));
        store.update_provider_profiles(|profiles| profiles.set_ai_enabled(false))?;

        let profiles = store.provider_profiles()?;
        assert!(store.ai_provider()?.is_none());
        let selected_ai = profiles.active(ProviderKind::Ai).map(|profile| profile.id);
        assert!(selected_ai.is_some());
        assert_eq!(profiles.list(ProviderKind::Ai).count(), 1);
        assert_eq!(profiles.list(ProviderKind::Cloud).count(), 2);
        assert_eq!(profiles.active(ProviderKind::Cloud).map(|profile| profile.name.as_str()), Some("Custom"));
        store.update_provider_profiles(|profiles| profiles.set_ai_enabled(true))?;
        assert_eq!(store.ai_provider()?, Some(ai));
        store.update_provider_profiles(|profiles| profiles.select(ProviderKind::Ai, None))?;
        store.update_provider_profiles(|profiles| profiles.select(ProviderKind::Ai, selected_ai))?;
        assert!(store.ai_provider()?.is_none());
        Ok(())
    }

    #[test]
    fn month_fill_rolls_back_when_a_reviewed_day_has_changed() -> Result<()> {
        let mut store = Store::open(Path::new(":memory:"))?;
        let first = NaiveDate::from_ymd_opt(2026, 12, 2).context("Test date")?;
        let second = first.succ_opt().context("Test date")?;
        let blank = Entry::default();
        let mut proposed = blank.clone();
        proposed.allocation_mut(2).activity = "Updated tests.".into();
        let mut manual = blank.clone();
        manual.allocation_mut(2).activity = "Existing activity.".into();
        store.save_entry(second, &manual)?;
        let changes = [(first, blank.clone(), proposed.clone()), (second, blank.clone(), proposed)];
        assert!(store.apply_month_fill(&changes, &BTreeMap::new(), &Profile::default()).is_err());
        assert_eq!(store.entry(first)?, blank);
        assert_eq!(store.entry(second)?, manual);
        Ok(())
    }

    #[test]
    fn repository_stays_on_its_project_until_explicitly_moved() -> Result<()> {
        let mut store = Store::open(Path::new(":memory:"))?;
        let projects = store.save_settings(&Profile::default(), &[(None, "Engineering".into())])?;
        let project = projects.iter().find(|project| project.name == "Engineering").context("Missing project")?;
        let common = projects.iter().find(|project| project.name == "Common").context("Missing Common project")?;
        let mut repository = Repository {
            name: "Application".into(), path: "application".into(), project: project.id,
            authors: "Developer".into(),
        };
        store.add_repository(&repository)?;
        repository.project = common.id;
        assert!(store.add_repository(&repository).is_err());
        assert_eq!(store.repositories()?[0].project, project.id);
        repository.project = project.id;
        store.move_repository(&repository, common.id)?;
        assert_eq!(store.repositories()?[0].project, common.id);
        assert!(store.move_repository(&repository, project.id).is_err());
        assert!(store.disconnect_repository(&repository).is_err());
        repository.project = common.id;
        store.disconnect_repository(&repository)?;
        assert!(store.repositories()?.is_empty());
        assert_eq!(store.projects()?.len(), projects.len());
        store.add_repository(&repository)?;
        Ok(())
    }

    #[test]
    fn existing_profile_follows_system_until_a_theme_is_saved() -> Result<()> {
        let store = Store::open(Path::new(":memory:"))?;
        store.0.execute(
            "INSERT INTO settings(key,data) VALUES ('profile',?)",
            [r#"{"timezone":"Asia/Kolkata"}"#],
        )?;
        let profile = store.profile()?;
        assert_eq!(profile.theme, ThemePreference::System);
        assert!(!profile.sidebar_collapsed);
        store.save_profile(&Profile { theme: ThemePreference::Dark, sidebar_collapsed: true, ..profile })?;
        let saved = store.profile()?;
        assert_eq!((saved.theme, saved.timezone, saved.sidebar_collapsed),
            (ThemePreference::Dark, chrono_tz::Asia::Kolkata, true));
        Ok(())
    }

    #[test]
    fn invalid_project_changes_leave_all_settings_untouched() -> Result<()> {
        let mut store = Store::open(Path::new(":memory:"))?;
        let profile = Profile { theme: ThemePreference::Dark, ..Profile::default() };
        let changes = [(None, "Release".to_owned()), (None, "COMMON".to_owned())];
        assert!(store.save_settings(&profile, &changes).is_err());
        assert_eq!(store.profile()?.theme, ThemePreference::System);
        assert_eq!(store.projects()?.into_iter().map(|project| project.name).collect::<Vec<_>>(), ["Common"]);
        Ok(())
    }

    #[test]
    fn applying_settings_can_swap_project_names_without_changing_ids() -> Result<()> {
        let mut store = Store::open(Path::new(":memory:"))?;
        let profile = Profile::default();
        let projects = store.save_settings(&profile, &[(None, "Release".into())])?;
        let first = projects[0].id;
        let second = projects[1].id;
        let projects = store.save_settings(&profile, &[(Some(first), "Release".into()), (Some(second), "Common".into())])?;
        assert_eq!(projects.into_iter().map(|project| (project.id, project.name)).collect::<Vec<_>>(),
            [(first, "Release".into()), (second, "Common".into())]);
        Ok(())
    }
    #[test]
    fn punch_correction_updates_the_session_and_records_the_original() -> Result<()> {
        let mut store = Store::open(Path::new(":memory:"))?;
        let start: DateTime<Utc> = "2020-01-01T09:00:00+00:00".parse()?;
        let end = start + chrono::TimeDelta::hours(1);
        store.0.execute("INSERT INTO punches (project,start,end) VALUES (2,?,?)", [start.to_rfc3339(), end.to_rfc3339()])?;
        let punch = store.punches()?.remove(0);
        let corrected_end = end + chrono::TimeDelta::minutes(15);
        store.correct_punch(&punch, start, corrected_end)?;
        let history = store.punch_corrections(punch.id)?;
        assert_eq!(store.punches()?[0].end, Some(corrected_end));
        assert_eq!(history[0].before, [start, end]);
        assert_eq!(history[0].after, [start, corrected_end]);
        assert!(store.correct_punch(&punch, start, end + chrono::TimeDelta::minutes(30)).is_err());
        Ok(())
    }
}

