// SPDX-License-Identifier: GPL-2.0-or-later
//! Tasks keep known values in registers while others have the CPU.

use core::ptr;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use context_switching::{Error, State};

use crate::cpu::{self, InterruptsOff};
use crate::known;
use crate::stacks::{Stack, TASKS};
use crate::switch::{first, switch};
use crate::tasks::{self, End, Way};
use crate::timer;
use crate::vectors::Saved;

use super::{LIMIT_US, TURN_US, compute_until, cooperate, report, unless_time_is_over};

static CHANGED: AtomicU64 = AtomicU64::new(0);
/// How often another task had the CPU while the known values were in the registers.
static COMPARED: AtomicU64 = AtomicU64::new(0);
/// The tasks go on until there are so many. Not for a time: how many turns fit into it depends on what
/// else the machine has to do.
static WANTED: AtomicU64 = AtomicU64::new(0);

fn more_wanted() -> bool {
    COMPARED.load(Relaxed) < WANTED.load(Relaxed)
}
static OUT_OF_ORDER: AtomicU64 = AtomicU64::new(0);
static TURNS: AtomicU64 = AtomicU64::new(0);

/// Compares registers, and prints the first few that are not as they were.
fn compare<const LEN: usize>(
    names: &[&str; LEN],
    who: u64,
    turn: u64,
    values: [u64; LEN],
    found: [u64; LEN],
) {
    for ((name, value), found) in names.iter().zip(values).zip(found) {
        if value != found && CHANGED.fetch_add(1, Relaxed) < 8 {
            // In one piece, also if tasks are cut off.
            let _off = InterruptsOff::new();
            println!("CHANGED owner={who} turn={turn} {name}={found:#x} was={value:#x}");
        }
    }
}

fn verdict(changed: u64) -> &'static str {
    if changed == 0 { "unchanged" } else { "changed" }
}

/// How often the task that calls this got the CPU.
fn own_turns() -> u64 {
    tasks::counts().turns[tasks::running()]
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
        compare(&known::PRESERVED, side as u64, turn, values, found);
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
    report(
        format_args!("switch_alone"),
        "unchanged",
        verdict(changed),
        format_args!("switches={} changed={changed}", 2 * TURNS),
    )
}

/// Of the task with the number 0. The others have more, each this much more than the one before.
const TURNS_OF_FIRST: u64 = 1000;

/// Tasks that end at different times, each number used twice. They keep known values in the registers
/// that a call preserves, and have their turns in the order in which they started.
pub fn giving_up() -> bool {
    tasks::begin(Way::GivingUp, 0);
    let mut ended = true;
    for _ in 0..2 {
        for task in 0..TASKS {
            tasks::start(task, keep_values, TURNS_OF_FIRST * (task as u64 + 1))
                .expect("a free number");
        }
        assert!(tasks::start(0, keep_values, 0) == Err(Error::WrongState(State::Ready)));
        ended &= tasks::run(timer::from_us(LIMIT_US)).end == End::AllEnded;
        ended &= tasks::states() == [State::Free; TASKS];
    }
    let [changed, out_of_order, turns] =
        [&CHANGED, &OUT_OF_ORDER, &TURNS].map(|counter| counter.swap(0, Relaxed));
    let expected = 2 * TURNS_OF_FIRST * (1..=TASKS as u64).sum::<u64>();
    let came_out = match (changed, out_of_order, turns == expected && ended) {
        (0, 0, true) => "unchanged_and_in_order",
        (0, 0, false) => "turns_missing",
        (0, ..) => "out_of_order",
        _ => "changed",
    };
    report(
        format_args!("turns_in_order way=giving_up"),
        "unchanged_and_in_order",
        came_out,
        format_args!("turns={turns} of={expected} changed={changed} out_of_order={out_of_order}"),
    )
}

fn keep_values(turns: u64) {
    /// The task that had the turn before this one.
    static LAST: AtomicU64 = AtomicU64::new(TASKS as u64 - 1);

    let task = tasks::running() as u64;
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
        compare(&known::PRESERVED, task, turn, values, found);
    }
}

