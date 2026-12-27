// SPDX-License-Identifier: GPL-2.0-or-later
//! Known values in registers, and what is in them later.

use core::arch::naked_asm;
use core::array;

/// Different for each owner, turn and register, in all bits. The factor is odd, so no two products
/// are the same.
pub fn values<const LEN: usize>(owner: u64, turn: u64) -> [u64; LEN] {
    array::from_fn(|register| {
        ((turn << 16) + (owner << 8) + register as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15)
    })
}

/// Names of the registers in the order of `over_call`.
pub const PRESERVED: [&str; 6] = ["rbx", "rbp", "r12", "r13", "r14", "r15"];

/// Fills the registers that a call preserves, calls `call(first, second)` and writes down what they
/// hold then.
///
/// # Safety
/// As for the call. It returns on this stack.
#[unsafe(naked)]
pub unsafe extern "C" fn over_call(
    values: &[u64; 6],
    found: &mut [u64; 6],
    call: unsafe extern "C" fn(*mut u64, u64),
    first: *mut u64,
    second: u64,
) {
    naked_asm!(
        "push rbx",
        "push rbp",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "push rsi",
        "mov rbx, [rdi]",
        "mov rbp, [rdi + 8]",
        "mov r12, [rdi + 16]",
        "mov r13, [rdi + 24]",
        "mov r14, [rdi + 32]",
        "mov r15, [rdi + 40]",
        "mov rax, rdx",
        "mov rdi, rcx",
        "mov rsi, r8",
        "call rax",
        "pop rsi",
        "mov [rsi], rbx",
        "mov [rsi + 8], rbp",
        "mov [rsi + 16], r12",
        "mov [rsi + 24], r13",
        "mov [rsi + 32], r14",
        "mov [rsi + 40], r15",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbp",
        "pop rbx",
        "ret",
    )
}

/// Names of what `over_time` compares.
pub const ALL: [&str; 16] = [
    "rax", "rcx", "rdx", "rbx", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13", "r14",
    "r15", "rflags",
];

/// The flags that code can set and an interrupt has to bring back: carry, parity, adjust, zero, sign,
/// direction, overflow, alignment check and identification.
pub const FLAGS: u64 = 0x24_0cd5;

/// Fills all general registers and the flags, does nothing for a while, and writes down what they
/// hold then. In the order of `ALL`; `values` has the number of rounds in the place of `rcx`.
///
/// The loop changes neither memory nor flags. It counts `rcx` down to 0 and `rax` up from its value,
/// so a change of one of them shows too. The last value is taken for the flags as it is.
#[unsafe(naked)]
pub extern "C" fn over_time(values: &[u64; 16], found: &mut [u64; 16]) {
    naked_asm!(
        "pushfq",
        "push rbx",
        "push rbp",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "push rsi",
        "push [rdi + 15 * 8]",
        "mov rax, [rdi]",
        "mov rcx, [rdi + 8]",
        "mov rdx, [rdi + 2 * 8]",
        "mov rbx, [rdi + 3 * 8]",
        "mov rbp, [rdi + 4 * 8]",
        "mov rsi, [rdi + 5 * 8]",
        "mov r8, [rdi + 7 * 8]",
        "mov r9, [rdi + 8 * 8]",
        "mov r10, [rdi + 9 * 8]",
        "mov r11, [rdi + 10 * 8]",
        "mov r12, [rdi + 11 * 8]",
        "mov r13, [rdi + 12 * 8]",
        "mov r14, [rdi + 13 * 8]",
        "mov r15, [rdi + 14 * 8]",
        "mov rdi, [rdi + 6 * 8]",
        "popfq",
        "2:",
        "lea rax, [rax + 1]",
        "loop 2b",
        "pushfq",
        "push r15",
        "push r14",
        "push r13",
        "push r12",
        "push r11",
        "push r10",
        "push r9",
        "push r8",
        "push rdi",
        "push rsi",
        "push rbp",
        "push rbx",
        "push rdx",
        "push rcx",
        "push rax",
        "cld",
        "mov rsi, rsp",
        "mov rdi, [rsp + 16 * 8]",
        "mov ecx, 16",
        "rep movsq",
        "lea rsp, [rsp + 17 * 8]",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbp",
        "pop rbx",
        "popfq",
        "ret",
    )
}
