# Launch review follow-up

Status: open. Made 2026-12-10 from the launch review of 2026-11-24 (at commit c9aa30e), the 13 pull requests it produced (#85 to #97), and the owner's first round of answers. The tickets are in `issues/`. `docs/agents/issue-tracker.md` explains the format.

## Problem Statement

The launch review found that the editor is ready and the launch around it is not. It listed 45 findings and 18 nits. Five block a public launch:

- The production account API fails for a share of visitors, and the account page then says "Accounts are off".
- The repo has no licence, while the site says "open source".
- The site stores emails and IP addresses, and it has no privacy notice.
- The README reads as a build log, not a front page.
- A shared link to the site shows a bare card with no title, description or image.

Fixes for 22 findings wait in 13 open pull requests. None is merged, and none has a review. Three of them show a red "UI checks" run, because the job hit its 60-minute limit. The other findings wait on owner decisions, on dashboard steps that only the owner can do, or on work that no one started.

## Solution

Land the 13 pull requests in a safe order. Then build the follow-up work that the owner's answers allow, and track each remaining question as a ticket with the question in it. When every ticket is `done` or `wontfix`, the review is closed and vxr can launch.

The owner's first-round answers (2026-11-24):

| Topic | Answer |
| --- | --- |
| Launch domain | Keep vxr.jrnxf.co. Add an escape hatch now: the bridge accepts a short list of origins, and the API is also served at `/api/v1`. |
| Release | Stay on pre-releases for the launch. No v0.1.0 yet. |
| macOS install | Homebrew is the supported install. Give the quarantine command for a manual download. No Developer ID for now. |
| Visitor analytics | Allow the Cloudflare beacon in the CSP, and name it on the privacy page. |
| Agent tool names | Rename them to one verb_noun pattern before launch. |
| Brick scene file | Keep `.vxrb`. Readers accept version 1 for good. Tagged sections may follow the core data, and old readers skip them. |
| Embed contract | Freeze it, and write it in `docs/` as the public contract. |
| Internal docs | Remove `docs/market-research.md` and `docs/plan.md` from the tree. Keep `spikes/` and `prototype/` until the island generator moves. |
| Package names | Reserve `vxr` on crates.io and npm with empty placeholders. |
| Homebrew caveats | Open a pull request on the tap. |
| Library sync bugs | Fix the three known bugs before launch. |
| Phone top bar | Accept the change in #94: a person icon for sign-in, and no theme button on an upright phone. |
| Repo settings | Private vulnerability reporting, Discussions, homepage, topics and a `v*` tag ruleset are on. |

Still open (each one is a `needs-info` ticket):

- The licence: MIT, or MIT OR Apache-2.0.
- The contact address for the privacy page.
- The landing page shape: the owner picked "leave it as it is" and also "a live embed section", and these two conflict.
- The cause of the `/api/me` failures, which needs a Workers Logs line.
- The desktop sign-in token: replace the trusted client header with a short-lived token from a Turnstile run.
- The daily email cap, which must sit under the email plan's limit.

## User Stories

1. As a visitor from a shared link, I want the link preview to show a title, a description and a picture, so that I know what vxr is before I click.
2. As a visitor, I want the landing page to tell me what vxr does and that it is free, so that I can decide in ten seconds.
3. As a visitor without WebGPU, I want the page to point me to the desktop app, so that I still have a way to try vxr.
4. As a visitor on a phone, I want the top bar to fit the screen, so that the editor does not look broken.
5. As a visitor who signs in, I want the account page to work every time, so that I can reach my cloud library.
6. As a visitor whose network fails, I want the account page to say the server could not be reached and offer a retry, so that I know what to do.
7. As a person in the EU, I want a privacy notice where I give my email, so that I know what is stored, for how long, and by whom.
8. As a person who deletes the account, I want every stored file to go, so that nothing is left behind.
9. As a developer, I want a licence in the repo, so that I may legally use, fork and package vxr.
10. As a developer from GitHub, I want a README that reads as a front page, so that I can install vxr and see what it does.
11. As a developer, I want to build from source with clear steps, so that I do not have to read AGENTS.md first.
12. As a security researcher, I want a private way to report a problem, so that I do not post it in public.
13. As a MagicaVoxel user, I want every save to keep my keyframes and unknown data, or say what it changed, so that I can trust vxr with my files.
14. As a user who exports OBJ, I want vxr to ask before it replaces my own files, so that I do not lose a texture.
15. As a CLI user, I want a typo to give an error and not open a window, so that my first minute is not confusing.
16. As a user who removes vxr, I want one command to undo what setup did, so that my agent config is not left broken.
17. As a user of the assistant, I want my API key sent only to the host I typed it for, so that a typo does not leak it.
18. As a web developer, I want the `<voxel-scene>` tag, its files and the brick format to stay stable, so that pages I publish keep working after vxr updates.
19. As a web developer, I want one large embed not to break the other embeds on my page, so that a gallery stays usable.
20. As an agent user, I want stable tool names that follow one pattern, so that my prompts and scripts keep working.
21. As a desktop user with the cloud library, I want sync to handle a moved folder, an unchanged file and a slow upload, so that I do not get errors or duplicate copies.
22. As a user who installed vxr, I want pairing and sync to keep working if the service moves to another domain, so that my copy does not break.
23. As a Homebrew user, I want the caveats to name the same command as the README, so that I run the right one.
24. As the owner, I want an alert when the Worker fails or the email cap trips, so that I learn about a failure before users tell me.
25. As the owner, I want visitor numbers on launch day, so that I can measure the launch.
26. As the owner, I want limits on email, projects and stored rows, so that a stranger cannot run up a bill or lock users out.
27. As the owner, I want CI to run the fuzz targets and the browser checks, so that a regression in the lossless save or the embed fails a pull request.

## Implementation Decisions

- The 13 open pull requests merge one at a time. They conflict in `docs/checks.md`, `README.md` and `AGENTS.md`, so main is merged into the next one after each merge. The order rules: #86 after #85 (it is stacked on it), #96 after #89 and #91, and #93 before #97.
- The UI checks floor (`SHOT_FLOOR`, added by #88 at 1101) rises as #92 (2 steps) and #94 (5 steps) land. The embed check's expected count is 23 after #93.
- The UI checks job takes about 40 minutes on main. #92 and #94 add steps and cross its 60-minute limit. The limit rises first, in its own pull request, so that the three red runs can finish.
- The editor's own browser check stays out of CI. The hosted runner has no GPU, and a WebGPU canvas reads back empty there. #97 records this.
- Each cloud project counts as at least 4 KB, an account holds at most 1,000 projects, and all sign-in emails stop at a daily cap (#86). The cap value waits on the email plan.
- The API is served at both `/api/*` and `/api/v1/*`, and the bridge accepts a short list of origins. Installed copies can then follow a later move.
- The agent tool rename follows one verb_noun pattern (for example, `palette_set` becomes `set_color`), and `Select.color` becomes `slot`. The rename lands in one pull request with the tool list, the system prompt and the MCP instructions, as AGENTS.md requires.
- The embed contract is a document in `docs/`. It names the tag, its attributes (`src`, `alt`, `poster`, `data-base`), three events and their detail, the file names with a version in them, and the brick format rules.
- Expired session rows and old sign-in email rows go in a daily scheduled cleanup on the Worker. The privacy page states the retention that this cleanup makes true.
- A ticket that only the owner can do is `ready-for-human`. It lists every click or command, so a guided walk can be made from it.

## Testing Decisions

- A good test drives behaviour from outside: the headless `--shot` check, the browser checks, the Worker tests in workerd, and the MCP tests over files mode and the live socket. No test reads private state.
- Each bug fix comes with a test that fails on main and passes with the fix. The 13 pull requests already follow this rule, and their bodies show the before and after.
- New UI (the account error view, the landing sections, the save toast) gets a step in `shot.rs` or `check.js`.
- The renamed tools are covered by the existing tool tests in `vxr-ops`, `vxr-mcp` files mode and live mode. Only the names change.
- The sync fixes get tests in the desktop app's sync tests, which run against local D1 and R2.
- The fuzz smoke job (#88) runs every fuzz target for a minute on each pull request. A finding from a longer run becomes a regression test.

## Out of Scope

- The open decisions and work in `docs/launch-todo.md` that the review did not raise: the test audit, Linux and Windows builds, the first-five-minutes work, performance, and the 27 product decisions there. Ticket 21 moves that file into this tracker.
- A Developer ID, signing and notarisation.
- The v0.1.0 tag.
- Hosted share links from the cloud library.
- A WebGL2 fallback for the embed.

## Further Notes

- The review could not check: the cause of the `/api/me` failures, a real Homebrew install, the desktop window by hand, a real phone, Safari and Firefox, a signed-in session, the Cloudflare and email dashboards, Rust dependency advisories, Linux and Windows, and the name and trademark. Ticket 20 lists the checks that remain.
- The review itself is not in git. Its findings and their fixes are in these tickets and in the bodies of #85 to #97.
