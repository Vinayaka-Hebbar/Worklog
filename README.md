# Worklog

Worklog is a native Rust desktop app for recording work sessions, filling in timesheets, and reviewing activity drafts from local Git history. It uses GPUI Kit for the interface and SQLite for local storage.

## Run on Windows

Use a current stable Rust toolchain with the Windows MSVC target and Visual Studio Build Tools with the **Desktop development with C++** workload and a Windows SDK. Git must be on `PATH` to scan repositories.

From PowerShell, in the Worklog repository:

```powershell
cargo fetch
cargo run
```

`cargo fetch` downloads the dependencies listed in `Cargo.toml` and updates `Cargo.lock` if needed. Once the dependencies are cached and the lockfile is current, use `cargo run --locked --offline` to run offline.

Run the packaging script from PowerShell to build the Windows x64 release.

```powershell
.\scripts\package-windows.ps1
```

Extract `target/windows/Worklog-windows-x64.zip` and open `Worklog.exe`. The ZIP contains an unsigned executable and uses your normal per-user Worklog data directory. If Windows reports a missing Visual C++ runtime DLL, install the [Microsoft Visual C++ x64 Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist/).

In GitHub Actions, choose the **Windows** workflow and click **Run workflow** to test and package the release. Packaging workflows start only when run manually.

## Run on macOS

Install stable Rust and the Xcode Command Line Tools (`xcode-select --install`). Git must be available to scan repositories.

```sh
cargo run --locked
```

To build a Finder-launchable `Worklog.app` and a ZIP for your Mac, run:

```sh
bash scripts/package-macos.sh
```

The script prints the output paths under `target/macos/`. To test and package separate Apple Silicon and Intel builds, choose the **macOS** workflow in GitHub Actions and click **Run workflow**. Choose the `arm64` archive for Apple Silicon or `x86_64` for Intel. The bundles are ad hoc signed for development. Distribution outside the development environment requires Developer ID signing and notarization.

Open Settings with **Cmd+,** or quit with **Cmd+Q**. Worklog stores credentials in macOS Keychain.

## First launch

The app opens on **Today**. Choose **Timesheet** to open the current month in your reporting timezone. Worklog stores your records in `worklog.sqlite3` in your per-user application data directory. On first launch, the workspace starts empty.

Open **Settings** at the bottom of the sidebar to open a separate window. In **General**, choose **System**, **Light**, or **Dark**. **System** follows your operating system's appearance. Use **Apply** to save and keep Settings open, **OK** to save and close, or **Cancel** to discard edits since the last Apply.

Use the sidebar button in the upper-left toolbar to switch between labeled navigation and a compact icon rail. The shortcut is **Ctrl+B** on Windows and Linux or **Cmd+B** on macOS. Worklog remembers your selection.

## Edit, review, and export

1. Open **Projects → Add project…** to add the projects you work on. Use **Rename…** on a project to change its name. Project names appear in the timesheet, punches, todos, repository mappings, and export columns.
2. In **Timesheet**, select a date. Enter login and logout in 24-hour `HH:MM` format and enter breaks and allocations in whole minutes. Click **Save entry** or press **Ctrl+S** on Windows and Linux or **Cmd+S** on macOS.
3. In **Projects**, choose **Connect repository…** on the intended project. Browse to a local Git working tree and enter comma-separated author names or emails. Use **Change project…** to reassign a connection or **Disconnect…** to remove it from Worklog. From **Projects** or **AI drafts**, choose **Scan selected day** or scan the open month. Worklog matches author timestamps in your reporting timezone and adds each draft to the date its commit matches.
4. In **AI drafts**, expand **Changed files** to inspect the local file tree. Choose **Review activity… → Write with AI…** to preview the Git subject and send it with the change category. Expand **Request details** to see the full endpoint and JSON. Review or edit the sentence before choosing **Apply activity**. You can also write a description yourself.
5. Under **Applied drafts**, choose **Undo application** to restore the previous activity and return a draft to review. If the description changed after applying the draft, or the draft was applied before undo was available, use **Open timesheet** to edit it manually.
6. Choose **Export…** and select an existing destination folder. Worklog exports the open month as CSV, XLSX, or printable HTML, then closes the dialog and reveals the saved file in your file manager. If a file with the same name already exists, choose another folder or move the earlier export.