extern "C" fn give_up(_: *mut u64, _: u64) {
    tasks::give_up();
}

/// Tasks that are cut off, and in between keep known values in all general registers and flags. The
/// other two ways keep what a call preserves over a call that gives up or looks at the mark.
pub fn general(way: Way) -> bool {
    fn over_cuts(rounds: u64) {
        let task = tasks::running() as u64;
        let mut turn = 0;
        while more_wanted() {
            let mut values: [u64; 16] = known::values(task, turn);
            values[1] = rounds;
            // Every second task has them all set. The next one then has none, and the other way round.
            let interrupts_and_always_set = 1 << 9 | 1 << 1;
            values[15] = interrupts_and_always_set | ((task + turn) % 2 * known::FLAGS);
            let mut found = [0; 16];
            let before = own_turns();
            known::over_time(&values, &mut found);
            COMPARED.fetch_add(own_turns() - before, Relaxed);
            values[0] = values[0].wrapping_add(rounds);
            values[1] = 0;
            compare(&known::ALL, task, turn, values, found);
            turn += 1;
        }
    }

    /// Compiled code counts on it being clear, but only string instructions show that it is not. The
    /// handler may have none.
    fn direction_is_clear(_: u64) {
        const DIRECTION: u64 = 1 << 10;
        if cpu::flags() & DIRECTION != 0 {
            CHANGED.fetch_add(1, Relaxed);
        }
    }

    fn over_calls(asked: u64) {
        extern "C" fn look(_: *mut u64, _: u64) {
            tasks::look();
        }
        let task = tasks::running() as u64;
        let mut turn = 0;
        while more_wanted() {
            let values = known::values(task, turn);
            let mut found = [0; 6];
            let call = if asked != 0 { look } else { give_up };
            let before = own_turns();
            // SAFETY: as in `keep_values`.
            unsafe { known::over_call(&values, &mut found, call, ptr::null_mut(), 0) };
            COMPARED.fetch_add(own_turns() - before, Relaxed);
            compare(&known::PRESERVED, task, turn, values, found);
            turn += 1;
        }
    }

    tasks::begin(way, timer::from_us(TURN_US));
    tasks::at_tick(direction_is_clear);
    let (work, argument): (fn(u64), u64) = if way.cuts_off() {
        (over_cuts, rounds_in(TURN_US / 8))
    } else {
        (over_calls, u64::from(way == Way::Asked))
    };
    for task in 0..TASKS {
        tasks::start(task, work, argument).expect("a free number");
    }
    WANTED.store(if way == Way::GivingUp { 100_000 } else { 400 }, Relaxed);
    let ran = tasks::run(timer::from_us(LIMIT_US));
    let [changed, compared] = [&CHANGED, &COMPARED].map(|counter| counter.swap(0, Relaxed));
    report(
        format_args!("registers way={way}"),
        "unchanged",
        unless_time_is_over(ran.end, verdict(changed)),
        format_args!(
            "compared={compared} cuts={} changed={changed}",
            ran.counts.cuts
        ),
    )
}

/// How many rounds of `over_time` take so long.
fn rounds_in(microseconds: u64) -> u64 {
    const ROUNDS: u64 = 1_000_000;
    let mut values = [0; 16];
    values[1] = ROUNDS;
    let start = cpu::now();
    known::over_time(&values, &mut [0; 16]);
    ROUNDS * timer::from_us(microseconds) / (cpu::now() - start)
}

/// The bits of the control registers in which a task that has just begun differs from a CPU after a
/// reset.
fn left_by_others() -> u64 {
    known::read_control() ^ known::control(0)
}

