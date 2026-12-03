use std::{collections::BTreeSet, io::Write, ops::RangeInclusive, path::Path, process::{Command, Output, Stdio}};

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, FixedOffset, NaiveDate};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Repository {
    pub name: String,
    pub path: String,
    pub project: usize,
    pub authors: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Draft {
    pub project: usize,
    pub work_date: NaiveDate,
    pub commit_date: DateTime<FixedOffset>,
    pub repository: String,
    pub author: String,
    pub commit: String,
    pub identity: String,
    pub files: Vec<String>,
    #[serde(rename = "activity")]
    subject: String,
    #[serde(default)]
    pub reviewed_activity: Option<String>,
}

impl Draft {
    pub fn change_category(&self) -> ChangeCategory {
        subject_category(&self.subject)
    }

    pub fn subject(&self) -> &str {
        &self.subject
    }
}

fn git(path: &Path, args: &[&str]) -> Result<Output> {
    let output = Command::new("git").env("GIT_NO_LAZY_FETCH", "1").arg("-C").arg(path).args(args).output()
        .context("Could not start Git. Install Git and make it available on PATH.")?;
    ensure!(output.status.success(), "Git could not read {}. {}", path.display(), String::from_utf8_lossy(&output.stderr).trim());
    Ok(output)
}

pub fn repository_name(path: &Path) -> Result<String> {
    let output = git(path, &["rev-parse", "--show-toplevel"])?;
    let root = String::from_utf8(output.stdout).context("Git returned an unreadable working tree path.")?;
    let root = Path::new(root.trim_end_matches(['\r', '\n']));
    ensure!(root.is_absolute(), "Git did not return an absolute working tree path.");
    Ok(root.file_name().unwrap_or(root.as_os_str()).to_string_lossy().into_owned())
}

fn check_repository(path: &Path, run_git: &impl Fn(&Path, &[&str]) -> Result<Output>) -> Result<()> {
    let output = run_git(path, &["rev-parse", "--is-inside-work-tree"])?;
    ensure!(output.stdout.trim_ascii() == b"true", "Choose a repository working tree.");
    Ok(())
}

#[derive(Clone, Copy, Debug, Ord, PartialOrd, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeCategory {
    Feature,
    Fix,
    Refactor,
    Tests,
    Documentation,
    Build,
    Maintenance,
    Other,
}

pub struct HistoryCommit {
    pub project: usize,
    pub date: NaiveDate,
    pub commit: String,
    pub subject: String,
    pub files_changed: usize,
    pub category: ChangeCategory,
}

#[derive(Clone)]
pub struct WorkingFile {
    pub project: usize,
    pub date: NaiveDate,
    pub repository: String,
    pub path: String,
    pub reference: Option<RelatedCommit>,
}

#[derive(Clone)]
pub struct RelatedCommit {
    pub hash: String,
    pub subject: String,
    pub date: NaiveDate,
    pub category: ChangeCategory,
}

pub fn changed_working_files(
    repositories: &[Repository], month: NaiveDate, timezone: Tz,
) -> Result<Vec<WorkingFile>> {
    changed_working_files_with(repositories, month, timezone, git)
}

