# 03: The cause of the production /api/me failures is known

**What to build:** proof of why `/api/me` returned 500 (Cloudflare error 1101) for some requests on 2026-11-24, and proof that #85 fixed it. #85 makes one auth object per request, which follows from the code, but the cause was never confirmed.

**Blocked by:** 02

**Status:** needs-info

Question for the owner: can you give the Workers Logs line for a failing request, or a read-only token for the Workers Logs API? The ray id from the review is `a5f8b8e3cfbea613` (2026-11-24, 13:22 Lisbon time). Workers Logs keep 3 days on Free and 7 on Paid, so that line is gone. A new failure, or `wrangler tail` during `check-live`, would do.

- [ ] The exception text of one failing request is recorded here.
- [ ] It matches the cause #85 fixes, or a new ticket covers the real cause.
- [ ] `check-live` against production gives no 500 in 300 calls after the deploy.
