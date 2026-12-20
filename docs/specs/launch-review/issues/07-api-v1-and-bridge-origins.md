# 07: Installed copies survive a later domain move

**What to build:** the service can move off vxr.jrnxf.co later without breaking pairing and sync for installed copies. The owner keeps the domain for launch.

**Blocked by:** 02

**Status:** ready-for-agent

- [ ] The Worker serves the API at `/api/v1/*` as well as `/api/*`, and the app uses `/api/v1`.
- [ ] The bridge accepts a short list of origins, not one.
- [ ] The server can answer a "moved" field, and the app follows it.
- [ ] Worker and app tests cover both paths and the move.
- [ ] The decision is in `docs/decisions.md`.
