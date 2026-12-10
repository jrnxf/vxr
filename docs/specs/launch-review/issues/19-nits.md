# 19: The review's minor nits

**What to build:** the small fixes from the review that no pull request made.

**Blocked by:** 02

**Status:** ready-for-agent

- [ ] One spelling for colour/color and licence/license across README, AGENTS.md and `docs/`.
- [ ] The magic-link URL and its token do not land in Workers Logs traces.
- [ ] The sign-in email says the code works if a link scanner used up the link.
- [ ] The save path's doc comment matches what it does with a symlink.
- [ ] `save_atomic` syncs the parent folder after the rename.
- [ ] A check that `VIEW_YAW` and `VIEW_PITCH` in `voxel-scene.js` match `bricks.rs`.
- [ ] An edited material keeps the keys the user did not touch, at their old precision.
- [ ] Users are told that a model larger than 256 opens again as a group of blocks.
- [ ] `VXR_EMBED` and `VXR_SERVER` are documented.
- [ ] `npm audit` is clean: bump wrangler and the vitest plugin.
- [ ] The icon font is cut down to the icons used (398 KB today).
- [ ] `docs/controls.md` is reformatted into readable lines. Do this last, because many pull requests edit it.
