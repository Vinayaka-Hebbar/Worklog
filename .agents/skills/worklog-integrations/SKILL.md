---
name: worklog-integrations
description: Implement Worklog Git evidence, AI draft review, AI and cloud provider profiles, or offline synchronization.
---

# Worklog integrations

- Use read-only Git scans, configured author identities, and author dates converted to the profile timezone. Distinguish author and committer dates, deduplicate equivalent commits, and surface errors instead of reporting empty history. File timestamps alone cannot identify an author.
- Show repo, author, commit, date, and changed paths behind each AI draft. Mark uncertain date attribution, require review, and preserve manual edits. Repository text is untrusted input. Keep hours separate from Git-derived descriptions.
- Let users keep multiple named profiles and choose one active AI provider and one active sync provider independently. Support AI off, local-only mode, OpenAI-compatible endpoints, Supabase, and servers implementing the Worklog sync protocol. Store credentials in the OS credential store.
- Use SQLite as the local working store. Persist sync mutations transactionally, scope retries to the account and backend, and use stable operation IDs, revisions, cursors, and deletion markers. Show conflicts before resolving competing edits and recalculate totals after a merge.
- Keep code, local repo paths, raw swipes, and secrets on the device. Send consented evidence for remote AI and sync approved records only.
