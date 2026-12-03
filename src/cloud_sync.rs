use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use reqwest::{
    StatusCode, Url,
    blocking::{Client, RequestBuilder, Response},
    redirect::Policy,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    ai::is_loopback,
    provider_profiles::{NamedProvider, validate_url},
    store::TaskStatus,
    timesheet::{Allocation, Entry, WorkCalendar},
};

const MAX_BODY: u64 = 16 * 1024 * 1024;

pub(crate) type Records = BTreeMap<String, Record>;
type Changes = BTreeMap<String, Option<Record>>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Record {
    Project {
        name: String,
    },
    Day {
        timing: Entry,
        allocations: BTreeMap<String, Allocation>,
    },
    Todo {
        title: String,
        project: String,
        due: Option<NaiveDate>,
        notes: String,
        status: TaskStatus,
    },
    Calendar {
        timezone: Tz,
        calendar: WorkCalendar,
    },
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SyncState {
    pub workspace: Option<String>,
    pub cursor: Option<String>,
    pub records: Records,
    pub pending: Option<Push>,
    pub last_sync: Option<DateTime<Utc>>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Push {
    pub operation_id: String,
    expected_cursor: Option<String>,
    changes: Changes,
}

impl Push {
    pub(crate) fn new(operation_id: String, state: &SyncState, desired: &Records) -> Option<Self> {
        let changes: Changes = record_keys(&state.records, desired)
            .into_iter()
            .filter_map(|key| {
                let value = desired.get(key);
                (state.records.get(key) != value).then(|| (key.clone(), value.cloned()))
            })
            .collect();
        (!changes.is_empty()).then(|| Self {
            operation_id,
            expected_cursor: state.cursor.clone(),
            changes,
        })
    }
}

impl SyncState {
    pub(crate) fn acknowledge(&mut self, cursor: String) {
        if let Some(push) = self.pending.take() {
            apply_changes(&mut self.records, push.changes);
        }
        self.cursor = Some(cursor);
        self.last_sync = Some(Utc::now());
    }
}

pub(crate) struct Merge {
    pub desired: Records,
    pub conflicts: Vec<Conflict>,
}

#[derive(Clone)]
pub(crate) struct Conflict {
    pub key: String,
    pub local: Option<Record>,
    pub cloud: Option<Record>,
}

pub(crate) fn merge(base: &Records, local: &Records, cloud: &Records) -> Merge {
    let mut desired = Records::new();
    let mut conflicts = Vec::new();
    for key in record_keys(local, cloud) {
        let (old, on_device, on_server) = (base.get(key), local.get(key), cloud.get(key));
        let next = if on_device == on_server || on_server == old {
            on_device
        } else if on_device == old {
            on_server
        } else {
            conflicts.push(Conflict {
                key: key.clone(),
                local: on_device.cloned(),
                cloud: on_server.cloned(),
            });
            on_device
        };
        if let Some(record) = next {
            desired.insert(key.clone(), record.clone());
        }
    }
    Merge { desired, conflicts }
}

fn record_keys<'a>(left: &'a Records, right: &'a Records) -> BTreeSet<&'a String> {
    left.keys().chain(right.keys()).collect()
}

fn apply_changes(records: &mut Records, changes: Changes) {
    for (key, value) in changes {
        if let Some(record) = value {
            records.insert(key, record);
        } else {
            records.remove(&key);
        }
    }
}

#[derive(Deserialize)]
struct Capabilities {
    version: u32,
    workspace_id: String,
}

#[derive(Deserialize)]
struct Feed {
    cursor: String,
    changes: Changes,
}

#[derive(Deserialize)]
struct Receipt {
    cursor: String,
}

struct HttpSync {
    client: Client,
    base: Url,
    token: String,
}

impl HttpSync {
    fn new(profile: &NamedProvider) -> Result<Self> {
        let base = validate_url(
            profile
                .custom_sync_url()
                .context("Select a Custom HTTP profile.")?,
        )?;
        let token = profile.custom_sync_token()?;
        ensure!(
            token.len() <= 4096 && token.bytes().all(|byte| byte.is_ascii_graphic()),
            "The cloud profile has an invalid bearer token."
        );
        let mut builder = Client::builder()
            .timeout(Duration::from_secs(40))
            .redirect(Policy::none());
        if is_loopback(&base) {
            builder = builder.no_proxy();
            if base.host_str() == Some("localhost") && base.scheme() == "http" {
                builder = builder.resolve("localhost", ([127, 0, 0, 1], 0).into());
            }
        }
        Ok(Self {
            client: builder.build()?,
            base,
            token,
        })
    }

    fn url(&self, route: &str) -> Result<Url> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| anyhow::anyhow!("Invalid cloud base URL."))?
            .pop_if_empty()
            .extend(["v1", route]);
        Ok(url)
    }

    fn connect(&self, expected_workspace: Option<&str>) -> Result<String> {
        let reply: Capabilities =
            read_json(self.send(self.client.get(self.url("capabilities")?))?)?;
        ensure!(
            reply.version == 1,
            "This server does not support Worklog sync v1."
        );
        ensure!(
            valid_id(&reply.workspace_id),
            "The server returned an invalid workspace ID."
        );
        ensure!(
            expected_workspace.is_none_or(|expected| expected == reply.workspace_id),
            "This token belongs to a different workspace. Add a new cloud profile to sync with that workspace."
        );
        Ok(reply.workspace_id)
    }

    fn send(&self, request: RequestBuilder) -> Result<Response> {
        request
            .bearer_auth(&self.token)
            .send()
            .map_err(reqwest::Error::without_url)
            .context("Could not reach the cloud sync server.")
    }

    fn push(&self, workspace: &str, push: &Push) -> Result<Option<String>> {
        let body = serde_json::to_vec(push)?;
        ensure!(
            body.len() as u64 <= MAX_BODY,
            "The pending changes exceed the server protocol's upload limit."
        );
        let response = self.send(
            self.client
                .post(self.url("changes")?)
                .header("X-Worklog-Workspace", workspace)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body),
        )?;
        if response.status() == StatusCode::CONFLICT {
            return Ok(None);
        }
        let ack: Receipt = read_json(response)?;
        ensure!(
            push.expected_cursor.as_ref() != Some(&ack.cursor),
            "The server did not advance the cursor after accepting the changes."
        );
        Ok(Some(validate_cursor(ack.cursor)?))
    }

    fn pull(&self, workspace: &str, cursor: Option<&str>) -> Result<Feed> {
        let mut url = self.url("changes")?;
        if let Some(cursor) = cursor {
            url.query_pairs_mut().append_pair("cursor", cursor);
        }
        let mut feed: Feed = read_json(
            self.send(
                self.client
                    .get(url)
                    .header("X-Worklog-Workspace", workspace),
            )?,
        )?;
        feed.cursor = validate_cursor(feed.cursor)?;
        ensure!(
            cursor.is_none_or(|cursor| cursor != feed.cursor || feed.changes.is_empty()),
            "The cloud cursor did not advance with the changes."
        );
        Ok(feed)
    }
}