For swipe imports, open **Import swipes…** in Timesheet and map the date and time columns. The preview shows the original swipes, estimates, duplicate warnings, and dates skipped because they contain existing times or leave. Eligible rows import only after confirmation.

To split a day across projects, open **Project allocations → Add project…** in the day editor. Each project has separate minutes, activity, and Others fields. **Use remaining** assigns the day's unallocated time to that project. Use **Remove** on an allocation and save the day to clear it from that date. Any applied Git drafts for that project and date return to review.

To report punch sessions, select the reporting date in **Timesheet** and open **Use tracked time…**. Review the timing fields and optionally fill empty project fields with tracked minutes and task titles. Choose **Use tracked time**, then **Save entry**. Worklog counts completed sessions in the reporting timezone and splits overnight sessions across their reporting dates.

Use **Punch clock → Edit session…** to correct a completed session. Its correction history shows the previous and updated times. Reapply tracked time to any affected days that were already saved.

Use **Settings → Calendar** to set workdays, office days, the daily target, and swipe-import defaults. Under **Public holidays**, choose the year and open **Select holidays…**. Click dates across any months of that year, choose **Done**, then choose **Apply** in Settings. You can also import a CSV with a `Date` column in `YYYY-MM-DD` format. The import uses the selected year. Use **Record leave…** with a duration in minutes for partial-day leave.

## Fill a month with AI

1. In **Settings → Integrations → Add AI provider…**, save a named profile with an OpenAI-compatible base URL and a model with function-call support. Worklog stores the API key in the operating system credential store. Select the profile under **AI provider**, then turn on **Enable AI**. Turning the switch off keeps your provider selection.
2. In **Timesheet**, open the month and optionally choose a project filter. Click **Fill month with AI…**, review the summary, and choose **Send request**. Expand **Request details** to inspect the planned requests and the `get_month_records` tool output. The provider receives the month’s saved timesheet, leave and holidays, project allocations, Git subjects, and change metadata. Full-day leave and public holidays are excluded from the Git evidence sent for drafting. Source files, patches, paths, full commit bodies, raw swipes, and punch sessions stay on the device.
3. Review and edit the proposals in the separate month review window. Use **Refine with AI** to request changes and continue the conversation. Each send includes your message, prior turns, and the previewed Git evidence. Worklog keeps your manual edits and changes only the description drafts during refinement.
4. Check the proposed fields and click **Apply selected**. Suggestions based on uncommitted file changes need explicit approval. Worklog uses completed punches locally to propose eligible minutes on dates with matching commits. Existing project minutes and descriptions are preserved.

## Sync with a Custom HTTP server

In **Settings → Integrations → Cloud sync providers**, add a **Custom HTTP** profile with the server's base URL and bearer token. Remote servers require HTTPS. HTTP is available on loopback for local development. Select the profile and use **Test connection** to check the URL and token, then choose **Connect and sync…** to review what will be shared. Worklog checks for changes while it is open. Use **Sync now** to run a check immediately or **Local only** to pause sync.

The server must implement [Worklog HTTP sync v1](docs/http-sync.md). When both sides changed a record, open **Review conflicts…** and choose which version to keep. Worklog stores provider tokens in the OS credential store.

## Checks and current status

```powershell
cargo check --locked
cargo test --locked
```

The source includes the local workflows above, punch sessions persisted across restarts, a task board, a month history summary, and leave recording. Integrations support multiple named AI and cloud profiles with independent selections. Custom HTTP sync is available with a compatible server. Supabase transport and other items in the [build specification](docs/timesheet-gpui-build-prompt.md) are still in progress. Native macOS UI verification and Linux validation are pending.

The [HTML design reference](design/timesheet-design.html) shows the intended desktop layout and interactions.
