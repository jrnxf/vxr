# 12: A library project opens when its local folder is gone

**What to build:** when a download lands for a project whose local folder was moved, deleted or is on an unmounted volume, the Mac app opens a copy. It does not show the same error toast on every click.

**Blocked by:** None (can start now)

**Status:** ready-for-agent

Repro: save project X to a folder, delete the folder, edit X on the web, click X in the Mac app's list.

- [ ] On a write error, the app keeps a copy, opens it, and clears the path, so the next Save asks where to put it.
- [ ] A sync test fails before the fix and passes after it.

## Comments

- 2026-12-10: moved here from GitHub issue #64 (found in the review of #63).
