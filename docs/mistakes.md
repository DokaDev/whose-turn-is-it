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

## Kernel

Each mistake was put in alone, the kernel was built and booted with the tries of [tries.md](tries.md), with KVM and without. Noticed means: a try came out differently, a check in the kernel failed, an exception that nobody expected was reported, the CPU started again, or the boot did not end within its limit.

| Part | Mistakes | Noticed | No effect | What noticed most of them first |
|---|---|---|---|---|
| the switch that is a call, first stack | 8 | 8 | 0 | comparing registers with nothing but the switch in between |
| the interrupt that returns with another frame | 19 | 19 | 0 | comparing registers |
| the interrupt that calls the switch | 10 | 10 | 0 | comparing registers, an exception |
| interrupts on and off | 13 | 13 | 0 | a check in the kernel, the limit of the boot |
| stacks | 7 | 6 | 1 | a check in the kernel, the CPU starts again |
| vector registers | 14 | 14 | 0 | the way of rounding, comparing vector registers |
| the timer and its controller | 8 | 7 | 1 | the limit of the boot |
| whose turn, the mark, holding back, starting again | 17 | 16 | 1 | additions, a task that never gives up, a cut after every instruction, the limit of the boot |
| what protects an addition in the tries | 3 | 3 | 0 | a cut after every instruction |
| all | 99 | 96 | 3 | |

The numbers are the same with KVM and without. 8 of the 96 were noticed first by something else in the two.

No effect:

| Mistake | Why |
|---|---|
| the number of an ended task is free before the CPU has left its stack | Interrupts are off until the CPU is on another stack, and there is no second CPU that could start a task before |
| the old interrupt controller is not touched | The firmware has masked all its lines already |
| the mark of the run before is still there at the start | A run starts with a call that takes it away. Only the measuring code looks at it without that |

- Of the mistakes that something else than the limit noticed, half were noticed within 1.7 s after the start of the kernel, 2.1 s without KVM, the last one after 11 s.
- 13 with KVM and 12 without were noticed only because the boot did not end within its limit, 30 and 60 s. Most of them are about interrupts that stay off or a timer whose interrupt does not come. Nothing says then what is wrong, only which try was the last to finish.
- Not every boot goes like this. Each mistake was booted at least twice with KVM and once without. Two were noticed first by something else in the second boot with KVM.
- Not tried: two mistakes at once, more than one CPU, a machine that is not virtual.

### Holes in the tries

At first 88 of 98 were noticed. One mistake was added later. The three without effect are among the ten others. For the other seven there are tries or checks now:

- the timer is set to twice the time, or to one count too few
- the kernel does not note that the timer has come
- the first stack of a task is not aligned, in both forms
- the mark stays after a task was cut off
- the count of what holds switching back stays from the run before

### To repeat

    tests/kernel_mistakes.py kvm

About half an hour, without KVM (`tcg`) a little more, if nothing else runs. A number, a list like `3,10-20` or a part of a name restricts it. `tests/kernel_mistakes.py list` only looks whether each mistake still fits the code.

## Measuring

A mistake in code that measures gives a number that looks like any other. Each one was put in alone and the part of the kernel that has it was booted with KVM.

| Part of `kernel/src/measure/` | Mistakes | Noticed by the boot | Seen only next to other boots | Not seen |
|---|---|---|---|---|
| one switch, giving up | 16 | 10 | 4 | 2 |
| what is added | 7 | 6 | 1 | 0 |
| caches | 8 | 8 | 0 | 0 |
| protection | 7 | 3 | 2 | 2 |
| the interrupt of the timer | 6 | 5 | 1 | 0 |
| the length of a turn | 9 | 8 | 0 | 1 |
| all | 53 | 40 | 8 | 5 |

The boot notices them by checks that need no known time: the same number found in two ways, how often something was done, where a switch comes from, what an instruction left out, whether every line was read. Ten of the 40 are noticed only by checks that were added because of them.

Seen only next to other boots, because the right time depends on the CPU:

| Mistake | With it | Without |
|---|---|---|
| no fence around reading the clock, in two parts | 10 ns for one addition between two looks at the clock | 20 ns. The clock goes on in steps of 10 |
| the value for 99 % is the one for 90 % | 74 ns | 148 to 226 ns |
| a line is printed between two tries | a switch takes 2.9 ns | 1.45 to 1.5 ns |
| the timer is not set although the row says so | 24 ns | 9 µs |
| the page table is not written in the switch | 2.8 ns | 95 to 112 ns |
| the lock of an addition left out | 0.35 ns | 1.55 to 1.6 ns |
| the CPU computes instead of halting, 1 ms | 16.5 µs | 36 to 44 µs |

So numbers are only used from several boots that agree.

Not seen:

| Mistake | Why |
|---|---|
| one of two fences left out | The difference is not larger than between two boots |
| no tries to warm up | A few slow ones among thousands move neither the median nor the 99 % |
| an addition as the compiler likes it, not in three instructions | The same times. The instructions were not compared |
| the protection ends before the addition | The same |
| waits up to 200 µs count as work, not up to 2 | Another task in between is found in another way, so this is only about what the real machine takes |

An error that was not put in on purpose came out as well: a run of tasks left the timer set, and its interrupt could come into the next measurement.
