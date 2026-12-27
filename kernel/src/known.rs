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
