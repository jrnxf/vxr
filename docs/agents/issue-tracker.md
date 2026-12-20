# Issue tracker: markdown files in this repo

Specs and tickets for vxr are markdown files under `docs/specs/`. vxr does not use GitHub issues for planned work.

## Layout

- One feature per folder: `docs/specs/<feature-slug>/`.
- The spec is `docs/specs/<feature-slug>/spec.md`.
- Each ticket is its own file: `docs/specs/<feature-slug>/issues/<NN>-<slug>.md`. Numbers start at `01` and follow the order of the blockers. Never put several tickets in one file.
- A ticket's number is its id. "Ticket 03 of launch-review" names `docs/specs/launch-review/issues/03-*.md`.

## Ticket header

Each ticket starts with these lines:

- `**Blocked by:**` the numbers of the tickets that must be done first, or "None (can start now)".
- `**Status:**` one of the states below.

## States

| State | Meaning |
| --- | --- |
| `needs-info` | It waits on an answer from the owner. The question is in the ticket. |
| `ready-for-agent` | It is fully specified. An agent can build it with no more input. |
| `ready-for-human` | Only the owner can do it: a dashboard, an account, a DNS record or a merge. |
| `done` | It landed. The last comment names the PR or the commit. |
| `wontfix` | It will not be done. The last comment says why. |

A ticket is on the frontier when its state is `ready-for-agent` and every ticket it lists under "Blocked by" is `done`. Take the lowest number first.

## When a skill says...

- "Publish to the issue tracker": write a new file under `docs/specs/<feature-slug>/`, and commit it in a PR.
- "Fetch the ticket": read the file. The owner passes the path or the number.
- "Comment on the ticket": add a dated line at the end, under `## Comments`.
- "Close the ticket": set the state to `done` or `wontfix`, and add the reason under `## Comments`.

Tick the acceptance boxes in the same PR as the work.
