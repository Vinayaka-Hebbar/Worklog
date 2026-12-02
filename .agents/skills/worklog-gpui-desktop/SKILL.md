---
name: worklog-gpui-desktop
description: Build or revise Worklog's native GPUI views, desktop controls, dialogs, icon assets, or keyboard interactions.
---

# Worklog GPUI desktop

- Use the pinned GPUI Kit APIs and register the Lucide asset source. Use a fixed trailing slot for select carets and match the height, border, padding, typography, and focus treatment of inputs and selects.
- Use native window controls, a persistent module sidebar, a command toolbar, and a dense timesheet grid. Keep the day inspector header fixed above its scrolling body. Use one separator at each pane boundary.
- Preserve selection and scroll position after saves. Support arrow keys for grid selection and Ctrl+S or Cmd+S for saving the selected entry. Provide accessible names for icon-only buttons.
- Give AI and Cloud Sync separate Settings sections, active selectors, saved profiles, and add dialogs. Restore focus on close. Keep the sync icon on the left and timezone on the right of the status bar.
