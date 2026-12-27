# Mistakes on purpose

A single mistake is put into a copy of the code, the tests run, and the result says whether one of them fails. 2026-12-27.

## Whose turn it is

| Part of `src/` | Mistakes | Noticed | No effect |
|---|---|---|---|
| a new set of tasks, starting a task | 7 | 6 | 1 |
| when the next tick is needed | 5 | 5 | 0 |
| tick | 21 | 21 | 0 |
| giving up | 3 | 3 | 0 |
| sleeping and waking | 23 | 23 | 0 |
| taking and giving back a lock | 16 | 16 | 0 |
| ending, leaving the stack | 12 | 12 | 0 |
| state checks and the list of the ready ones | 14 | 13 | 1 |
| all | 101 | 99 | 2 |

Not noticed, because nothing changes that could be seen:

| Mistake | Why it has no effect |
|---|---|
| the end of the turn starts as 1 instead of 0 | It is read only while a task runs, and set whenever one begins to |
| the last one in an empty list starts as 1 instead of 0 | It is read only if there is a first one, and set with each one that is put in |

A change that does nothing was put in as well, and no test failed.

Which tests noticed them:

| Tests | Of the 99 |
|---|---|
| every short sequence of calls, against the slow version | 98 |
| long random sequences, against the slow version | 98 |
| written by hand | 91 |
| shares of the time | 22 |

- One was noticed by a single group, the tests written by hand: adding without a limit at the upper end of the numbers. The others do not get near that end.
- Five made at least one group run for ever. It was stopped after 60 s and counts as noticed. Two of the five showed in no other way: the search for a place in the list of the sleeping ones does not move on.

### Hole in the tests

The short sequences used a turn of one unit of time. No task can wake in the middle of such a turn, so "the next tick does not look at the sleeping ones while a task runs" passed there. The other groups had it. Now there are 1.2 million sequences with a turn of two units as well.

### To repeat

    DEV_CPUS=6 DEV_MEMORY=4g ./dev tests/mistakes.py

With these values it takes about three minutes.

An argument restricts it to the mistakes with that text in their name. The list of mistakes and the reasons for those without effect are in the script. It fails if any other mistake is not noticed, or if a mistake no longer fits the code.
