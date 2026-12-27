// SPDX-License-Identifier: GPL-2.0-or-later
//! What is tried, see docs/plan.md. Each try prints one line. Up to the bar it is the same in every
//! boot if nothing is wrong; the numbers behind it are not.

mod locks;
mod memory;
mod registers;
mod stacks;
mod steps;
mod time;

use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::cpu;
use crate::tasks::{self, End, Ran, Way};
use crate::timer;
use crate::vectors::Saved;
use locks::Waiting;
use memory::Protection;

/// Long enough for every try that ends by itself.
const LIMIT_US: u64 = 10_000_000;
const TURN_US: u64 = 1000;

/// Until when the tasks of a try go on, if it is a matter of time.
static UNTIL: AtomicU64 = AtomicU64::new(0);

/// Needs neither tasks nor the timer. Nothing else makes sense without it.
pub fn switch_alone() -> bool {
    registers::switch_alone()
}

/// Runs over the end of the stack it is called on.
#[cfg(feature = "main-overflow")]
pub fn fill_stack() {
    stacks::fill_stack(0);
}

/// Returns the number of tries, and how many came out as expected.
pub fn all() -> (usize, usize) {
    let mut tries = 0;
    let mut as_expected = 0;
    let mut count = |result: bool| {
        tries += 1;
        as_expected += usize::from(result);
    };
    count(registers::giving_up());
    steps::show_places();
    for way in Way::ALL {
        count(registers::general(way));
        count(time::asleep(way));
        count(time::one_never_gives_up(way));
        if way == Way::Asked {
            // Right behind it, because that run ends with a mark. It must not count in this one.
            count(time::one_never_gives_up(Way::AskedFirst));
        }
        count(memory::additions(way, Protection::None));
        count(stacks::used_again(way));
        count(stacks::overflow(way));
    }
    for way in Way::ALL.into_iter().filter(|way| !way.cuts_off()) {
        for saved in [Saved::Never, Saved::ForUsers, Saved::Always] {
            count(registers::rounding(way, saved));
        }
    }
    count(time::tick_out_of_turn(Way::Asked));
    for way in Way::ALL.into_iter().filter(|way| way.cuts_off()) {
        count(time::tick_out_of_turn(way));
        for bits in [128, 256] {
            for saved in [Saved::Never, Saved::ForUsers, Saved::Always] {
                count(registers::vectors(way, bits, saved));
            }
        }
        count(time::shares(way));
        count(time::interrupts_off(way));
        count(memory::additions(way, Protection::InterruptsOff));
        count(memory::additions(way, Protection::HeldBack));
        count(memory::additions(way, Protection::StartedAgain));
        for waiting in Waiting::ALL {
            count(locks::holder_is_cut_off(way, waiting));
        }
        for interrupts_off in [false, true] {
            count(locks::interrupt_wants_it(way, interrupts_off));
        }
        for one_step in [true, false] {
            count(time::tick_before_halt(way, one_step));
        }
        for stretch in &steps::STRETCHES {
            count(steps::cut_everywhere(way, stretch));
        }
    }
    for looks in [true, false] {
        count(time::asked_first(looks));
    }
    for way in [Way::CutOffSwitchInside, Way::AskedFirst] {
        count(locks::often_held(way));
    }
    (tries, as_expected)
}

fn report(name: fmt::Arguments, expected: &str, came_out: &str, numbers: fmt::Arguments) -> bool {
    println!("TRY {name} expected={expected} came_out={came_out} | {numbers}");
    expected == came_out
}

/// Runs the tasks that were started, for at most this time.
fn run_for(microseconds: u64) -> Ran {
    UNTIL.store(cpu::now() + timer::from_us(microseconds), Relaxed);
    tasks::run(timer::from_us(LIMIT_US))
}

fn is_time_left() -> bool {
    cpu::now() < UNTIL.load(Relaxed)
}

/// Gives up, or looks at the mark. In the ways that cut off it does nothing.
fn cooperate(way: Way) {
    match way {
        Way::GivingUp => tasks::give_up(),
        Way::Asked | Way::AskedFirst => tasks::look(),
        Way::CutOffOtherFrame | Way::CutOffSwitchInside => {}
    }
}

/// Neither gives up nor looks.
fn compute_until(time: u64) {
    let mut rounds = 0;
    while cpu::now() < time {
        rounds += 1;
    }
    core::hint::black_box(rounds);
}

fn unless_time_is_over(end: End, came_out: &'static str) -> &'static str {
    if end == End::AllEnded {
        came_out
    } else {
        "time_over"
    }
}
