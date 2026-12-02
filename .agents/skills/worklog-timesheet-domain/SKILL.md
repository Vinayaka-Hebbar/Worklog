---
name: worklog-timesheet-domain
description: Implement Worklog punch tracking, time and allocation calculations, leave rules, history, analytics, or CSV, Excel, and HTML exports.
---

# Worklog timesheet domain

- Store reporting dates and integer minutes. Compute actual from worked intervals minus breaks plus explicit adjustments. Keep actual-minus-target separate from actual-minus-allocated. Round only for display and export.
- Persist active punch sessions. Retain task identity and title when tracking a task, present overlaps with manual or imported entries, and let users review tracked time before reporting it.
- Use the profile timezone and calendar. Support Public Holiday (P), Restricted Holiday (R), Sick Leave (S), and Vacation (V). Default full-day leave to zero actual and target, preserve underlying entries, and allow company policy to determine partial-day behavior.
- Distinguish measured and estimated timestamps. Apply the configured rounding rule to swipes. Show unresolved allocation differences and keep estimated adjustments reviewable.
- Reuse the calculations in history and exports. Write CSV through a serializer and use typed date/time cells for Excel. Keep project activity and Others in their own fields, with meetings in Others.
- Check edge cases: 10:10–19:20 with a half-hour break is 520 minutes. Fully allocated, it displays 8.67 actual and project hours, +0.67 vs an 8.00 target, and 0.00 allocation variance. Login and activity descriptions must be in separate fields.
