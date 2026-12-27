// SPDX-License-Identifier: GPL-2.0-or-later
//! The stacks. Each is a segment of the image, and the page below it is not mapped.

use core::fmt;
use core::ops::Range;

/// As many as link.ld has.
pub const TASKS: usize = 8;
const TASK_STACK: u64 = 16 << 10;
const GUARD: u64 = 4096;

unsafe extern "C" {
    /// Set by link.ld, as the names below. Only the addresses mean something.
    static double_fault_stack_bottom: u8;
    static double_fault_stack_top: u8;
    static main_stack_bottom: u8;
    static main_stack_top: u8;
    static task_stacks_bottom: u8;
    static task_stacks_top: u8;
}

#[derive(Clone, Copy, PartialEq)]
pub enum Stack {
    Main,
    DoubleFault,
    Task(usize),
}

impl Stack {
    pub fn all() -> impl Iterator<Item = Stack> {
        [Stack::Main, Stack::DoubleFault]
            .into_iter()
            .chain((0..TASKS).map(Stack::Task))
    }

    pub fn range(self) -> Range<u64> {
        match self {
            Stack::Main => &raw const main_stack_bottom as u64..&raw const main_stack_top as u64,
            Stack::DoubleFault => {
                &raw const double_fault_stack_bottom as u64
                    ..&raw const double_fault_stack_top as u64
            }
            Stack::Task(number) => {
                let first = &raw const task_stacks_bottom as u64;
                let bottom = first + number as u64 * (TASK_STACK + GUARD);
                bottom..bottom + TASK_STACK
            }
        }
    }

    pub fn guard(self) -> Range<u64> {
        let bottom = self.range().start;
        bottom - GUARD..bottom
    }
}

impl fmt::Display for Stack {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Stack::Main => f.write_str("main"),
            Stack::DoubleFault => f.write_str("double_fault"),
            Stack::Task(number) => write!(f, "task_{number}"),
        }
    }
}

/// The distances above are the ones of link.ld.
pub fn check() {
    let top = &raw const task_stacks_top as u64;
    assert!(
        Stack::Task(TASKS - 1).range().end == top,
        "link.ld has other stacks for the tasks"
    );
}
