# What goes wrong in which way

The tries of [plan.md](plan.md) in one boot of the kernel. 2026-12-27, turns of 1 ms. 91 tries. Each was booted at least five times with KVM and five times without and came out the same every time. The numbers are the range over the boots.

## Outcome

| Try | giving up | asked | cut off, both forms |
|---|---|---|---|
| one task never gives up and never looks | the others never run | the others never run | the next one runs after one turn |
| all add to one number: read, add, write | right | right | 68 to 87 % lost |
| the same with interrupts off around it | - | - | right |
| the same with switching held back | - | - | right |
| the same, started again from the read if it was cut off inside | - | - | right |
| registers and flags at the next turn | unchanged (what a call preserves) | unchanged (what a call preserves) | unchanged (all) |
| two tasks with different rounding, control words not saved | each finds that of the other | each finds that of the other | - |
| the same, `MXCSR` and the x87 control word saved | unchanged | unchanged | - |
| a tick that does not end the turn: the mark is taken away without a switch, or the timer comes too early | - | the next tick ends it | the next tick ends it |
| tasks that sleep | none too early | none too early | none too early |
| a stack is used again after its task ended | contents unchanged, aligned to 16 bytes | the same | the same |
| a task runs over its stack | double fault names it | double fault names it | double fault names it |

Only cutting off:

| Try | Outcome |
|---|---|
| 5 tasks that never give up, 0.3 s | turns at most one apart, 276 to 293 of them in all |
| the holder of a lock is cut off, another task waits in a loop | the other one loses 1.0 to 1.1 ms, a whole turn |
| the same, giving up in the loop | 2 to 78 µs |
| the same, asleep until the lock is handed over | 3 to 107 µs |
| the interrupt wants the lock of the task that it interrupted | never ends, stopped after 20 ms |
| the same, with interrupts off while the lock is held | the interrupt comes after the lock was given back |
| interrupts off for 3.5 turns, the timer asks 3 times | one tick, and the switch is 2.5 turns late |
| the tick comes just before the halt, `STI; HLT` | the CPU wakes up |
| the same with one instruction in between | the tick is lost for the halt. Only the next interrupt, 48 ms later, ends it |

Asked first, and cut off if the mark is still there at the next tick:

| Try | Outcome |
|---|---|
| one task never looks | the next one runs after two ticks, 2.1 to 2.3 ms |
| 3 tasks that look every 1/8 of a turn, 0.1 s | not cut off once in 86 to 96 turns |
| 3 tasks that never look, 0.1 s | cut off at the end of every turn |

Four tasks want the same lock for 0.1 ms again and again, wait for it in a loop, and look at the mark only while they do not hold it. 0.2 s:

| Way | Cut off while holding it | How often each task had the lock | Time spent waiting |
|---|---|---|---|
| cut off at once | at the end of nearly every turn of the first task | about 500, 0, 0, 0 | 75 to 77 % |
| asked first | never | 466 to 515 each | 1 to 3 % |

## What the numbers say

- With KVM about 100 cuts were enough to lose 46 to 175 million of 58 to 202 million additions. A task that is cut off between reading and writing comes back 7 turns later and writes its old number over everything the 7 others have added. So a single cut in the wrong place costs seven turns of work.
- A lock that is held most of the time and waited for in a loop shuts the others out completely when tasks are cut off at once. The first task holds it at the end of every turn, so the other three find it taken, each for a whole turn. Being asked first avoids that here, because the task gives up at a place where it does not hold the lock.
- Protection has its price in the same try. With KVM there were 58 to 202 million additions in 0.1 s without protection, 38 to 51 million with switching held back, 20 to 22 million with interrupts off. These boots were not made for measuring.
- "The same share" is true for the number of turns. In time the tasks were up to 1.1 ms apart with KVM and up to 2.8 ms without, because ticks come late and nobody makes up for it.

## Cut off after every instruction

Two tasks do the same work once. The first one is cut off after one instruction, the second one does all of its work, then the result is compared. This is repeated until the first one has been cut off at every place where an interrupt can come.

| Work | Instructions | Places where an interrupt can come | Cut off there | Wrong result |
|---|---|---|---|---|
| addition | 9 | 9 | 9 | 3 |
| addition with interrupts off | 17 | 9 | 9 | 0 |
| addition with switching held back | 31 | 31 | 31 | 0 |
| the same, but the mark is looked at before the count goes down | 14 | 14 | 14 | 0, late at 1 |
| addition, started again from the read | 9 | 9 | 9 | 0 |
| addition with a lock, asleep while waiting | 150 | 42 | 42 | 0 |
| addition with a lock, giving up while waiting | 16 | 16 | 16 | 0 |
| giving up, with known values in the registers | 357 and 371 | 195 | 195 | 0 |

- The numbers were the same in every boot, with KVM and without it, and for both forms. Only the last row has more instructions with "switch inside". The compiler decides how many there are, so another version of the code can have others.
- The three wrong places of the addition are those between reading and writing: after the read, the jump and the add.
- Late: the first task was done with its work and still had the CPU, although its turn was over. The one place is between looking at the mark and counting down. How late is not seen here, because no further tick comes in this try.
- It is complete for these eight pieces of code and one cut in each. Two cuts in the same piece are not tried, nor the code that starts and ends a task.

After which instruction the debug exception comes, with the trap flag set before it:

| Instruction | KVM on one AMD CPU | without KVM |
|---|---|---|
| `NOP`, `STI`, `POPFQ`, `IRETQ` | yes | yes |
| `MOV SS`, `INT n` | no | no |
| `HLT` | yes, at once: the CPU does not halt | yes, after the interrupt that ended the halt |

## Without KVM

QEMU translates code in blocks and takes an interrupt only between two of them. With read, add and write in one block no addition was lost, in 132 million with 374 cuts. With KVM the same code lost 80 %. A jump between them makes two blocks, and then as much is lost without KVM too. So a try with the timer alone says nothing about races there unless the code has a jump in the right place.
