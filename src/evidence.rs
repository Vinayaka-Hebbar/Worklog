use std::{collections::BTreeSet, io::Write, path::Path, process::{Command, Output, Stdio}};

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
    pub activity: String,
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

fn check_repository(path: &Path) -> Result<()> {
    let output = git(path, &["rev-parse", "--is-inside-work-tree"])?;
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
    pub files_changed: usize,
    pub category: ChangeCategory,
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
        let working_tree = run_git(path, &["rev-parse", "--is-inside-work-tree"])?;
        ensure!(working_tree.stdout.trim_ascii() == b"true", "Choose a repository working tree.");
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

pub fn scan(repositories: &[Repository], day: NaiveDate, timezone: Tz) -> Result<Vec<Draft>> {
    let mut drafts = Vec::new();
    let mut seen = BTreeSet::new();
    for repository in repositories {
        let path = Path::new(&repository.path);
        check_repository(path)?;
        let log = git(path, &["log", "--all", "--no-merges", "--use-mailmap", "-z",
            "--format=%H%x00%aI%x00%cI%x00%aN%x00%aE%x00%s%x00%B"])?;
        let authors: Vec<_> = repository.authors.split(',').map(str::trim).filter(|author| !author.is_empty()).collect();
        for fields in log.stdout.strip_suffix(b"\0").unwrap_or(&log.stdout).split(|byte| *byte == 0).collect::<Vec<_>>().chunks_exact(7) {
            let [commit, author_date, commit_date, author, email, subject, body] = fields else { continue };
            let [commit, author_date, commit_date, author, email, subject, body] =
                [commit, author_date, commit_date, author, email, subject, body].map(|field| String::from_utf8_lossy(field));
            let author_date = DateTime::parse_from_rfc3339(&author_date)?;
            if author_date.with_timezone(&timezone).date_naive() != day
                || !authors.iter().any(|name| author.eq_ignore_ascii_case(name) || email.eq_ignore_ascii_case(name)) {
                continue;
            }
            let identity = match body.lines().rev().find_map(|line| line.strip_prefix("Change-Id:").map(str::trim).filter(|value| !value.is_empty())) {
                Some(change_id) => change_id.to_owned(),
                None => patch_id(path, &commit)?,
            };
            if !seen.insert((repository.project, identity.clone())) {
                continue;
            }
            let files = git(path, &["diff-tree", "--root", "--no-commit-id", "-r", "--name-only", "-z", &commit])?;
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
                activity: subject.trim().to_owned(),
            });
        }
    }
    Ok(drafts)
}

fn patch_id(path: &Path, commit: &str) -> Result<String> {
    let patch = git(path, &["show", "--format=", "--patch", "--no-ext-diff", "--no-textconv", commit, "--"])?;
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
