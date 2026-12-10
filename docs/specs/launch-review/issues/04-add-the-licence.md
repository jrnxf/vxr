# 04: The repo has a licence

**What to build:** a stranger can see the licence on GitHub, in each crate, on the site and in the release tarball. The site already says "open source".

**Blocked by:** None (can start now)

**Status:** needs-info

Question for the owner: MIT only, or MIT OR Apache-2.0? MIT only is fine. Apache-2.0 adds a patent grant from each contributor and asks for a NOTICE file. The dual form lets each user pick one, and wgpu, egui and Rust itself use it.

- [ ] `LICENSE` (or `LICENSE-MIT` and `LICENSE-APACHE`) at the root.
- [ ] `license` in `[workspace.package]`, and `license.workspace = true` in each crate.
- [ ] A licence line in the README and the site footer.
- [ ] The release tarball holds the licence file.
- [ ] The decision is in `docs/decisions.md`.
