// SPDX-License-Identifier: GPL-2.0-or-later
//! Going from one stack to another.

use core::arch::naked_asm;

use crate::segments;
use crate::stacks::Stack;
use crate::tasks;

/// `rbx`, `rbp`, `r12` to `r15`: what a call preserves, and so all that has to be kept for code that
/// calls `switch`. Interrupts are off on both sides, and the direction flag is clear.
const PRESERVED: usize = 6;

/// Writes the stack pointer to `save` and goes on where another call of this function had written
/// `load`. Returns when somebody passes what `save` holds now.
///
/// # Safety
/// `load` comes from `save` of an earlier call or from `first`, and is used once. Interrupts are off.
#[unsafe(naked)]
pub unsafe extern "C" fn switch(save: *mut u64, load: u64) {
    naked_asm!(
        "push rbx",
        "push rbp",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov [rdi], rsp",
        "mov rsp, rsi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbp",
        "pop rbx",
        "ret",
    )
}

/// The same with a whole frame, by a software interrupt, for tasks that an interrupt switches by
/// returning with another frame: all that are not running have the same on their stacks then, however
/// they lost the CPU.
///
/// # Safety
/// As for `switch`, with `first_frame`.
#[unsafe(naked)]
pub unsafe extern "C" fn switch_frame(save: *mut u64, load: u64) {
    naked_asm!("int {}", "ret", const SWITCH_FRAME)
}

/// Vector of `switch_frame`.
pub const SWITCH_FRAME: u64 = 0x41;

/// The general registers in a frame. The CPU has pushed ss, rsp, rflags, cs and rip before them.
const REGISTERS: usize = 15;

macro_rules! push_all {
    () => {
        "push rax
        push rcx
        push rdx
        push rbx
        push rbp
        push rsi
        push rdi
        push r8
        push r9
        push r10
        push r11
        push r12
        push r13
        push r14
        push r15"
    };
}

macro_rules! pop_all_and_return {
    () => {
        "pop r15
        pop r14
        pop r13
        pop r12
        pop r11
        pop r10
        pop r9
        pop r8
        pop rdi
        pop rsi
        pop rbp
        pop rbx
        pop rdx
        pop rcx
        pop rax
        iretq"
    };
}

pub(crate) use {pop_all_and_return, push_all};

/// Handler of the vector `SWITCH_FRAME`. What `switch_frame` was called with is in `rdi` and `rsi`.
#[unsafe(naked)]
pub extern "C" fn switch_frame_entry() {
    naked_asm!(
        push_all!(),
        "mov [rdi], rsp",
        "mov rsp, rsi",
        pop_all_and_return!(),
    )
}

/// Handler of the timer in the form "other frame". `tick` gets the stack pointer to this frame and
/// returns the one to go on with. The CPU has aligned the stack before its 5 words, so with 15 more it
/// is aligned for the call.
#[unsafe(naked)]
pub extern "C" fn timer_other_frame() {
    naked_asm!(
        push_all!(),
        "cld",
        "mov rdi, rsp",
        "lea rsi, [rsp + {registers} * 8]",
        "call {tick}",
        "mov rsp, rax",
        pop_all_and_return!(),
        registers = const REGISTERS,
        tick = sym tasks::tick_other_frame,
    )
}

/// Handler of the timer in the form "switch inside": saves what a call may change. `tick` comes back
/// when this task has its next turn. 5 and 9 words: aligned too.
#[unsafe(naked)]
pub extern "C" fn timer_switch_inside() {
    naked_asm!(
        "push rax", "push rcx", "push rdx", "push rsi", "push rdi",
        "push r8", "push r9", "push r10", "push r11",
        "cld",
        "lea rdi, [rsp + 9 * 8]",
        "call {tick}",
        "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rax",
        "iretq",
        tick = sym tasks::tick_switch_inside,
    )
}

/// Fills the top of a stack so that the first `switch` to it returns into `entry`.
///
/// # Safety
/// Nobody uses the stack.
pub unsafe fn first(stack: Stack, entry: extern "C" fn() -> !) -> u64 {
    let mut words = [0; PRESERVED + 2];
    // Above it stays one word of 0, where a function looks for its return address. With it the
    // stack is aligned as after a call.
    words[PRESERVED] = entry as usize as u64;
    let start = stack.range().end - size_of_val(&words) as u64;
    // SAFETY: the words lie inside the stack, and the caller answers for the rest.
    unsafe { (start as *mut [u64; PRESERVED + 2]).write(words) };
    start
}

/// The same for `switch_frame`: a frame as if the task had been interrupted before its first
/// instruction, with interrupts off.
///
/// # Safety
/// Nobody uses the stack.
pub unsafe fn first_frame(stack: Stack, entry: extern "C" fn() -> !) -> u64 {
    let stack_pointer = stack.range().end - 8;
    let mut words = [0; REGISTERS + 5];
    // Bit 1 of the flags is always set.
    words[REGISTERS..].copy_from_slice(&[
        entry as usize as u64,
        u64::from(segments::CODE),
        1 << 1,
        stack_pointer,
        u64::from(segments::DATA),
    ]);
    // Two words of 0 above the frame: where a function looks for its return address, and one more
    // because the frame ends at a multiple of 16.
    let start = stack.range().end - 16 - size_of_val(&words) as u64;
    // SAFETY: as in `first`.
    unsafe { (start as *mut [u64; REGISTERS + 5]).write(words) };
    start
}
