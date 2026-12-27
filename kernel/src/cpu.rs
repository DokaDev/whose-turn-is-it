// SPDX-License-Identifier: GPL-2.0-or-later
//! Interrupts on and off, the time stamp counter, and data that needs interrupts off.

use core::arch::asm;
use core::arch::x86_64::_rdtsc;
use core::cell::{RefCell, RefMut};

const INTERRUPTS: u64 = 1 << 9;

pub fn flags() -> u64 {
    let flags: u64;
    // SAFETY: only reads the flags. No `nomem`: what needs interrupts off stays behind this.
    unsafe { asm!("pushfq", "pop {}", out(reg) flags, options(preserves_flags)) };
    flags
}

pub fn interrupts_are_on() -> bool {
    flags() & INTERRUPTS != 0
}

pub fn stack_pointer() -> u64 {
    let value: u64;
    // SAFETY: only reads the register.
    unsafe { asm!("mov {}, rsp", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Turns them on with the next instruction, halts until one has been handled, and turns them off again.
/// `sti` holds interrupts back for one instruction. So one that has been waiting ends the halt, and
/// none can come between the two.
pub fn halt_until_interrupt() {
    // SAFETY: the callers have interrupts off, and all handlers are in place.
    unsafe { asm!("sti", "hlt", "cli", options(nostack)) };
}

/// For a new task: the switch to it came with interrupts off.
pub fn interrupts_on() {
    // SAFETY: all handlers are in place.
    unsafe { asm!("sti", options(nostack)) };
}

/// Turns interrupts off for as long as the result lives, then on again if they were on.
#[must_use = "interrupts go on again when this is dropped"]
pub struct InterruptsOff {
    were_on: bool,
}

impl InterruptsOff {
    pub fn new() -> Self {
        let were_on = interrupts_are_on();
        // SAFETY: with interrupts off nothing happens that could not happen with them on.
        unsafe { asm!("cli", options(nostack, preserves_flags)) };
        InterruptsOff { were_on }
    }
}

impl Drop for InterruptsOff {
    fn drop(&mut self) {
        if self.were_on {
            // SAFETY: they were on before, and all handlers are in place since then.
            unsafe { asm!("sti", options(nostack, preserves_flags)) };
        }
    }
}

/// Data that interrupts, or the tasks they switch to, use too. There is one CPU, so with interrupts
/// off nobody else gets at it.
pub struct Shared<T>(RefCell<T>);

// SAFETY: `borrow` checks that interrupts are off, and there is one CPU. A borrow that is kept
// too long is found by the RefCell.
unsafe impl<T: Send> Sync for Shared<T> {}

impl<T> Shared<T> {
    pub const fn new(value: T) -> Self {
        Shared(RefCell::new(value))
    }

    #[track_caller]
    pub fn borrow(&self) -> RefMut<'_, T> {
        assert!(!interrupts_are_on(), "shared data with interrupts on");
        self.0.borrow_mut()
    }
}

/// The time, in steps of the time stamp counter.
pub fn now() -> u64 {
    // SAFETY: every x86_64 CPU has the counter, and CR4.TSD does not bind the kernel.
    unsafe { _rdtsc() }
}
