// SPDX-License-Identifier: GPL-2.0-or-later
//! What is tried, see docs/plan.md. Each prints one line and returns whether it came out as expected.

use core::ptr;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use whose_turn_is_it::{Error, State};

use crate::known;
use crate::stacks::{Stack, TASKS};
use crate::switch::{first, switch};
use crate::tasks;

static CHANGED: AtomicU64 = AtomicU64::new(0);
static OUT_OF_ORDER: AtomicU64 = AtomicU64::new(0);
static TURNS: AtomicU64 = AtomicU64::new(0);

/// Compares the registers that a call preserves, and prints the first few that are not as they were.
fn compare(who: u64, turn: u64, values: [u64; 6], found: [u64; 6]) {
    for ((name, value), found) in known::PRESERVED.iter().zip(values).zip(found) {
        if value != found && CHANGED.fetch_add(1, Relaxed) < 8 {
            println!("CHANGED owner={who} turn={turn} {name}={found:#x} was={value:#x}");
        }
    }
}

/// Two stacks and nothing but `switch` between them. In the other tries the compiler's own code
/// around it saves some of the registers once more.
pub fn switch_alone() -> bool {
    const TURNS: u64 = 1000;
    /// Where the main stack goes on, then where the other one does.
    static SIDES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

    fn turn(side: usize, turn: u64) {
        let values = known::values(side as u64, turn);
        let mut found = [0; 6];
        let other = SIDES[1 - side].load(Relaxed);
        // SAFETY: the other side is new or waits in this call, and interrupts are off.
        unsafe { known::over_call(&values, &mut found, switch, SIDES[side].as_ptr(), other) };
        compare(side as u64, turn, values, found);
    }
    extern "C" fn other_side() -> ! {
        let mut number = 0;
        loop {
            turn(1, number);
            number += 1;
        }
    }

    // SAFETY: there are no tasks yet, and the stack is left for good before there are.
    SIDES[1].store(unsafe { first(Stack::Task(0), other_side) }, Relaxed);
    (0..TURNS).for_each(|number| turn(0, number));
    let changed = CHANGED.swap(0, Relaxed);
    println!(
        "TRY switch_alone switches={} changed_registers={changed}",
        2 * TURNS
    );
    changed == 0
}

/// Of the task with the number 0. The others have more, each this much more than the one before.
const TURNS_OF_FIRST: u64 = 1000;

/// Tasks that end at different times, each number used twice. They keep known values in the registers
/// that a call preserves, and have their turns in the order in which they started.
pub fn giving_up() -> bool {
    for _ in 0..2 {
        for task in 0..TASKS {
            tasks::start(task, keep_values, TURNS_OF_FIRST * (task as u64 + 1))
                .expect("a free number");
        }
        assert!(tasks::start(0, keep_values, 0) == Err(Error::WrongState(State::Ready)));
        tasks::run();
        assert!(tasks::states() == [State::Free; TASKS]);
    }
    let [changed, out_of_order, turns] =
        [&CHANGED, &OUT_OF_ORDER, &TURNS].map(|counter| counter.load(Relaxed));
    let expected = 2 * TURNS_OF_FIRST * (1..=TASKS as u64).sum::<u64>();
    println!(
        "TRY giving_up tasks={TASKS} turns={turns} expected_turns={expected} \
         changed_registers={changed} out_of_order={out_of_order}"
    );
    (changed, out_of_order, turns) == (0, 0, expected)
}

fn keep_values(turns: u64) {
    /// The task that had the turn before this one.
    static LAST: AtomicU64 = AtomicU64::new(TASKS as u64 - 1);

    let task = tasks::running().expect("a task that runs") as u64;
    for turn in 0..turns {
        // Task n has n + 1 times the turns of the first one, so those with low numbers are gone.
        let gone = turn / TURNS_OF_FIRST;
        let before = if task == gone {
            TASKS as u64 - 1
        } else {
            task - 1
        };
        if LAST.swap(task, Relaxed) != before {
            OUT_OF_ORDER.fetch_add(1, Relaxed);
        }
        TURNS.fetch_add(1, Relaxed);

        let values = known::values(task, turn);
        let mut found = [0; 6];
        // SAFETY: the call takes no notice of its arguments and comes back at the next turn.
        unsafe { known::over_call(&values, &mut found, give_up, ptr::null_mut(), 0) };
        compare(task, turn, values, found);
    }
}

extern "C" fn give_up(_: *mut u64, _: u64) {
    tasks::give_up();
}