/// Two tasks that round differently, and only give up or look at the mark. If the control registers are
/// not saved, one has to find the rounding of the other.
pub fn rounding(way: Way, saved: Saved) -> bool {
    static CHANGED_X87: AtomicU64 = AtomicU64::new(0);

    fn round(way: u64) {
        let own = known::control(1 + tasks::running() as u64);
        count(left_by_others());
        while more_wanted() {
            known::set_control(own);
            let before = own_turns();
            cooperate(Way::ALL[way as usize]);
            count(known::read_control() ^ own);
            COMPARED.fetch_add(own_turns() - before, Relaxed);
        }
    }
    fn count(changed: u64) {
        CHANGED.fetch_add(u64::from(changed as u32 != 0), Relaxed);
        CHANGED_X87.fetch_add(u64::from(changed >> 32 != 0), Relaxed);
    }

    tasks::begin(way, timer::from_us(TURN_US));
    tasks::save_vectors(saved);
    for task in 0..2 {
        tasks::start(task, round, way as u64).expect("a free number");
        tasks::uses_vectors(task);
    }
    WANTED.store(20, Relaxed);
    let ran = tasks::run(timer::from_us(LIMIT_US));
    let [changed, changed_x87, compared] =
        [&CHANGED, &CHANGED_X87, &COMPARED].map(|counter| counter.swap(0, Relaxed));
    let came_out = match (changed, changed_x87) {
        (0, 0) => "unchanged",
        (0, _) | (_, 0) => "one_of_two_changed",
        _ => "both_changed",
    };
    let expected = if saved == Saved::Never {
        "both_changed"
    } else {
        "unchanged"
    };
    report(
        format_args!("rounding way={way} saved={saved:?}"),
        expected,
        unless_time_is_over(ran.end, came_out),
        format_args!("compared={compared} changed={changed} changed_x87={changed_x87}"),
    )
}

/// Tasks that are cut off while known values are in their vector registers. Every second one uses
/// none. If they are never saved, the values have to be gone, or this would not notice anything.
pub fn vectors(way: Way, bits: u64, saved: Saved) -> bool {
    static ROUNDS: AtomicU64 = AtomicU64::new(0);

    fn use_vectors(bits: u64) {
        CHANGED.fetch_add(u64::from(left_by_others() != 0), Relaxed);
        let task = tasks::running() as u64;
        let mut turn = 0;
        while more_wanted() {
            let mut values: [u64; known::VECTOR_WORDS] = known::values(task, turn);
            // Rounding differs from task to task.
            values[64] = known::control(task / 2 % 4);
            let mut found = [0; known::VECTOR_WORDS];
            let keep = if bits == 128 {
                known::vectors_128_over_time
            } else {
                known::vectors_256_over_time
            };
            let before = own_turns();
            keep(&values, &mut found, ROUNDS.load(Relaxed));
            COMPARED.fetch_add(own_turns() - before, Relaxed);
            if bits == 128 {
                // The upper halves were neither filled nor written down.
                (0..64)
                    .filter(|word| word % 4 >= 2)
                    .for_each(|word| values[word] = 0);
            }
            let changed = values
                .iter()
                .zip(&found)
                .filter(|(value, found)| value != found);
            CHANGED.fetch_add(changed.count() as u64, Relaxed);
            turn += 1;
        }
    }

    fn use_none(_: u64) {
        while more_wanted() {
            compute_until(cpu::now() + timer::from_us(TURN_US / 8));
        }
    }

    tasks::begin(way, timer::from_us(TURN_US));
    tasks::save_vectors(saved);
    ROUNDS.store(rounds_in(TURN_US / 8), Relaxed);
    for task in 0..TASKS {
        let uses = task % 2 == 0;
        let work = if uses { use_vectors } else { use_none };
        tasks::start(task, work, bits).expect("a free number");
        if uses {
            tasks::uses_vectors(task);
        }
    }
    WANTED.store(100, Relaxed);
    let ran = tasks::run(timer::from_us(LIMIT_US));
    let [changed, compared] = [&CHANGED, &COMPARED].map(|counter| counter.swap(0, Relaxed));
    let expected = if saved == Saved::Never {
        "changed"
    } else {
        "unchanged"
    };
    report(
        format_args!("vector_registers way={way} bits={bits} saved={saved:?}"),
        expected,
        unless_time_is_over(ran.end, verdict(changed)),
        format_args!(
            "compared={compared} cuts={} changed_words={changed}",
            ran.counts.cuts
        ),
    )
}
