# 08: Agent tools follow one naming pattern

**What to build:** every agent tool name follows verb_noun (for example, `palette_set` becomes `set_color`), and `Select.color` becomes `slot`. Prompts and scripts written after launch keep working, because the names do not change again.

**Blocked by:** 02

**Status:** ready-for-agent

- [ ] A table of old and new names is in the pull request body for the owner to check before merge.
- [ ] One pull request renames every tool in `vxr-ops`, files mode and live mode.
- [ ] The tool list in `docs/research/ai.md` section 2, `SYSTEM_PROMPT` and both MCP `INSTRUCTIONS` use the new names.
- [ ] The existing tool tests pass with the new names.
