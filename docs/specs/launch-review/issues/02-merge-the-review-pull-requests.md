# 02: The 13 launch review pull requests are merged

**What to build:** every fix from the launch review is on main. An agent brings each pull request up to date, fixes the conflicts and waits for green CI. The owner gives the word for each merge.

**Blocked by:** 01

**Status:** ready-for-human

Order rules: #86 after #85 (stacked on it), #96 after #89 and #91, #93 before #97. The pull requests conflict in `docs/checks.md`, `README.md` and `AGENTS.md`, so merge main into the next one after each merge. Raise `SHOT_FLOOR` (#88, 1101) when #92 (+2 steps) and #94 (+5 steps) land. After #93, the embed check expects 23 steps in #97.

- [ ] Each one gets a `/code-review` before it merges.
- [ ] #85: one auth object per request, a JSON 500, the account error view, HSTS, Worker lint.
- [ ] #86: email limits, project cap, safe account delete, smaller API fixes, no preview URLs.
- [ ] #87: share tags and image, 404 page, sitemap, gzipped starter scene.
- [ ] #88: the lossless-save fuzz target builds, CI runs every fuzz target, the `--shot` floor.
- [ ] #89: CLI typos stop before a window opens, `vxr setup --remove`, safer setup and pair.
- [ ] #90: an export never replaces a file it did not write without asking.
- [ ] #91: a rebuilt save keeps keyframes and unknown node data, and says when it wrote blocks.
- [ ] #92: an API key goes only to the host it was typed for.
- [ ] #93: one oversized embed no longer sends every embed on the page to its poster.
- [ ] #94: the phone top bar halves never overlap.
- [ ] #95: third-party notices ship with the site, the embed and the app.
- [ ] #96: README front page, CONTRIBUTING, SECURITY, bug template.
- [ ] #97: the embed check runs in headless Chrome in CI.
- [ ] Production is deployed from `release` (the next `v*` tag) after the Worker changes, and `crates/vxr-web/check-live` answers 200 on every call.
