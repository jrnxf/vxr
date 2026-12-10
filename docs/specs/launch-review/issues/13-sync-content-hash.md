# 13: An unchanged file never makes a conflicted copy

**What to build:** the Mac app counts a library file as changed only when its content changed. A `touch`, a `git checkout`, a backup restore or a second Mac on the same folder no longer makes a byte-identical "(conflicted copy)".

**Blocked by:** None (can start now)

**Status:** ready-for-agent

- [ ] "Changed on disk" compares a stored content hash, not only the modified time.
- [ ] A sync test with a touched, unchanged file makes no upload and no copy.

## Comments

- 2026-12-10: moved here from GitHub issue #65 (found in the review of #63).
