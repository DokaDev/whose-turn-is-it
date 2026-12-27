# CPU rules: x86_64, 64-bit mode, one CPU, everything in the kernel

Sources, retrieved 2026-12-26 and 2026-12-27. Nothing here was tried on a machine.

| Short | Source |
|---|---|
| AMD 1 | [AMD64 Architecture Programmer's Manual, volume 1](https://docs.amd.com/api/khub/documents/OdDzCKsU4uf~KbI1htdPvA/content), 24592, revision 3.25, May 2026 |
| AMD 2 | [volume 2](https://docs.amd.com/api/khub/documents/LNBl5evreogi0r25VIFF2g/content), 24593, revision 3.46, October 2026 |
| AMD 3 | [volume 3](https://docs.amd.com/api/khub/documents/BqEoC2FadIAgbrUdEzDJIg/content), 24594, revision 3.39, October 2026 |
| Intel 1 | [Software Developer's Manual, volume 1](https://cdrdv2.intel.com/v1/dl/getContent/671436), 253665, revision 093, September 2026 |
| Intel 2 | [volume 2](https://cdrdv2.intel.com/v1/dl/getContent/671110), 325383, revision 093, September 2026 |
| Intel 3A | [volume 3A](https://cdrdv2.intel.com/v1/dl/getContent/671190), 253668, revision 093, September 2026 |
| Intel 3B | [volume 3B](https://cdrdv2.intel.com/v1/dl/getContent/671427), 253669, revision 093, September 2026 |
| ABI | [System V ABI, x86-64](https://gitlab.com/x86-psABIs/x86-64-ABI/-/tree/e1ce098331da5dbd66e1ffc74162380bcc213236), commit of 2025-03-12 |
| KVM | [Linux, arch/x86/kvm](https://github.com/torvalds/linux/tree/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm), commit of 2026-12-24 |
| QEMU | [QEMU 10.0.13](https://github.com/qemu/qemu/tree/98f88efe8f07067667b8d9b1a5ce9551d34036c1), without KVM |

`§` is a section number, a name in capitals after a volume is the page of that instruction. Lines starting with "Conclusion:" are not statements of a source.

## Interrupt entry

| Step | Rule | Source |
|---|---|---|
| stack pointer | rounded down to 16 bytes before the first push | Intel 3A §7.14.2; AMD 2 §8.9.3 |
| pushed | SS, RSP, RFLAGS, CS, RIP, 8 bytes each, also without a change of privilege; then an error code for some exceptions | same |
| IF | cleared by an interrupt gate, left alone by a trap gate | Intel 3A §7.12.1.3; AMD 2 §8.9.3 |
| TF | cleared by both, after RFLAGS was pushed | same |
| other registers | not saved | |

- RSP is 8 modulo 16 at the first instruction of a handler without an error code (five pushes from an aligned address), 0 modulo 16 with one. The ABI wants 0 modulo 16 before a call.
- `IRETQ` takes RIP, CS, RFLAGS, RSP and SS from the stack, always all five in 64-bit mode. Without the 64-bit operand size (`IRET`, `IRETD`) the slots have another size. Intel 3A §7.14.3, Intel 2 IRET; AMD 2 §8.9.5.
- Conclusion: a frame that is written by hand and never came from an interrupt works as well. That is how a new task can start in the form "other frame".

**IST**: a gate can name one of seven stack pointers in the TSS. The CPU loads it on every entry through that gate, whatever RSP was. Intel 3A §7.14.5; AMD 2 §8.9.4.

- A second entry with the same index starts at the same address and overwrites the first frame. AMD 2 §8.9.4 says so for nested use.
- Conclusion: a handler on such a stack cannot switch to another task by "switch inside". The frame of the task that was cut off stays on the shared stack, and the next interrupt with that index overwrites it. "Other frame" works if the frame is copied to the task's own memory first. A timer gate without IST does not have the problem: the frame is on the stack of the task.

**NMI**: after an NMI further ones are held back until the next `IRET`, whoever executes it. Intel: also if that `IRET` faults (Intel 3A §7.7.2, Intel 2 IRET). AMD: until an `IRET` has completed (AMD 2 §8.1.4).

- Conclusion: a switch away from inside an NMI handler to a task that returns with `IRETQ` lets NMIs in while the first handler has not ended. A switch to a task that returns with `RET` keeps them out.

## Interrupts on and off

| Sequence, IF=0 before | An interrupt that is waiting comes |
|---|---|
| `STI; X` | after X |
| `STI; CLI` | not at all |
| `STI; NOP; CLI` | after `NOP` |
| `STI; HLT` | wakes the CPU out of `HLT`; the saved RIP is after `HLT` |
| `CLI; HLT` | never; only NMI, SMI, INIT and reset end it |

Sources: Intel 2 STI, HLT; Intel 3A §7.8.1; AMD 3 STI, HLT; AMD 2 §15.21.5.

- `STI` holds interrupts back only if IF was 0 before. With IF=1 there is no protected instruction after it: an interrupt can come between `STI` and `HLT`.
- Conclusion: the check "is anybody ready" has to be made with IF=0, and `STI; HLT` has to follow without another instruction between them. Otherwise the tick that wakes a task can come between check and `HLT`.
- Intel: the holding back also ends when another event is delivered, and NMIs may be held back too (Intel 2 STI).
- `POPFQ` and `IRETQ` that set IF hold nothing back. The manuals name only `STI` and loads of SS (Intel 3A §7.8.1, §7.8.3; AMD 2 §8.1.4). Conclusion: `POPFQ; HLT` can lose the wake-up, `STI; HLT` cannot.
- `MOV SS` holds back interrupts and most debug exceptions until after the next instruction. Of several in a row, only the first is sure to. `POP SS` does the same and does not exist in 64-bit mode. `LSS` loads SS and RSP together. Intel 3A §7.8.3; AMD 2 §8.1.4.

## Trap flag

An instruction that starts with TF=1 is followed by a debug exception (#DB, vector 1). It is a trap: the saved RIP is the next instruction. The CPU clears TF on entry, the saved RFLAGS has TF=1, so `IRETQ` goes on stepping. DR6 bit 14 (BS) is set and has to be cleared by software. Intel 3B §20.3.1.4, §20.2.3; AMD 2 §13.1.4.

| Instruction with TF=1 | #DB directly after it | An interrupt could come there |
|---|---|---|
| `POPFQ`, `IRETQ` that set TF | no, after the next one | yes |
| `STI` with IF=0 before | Intel: yes, IF=1 in the frame. QEMU: yes. AMD: the manual is not clear; seen with KVM on one AMD CPU: yes | **no** |
| `MOV SS` | no | no |
| `INT n`, `INT3` | no: they clear TF, so the handler runs without steps. Its `IRETQ` sets TF again, so there is none at the place behind `INT n` either | yes, behind `INT n` |
| `SYSCALL` | not if the mask register has the bit of TF: then it clears TF (Intel 2 SYSCALL) | not if the mask register has the bit of IF |
| `SYSRET` that sets TF | AMD: before the first instruction at the target | yes |
| `HLT` | see below | yes |
| string instruction with `REP` | after each repetition; the saved RIP is the instruction itself, except for the last | yes, also between repetitions |

Sources: Intel 3B §20.3.1.1, §20.3.1.4; Intel 3A §7.8.3; Intel 2 STI, REP; AMD 2 §13.1.4, §15.21.5. The place behind `INT n` follows from the rules for `INT n` and `IRETQ`.

- `STI`, Intel: the instruction page says that `STI` does not hold back exceptions. KVM has a case for a single step that is due directly after `STI` ([vmx.c L1931-L1947](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/vmx/vmx.c#L1931-L1947)). AMD 2 §15.21.5 says that in the shadow after `STI` interrupts and "certain debug traps" are not recognized, without naming them. With KVM on one AMD CPU the #DB came directly after the `STI`. So this has to be tried.
- Conclusion: IF=1 in the saved RFLAGS does not mean that an interrupt could have come at that place. A handler that takes #DB for a tick must leave out the place after an `STI` that turned interrupts on.
- `HLT` without KVM: QEMU halts and does not look at the trap flag ([misc_helper.c L508-L516](https://github.com/qemu/qemu/blob/98f88efe8f07067667b8d9b1a5ce9551d34036c1/target/i386/tcg/system/misc_helper.c#L508-L516)).
- `HLT` with KVM: the emulated `HLT` queues the #DB first ([x86.c L6240-L6241](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/x86.c#L6240-L6241)), then sees that something is waiting and does not halt ([L8759-L8764](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/x86.c#L8759-L8764)). `HLT` ends at once.
- `HLT` on a real CPU: Intel 2 HLT names a debug exception among the events that end it, AMD 3 HLT does not.
- QEMU: #DB after `STI` ([translate.c L2253-L2286](https://github.com/qemu/qemu/blob/98f88efe8f07067667b8d9b1a5ce9551d34036c1/target/i386/tcg/translate.c#L2253-L2286)), none after `MOV SS` ([L2014-L2028](https://github.com/qemu/qemu/blob/98f88efe8f07067667b8d9b1a5ce9551d34036c1/target/i386/tcg/translate.c#L2014-L2028)), one repetition at a time ([L1342-L1350](https://github.com/qemu/qemu/blob/98f88efe8f07067667b8d9b1a5ce9551d34036c1/target/i386/tcg/translate.c#L1342-L1350)).
- Conclusion: TF is part of RFLAGS. A switch that does not exchange RFLAGS carries it into the next task.

**Both at once**: the single step is served before an NMI, the NMI before an external interrupt (Intel 3A §7.9; AMD 2 §8.5). Both manuals then describe the external interrupt as taken before the first instruction of the #DB handler (Intel 3B §20.3.1.4; AMD 2 §13.1.4).

- Conclusion: that is so only if the gate of #DB is a trap gate. An interrupt gate clears IF, and the external interrupt waits for `IRETQ` or `STI`.

## Local interrupt controller, x2APIC mode

**Is it there**: CPUID function 1, EDX bit 9 (controller), ECX bit 21 (x2APIC mode).

**Switching on**: IA32_APIC_BASE, MSR 1Bh. Intel 3A §13.4.4, §13.12.1; AMD 2 §16.9, §16.9.1.

| EN, bit 11 | EXTD, bit 10 | Mode |
|---|---|---|
| 0 | 0 | off |
| 0 | 1 | invalid, #GP |
| 1 | 0 | registers in memory |
| 1 | 1 | x2APIC, registers as MSRs |

- From "off" it takes two writes: first EN, then EN and EXTD. From x2APIC the only way is to clear both.
- Intel: after reset the mode is "registers in memory" (Intel 3A §13.12.5.1). AMD 2 §16.10: after RESET both bits are 0. Conclusion: read the MSR and keep the other bits, do not rely on what the firmware left.

**Registers**: MSR number = 800h + (offset in memory / 16). Intel 3A Table 13-6; AMD 2 §16.11.1.

| MSR | Register |
|---|---|
| 802h, 803h | ID, version |
| 808h, 80Ah | task priority, processor priority (read only) |
| 80Bh | end of interrupt: write 0, anything else gives #GP |
| 80Fh | spurious vector and software enable |
| 810h-817h, 820h-827h | in service, requested: 256 bits each, read only |
| 828h | error status |
| 830h | interrupt command |
| 832h | timer: vector, mask, mode |
| 834h-837h | performance counter, LINT0, LINT1, error |
| 838h, 839h | initial count, current count (read only) |
| 83Eh | divide |
| 83Fh | interrupt to itself |

- A reserved bit that is set gives #GP. So does any of these MSRs outside x2APIC mode. Intel 3A §13.12.1.2, §13.12.1.3; AMD 2 §16.11.1, §16.11.3.
- `WRMSR` to them is not serializing. A store that has to be visible before needs `MFENCE; LFENCE` (Intel 3A §13.12.3) or `MFENCE` (AMD 2 §16.11.2). Conclusion: on one CPU, where the handler reads memory that the same CPU wrote, it is not needed.

**Spurious vector register**, 80Fh: bits 7:0 vector, bit 8 software enable.

- With bit 8 = 0 the mask bits of all local interrupts are set and cannot be cleared. Intel 3A §13.4.7.2; AMD 2 §16.3.1. So this register comes before the timer.
- A spurious interrupt sets no in-service bit. Its handler returns without end of interrupt. Intel 3A §13.9; AMD 2 §16.4.7.

**Timer**. Intel 3A §13.5.4; AMD 2 §16.4.1.

| Bits 18:17 of 832h | Mode | |
|---|---|---|
| 00 | one shot | counts down once from the initial count |
| 01 | periodic | starts again by itself |
| 10 | TSC deadline | MSR 6E0h holds the time; CPUID function 1 ECX bit 24; Intel 3A §13.5.4.1 |

- AMD 2 describes only bit 17. A text about the TSC deadline was not found in it.
- The count has 32 bits. A write to the initial count starts the timer, 0 stops it. Order: divide, then vector and mode, then the initial count (AMD 2 §16.4.1).
- Divide register, bits 3, 1, 0: 000 = 2, 001 = 4, 010 = 8, 011 = 16, 100 = 32, 101 = 64, 110 = 128, 111 = 1.

| Rate of the count before dividing | Source |
|---|---|
| Intel: bus clock or crystal clock; CPUID function 15h can give the latter; constant in sleep states if CPUID function 6 EAX bit 2 | Intel 3A §13.5.4 |
| AMD: not given in volume 2; it refers to the manual of the processor | AMD 2 §16.4.1 |
| KVM: 1 ns per count, unless the program that runs the machine sets something else | [lapic.h L21](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/lapic.h#L21), [lapic.c L2181-L2185](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/lapic.c#L2181-L2185) |
| QEMU: 1 ns per count | [apic_common.c L181-L182](https://github.com/qemu/qemu/blob/98f88efe8f07067667b8d9b1a5ce9551d34036c1/hw/intc/apic_common.c#L181-L182), [apic.c L1036-L1043](https://github.com/qemu/qemu/blob/98f88efe8f07067667b8d9b1a5ce9551d34036c1/hw/intc/apic.c#L1036-L1043) |

- Conclusion: the rate has to be measured: start with the highest count, wait for a known time on another clock, read the current count.
- KVM raises a period below 200 µs to 200 µs in periodic mode ([lapic.c L1882-L1900](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/lapic.c#L1882-L1900), [x86.c L188-L189](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/x86.c#L188-L189)). One shot is not limited.

**Priority and end of interrupt**. Intel 3A §13.8.3 to §13.8.5; AMD 2 §16.6.4.

- The class of a vector is its upper four bits. An interrupt is delivered only if its class is higher than the processor priority: the higher one of the task priority and the class of the highest interrupt in service.
- Vectors 0 to 15 are illegal here, 16 to 31 belong to the exceptions. Usable: 32 to 255, classes 2 to 15.
- A write to 80Bh clears the highest in-service bit, whichever interrupt the handler belongs to. Conclusion: with nested interrupts each handler has to end its own before it returns or switches.
- Forgotten: no interrupt of the same or a lower class comes any more. Higher classes, NMIs and exceptions still do. Conclusion: the timer comes exactly once, and tasks that never give up then run forever.
- Conclusion for "switch inside": end of interrupt has to come before the switch. After it, the next task runs, and the handler goes on only at the next turn of the first.
- One vector can be waiting once and in service once. Further ones of the same vector are lost (Intel 3A §13.8.4). Conclusion: a tick does not count time; two ticks during a long stretch with IF=0 arrive as one.
- CR8 bits 3:0 are bits 7:4 of the task priority. Writing CR8 = 2 holds back class 2 and below. AMD 2 §3.1.5, §8.5.2; Intel 3A §13.8.6.

**Interrupt to itself**, 83Fh: write a vector. It goes through the request and in-service bits like one from the timer and needs an end of interrupt. Intel 3A §13.12.11; AMD 2 §16.15. `INT n` goes past the controller: no in-service bit, no end of interrupt, and it works with IF=0.

**Old interrupt controller (8259)**. [Data sheet](https://pdos.csail.mit.edu/6.828/2018/readings/hardware/8259A.pdf), Intel, order 231468.

- Its vectors are as the firmware left them and can lie among those of the exceptions. Four command words set new ones: 11h to ports 20h and A0h, then to 21h and A1h the base vector (a multiple of 8), 04h and 02h (how the two are connected), 01h. In Linux: [i8259.c L357-L382](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kernel/i8259.c#L357-L382).
- FFh to 21h and A1h masks all lines.
- If a request goes away before the CPU has accepted it, the controller delivers its line 7 without an in-service bit (data sheet, page 18, "default IR7"). Linux expects that also from a masked line ([i8259.c L160-L176](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kernel/i8259.c#L160-L176)). Conclusion: base vector + 7 of both controllers needs a gate that only returns.

## What a call preserves

ABI, [low-level-sys-info.tex L457-L480](https://gitlab.com/x86-psABIs/x86-64-ABI/-/blob/e1ce098331da5dbd66e1ffc74162380bcc213236/x86-64-ABI/low-level-sys-info.tex#L457-L480) and [the table, L725-L776](https://gitlab.com/x86-psABIs/x86-64-ABI/-/blob/e1ce098331da5dbd66e1ffc74162380bcc213236/x86-64-ABI/low-level-sys-info.tex#L725-L776).

| Preserved by the called function | Not preserved |
|---|---|
| RBX, RBP, RSP, R12 to R15 | RAX, RCX, RDX, RSI, RDI, R8 to R11 |
| MXCSR control bits: rounding, masks, flush to zero | MXCSR status bits (bits 5:0) |
| x87 control word | x87 status word and all x87 registers |
| FS as thread pointer | all XMM, YMM, ZMM and mask registers |
| DF = 0 at entry and at return | the other flags of RFLAGS |

| Register | Saved by a switch that is a call | Saved by an interrupt |
|---|---|---|
| RBX, RBP, R12 to R15, RSP | yes | yes |
| the other nine | no | yes, before anything is called |
| MXCSR, x87 control word | yes, 4 and 2 bytes | yes |
| vector registers | no | yes, if any code uses them |
| RFLAGS | IF only, if tasks may switch with interrupts off | by the CPU |
| DF | no | cleared before a call: the task may have had it set |

- The second table is a conclusion from the first.
- Red zone: a function that calls no other may use 128 bytes below RSP without moving RSP ([L541](https://gitlab.com/x86-psABIs/x86-64-ABI/-/blob/e1ce098331da5dbd66e1ffc74162380bcc213236/x86-64-ABI/low-level-sys-info.tex#L541)). An interrupt without change of stack pushes its frame there. Conclusion: code that can be interrupted on its own stack has to be compiled without a red zone. "Giving up" alone would not need that.

## Vector registers

| | `FXSAVE` | `XSAVE` and variants |
|---|---|---|
| there | CPUID function 1 EDX bit 24 | ECX bit 26 |
| switched on | CR4.OSFXSR (bit 9), else SSE instructions give #UD; CR4.OSXMMEXCPT (bit 10) for #XM; CR0.EM = 0 | also CR4.OSXSAVE (bit 18), then XCR0 with `XSETBV` |
| saves | x87, MXCSR, XMM0 to XMM15 | the parts selected in EDX:EAX and in XCR0 |
| size | 512 bytes | 512 + 64 (header) + the rest from offset 576; CPUID function 0Dh |
| alignment | 16 bytes, else #GP | 64 bytes, else #GP |

Sources: Intel 1 §10.5, §13.2 to §13.4, Intel 3A §16.1; AMD 2 §11.3, §11.5.

- XCR0: bit 0 (x87) is always 1, bit 1 SSE, bit 2 AVX. AVX without SSE gives #GP. AVX instructions need CR4.OSXSAVE and XCR0 bits 2:1.
- x87, SSE and AVX together: 832 bytes, if CPUID function 0Dh reports 256 bytes at offset 576 for AVX. To be read from CPUID, not assumed.
- `XSAVE` writes only the first 8 bytes of the header. `XRSTOR` gives #GP if the reserved bytes of the header are not 0. Conclusion: a new area has to be filled with 0 once. Intel 1 §13.7, §13.8.1.
- AMD: with EFER.FFXSR, `FXSAVE` in the kernel leaves out the XMM registers. AMD 2 §3.1.7.
- Start values: MXCSR 1F80h, x87 control word 037Fh.

| Instruction | Leaves out parts in their initial state | Leaves out parts not changed since the last `XRSTOR` | Layout |
|---|---|---|---|
| `XSAVE` | no | no | fixed offsets |
| `XSAVEOPT`, CPUID 0Dh.1 EAX bit 0 | yes | yes | fixed offsets |
| `XSAVEC`, bit 1 | yes | no | packed; header says so |
| `XSAVES`, bit 3 | yes | yes | packed, kernel only |

Sources: Intel 1 §13.6 to §13.11; AMD 2 §11.5. "Yes" is the most a CPU may leave out; it need not keep track of either.

- "Initial state" of AVX: the upper halves are 0, as after `VZEROUPPER`. Conclusion: whether tasks do that changes the size and time of a switch.
- "Not changed" counts only if the last `XRSTOR` read the same area. Conclusion: that pays for a task that is cut off and goes on without another one in between.

**Saving late**: CR0.TS = 1 makes the next x87, SSE or AVX instruction give #NM. The registers of the last task stay in the CPU until somebody else needs them. AMD 2 §11.5.10.2 still describes it as a way to save work. Reasons against it:

| Reason | Source |
|---|---|
| ordinary code uses SSE, so that nearly every task takes the exception; writes to CR0.TS are slow | [Linux, 58122bf](https://github.com/torvalds/linux/commit/58122bf1d856a4ea9581d62a07c557d997d46a19) |
| not recommended with `XSAVE`: the CPU leaves out what is not needed by itself; it costs power; not all parts can be saved late | Intel 3A §16.4 |
| some Intel CPUs compute with the registers of the other task before the exception comes, which can be read out through the cache: CVE-2018-3665. AMD is not known to be affected | [XSA-267](https://xenbits.xen.org/xsa/advisory-267.html) |

## FS, GS and CR3

- In 64-bit mode only FS and GS have a base address that counts. MSRs: C0000100h FS, C0000101h GS, C0000102h the value that `SWAPGS` exchanges with GS. AMD 2 §4.5.3; Intel 3A §3.4.4.
- Loading a selector sets the base to a 32-bit value from the descriptor table. With a null selector AMD leaves the base as it was. So save bases, not selectors.
- `RDFSBASE`, `WRFSBASE`, `RDGSBASE`, `WRGSBASE` do the same without an MSR: CPUID function 7 EBX bit 0, CR4 bit 16.
- Conclusion: tasks that live in the kernel and have no thread variables need none of this. GS stays the same for all of them.

| Write to CR3 | Removed from the TLB | Kept |
|---|---|---|
| CR4.PCIDE = 0 | everything except global pages | global pages (G in the lowest entry, CR4.PGE = 1) |
| PCIDE = 1, bit 63 = 0 | entries of the PCID in bits 11:0, except global | other PCIDs, global pages |
| PCIDE = 1, bit 63 = 1 | nothing has to be removed | all |

Sources: Intel 3A §5.10.1, §5.10.4.1; AMD 2 §5.5.1 to §5.5.3.

- The stored upper levels of the tables go with the same rule, those of global pages too.
- PCID: 12 bits, CPUID function 1 ECX bit 17, CR4 bit 17. It can be set only in long mode with CR3 bits 11:0 = 0. QEMU without KVM does not have it ([cpu.c L809-L814](https://github.com/qemu/qemu/blob/98f88efe8f07067667b8d9b1a5ce9551d34036c1/target/i386/cpu.c#L809-L814)), nor the TSC deadline.
- A change of CR4.PGE removes everything.
- Writing the value that CR3 already has removes the same as another value. Conclusion: with one set of tables for all tasks, a switch leaves CR3 alone.

## In a virtual machine: KVM on AMD

What leaves the machine, with nested paging, from [svm.c](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c).

| Instruction or event | Leaves | Source |
|---|---|---|
| `WRMSR` to an x2APIC register: end of interrupt, initial count, 83Fh | yes, unless AVIC is on | [L1177](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L1177), [L3266-L3272](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L3266-L3272) |
| the same with AVIC | task priority, end of interrupt, 83Fh and 830h stay inside; the timer registers still leave | [avic.c L122-L146](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/avic.c#L122-L146) |
| any interrupt of the real machine | yes | [L1164](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L1164) |
| `HLT` | yes | [L1198-L1203](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L1198-L1203) |
| `CLI`, `STI`, `PUSHFQ`, `POPFQ`, `IRETQ`, nothing waiting | no | not set in `init_vmcb`, [L1133-L1304](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L1133-L1304) |
| the same when they turn interrupts on and one is waiting | yes, once | [L4200-L4239](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L4200-L4239), [L1593-L1622](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L1593-L1622) |
| `INT n` | no | not set in `init_vmcb` |
| #DB, so every step with TF | yes, and it is put back in | [L1154](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L1154), [L2073-L2084](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L2073-L2084) |
| `XSETBV`, `CPUID` | yes | [L1188](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L1188), [L1172](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L1172) |
| write to CR3 | no | [L1230-L1239](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L1230-L1239) |
| write to CR4, CR8 | yes; CR8 not with AVIC | [L1145-L1146](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L1145-L1146) |
| write to CR0 that changes only TS or MP, `CLTS` | no, if CD and NW are 0 | [L1860-L1867](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L1860-L1867), [L1170](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L1170); AMD 2 §15.9 |
| `WRMSR` to the FS and GS bases | no | [L797-L799](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L797-L799) |
| `PAUSE` | after a number of them in quick succession, 3000 at first | [L1250-L1257](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L1250-L1257), [x86.h L58](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/x86.h#L58) |
| `FXSAVE`, `XSAVE`, `XRSTOR`, `SWAPGS`, `RDTSC` | no | not set in `init_vmcb` |

- AVIC is hardware help for the interrupt controller. At this commit it is on by itself only for newer CPUs with x2AVIC ([avic.c L1267-L1290](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/avic.c#L1267-L1290)). In Linux 6.12 it is off unless asked for ([svm.c L230](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/svm/svm.c#L230)). The host shows it in `/sys/module/kvm_amd/parameters/avic`.
- KVM has a short way for `HLT` and for some `WRMSR` ([svm.c L4529-L4558](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L4529-L4558)): the interrupt command register and the TSC deadline. End of interrupt and initial count take the long one ([msrs.c L925-L949](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/msrs.c#L925-L949)).
- Conclusion: one tick costs at least three ways out: the interrupt of the real timer, end of interrupt, and the new initial count in one shot mode. A tick that becomes due with IF=0 adds one.
- Conclusion: what can be measured without leaving the machine is: the switch itself, `INT n` and `IRETQ`, saving registers, CR3, `CLI` and `STI`. For serializing use `LFENCE`, not `CPUID`.

## Open

- AMD, #DB directly after `STI` that turns interrupts on: the manual does not say. It came inside a virtual machine; without one it was not tried.
- AMD, rate of the timer count: not in volume 2.
- The size and offset of each part of the `XSAVE` area on the machine in use: only from CPUID function 0Dh.
- KVM on Intel was read only where a line above names it.