pub(crate) fn changed_working_files_with(
    repositories: &[Repository],
    month: NaiveDate,
    timezone: Tz,
    run_git: impl Fn(&Path, &[&str]) -> Result<Output>,
) -> Result<Vec<WorkingFile>> {
    let next = month.checked_add_months(chrono::Months::new(1)).context("Invalid month.")?;
    let mut files = Vec::new();
    let mut seen = BTreeSet::new();
    for repository in repositories {
        let path = Path::new(&repository.path);
        let root = run_git(path, &["rev-parse", "--show-toplevel"])?;
        let root = std::fs::canonicalize(String::from_utf8_lossy(&root.stdout).trim_end_matches(['\r', '\n']))
            .context("Could not resolve the Git working tree.")?;
        let status = run_git(path, &["--no-optional-locks", "status", "--porcelain=v1", "-z", "--untracked-files=no", "--no-renames"])?;
        for row in status.stdout.split(|byte| *byte == 0) {
            if row.len() < 4 || !row[..2].contains(&b'M') {
                continue;
            }
            let Ok(name) = std::str::from_utf8(&row[3..]) else { continue };
            let Ok(file) = root.join(name).canonicalize() else { continue };
            if !file.starts_with(&root) || !seen.insert((repository.project, file.clone())) {
                continue;
            }
            let Ok(modified) = file.metadata().and_then(|metadata| metadata.modified()) else { continue };
            let date = DateTime::<chrono::Utc>::from(modified).with_timezone(&timezone).date_naive();
            if !(month..next).contains(&date) {
                continue;
            }
            let literal = format!(":(top,literal){name}");
            let history = run_git(path, &["log", "-1", "--use-mailmap", "--no-show-signature", "-z",
                "--format=%H%x00%aI%x00%aN%x00%aE%x00%s", "--", &literal])?;
            let fields: Vec<_> = history.stdout.strip_suffix(b"\0").unwrap_or(&history.stdout)
                .split(|byte| *byte == 0).map(String::from_utf8_lossy).collect();
            let reference = match fields.as_slice() {
                [hash, timestamp, author, email, subject] if repository.authors.split(',').map(str::trim)
                    .any(|identity| identity.eq_ignore_ascii_case(author) || identity.eq_ignore_ascii_case(email)) => {
                    let commit_date = DateTime::parse_from_rfc3339(timestamp)?.with_timezone(&timezone).date_naive();
                    (commit_date <= date).then(|| RelatedCommit {
                        hash: hash.to_string(), subject: subject.to_string(),
                        date: commit_date, category: subject_category(subject),
                    })
                }
                _ => None,
            };
            files.push(WorkingFile {
                project: repository.project, date, repository: repository.name.clone(), path: name.to_owned(), reference,
            });
        }
    }
    Ok(files)
}

pub fn month_history(repositories: &[Repository], month: NaiveDate, timezone: Tz) -> Result<Vec<HistoryCommit>> {
    month_history_with(repositories, month, timezone, git)
}

pub(crate) fn month_history_with(
    repositories: &[Repository],
    month: NaiveDate,
    timezone: Tz,
    run_git: impl Fn(&Path, &[&str]) -> Result<Output>,
) -> Result<Vec<HistoryCommit>> {
    let next_month = month.checked_add_months(chrono::Months::new(1)).context("Invalid month.")?;
    let mut commits = Vec::new();
    let mut seen = BTreeSet::new();
    for repository in repositories {
        let path = Path::new(&repository.path);
        check_repository(path, &run_git)?;
        let authors: Vec<_> = repository.authors.split(',').map(str::trim).filter(|author| !author.is_empty()).collect();
        let log = run_git(path, &[
            "log", "--all", "--no-merges", "--use-mailmap", "--no-notes", "--no-show-signature",
            "--no-decorate", "-z", "--format=%H%x00%aI%x00%aN%x00%aE%x00%s",
        ])?;
        for fields in log.stdout.split(|byte| *byte == 0).collect::<Vec<_>>().chunks_exact(5) {
            let [commit, date, author, email, subject] = fields else { continue; };
            let [commit, date, author, email, subject] =
                [commit, date, author, email, subject].map(|field| String::from_utf8_lossy(field));
            let date = DateTime::parse_from_rfc3339(&date)?.with_timezone(&timezone).date_naive();
            if date < month || date >= next_month
                || !authors.iter().any(|name| author.eq_ignore_ascii_case(name) || email.eq_ignore_ascii_case(name))
                || !seen.insert((repository.project, commit.to_string())) {
                continue;
            }
            // Name-only Git metadata stays local. This scan never requests a patch or a blob.
            let files = run_git(path, &[
                "diff-tree", "--root", "--no-commit-id", "--no-ext-diff", "--no-textconv",
                "--no-renames", "-r", "--name-only", "-z", &commit, "--",
            ])?;
            commits.push(HistoryCommit {
                project: repository.project,
                date,
                commit: commit.into_owned(),
                subject: subject.to_string(),
                files_changed: files.stdout.split(|byte| *byte == 0).filter(|path| !path.is_empty()).count(),
                category: subject_category(&subject),
            });
        }
    }
    commits.sort_by(|left, right| (left.date, left.project, &left.commit).cmp(&(right.date, right.project, &right.commit)));
    Ok(commits)
}

