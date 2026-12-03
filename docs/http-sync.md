# Worklog HTTP sync v1

Worklog makes outbound requests to the profile's base URL. For example, a base URL of `https://sync.example.com/worklog` produces `https://sync.example.com/worklog/v1/changes`. Configure a TLS certificate trusted by the operating system. Loopback HTTP is supported for local development.

## Requests

All routes require `Authorization: Bearer <token>`. The server resolves the token to a workspace. Both changes routes additionally send `X-Worklog-Workspace`. The server verifies that this header matches the authenticated workspace. Worklog remembers the workspace ID for the profile and checks it before each transfer.

| Method and path | Request | Success response |
| --- | --- | --- |
| `GET /v1/capabilities` | Authorization header | `{"version":1,"workspace_id":"workspace-123"}` |
| `GET /v1/changes` | Optional URL query parameter `cursor` | `{"cursor":"43","changes":{...}}` |
| `POST /v1/changes` | JSON body with `operation_id`, `expected_cursor`, and `changes` | `{"cursor":"44"}` |

Workspace IDs use 1–128 ASCII letters, digits, hyphens, underscores, or periods. Cursors are opaque, nonempty strings of at most 512 UTF-8 bytes without control characters. Requests and responses are limited to 16 MiB by the client. Use `401` or `403` for authentication and workspace authorization failures.

- A pull without a cursor returns the current complete set of records. A pull with a cursor returns the last value for each key changed since that cursor. Include deletions as `null`. Return the latest cursor even if there are zero records. Keep earlier cursors valid for offline clients.
- A push uses the cursor of the snapshot the device just reviewed. Compare `expected_cursor` against the latest cursor and return HTTP `409` if it is stale. Compare and apply the whole batch atomically. Each accepted nonempty batch advances the cursor.
- Persist `operation_id` and its original receipt atomically with the batch, scoped to the authenticated workspace. When the same operation is retried, return the original receipt before checking the cursor. If the same ID is sent with a different payload, reject it as an invalid request. Worklog retains the queued operation when it cannot confirm delivery.
- Isolate every read, write, cursor, and idempotency record by authenticated workspace. Use tokens scoped to the sync API.

## Record format

`changes` is a JSON object keyed by record identity. Use a record object for an upsert and `null` for a deletion. The server stores and returns the record without editing fields.

| Key | Record fields |
| --- | --- |
| `project:common` or `project:<32 hex digits>` | `kind: "project"`, `name` |
| `day:YYYY-MM-DD` | `kind: "day"`, `timing`, `allocations` |
| `todo:<32 hex digits>` | `kind: "todo"`, `title`, `project` (project key), `due` (date or null), `notes`, `status` (`Todo`, `InProgress`, or `Done`) |
| `calendar` | `kind: "calendar"`, `timezone` (IANA name), `calendar` |

A day is one record for conflict resolution. Its `timing` contains `login` and `logout` (local HH:MM:SS or null), `estimated_logout` (boolean), `breaks` and `additions` (integer minutes), `leave` (`Public`, `Restricted`, `Sick`, `Vacation`, or null), `leave_minutes` (number or null), and an empty `allocations` array. The day record's separate `allocations` object maps each project key to `{"minutes":90,"activity":"Reviewed the export changes","others":""}`. An entirely blank day is represented by an absent record.

The `calendar` object contains `working_days` and `office_days` (seven booleans each, Monday first), `daily_target` and `swipe_break` (integer minutes), `round_swipes` (boolean), and `holidays` (date strings).

The reserved Common project and reporting calendar cannot be deleted. A project referenced by an entry or task must exist in the resulting snapshot. Worklog blocks a remote project deletion when the project is still used by local history.

Repository connections and paths, source files, raw swipes, draft evidence, punches, credentials, and device appearance preferences stay local. Saved timesheet activity and task text are part of the shared workspace.
