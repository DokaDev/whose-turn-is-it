# Plan

## Parts used

- The loader and the machine of [first-light](https://github.com/DokaDev/first-light), as a submodule.
- The page tables of the loader stay in use. Stacks are segments of the kernel image with a gap below each.
- The timer is the one in the local interrupt controller of the CPU, in the mode where its registers are model specific registers. Then no device memory has to be mapped. The old interrupt controller is moved away from the exceptions and masked.

## Ways to share the CPU

| Way | A task loses the CPU |
|---|---|
| giving up | only where it calls for a switch |
| asked | where it looks at a mark that the timer left |
| cut off | at the timer interrupt, after any instruction |

Two forms of cutting off:

- **Other frame**: the interrupt saves all registers, and returns with the saved registers of another task.
- **Switch inside**: the interrupt saves what a call may change, then calls the same switch as a task that gives up. The task goes on inside the interrupt when it is its turn again.

The next one is always the one that has waited longest, and all turns are equally long. A task that sleeps is not in the queue. If nobody is ready, the CPU halts until the next interrupt.

## What is tried

| Try | Expected |
|---|---|
| every task keeps known values in all registers, flags and vector registers included, and is cut off | unchanged at its next turn, in both forms |
| the same with giving up and asked, in the registers that a call preserves, the two control words for rounding included | unchanged at its next turn |
| one task never gives up and never looks | giving up and asked: the others never run again. Cut off: the next one runs after one turn |
| several tasks that never give up | cut off: each gets the same share of the time, to within one turn |
| all add to one number in memory: read, add, write | giving up: right. Cut off: some additions are lost |
| the same with interrupts off around it, or with switching held back | right |
| a task is cut off while it holds a lock, another one wants it | with waiting in a loop: a whole turn is lost. With giving up in the loop: little is |
| asked first, and cut off only if the mark is still there at the next tick | a task that looks often enough is never cut off. One that does not look loses the CPU after two turns. Fewer cuts while a lock is held |
| the addition as a range that is started again: the interrupt sets the task back to the start of the range if it was cut off inside | right, with interrupts on and without holding back switching |
| switching held back by a count, with the mark in a second number | right if the mark is looked at after the count went down. If before, a mark set in between waits until the next tick |
| the interrupt itself wants the lock that the interrupted task holds | never ends |
| interrupts off for longer than a turn | the switch is late by that much. Two missed ticks come as one |
| nobody is ready, the one tick that wakes a task comes just before the CPU halts | not lost, if turning interrupts on and halting are one step |
| a task ends | its stack is used again only after the CPU has left it |
| a task runs over the end of its stack | double fault, and the report names the task |

What goes wrong on purpose ends in the kernel's own report, with a limit in time. Only what comes out differently from what is expected counts as a failure.

## Cut off after every instruction

A timer cuts a stretch of code at a few places, by luck. The CPU can also raise a debug exception after each instruction (trap flag). The handler takes it for a tick if an interrupt could have come at that place: interrupts were on, and the instruction before was not the `STI` that turned them on. The CPU takes no interrupt before the instruction after that `STI` is done, but the debug exception may come there. So a stretch of code can be cut off after its first instruction, then again from the start after its second, and so on until every place had its turn. A race between two tasks then shows every time, and code that passes is right at all places, not at those that were hit.

Places that come out differently:

- After a load of `SS` there is no debug exception. No interrupt can come there either.
- After `INT n` there is none, but an interrupt could come there.
- `HLT` with the trap flag may halt or go on at once, depending on the machine.
- A string instruction with `REP` is one place for each repetition.

What only a real interrupt does, such as ending it at the interrupt controller, is not covered by that. For those places the CPU sends an interrupt to itself (MSR 83Fh), which goes the same way as one from the timer, but comes at a chosen place. Two switches within the same stretch are a second step, if the first one says too little.

## Checks

- The queue and the states of the tasks also run as an ordinary program, against a second, slow version written from the rules above, with long random sequences.
- Every run with KVM and without it.
- Mistakes are put in on purpose, one at a time, to see whether the checks notice.

## Measurements

| What | How |
|---|---|
| one switch | giving up, and both forms of cutting off by a software interrupt, which needs no interrupt controller |
| what is added | vector registers of 128 and 256 bits, all of them or only when in use. Other page tables with the same contents |
| the time after a switch | a task reads the same memory in each turn, 4 KiB to 4 MiB, and so do the others |
| protection | interrupts off and on again, a count that holds back switching, looking at the mark |
| the interrupt of the timer | setting the timer, from the time it is due to the first instruction of the handler, ending it |
| the length of a turn | 0.1, 1, 10 and 100 ms: share of the time that is lost, longest wait with 2 and with 8 tasks |

The timer runs once and is set again at each tick, for all lengths. KVM does not let a periodic timer run faster than every 200 µs and says nothing about it. Each length is checked against the time stamp counter.

In a virtual machine:

- The interrupt of the timer is mostly the way out of the machine and back. Rows with such instructions are marked. What they cost on a CPU without a virtual machine stays open.
- The time to wake up from `HLT` depends on how long the CPU was halted, because KVM first waits in a loop for a while before it lets go of the real CPU.
- A loop with `PAUSE` leaves the machine now and then.
