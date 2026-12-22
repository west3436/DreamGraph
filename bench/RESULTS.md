# Pilot results, 22 December 2026

Two runs of each task, each way: 20 subagents, on Claude Opus 5.6, with vgstation13 at `8283d8295a`. What is measured and how is in [README.md](README.md).

| Task | DreamGraph | Right | Found | Wrong extras | Tool calls | Tokens read for the task | Tokens written | All tokens, with every re-read | Time |
|---|---|---|---|---|---|---|---|---|---|
| rename-cell-updateicon | without | 2 of 2 | 100% | 0.0 | 64 | 111,526 | 12,549 | 804,738 | 88 s |
| rename-cell-updateicon | with | 2 of 2 | 100% | 0.0 | 57 | 54,730 | 11,110 | 442,555 | 85 s |
| rename-closet-open | without | 2 of 2 | 100% | 0.0 | 71 | 131,258 | 15,090 | 984,737 | 108 s |
| rename-closet-open | with | 2 of 2 | 100% | 0.0 | 65 | 85,019 | 14,642 | 793,914 | 117 s |
| callers-mecha-use_power | without | 2 of 2 | 100% | 0.0 | 26 | 81,791 | 6,641 | 540,802 | 50 s |
| callers-mecha-use_power | with | 2 of 2 | 100% | 0.0 | 14 | 28,030 | 4,197 | 321,110 | 34 s |
| callers-ghostize | without | 2 of 2 | 100% | 0.0 | 10 | 34,906 | 3,982 | 304,750 | 32 s |
| callers-ghostize | with | 2 of 2 | 100% | 0.0 | 3 | 14,270 | 1,930 | 167,421 | 18 s |
| uses-closet-welded | without | 2 of 2 | 100% | 0.0 | 27 | 63,718 | 6,767 | 488,073 | 52 s |
| uses-closet-welded | with | 2 of 2 | 100% | 0.0 | 14 | 37,265 | 4,240 | 335,542 | 35 s |
| All | without | 10 of 10 | 100% | 0.0 | 40 | 84,640 | 9,006 | 624,620 | 66 s |
| All | with | 10 of 10 | 100% | 0.0 | 30 | 43,863 | 7,224 | 412,108 | 58 s |

"Tokens read for the task" is what each run took in after its prompt: search results, code and DreamGraph's answers. "All tokens" counts everything again at each step, most of it cached.

- **Correctness:** no difference. Every run was right, so these tasks are too easy to show one.
- **Reading:** on every task, both runs with DreamGraph read less than both runs without it.
- **Time:** shorter when the task was to list uses, about the same for renames, where most of the time goes on reading and editing each place.

Two runs of each are too few to put a number on the difference.

## The variable task, before and after

`uses-closet-welded` was run twice each way before DreamGraph covered variables, and again after. The table above has the second set; only this task was run again. The prompt with DreamGraph then described the new `uses` command too.

| | DreamGraph | Tool calls | Tokens read for the task | All tokens, with every re-read | Time |
|---|---|---|---|---|---|
| Before | without | 30 | 68,316 | 600,156 | 52 s |
| Before | with | 30 | 61,153 | 628,900 | 58 s |
| After | without | 27 | 63,718 | 488,073 | 52 s |
| After | with | 14 | 37,265 | 335,542 | 35 s |

Both runs got the full list from their first lookup, then still searched the text to check it. That is where most of what they read came from.

The compiler had missed one use in the `uses-closet-welded` key, because it doesn't check `a:b`. A run found it, and the key was corrected before that task was scored. `keys` now stops at lines like that until someone has judged them.
