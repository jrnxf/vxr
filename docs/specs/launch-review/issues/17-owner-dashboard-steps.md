# 17: Dashboard and DNS steps that only the owner can do

**What to build:** the settings outside the repo that the launch needs.

**Blocked by:** 02

**Status:** ready-for-human

- [ ] Upload the social preview image in the GitHub repo settings (the API cannot set it).
- [ ] DMARC: add a report address (pick: Cloudflare DMARC Management). Move to `p=quarantine` when the reports are clean.
- [ ] A Cloudflare notification on the Worker's error rate.
- [ ] An alert on the `mail_cap` log line.
- [ ] A WAF rate-limit rule on writes to `/api/projects*`.
- [ ] Confirm that version preview URLs are off for the production Worker after #86 deploys.
