# 01: The UI checks job finishes on pull requests that add steps

**What to build:** CI gives the "UI checks" job enough time, so a pull request that adds `--shot` steps gets a real pass or fail, not a cancel at the time limit. On main the job takes about 40 minutes, and its limit is 60. #92, #94 and #97 were cancelled at 60 minutes on 2026-11-24.

**Blocked by:** None (can start now)

**Status:** ready-for-agent

- [ ] The job limit is 90 minutes, or the job is split so each part ends well under its limit.
- [ ] The pull request states the job's time on main before and after, from the run history.
- [ ] After it merges, main is merged into #92, #94 and #97, and their UI checks pass or fail on their own.
