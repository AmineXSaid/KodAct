---
description: Add an entry to CHANGELOG.md in this project's format
argument-hint: <what changed>
---
Add one line under "## Unreleased" in CHANGELOG.md for: $ARGUMENTS

The format is exactly: `- <kind>: <summary> [KX-<4 digits>]`, where <kind> is one of
added, fixed, changed, and the ticket number is the next one after the highest KX- number
already in the file. Keep the summary under 60 characters, lower case.
