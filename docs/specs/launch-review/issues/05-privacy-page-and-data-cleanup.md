# 05: A privacy page, short terms, and stored data that matches them

**What to build:** a visitor who signs in can read what vxr stores, for how long, who processes it, and how to export or delete it. A daily cleanup makes the stated retention true. The analytics beacon is allowed and named.

**Blocked by:** 02

**Status:** needs-info

Question for the owner: which contact address goes on the page?

Facts checked on 2026-11-24: expired session rows (IP address and browser) stay in D1 with no delete. Sign-in email log rows go only when the next sign-in email is sent. Workers Logs keep data up to 7 days. Account and project deletion remove everything (with #86).

- [ ] A `/privacy` page: what is stored, how long, the processors (Cloudflare, Resend, Turnstile), export and delete, the contact address.
- [ ] The privacy page says that a page with an embed loads the viewer from vxr.jrnxf.co, so its visitors send vxr.jrnxf.co a request (their IP address and the page as referrer, under Cloudflare's logs), and that vxr keeps no record of them.
- [ ] Two or three lines of terms for the cloud library: no abuse, no warranty, content may be removed.
- [ ] Links from the sign-in form, the landing footer and the README.
- [ ] A daily scheduled job on the Worker deletes expired sessions and old email log rows, with a Worker test.
- [ ] The CSP allows the Cloudflare Web Analytics beacon, and the page names it.