pub(crate) fn pull(
    profile: &NamedProvider,
    mut checkpoint: SyncState,
) -> Result<(SyncState, SyncState)> {
    let http = HttpSync::new(profile)?;
    let workspace = http.connect(checkpoint.workspace.as_deref())?;
    checkpoint.workspace = Some(workspace.clone());
    if let Some(pending) = &checkpoint.pending {
        if let Some(cursor) = http.push(&workspace, pending)? {
            checkpoint.acknowledge(cursor);
        } else {
            checkpoint.pending = None;
        }
    }
    let feed = http.pull(&workspace, checkpoint.cursor.as_deref())?;
    let mut cloud = checkpoint.clone();
    cloud.cursor = Some(feed.cursor);
    apply_changes(&mut cloud.records, feed.changes);
    Ok((checkpoint, cloud))
}

pub(crate) fn check(profile: &NamedProvider, expected_workspace: Option<&str>) -> Result<()> {
    HttpSync::new(profile)?.connect(expected_workspace)?;
    Ok(())
}

pub(crate) fn push(profile: &NamedProvider, state: &SyncState) -> Result<Option<String>> {
    let http = HttpSync::new(profile)?;
    let expected = state
        .workspace
        .as_deref()
        .context("The sync workspace is missing.")?;
    let workspace = http.connect(Some(expected))?;
    http.push(
        &workspace,
        state
            .pending
            .as_ref()
            .context("There are no queued changes.")?,
    )
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

fn validate_cursor(cursor: String) -> Result<String> {
    ensure!(
        !cursor.is_empty() && cursor.len() <= 512 && !cursor.chars().any(char::is_control),
        "The server returned an invalid sync cursor."
    );
    Ok(cursor)
}

fn read_json<T: DeserializeOwned>(response: Response) -> Result<T> {
    let status = response.status();
    ensure!(
        status != StatusCode::UNAUTHORIZED && status != StatusCode::FORBIDDEN,
        "The sync server rejected the profile's bearer token or workspace."
    );
    ensure!(
        status.is_success(),
        "The cloud sync server returned HTTP {}.",
        status.as_u16()
    );
    let mut bytes = Vec::new();
    response
        .take(MAX_BODY + 1)
        .read_to_end(&mut bytes)
        .context("Could not read the sync response.")?;
    ensure!(
        bytes.len() as u64 <= MAX_BODY,
        "The sync response is too large."
    );
    serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("The server returned an unsupported Worklog sync response."))
}
