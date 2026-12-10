# 11: Install text is the same everywhere

**What to build:** a new user reads one install story: Homebrew is the supported install, `vxr pair claude` sets up agents, and `vxr setup --remove` undoes it.

**Blocked by:** 02

**Status:** ready-for-agent

- [ ] A pull request on the Homebrew tap changes the formula caveats to `vxr pair claude`, and points to `vxr setup --remove`.
- [ ] The README and the release body say Homebrew is the supported install, and give `xattr -dr com.apple.quarantine` for a manual download.
- [ ] The design-references and phase-2-spikes-data releases are marked as pre-releases, so the Releases page leads with the app (on the owner's word).