fn subject_category(subject: &str) -> ChangeCategory {
    let prefix = subject.split([':', '(', '!', ' ']).next().unwrap_or_default();
    match prefix.to_ascii_lowercase().as_str() {
        "feat" | "feature" | "add" => ChangeCategory::Feature,
        "fix" | "repair" => ChangeCategory::Fix,
        "refactor" | "perf" => ChangeCategory::Refactor,
        "test" | "tests" => ChangeCategory::Tests,
        "docs" | "document" => ChangeCategory::Documentation,
        "build" | "ci" => ChangeCategory::Build,
        "chore" | "style" => ChangeCategory::Maintenance,
        _ => ChangeCategory::Other,
    }
}

pub fn scan(repositories: &[Repository], dates: RangeInclusive<NaiveDate>, timezone: Tz) -> Result<Vec<Draft>> {
    scan_with(repositories, dates, timezone, git)
}

fn scan_with(
    repositories: &[Repository],
    dates: RangeInclusive<NaiveDate>,
    timezone: Tz,
    run_git: impl Fn(&Path, &[&str]) -> Result<Output>,
) -> Result<Vec<Draft>> {
    let mut drafts = Vec::new();
    let mut seen = BTreeSet::new();
    for repository in repositories {
        let path = Path::new(&repository.path);
        check_repository(path, &run_git)?;
        let log = run_git(path, &["log", "--all", "--no-merges", "--use-mailmap", "-z",
            "--format=%H%x00%aI%x00%cI%x00%aN%x00%aE%x00%s%x00%B"])?;
        let authors: Vec<_> = repository.authors.split(',').map(str::trim).filter(|author| !author.is_empty()).collect();
        for fields in log.stdout.strip_suffix(b"\0").unwrap_or(&log.stdout).split(|byte| *byte == 0).collect::<Vec<_>>().chunks_exact(7) {
            let [commit, author_date, commit_date, author, email, subject, body] = fields else { continue };
            let [commit, author_date, commit_date, author, email, subject, body] =
                [commit, author_date, commit_date, author, email, subject, body].map(|field| String::from_utf8_lossy(field));
            let day = DateTime::parse_from_rfc3339(&author_date)?.with_timezone(&timezone).date_naive();
            if !dates.contains(&day)
                || !authors.iter().any(|name| author.eq_ignore_ascii_case(name) || email.eq_ignore_ascii_case(name)) {
                continue;
            }
            let identity = match body.lines().rev().find_map(|line| line.strip_prefix("Change-Id:").map(str::trim).filter(|value| !value.is_empty())) {
                Some(change_id) => change_id.to_owned(),
                None => patch_id(run_git(path, &["show", "--format=", "--patch", "--no-ext-diff", "--no-textconv", &commit, "--"])?, &commit)?,
            };
            if !seen.insert((day, repository.project, identity.clone())) {
                continue;
            }
            let files = run_git(path, &["diff-tree", "--root", "--no-commit-id", "-r", "--name-only", "-z", &commit])?;
            drafts.push(Draft {
                project: repository.project,
                work_date: day,
                commit_date: DateTime::parse_from_rfc3339(&commit_date)?,
                repository: repository.name.clone(),
                author: format!("{author} <{email}>"),
                commit: commit.into_owned(),
                identity,
                files: files.stdout.split(|byte| *byte == 0).filter(|file| !file.is_empty())
                    .map(|file| String::from_utf8_lossy(file).into_owned()).collect(),
                subject: subject.trim().to_owned(),
                reviewed_activity: None,
            });
        }
    }
    Ok(drafts)
}

