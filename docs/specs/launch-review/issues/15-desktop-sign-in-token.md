# 15: Desktop sign-in does not trust a client header

**What to build:** a stranger cannot use the desktop sign-in path to skip the browser checks. Today the Worker trusts an `x-vxr-client: app` header.

**Blocked by:** 02

**Status:** needs-info

Question for the owner: may the desktop sign-in flow change? The proposal: the app opens `/account?from=app`, a Turnstile run there gives a short-lived token, and the app sends that token, not the header.

- [ ] The Worker refuses the app path without a valid, unexpired token.
- [ ] The app gets and sends the token.
- [ ] Worker tests cover a missing, expired and valid token.
