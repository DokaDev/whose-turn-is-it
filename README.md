# context-switching

Research notes: several tasks on one CPU, that give it up by themselves or are cut off by a timer, x86_64.
Both ways run in the same kernel, with the same tasks.

2026-12-27. In the kernel tasks give up the CPU, are asked by a mark, or are cut off by the timer. What goes wrong in each way has been tried, also cut off after every instruction. Times have been measured in a virtual machine only.

## Questions

- What goes wrong when tasks give up the CPU only by themselves, and what when a timer cuts them off at any instruction?
- Is there something between the two: the timer only leaves a mark, and the task looks at it where it suits?
- What does a switch cost? Which registers have to be saved in each case, and what do vector registers and other page tables add?
- How much slower is a task right after its turn begins, because the caches hold the data of the others?
- How long should a turn be? Short turns cost more switches, long ones let the others wait.
- What has to be protected once a switch can come anywhere, and how can a missing protection be found without waiting for bad luck?

Not looked at: priorities, more than one CPU, programs outside the kernel, waiting for devices.

## Known before the start

From the notes of [uefi-elf-loader](https://github.com/DokaDev/uefi-elf-loader) and [page-table-protection](https://github.com/DokaDev/page-table-protection):

- The loader enters the kernel with interrupts off and without an interrupt table. Interrupt controllers and timers are as the firmware left them.
- It does not map the registers of devices.
- It does not map gaps between the segments of the kernel image. A page left out below a stack is a guard page.
- A stack that runs over ends in a double fault, and the handler of that needs a stack of its own.
- Some instructions make the CPU leave the virtual machine. Two of them took 15 to 35 µs here, a change of one page table entry less than 0.1 µs. Setting a timer and ending an interrupt may be of that kind.

What is to be tried and how: [plan.md](docs/plan.md).

## From reading

- A switch that a task calls for has to save 7 registers and two control words. An interrupt can come anywhere, so it has to save all 16 general registers, and the vector registers if any code uses them.
- An interrupt that switches to another task must be ended at the interrupt controller before the switch, otherwise the timer comes only once. It must not run on a stack that all interrupts share.
- Two ticks while interrupts are off arrive as one. A tick does not count time.
- "Turn interrupts on" and "halt" are one step only if interrupts were off before and nothing stands between them.
- With KVM on an AMD CPU one tick leaves the virtual machine at least three times. The switch itself, a software interrupt, saving registers and turning interrupts off and on do not.
- Of seven kernels six have a single switch, written as a function, and an interrupt gets to it like a task that gives up. The seventh returns with another frame, and has one stack for all.
- Four of the seven cut off code in the kernel too. All four count what holds it back. The other three leave it alone, and one of these stops long work in the kernel at chosen places.
- One of the four asks first in some cases, and cuts off at the next tick if the mark is still there.
- None gives numbers on which form is faster.

Sources: [cpu-rules.md](docs/cpu-rules.md), [existing-kernels.md](docs/existing-kernels.md).

## From trying

Whose turn it is, as an ordinary program, compared with a second version after each of several million calls:

- With tasks that never give up, the times they had are never more than one turn apart, for 2, 3, 8 and 50 tasks.
- That holds only while ticks come on time. A turn counts from when it really began, and nobody pays back what they had too much. With two tasks and every second tick late by a tenth of a turn, always for the same task, they were 96 turns apart after 1000 rounds.
- 101 mistakes were put into that code, one at a time. 99 were noticed, the other two change nothing that could be seen: [mistakes.md](docs/mistakes.md).

In the kernel, with KVM and without:

- 8 tasks that give up 1000 to 8000 times each, end at different times and are started a second time: 72000 turns in the right order, no register changed.
- Comparing registers around "give up" does not test the switch. With two registers swapped in it the boot hung without a word about registers: the compiler's own code between the task and the switch uses them too. The registers have to be compared with nothing but the switch in between.
- A task that runs over its stack ends in a double fault, and the address on the guard page says which task it was.
- Cut off by the timer, in both forms: all 15 general registers and the flags come back as they were, over 407 to 414 cuts each, turns of 1 ms. Two registers swapped in the entry of the interrupt, or the direction flag not cleared there, are noticed.
- Vector registers of 128 and 256 bits do not survive a cut by themselves. Saved with `XSAVE`, for all tasks or only for those that said they use them, no word changed.
- A task that gives up needs none of its vector registers back, but the way of rounding. Without saving the two control words the next task calculates with the rounding of the one before.
- Four tasks that hold one lock most of the time and wait for it in a loop: cut off at once, only the first one ever had it. Asked first and cut off one tick later, all four had it about equally often, and nobody was cut off while holding it.
- When nobody is ready the CPU halts. 3 tasks that sleep 20 times each never woke too early.
- 99 mistakes were put into the kernel, one at a time. 96 were noticed by a boot, the other three change nothing that could be seen: [mistakes.md](docs/mistakes.md).
- What goes wrong in which way, 91 tries in one boot: [tries.md](docs/tries.md). Giving up and asked: one task that never looks keeps the CPU for good. Cut off: nobody can keep it, but an addition in memory is no longer right, and who waits in a loop for a lock whose holder was cut off loses a whole turn.
- With KVM about 100 cuts lost 46 to 175 million additions, about four of five. A task that is cut off between reading and writing writes its old number over all that the others have added since.
- With the trap flag a task can be cut off after each instruction of a piece of code, one after the other. An addition in memory was wrong at 3 of 9 places. With interrupts off, with switching held back and with a lock it was right at every place, and so was a call that gives up, at 195 places.

## Measurements

KVM on an AMD CPU, one CPU of a virtual machine that runs in another one. Ten boots, all numbers and how they were taken: [measurements.md](docs/measurements.md).

| What | Time |
|---|---|
| the switch alone, called | 1.7 ns |
| a task gives up by a call ("switch inside") | 23 ns |
| a task gives up by an interrupt ("other frame") | 95 ns |
| a task gives up, and the timer is set for the next one | 9.2 µs |
| all vector registers saved and loaded | 108 ns more |
| other page tables | 103 ns more, and later each page is translated again |
| one tick of the timer, until the next task runs | 33 to 36 µs, after 10 ms and more 42 to 45 |

| Turn | Lost, cut off | Lost, asked first | Wait for the next turn, 8 tasks |
|---|---|---|---|
| 0.1 ms | 28 % | 34 % | 0.9 to 1 ms |
| 1 ms | 3.5 % | 4.3 % | 7.2 to 7.3 ms |
| 10 ms | 0.4 %, calculated | 0.5 %, calculated | 70 ms |
| 100 ms | 0.04 %, calculated | 0.05 %, calculated | 700 ms |

- About three quarters of the 33 µs are the way out of the virtual machine and back, 8.2 µs each time and at least three times. The turn that is best here says nothing about a machine without that.
- For cutting off it makes no difference which of the two forms does it. For giving up it does: with "other frame" a task can only be left through an interrupt.
- What a task had in the caches can cost more than the tick: with 1 MiB for each of 8 tasks, read in an order that the CPU cannot guess, 0.94 ms at the start of each turn.
- Holding switching back takes 1.9 ns, interrupts off and on 4.4.

## Open

- What a tick costs without a virtual machine, and so how short a turn can be there.
- More than one CPU: whose turn it is on which, and what holding back means then.
- Priorities, and tasks that wait for devices.
- Why the second pass over 4 MiB stays slow when 2 or 8 tasks take turns.
- Whether the time to wake up from a halt follows the limit up to which KVM waits in a loop. It fits, but the limit was not changed.
- Finding a missing protection by cutting off after every instruction was done for pieces of up to 195 places. For a whole kernel it would take too long, and which places can be left out is not known.

## To repeat

Needs podman and make, and the submodule: `git submodule update --init`. `make check` runs the tests and builds every run of the kernel, `make boot` starts them in QEMU, `tools/boot.sh tcg` does it without KVM. `make measure` prints times instead of tries, one line for each row: [mod.rs](kernel/src/measure/mod.rs) says what is in it.

GPL-2.0-or-later.