fn patch_id(patch: Output, commit: &str) -> Result<String> {
    let mut process = Command::new("git").arg("patch-id").arg("--stable")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut input = process.stdin.take().context("Could not open Git patch input.")?;
    let written = input.write_all(&patch.stdout);
    drop(input);
    let output = process.wait_with_output()?;
    ensure!(output.status.success(), "Git patch ID failed. {}", String::from_utf8_lossy(&output.stderr).trim());
    written?;
    Ok(String::from_utf8_lossy(&output.stdout).split_whitespace().next().unwrap_or(commit).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[test]
    fn undo_preserves_previous_activity_and_refuses_to_overwrite_newer_edits() -> Result<()> {
        let mut store = Store::open(Path::new(":memory:"))?;
        let project = store.projects()?[0].id;
        let commit_date = DateTime::parse_from_rfc3339("2026-12-01T10:00:00+05:30")?;
        let date = commit_date.date_naive();
        store.add_drafts(&[Draft {
            project, work_date: date, commit_date, repository: "Test repo".into(),
            author: "Test author".into(), commit: "commit".into(), identity: "identity".into(),
            files: Vec::new(), subject: "fix: Test issue".into(), reviewed_activity: None,
        }])?;
        let mut entry = crate::timesheet::Entry::default();
        entry.allocation_mut(project).activity = "Manual activity.".into();
        entry.allocation_mut(project).minutes = 40;
        store.save_entry(date, &entry)?;
        let id = store.pending()?[0].id;
        let saved_entry = |store: &Store| {
            store.month(date)?.into_iter().find_map(|(day, entry)| (day == date).then_some(entry))
                .context("Missing test entry")
        };
        store.apply_draft(id, "Reviewed activity.")?;
        assert!(store.applied_drafts()?[0].can_undo);
        store.undo_draft(id)?;
        assert_eq!(saved_entry(&store)?, entry);
        assert_eq!(store.pending()?[0].id, id);

        store.apply_draft(id, "Reviewed activity.")?;
        entry.allocation_mut(project).activity = "Edited after application.".into();
        store.save_entry(date, &entry)?;
        assert!(store.undo_draft(id).is_err());
        assert_eq!(saved_entry(&store)?, entry);
        Ok(())
    }

    #[test]
    fn month_scan_queues_matching_commits_on_their_reporting_dates_once() -> Result<()> {
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
        std::fs::create_dir_all(&target)?;
        let repo = tempfile::tempdir_in(target)?;
        let path = repo.path();
        let run = |path: &Path, args: &[&str], timestamp: &str| -> Result<Output> {
            let output = Command::new("git").arg("-C").arg(path)
                .arg("-c").arg(format!("safe.directory={}", path.display().to_string().replace('\\', "/")))
                .arg("-c").arg(format!("core.hooksPath={}", path.join("no-hooks").display()))
                .args(["-c", "user.name=Test Author", "-c", "user.email=author@example.invalid", "-c", "commit.gpgsign=false"])
                .env("GIT_AUTHOR_DATE", timestamp).env("GIT_COMMITTER_DATE", timestamp)
                .args(args).output()?;
            ensure!(output.status.success(), "Test Git command failed: {}", String::from_utf8_lossy(&output.stderr));
            Ok(output)
        };
        run(path, &["init", "--quiet"], "2026-12-01T10:00:00Z")?;
        run(path, &["commit", "--quiet", "--allow-empty", "-m", "First activity"], "2026-12-01T10:00:00Z")?;
        run(path, &["commit", "--quiet", "--allow-empty", "-m", "Second activity"], "2026-12-01T22:00:00Z")?;
        let mut store = Store::open(Path::new(":memory:"))?;
        let project = store.projects()?[0].id;
        let repositories = [Repository {
            name: "Test repository".into(), path: path.to_string_lossy().into_owned(),
            project, authors: "author@example.invalid".into(),
        }];
        let first = NaiveDate::from_ymd_opt(2026, 12, 1).context("Test date")?;
        let second = first.succ_opt().context("Test date")?;
        let scan = |dates| scan_with(&repositories, dates, chrono_tz::Asia::Kolkata, |path, args| {
            run(path, args, "2026-12-01T10:00:00Z")
        });
        let selected = scan(second..=second)?;
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].subject, "Second activity");
        assert_eq!(store.add_drafts(&selected)?, 1);
        let month = scan(first..=second)?;
        assert_eq!(store.add_drafts(&month)?, 1);
        assert_eq!(store.add_drafts(&month)?, 0);
        let pending = store.pending()?;
        assert_eq!(pending.iter().map(|draft| draft.draft.work_date).collect::<Vec<_>>(), [second, first]);
        let dismissed = pending[0].id;
        let applied = pending[1].id;
        store.dismiss_draft(dismissed)?;
        store.apply_draft(applied, "Reviewed first activity.")?;
        assert!(store.pending()?.is_empty());
        assert_eq!(store.add_drafts(&month)?, 1);
        assert_eq!(store.pending()?.iter().map(|draft| draft.id).collect::<Vec<_>>(), [dismissed]);
        assert_eq!(store.applied_drafts()?[0].saved.id, applied);
        assert_eq!(store.add_drafts(&month)?, 0);
        Ok(())
    }
}
