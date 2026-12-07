---
name: report-writer
description: How this team writes its weekly status reports (report.md). Use whenever asked for a weekly report or status update.
---

# Weekly report format

Every weekly report is a Markdown file with exactly these parts, in this order:

1. A first line `Status: GREEN`, `Status: AMBER` or `Status: RED`. AMBER when any item is
   blocked, RED when a deadline was missed, GREEN otherwise.
2. A `## Done` section: one bullet per finished item, each ending with its ticket in
   brackets, like `[PAY-12]`.
3. A `## Blocked` section: one bullet per blocked item, with its ticket and who it waits on.
   Write `- none` when nothing is blocked.
4. A last line `Owner: ` followed by the team's owner from `team.txt`.
