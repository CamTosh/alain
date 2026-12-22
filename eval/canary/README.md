# Canary packs

A canary is a small, pinned task with a reviewed context pack. It exists to make
ranking changes visible: if a pack moves, the diff must be reviewed before it is
blessed.

`retry_billing/` is a one-task canary:

- `repo/` is the committed base;
- `head/` overlays the change used for `HEAD..worktree`;
- `task.txt` is the agent task;
- `expected.json` is the full context response at the pinned index.

The engine test builds a temporary git repository from these files and compares
the response to `expected.json`. To change the canary deliberately:

```bash
ALAIN_BLESS_CANARY=1 cargo test -p alain-engine --test canary
git diff eval/canary
```

Review the pack diff before committing it. A canary is a regression alarm, not a
quality score: it proves the pack moved, not that the new pack is better.
