// SPDX-License-Identifier: GPL-2.0-or-later
//! The kernel's own segment table and task state segment. In 64-bit mode the latter is only a list
//! of stacks: a gate of the interrupt table can name one of seven, and the CPU changes to it
//! whatever the current stack is.

use core::arch::asm;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

use crate::stacks::Stack;

pub const CODE: u16 = 0x08;
pub const DATA: u16 = 0x10;
const TASK: u16 = 0x18;

/// Number of the stack that only the double fault uses.
pub const DOUBLE_FAULT_STACK: u8 = 1;

/// Nothing, code, data, and two places for the task state segment.
static SEGMENTS: [AtomicU64; 5] = [
    AtomicU64::new(0),
    AtomicU64::new(0x00af_9b00_0000_ffff),
    AtomicU64::new(0x00cf_9300_0000_ffff),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

/// 104 bytes. In 32-bit words, because its 64-bit fields are not aligned.
static TASK_STATE: [AtomicU32; 26] = [const { AtomicU32::new(0) }; 26];

/// The operand of `lgdt` and `lidt`.
#[repr(C, packed)]
pub struct Table {
    limit: u16,
    address: u64,
}

impl Table {
    pub fn new<const LEN: usize>(entries: &'static [AtomicU64; LEN]) -> Table {
        Table {
            limit: size_of_val(entries) as u16 - 1,
            address: entries.as_ptr() as u64,
        }
    }
}

pub fn start() {
    set_stack(DOUBLE_FAULT_STACK, Stack::DoubleFault.range().end);
    // There is no table of allowed ports: it would start behind the end of the segment.
    let size = size_of_val(&TASK_STATE) as u32;
    TASK_STATE[25].store(size << 16, Relaxed);

    let base = TASK_STATE.as_ptr() as u64;
    // Present, type 9: a task state segment that is not in use yet.
    let low =
        u64::from(size - 1) | (base & 0xff_ffff) << 16 | 0x89 << 40 | (base >> 24 & 0xff) << 56;
    SEGMENTS[3].store(low, Relaxed);
    SEGMENTS[4].store(base >> 32, Relaxed);

    let table = Table::new(&SEGMENTS);
    // SAFETY: code and data have the numbers and the meaning they had with the loader, both tables
    // are static, and `retfq` takes the two values pushed before it.
    unsafe {
        asm!(
            "lgdt [{table}]",
            "push {code}",
            "lea {next}, [rip + 2f]",
            "push {next}",
            "retfq",
            "2:",
            "mov ss, {data:e}",
            "mov ds, {data:e}",
            "mov es, {data:e}",
            "lldt {none:x}",
            "ltr {task:x}",
            table = in(reg) &table,
            code = const CODE,
            next = out(reg) _,
            data = in(reg) u32::from(DATA),
            none = in(reg) 0_u32,
            task = in(reg) u32::from(TASK),
        );
    }
}

/// `number` counts from 1, as in the gates. The first stack is at offset 0x24.
fn set_stack(number: u8, top: u64) {
    let word = 0x24 / 4 + (usize::from(number) - 1) * 2;
    TASK_STATE[word].store(top as u32, Relaxed);
    TASK_STATE[word + 1].store((top >> 32) as u32, Relaxed);
}
