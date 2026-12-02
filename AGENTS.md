# Worklog

Worklog is a Rust 2024 desktop timesheet project. GPUI Kit is the planned UI toolkit. Check Cargo.toml and src before assuming a feature or dependency is present.

## Project skills

| Task | Skill |
| --- | --- |
| Set up GPUI, build views, use components or icons | [gpui-kit](.agents/skills/gpui-kit/SKILL.md) |
| Design a desktop screen or change interaction patterns | [gpui-kit-design-guides](.agents/skills/gpui-kit-design-guides/SKILL.md) |
| Write or review idiomatic Rust | [rust-best-practices](.agents/skills/rust-best-practices/SKILL.md) |
| Improve readability or refactor existing code | [clean-code](.agents/skills/clean-code/SKILL.md) |
| Create or split Git commits when asked | [git-commit](.agents/skills/git-commit/SKILL.md) |

## Worklog decisions

- Use native GPUI views and bundled Lucide icons. Today is the initial view. The month grid lives under Timesheet.
- Keep time calculations separate from UI state. Store integer minutes and reconcile project allocations separately from the work target.
- Keep SQLite as the local store. Make AI and cloud sync optional and independently configurable.
- Follow repository commit rules and preserve changes outside the requested commit. Push only when explicitly asked.
