# Measurements

`make measure` at commit edeceb2 on 2026-12-27. 10 boots, 247 rows in each, with KVM on an AMD CPU. The kernel uses one CPU of a virtual machine, and that one runs in another virtual machine. Other programs there were nearly idle.

Each cell is the middle one of the medians of the 10 boots, and in brackets the smallest and the largest of them if they differ. A median is over 1000 to 10000 tries. Fewer are 200 for the interrupt after 10 ms, 300 for reading 1 MiB, 100 for 4 MiB, and for the turns about 500 of 1 ms, 100 of 10 ms and 20 of 100 ms. Short work was done 20 to 200 times in a row and the time divided. All times are for one time.

- The boots were made in two series of five. In about one of ten rows the middle of the two series differs by more than 5 %, by up to 42 % in the reads of 4 MiB. The ranges of the two overlap in nearly every row, the largest gap is 0.3 %.
- What was done only once in a try has the two looks at the clock in it, about 17 ns, and the clock moves in steps of 10. It counts for reading 4 KiB and for the return from the interrupt.
- 73 of the numbers were found in a second way in the same boot. Which mistakes in the measuring code would be noticed: [mistakes.md](mistakes.md#measuring).
- The real machine takes the CPU away about once in 0.4 to 0.5 ms, together about 3 % of the time. In short work that is not in the medians. Work of 1 ms and more always has some of it.

## One switch

| What | ns |
|---|---|
| called: 6 registers and the stack pointer | 1.7 (1.6 to 2.8) |
| the same, but it returns to another place than the CPU expects | 6.7 (6.7 to 7.3) |
| called, with the two control words | 4.5 |
| a software interrupt and back, no switch | 68 (68 to 71) |
| the interrupt returns with another frame, 15 registers | 70 (70 to 71) |
| the interrupt calls the switch | 70 (70 to 76) |

In the kernel, with everything that belongs to it:

| What | ns |
|---|---|
| only who is next, 2 tasks | 3.4 (3.4 to 4.8) |
| only who is next, 8 tasks | 3.2 (3.2 to 5.3) |
| a task gives up, 2 tasks | 23 |
| a task gives up, 8 tasks | 24 (24 to 36) |
| the same with both control words, 2 tasks | 25 (25 to 39) |
| a task gives up by a software interrupt, for the form with the other frame | 95 (95 to 98) |
| a task gives up by a call, and all vector registers are saved | 132 (131 to 133) |
| a task gives up, and the timer is set for the next one | 9150 (8990 to 10500) |

- An interrupt and its return take 68 ns. What each of the two forms adds to that is 2 ns, so for cutting off they cost the same.
- For giving up they do not. A task that was cut off in the form with the other frame can only go on through the return from an interrupt, so giving up takes one too: 95 ns. With the switch inside giving up is a call: 23 ns. Neither has the timer in it.
- If all tasks give up at the same place in the code it is 17 (17 to 31) ns. The CPU then expects the right place to return to.

## What is added

| What | ns |
|---|---|
| `XSAVE` and `XRSTOR`, no vector register in use | 108 (108 to 132) |
| the same, 16 registers of 256 bits written before | 111 (109 to 115) |
| `XSAVEOPT` instead of `XSAVE`, written before | 108 (107 to 118) |
| `XSAVEOPT`, nothing in use | 103 (103 to 105) |
| `XSAVE` alone | 31 |
| `XRSTOR` alone | 77 |
| `XRSTOR` alone, without the x87 registers | 58 (57 to 58) |
| 16 registers of 256 bits stored and loaded one by one | 3.7 (3.7 to 4.2) |
| `CR3` written, same table | 96 (94 to 98) |
| `CR3` written, another table with the same contents | 96 (93 to 101) |
| the called switch with that in it | 104 (100 to 105) |

- Most of `XSAVE` and `XRSTOR` is not the memory: storing and loading the same registers one by one takes 4 ns. Leaving out the x87 registers saves 20 ns.
- `XSAVEOPT` leaves out what has not changed. That saves only 3 to 5 ns here, also when it leaves out everything.

## The interrupt of the timer

| What | µs |
|---|---|
| only out of the virtual machine and back, with `CPUID` | 8.2 (8.2 to 11) |
| setting the timer | 8.9 (8.8 to 9.0) |
| ending the interrupt | 8.7 (8.6 to 11) |
| returning from it | 0.11 (0.10 to 0.12) |
| from the time it is due to the handler, set to 10 µs | 16 (15 to 18) |
| set to 100 µs | 16 (15 to 22) |
| set to 1 ms | 19 (17 to 21) |
| set to 10 ms | 22 (21 to 24) |
| set to 10 µs, the CPU halted | 15 (15 to 20) |
| 100 µs, halted | 13 (12 to 16) |
| 1 ms, halted | 37 (34 to 42) |
| 10 ms, halted | 70 (66 to 76) |

- All of these but the return leave the virtual machine. The way out and back alone is 8.2 µs.
- One tick is late, ends the interrupt and sets the timer again: 16, 9 and 9 µs. It leaves the virtual machine at least three times, which is three quarters of that. Without a virtual machine the numbers are others. That was not measured.
- Halted for up to 100 µs the CPU is not later than while it computes, for 1 and 10 ms it is. That fits what KVM does: it waits in a loop for up to 200 µs before it lets go of the real CPU ([halt-polling.rst](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/Documentation/virt/kvm/halt-polling.rst), [kvm_host.h L80](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/include/asm/kvm_host.h#L80)). The limit is 200 µs on this machine too. It was not changed to see whether the times follow.

## The length of a turn

Share of the time that is lost for the work, in %, with 2 and with 8 tasks together. "Calculated" is what is lost between two turns, divided by that and the turn from its first to its last look at the clock (91 µs for 0.1 ms).

| Turn | other frame | switch inside | asked first | calculated, cut off | calculated, asked first |
|---|---|---|---|---|---|
| 0.1 ms | 29 (26 to 33) | 28 (26 to 34) | 34 (31 to 39) | 27 | 33 |
| 1 ms | 3.5 (2.9 to 5.3) | 3.4 (2.4 to 5.0) | 4.3 (3.5 to 7.3) | 3.4 | 4.3 |
| 10 ms | 0.34 (-0.73 to 1.4) | 0.69 (-0.27 to 1.8) | 0.55 (-0.27 to 1.8) | 0.43 | 0.52 |
| 100 ms | 0.07 (-0.29 to 0.61) | 0.01 (-0.32 to 0.47) | -0.08 (-0.70 to 0.24) | 0.04 | 0.05 |

Lost between two turns with 8 tasks, in µs, and how long a task waits for its next one, in ms. The longest wait is that of all boots together:

| Turn | Way | Lost | Lost, 99 % below | Wait, 2 tasks | Wait, 8 tasks | Longest wait, 8 tasks |
|---|---|---|---|---|---|---|
| 0.1 ms | other frame | 33 (33 to 41) | 61 (55 to 81) | 0.16 (0.16 to 0.18) | 0.91 (0.91 to 0.96) | 2.0 |
| 0.1 ms | switch inside | 33 (33 to 44) | 65 (46 to 80) | 0.16 (0.16 to 0.17) | 0.92 (0.91 to 0.98) | 2.2 |
| 0.1 ms | asked first | 45 (44 to 56) | 78 (67 to 89) | 0.18 (0.18 to 0.20) | 1.0 (1.0 to 1.1) | 2.8 |
| 1 ms | other frame | 35 (32 to 41) | 69 (58 to 93) | 1.1 | 7.2 (7.2 to 7.3) | 7.4 |
| 1 ms | switch inside | 35 (33 to 39) | 70 (59 to 86) | 1.1 | 7.2 (7.2 to 7.3) | 7.6 |
| 1 ms | asked first | 45 (42 to 58) | 84 (68 to 117) | 1.1 | 7.3 (7.3 to 7.4) | 8.2 |
| 10 ms | other frame | 43 (40 to 49) | - | 10 | 70 | 70 |
| 10 ms | switch inside | 44 (42 to 50) | - | 10 | 70 | 70 |
| 10 ms | asked first | 52 (50 to 58) | - | 10 | 70 | 71 |
| 100 ms | other frame | 44 (42 to 56) | - | 100 | 700 | 700 |
| 100 ms | switch inside | 45 (42 to 50) | - | 100 | 700 | 700 |
| 100 ms | asked first | 55 (52 to 62) | - | 100 | 700 | 700 |

- Here a turn of 0.1 ms costs more than a quarter of the CPU, one of 1 ms 3 to 4 %. From 10 ms on the loss is smaller than what this can measure.
- A wait is the turns of all others, and what is lost at each change. From 1 ms on turns ten times as long make it ten times as long.
- A tick after 10 ms or more costs 10 µs more than one after 0.1 or 1 ms. It comes later, see the table above.
- For turns of 10 and 100 ms there were too few ticks for a value that 99 % are below.
- Asked first loses 8 to 12 µs more in each turn: the timer is set once more, for the case that the task does not look.
- The share was also found from the time until all work was done. That differs by up to 14 from the one above, in the middle by 2.5, because the CPU did not run at the same speed all the time: a round of the same instructions took between 10 % less and 20 % more than right before and after. The table has the one that does not depend on it.

## After a switch

Each task reads its own memory twice in each turn, one word of each 64 bytes, in an order that the CPU cannot guess. Times for one pass, in µs:

| Memory of each task | 1 task, second pass | 2 tasks, first pass | 8 tasks, first pass | 8 tasks, second pass | First pass longer, 8 tasks |
|---|---|---|---|---|---|
| 4 KiB | 0.10 (0.10 to 0.11) | 0.10 (0.10 to 0.11) | 0.13 (0.13 to 0.16) | 0.10 (0.10 to 0.11) | 0.03 (0.03 to 0.05) |
| 32 KiB | 0.75 (0.74 to 0.77) | 1.5 (1.4 to 1.5) | 1.5 (1.5 to 1.9) | 0.77 (0.76 to 0.78) | 0.77 (0.74 to 1.1) |
| 256 KiB | 13 (13 to 17) | 22 (16 to 26) | 35 (34 to 36) | 15 (14 to 17) | 20 (18 to 21) |
| 1 MiB | 171 (165 to 178) | 182 (175 to 232) | 1160 (1100 to 1190) | 220 (197 to 272) | 936 (901 to 951) |
| 4 MiB | 959 (867 to 1260) | 5600 (5180 to 6080) | 5720 (5580 to 5980) | 4020 (2970 to 5150) | 1720 (832 to 2640) |

The same one after the other, as in an array:

| Memory of each task | 1 task, second pass | 8 tasks, first pass | First pass longer, 8 tasks |
|---|---|---|---|
| 4 KiB | 0.03 (0.03 to 0.04) | 0.04 | 0 (-0.01 to 0) |
| 32 KiB | 0.14 (0.14 to 0.27) | 0.25 (0.25 to 0.26) | 0.10 (0.09 to 0.11) |
| 256 KiB | 1.9 (1.8 to 2.4) | 2.5 (2.4 to 3.1) | 0.57 (0.47 to 0.91) |
| 1 MiB | 9.9 (9.2 to 11) | 15 (11 to 24) | 4.3 (0.90 to 9.6) |
| 4 MiB | 39 (37 to 47) | 225 (201 to 280) | 93 (76 to 107) |

With pages of 2 MiB and 1 MiB for each of 8 tasks the first pass is 928 (891 to 935) µs longer, with pages of 4 KiB 936 (901 to 951).

- The first pass after a switch is slow when the memory of all tasks together does not fit into a cache any more, though that of one does. With 1 MiB for each of 8 tasks it is 0.94 ms. That is 28 times what is lost at the end of a turn of 0.1 or 1 ms, and 9 % of a turn of 10 ms.
- Larger pages change nothing, so it seems to be the caches and not the translations of addresses. All tasks use the same page tables here, so a switch takes no translation away. Which pages the machine around it uses was not looked at. Small ones there could hide a difference.
- In order the CPU fetches the next lines before they are needed. The same 1 MiB costs 4 µs then.
- With 4 MiB the boots differ most, one row by 5 times, and the second pass is not as fast as with one task alone, with 2 tasks and with 8. The reason was not found.

## Protection

One addition in memory:

| Protected by | ns |
|---|---|
| the loop alone, no addition | 0.30 (0.30 to 0.60) |
| nothing: read, add, write | 0.35 (0.30 to 0.60) |
| one instruction | 0.35 (0.30 to 0.55) |
| one instruction with `LOCK` | 1.6 (1.6 to 1.8) |
| switching held back: a count up and down, a look at the mark | 1.9 (1.9 to 3.3) |
| a look at the mark, not set | 1.9 (1.9 to 2.1) |
| `CLI` and `STI` | 4.0 |
| interrupts off, and on again only if they were on | 4.4 (4.3 to 4.5) |

- Holding switching back costs less than half of turning interrupts off.
- An addition that is one instruction needs no protection on one CPU and costs nothing more.
- All of them are small next to one tick here: 33 µs are more than 7000 times interrupts off and on.
