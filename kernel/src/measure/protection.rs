// SPDX-License-Identifier: GPL-2.0-or-later
//! What it takes to protect an addition to a number in memory. Interrupts are on, and none comes.
//!
//! In a row the CPU works on several additions at once, as far as each can go on before the one
//! before it is written. So the difference between two rows is what the protection adds to code around
//! it, not what it takes alone.

use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::cpu::{self, InterruptsOff};
use crate::tasks::{self, HeldBack};

use super::{MILLION, Rows, TRIES, end_timer_of_last_run, fill, time_million, with_warm};

const AT_ONCE: u64 = 200;

static NUMBER: AtomicU64 = AtomicU64::new(0);

/// In steps, or the compiler could make one instruction of it.
#[inline(always)]
fn add_one() {
    // SAFETY: only writes to the number, which any value fits.
    unsafe {
        asm!(
            "mov {value}, [rip + {number}]",
            "add {value}, 1",
            "mov [rip + {number}], {value}",
            value = out(reg) _,
            number = sym NUMBER,
            options(nostack),
        );
    }
}

pub fn all(rows: &mut Rows) {
    // The handlers of the timer are there from now on, and a mark that was left is gone.
    tasks::begin(tasks::Way::CutOffSwitchInside, 0);
    end_timer_of_last_run();
    one(rows, "no_addition", "only the loop", 0, || {
        // SAFETY: there is nothing in it. The compiler keeps the loop.
        unsafe { asm!("", options(nostack, preserves_flags)) };
    });
    one(rows, "nothing", "read, add, write", 1, add_one);
    one(
        rows,
        "interrupts_off",
        "the same between pushfq, cli and, if they were on, sti",
        1,
        || {
            let _off = InterruptsOff::new();
            add_one();
        },
    );
    one(rows, "cli_sti", "the same between cli and sti", 1, || {
        // SAFETY: interrupts were on, and all handlers are in place.
        unsafe { asm!("cli", options(nostack, preserves_flags)) };
        add_one();
        // SAFETY: as above.
        unsafe { asm!("sti", options(nostack, preserves_flags)) };
    });
    one(
        rows,
        "held_back",
        "the same between a count that goes up and down, and a look at the mark at 0",
        1,
        || {
            let _held_back = HeldBack::new();
            add_one();
        },
    );
    one(rows, "one_instruction", "add to memory", 1, || {
        // SAFETY: as in `add_one`.
        unsafe { asm!("add qword ptr [rip + {}], 1", sym NUMBER, options(nostack)) };
    });
    one(
        rows,
        "one_instruction_lock",
        "the same with lock, which only several CPUs need",
        1,
        || {
            // SAFETY: as in `add_one`.
            unsafe { asm!("lock add qword ptr [rip + {}], 1", sym NUMBER, options(nostack)) };
        },
    );
    one(
        rows,
        "look",
        "read, add, write, and a look at the mark, which is not set",
        1,
        || {
            add_one();
            tasks::look();
        },
    );
}

/// Many in a row, a million, and one alone, each with interrupts on.
fn one(rows: &mut Rows, by: &str, what: &str, adds: u64, work: impl Fn()) {
    let name = format_args!("addition protected_by={by}");
    NUMBER.store(0, Relaxed);
    let ticks = tasks::counts().ticks;

    let many = |count| (0..count).for_each(|_| work());
    with_interrupts_on(rows, name, || fill(TRIES, || many(AT_ONCE)));
    let times = rows.row(name, AT_ONCE, what);
    let mut million = 0;
    with_interrupts_on(rows, name, || million = time_million(|| many(MILLION)));
    if let Some(times) = times {
        rows.same(
            name,
            &times,
            (million, MILLION),
            "the fastest of three times a million",
        );
    }
    with_interrupts_on(rows, name, || fill(TRIES, &work));
    rows.row(name, 1, what);

    let made = adds * (with_warm(TRIES) as u64 * (AT_ONCE + 1) + 3 * MILLION);
    rows.check(name, "the number", NUMBER.load(Relaxed), made);
    rows.check(name, "ticks", tasks::counts().ticks, ticks);
}

fn with_interrupts_on(rows: &mut Rows, name: core::fmt::Arguments, work: impl FnOnce()) {
    cpu::interrupts_on();
    work();
    let on = cpu::interrupts_are_on();
    // SAFETY: the main stack has them off, as it had before.
    unsafe { asm!("cli", options(nostack)) };
    rows.check(name, "interrupts on at the end", u64::from(on), 1);
}
