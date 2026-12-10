# 14: Large uploads finish on a slow link

**What to build:** a file near the 20 MB limit uploads on a link slower than about 1.4 Mbit/s. Today a 120-second limit on the whole request ends every try, and "Kept X on this device" shows on every focus.

**Blocked by:** None (can start now)

**Status:** ready-for-agent

- [ ] Uploads keep the connect timeout, drop the whole-request timeout, and use a stall timeout.
- [ ] A test with a slow local server shows a large upload finishes and a stalled one fails.

## Comments

- 2026-12-10: moved here from GitHub issue #67 (found in the review of #63).
