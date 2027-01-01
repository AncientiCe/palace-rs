# Does memory pay off when a new session needs an old answer?

Claude Code with and without [Palace](https://github.com/AncientiCe/palace-rs), on the same problem. Made by the author of Palace, so check it: the code, every result and the full log of every run are here.

## Result

One session finds a bug. Later a new session, which knows nothing about the first, has to fix it. These are the averages of that second session, 15 runs per side:

| | Without memory | With Palace | Told the answer |
|---|---|---|---|
| Bug fixed | 15/15 | 15/15 | 15/15 |
| List price | $0.182 | $0.080 | $0.047 |
| Work steps (read, search, edit) | 47.3 | 5.6 | 7.0 |
| Palace calls | 0 | 5.1 | 0 |
| Seconds | 33 | 17 | 14 |
| Tokens, cached ones included | 111,715 | 101,535 | 45,994 |

Palace against no memory, averaged over the five bugs, with a 95% interval from resampling the bugs:

- price: 56% lower (50% to 62%)
- work steps: 86% fewer (79% to 92%), Palace calls not counted
- tokens: 9% fewer (2% to 15%)

"Told the answer" gets the name of the faulty file in its prompt. It shows about how well any memory could do.

Saving the finding is not free: the first session cost $0.267 with Palace and $0.200 without. Both sessions together cost $0.348 and $0.382.

## Run again

All 45 runs repeated on 1 January 2027 with the code of Palace 0.20.24, where search also returns saved facts. Nothing else changed. Second session, averages of 15 runs per side:

| | Without memory | With Palace | Told the answer |
|---|---|---|---|
| Bug fixed | 15/15 | 15/15 | 15/15 |
| List price | $0.202 | $0.076 | $0.102 |
| Work steps (read, search, edit) | 58.8 | 5.3 | 8.0 |
| Palace calls | 0 | 5.1 | 0 |
| Seconds | 37 | 18 | 18 |
| Tokens, cached ones included | 125,081 | 95,306 | 90,713 |

Palace against no memory:

- price: 61% lower (56% to 67%)
- work steps: 91% fewer (90% to 92%)
- tokens: 17% fewer, but the interval runs from 39% fewer to 1% more, so this run does not confirm a token saving

The first session cost $0.258 with Palace and $0.202 without. Both sessions together cost $0.334 and $0.404.

Four of the 75 sessions cost $0.43 to $0.48 because the agent read all rules in one huge search result: two that were told the answer, one second session without memory, one first session with Palace. That is why "told" looks worse here. The median second session cost $0.182 without memory, $0.074 with Palace and $0.048 when told. In the first run it was $0.180, $0.078 and $0.042.

The new search made no difference here: Palace had already shown the finding at the start, and agents searched once in 15 second sessions.

## The problem

A generated Python package prices the orders of three shops. It has 180 price rules, one per file. In one rule the code does not do what its docstring says, for example "24 kg or more" written as "more than 24 kg". There are five such bugs, each in its own package. The report only says that a few customers were charged a wrong total.

1. Session 1 has to find the cause. It may not change code, because of a release freeze.
2. The code is put back as it was.
3. Session 2 starts from nothing, is told that the freeze is over, and has to fix the bug. Hidden tests decide whether it did.

Both sides get the same model (claude-sonnet-5-6), prompts and `CLAUDE.md`. Claude Code's own memory is off. Palace starts empty and its plugin is unchanged (0.20.23 in the first run). Agents can read and edit files but not run code.

## What this does not show

- The problem was chosen to be hard to find and quick to confirm. That is where memory should help most.
- On five smaller problems, where finding the cause took about ten steps, Palace did not pay off: 24% fewer work steps in the second session, but 52% more tokens and no clear difference in price. Both sides solved 15/15.
- Within one long session we found nothing for memory to add: without Palace, Claude Code still had 108 of 108 agreed details right after up to 23 forced compactions. Those sessions were short and tidy compared with days of real work.
- Every finding was reused once, from a memory that held little else. Many findings, many reuses and several projects are not tested.
- One model, generated code, five bugs.

The size (60 rules per shop) was set before any run with Palace: the first size at which finding the bug again cost at least three times as much as being told.

An earlier version had one more side, a notes file. It held only the one finding, so it was the same as being told the answer, and scored like it. We removed it because it did not test remembering.

One run failed because of a file lock on Windows and was repeated. Its row is still in the results.

## Check it

`results/results.jsonl` has one line per run, `results/runs.zip` the full event log of each session. Events with the state of our Claude plan were removed. In the files, `claude_md` is the side without memory.

```
cargo run -- report
cargo run -- report results/rerun
```

The second run is in `results/rerun/`, in the same form.

## Run it yourself

You need Rust, Docker, Claude Code and Palace. All runs together cost about $12 at list price, or part of a Claude plan's allowance. Set:

- `CLAUDE_EXE`: the claude binary
- `CLAUDE_CONFIG_DIR`: a separate, logged-in Claude Code config folder, so your own settings stay out
- `PALACE_PLUGIN`: the `plugin` folder of palace-rs
- `WORK_DIR`: an empty folder with no `CLAUDE.md` in any parent folder

```
cargo run -- validate
cargo run -- run 3
cargo run -- report out
```

Finished runs are kept, so an interrupted run can be started again. It stops when 80% of the plan's allowance is used; `ALLOWANCE_LIMIT=0.95` changes that.
