// SPDX-License-Identifier: GPL-2.0-or-later
//! Stacks that are used again, and one that runs over.

use core::hint::black_box;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::cpu::InterruptsOff;
use crate::exceptions;
use crate::known;
use crate::stacks::Stack;
use crate::tasks::{self, End, HeldBack, Way};
use crate::timer;

use super::{LIMIT_US, TURN_US, cooperate, is_time_left, report, run_for, unless_time_is_over};

/// Task 0 starts the others again as soon as their numbers are free. They fill a part of their
/// stacks, let the others have the CPU, compare, and end.
pub fn used_again(way: Way) -> bool {
    const WORDS: usize = 512;
    static STARTED: AtomicU64 = AtomicU64::new(0);
    static ENDED: AtomicU64 = AtomicU64::new(0);
    static CHANGED: AtomicU64 = AtomicU64::new(0);
    static NOT_ALIGNED: AtomicU64 = AtomicU64::new(0);

    /// The compiler gets this by counting from the call, where the stack has to be aligned.
    #[repr(align(16))]
    struct Aligned([u64; WORDS]);

    fn starter(way: u64) {
        while is_time_left() {
            for task in 1..4 {
                let seed = STARTED.load(Relaxed) << 2 | way;
                if tasks::start(task, fill, seed).is_ok() {
                    STARTED.fetch_add(1, Relaxed);
                }
            }
            tasks::give_up();
        }
    }
    fn fill(seed: u64) {
        let words = black_box(Aligned(known::values(seed, 0)));
        let not_aligned = black_box(&raw const words) as u64 % 16 != 0;
        NOT_ALIGNED.fetch_add(u64::from(not_aligned), Relaxed);
        // Also in the ways that cut off, or nearly all would end within their first turn.
        tasks::give_up();
        cooperate(Way::ALL[seed as usize & 3]);
        let changed = words.0 != known::values(seed, 0);
        CHANGED.fetch_add(u64::from(changed), Relaxed);
        ENDED.fetch_add(1, Relaxed);
    }

    tasks::begin(way, timer::from_us(TURN_US));
    tasks::start(0, starter, way as u64).expect("a free number");
    let ran = run_for(50_000);
    let [started, ended, changed, not_aligned] =
        [&STARTED, &ENDED, &CHANGED, &NOT_ALIGNED].map(|counter| counter.swap(0, Relaxed));
    let came_out = match (started, changed) {
        (..100, _) => "too_few_tasks",
        _ if started != ended => "tasks_missing",
        _ if not_aligned != 0 => "not_aligned",
        (_, 0) => "unchanged",
        _ => "changed",
    };
    report(
        format_args!("stack_used_again way={way}"),
        "unchanged",
        unless_time_is_over(ran.end, came_out),
        format_args!("tasks={started} ended={ended} changed={changed}"),
    )
}

/// Task 1 of three fills its stack.
pub fn overflow(way: Way) -> bool {
    const WHO: usize = 1;

    fn task(_: u64) {
        for _ in 0..10 {
            tasks::give_up();
        }
        if tasks::running() == WHO {
            // The interrupt of the timer could be what runs over the end otherwise, in the middle of
            // its work.
            let _off = InterruptsOff::new();
            // Nobody ends this. The next run must not find it.
            let _held_back = HeldBack::new();
            fill_stack(0);
        }
    }

    exceptions::expect_in_task(exceptions::DOUBLE_FAULT, Stack::Task(WHO).guard());
    tasks::begin(way, timer::from_us(TURN_US));
    for number in 0..3 {
        tasks::start(number, task, 0).expect("a free number");
    }
    let ran = tasks::run(timer::from_us(LIMIT_US));
    let came_out = match ran.end {
        End::Exception => "double_fault_names_task_1",
        End::Limit => "time_over",
        End::AllEnded => "nothing_noticed",
    };
    report(
        format_args!("stack_runs_over way={way}"),
        "double_fault_names_task_1",
        came_out,
        format_args!("turns={:?}", &ran.counts.turns[..3]),
    )
}

/// Calls itself until the stack is full.
#[inline(never)]
#[allow(unconditional_recursion)]
pub fn fill_stack(depth: u64) -> u64 {
    black_box(fill_stack(black_box(depth) + 1)) + depth
}
