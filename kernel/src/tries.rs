// SPDX-License-Identifier: GPL-2.0-or-later
//! What is tried, see docs/plan.md. Each prints one line and returns whether it came out as expected.

use core::ptr;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use whose_turn_is_it::{Error, State};

use crate::cpu::{self, InterruptsOff};
use crate::known;
use crate::stacks::{Stack, TASKS};
use crate::switch::{first, switch};
use crate::tasks::{self, End, Way};
use crate::timer;
use crate::vectors::Saved;

static CHANGED: AtomicU64 = AtomicU64::new(0);
static OUT_OF_ORDER: AtomicU64 = AtomicU64::new(0);
static TURNS: AtomicU64 = AtomicU64::new(0);

/// Long enough for everything here. A try that takes longer has not come out as expected.
const LIMIT_US: u64 = 5_000_000;

/// A quarter to an eighth of the comparisons that a CPU of its own would have time for.
const ENOUGH: u64 = 50;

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
    println!(
        "TRY giving_up tasks={TASKS} turns={turns} expected_turns={expected} \
         changed_registers={changed} out_of_order={out_of_order} all_ended={ended}"
    );
    (changed, out_of_order, turns, ended) == (0, 0, expected, true)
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
pub fn registers(way: Way) -> bool {
    const TURN_US: u64 = 1000;
    const TIME_US: u64 = 400_000;
    /// How often another task had the CPU while the known values were in the registers.
    static COMPARED: AtomicU64 = AtomicU64::new(0);
    static UNTIL: AtomicU64 = AtomicU64::new(0);

    fn over_cuts(rounds: u64) {
        let task = tasks::running() as u64;
        let mut turn = 0;
        while cpu::now() < UNTIL.load(Relaxed) {
            let mut values: [u64; 16] = known::values(task, turn);
            values[1] = rounds;
            // Every second task has them all set. The next one then has none, and the other way round.
            let interrupts_and_always_set = 1 << 9 | 1 << 1;
            values[15] = interrupts_and_always_set | ((task + turn) % 2 * known::FLAGS);
            let mut found = [0; 16];
            let before = tasks::turns();
            known::over_time(&values, &mut found);
            COMPARED.fetch_add(tasks::turns() - before, Relaxed);
            values[0] = values[0].wrapping_add(rounds);
            values[1] = 0;
            compare(&known::ALL, task, turn, values, found);
            turn += 1;
        }
    }

    fn over_calls(asked: u64) {
        extern "C" fn look(_: *mut u64, _: u64) {
            tasks::look();
        }
        let task = tasks::running() as u64;
        let mut turn = 0;
        while cpu::now() < UNTIL.load(Relaxed) {
            let values = known::values(task, turn);
            let mut found = [0; 6];
            let call = if asked != 0 { look } else { give_up };
            let before = tasks::turns();
            // SAFETY: as in `keep_values`.
            unsafe { known::over_call(&values, &mut found, call, ptr::null_mut(), 0) };
            COMPARED.fetch_add(tasks::turns() - before, Relaxed);
            compare(&known::PRESERVED, task, turn, values, found);
            turn += 1;
        }
    }

    tasks::begin(way, timer::from_us(TURN_US));
    UNTIL.store(cpu::now() + timer::from_us(TIME_US), Relaxed);
    let (work, argument): (fn(u64), u64) = if way.cuts_off() {
        (over_cuts, rounds_in(TURN_US / 8))
    } else {
        (over_calls, u64::from(way == Way::Asked))
    };
    for task in 0..TASKS {
        tasks::start(task, work, argument).expect("a free number");
    }
    let ran = tasks::run(timer::from_us(LIMIT_US));
    let [changed, compared] = [&CHANGED, &COMPARED].map(|counter| counter.swap(0, Relaxed));
    println!(
        "TRY registers way={way} tasks={TASKS} compared={compared} cuts={} \
         changed_registers={changed} end={:?}",
        ran.cuts, ran.end
    );
    changed == 0 && compared >= ENOUGH && ran.end == End::AllEnded
}

/// Neither gives up nor looks. Returns how often it went round.
fn compute_until(time: u64) -> u64 {
    let mut rounds = 0;
    while cpu::now() < time {
        rounds += 1;
    }
    rounds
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

/// Tasks that sleep, so that most of the time nobody is ready. None wakes too early.
pub fn asleep(way: Way) -> bool {
    const SLEEPS: u64 = 20;
    static EARLY: AtomicU64 = AtomicU64::new(0);
    static LATEST: AtomicU64 = AtomicU64::new(0);

    fn sleep(microseconds: u64) {
        for _ in 0..SLEEPS {
            let until = cpu::now() + timer::from_us(microseconds);
            tasks::sleep_until(until);
            match cpu::now().checked_sub(until) {
                None => EARLY.fetch_add(1, Relaxed),
                Some(late) => LATEST.fetch_max(late, Relaxed),
            };
        }
    }

    tasks::begin(way, timer::from_us(1000));
    for task in 0..3 {
        tasks::start(task, sleep, 3000 + 1000 * task as u64).expect("a free number");
    }
    let start = cpu::now();
    let ran = tasks::run(timer::from_us(LIMIT_US));
    let time = timer::to_us(cpu::now() - start);
    let [early, latest] = [&EARLY, &LATEST].map(|counter| counter.swap(0, Relaxed));
    println!(
        "TRY asleep way={way} sleeps={} early={early} latest_us={} halts={} time_us={time} \
         end={:?}",
        3 * SLEEPS,
        timer::to_us(latest),
        ran.halts,
        ran.end,
    );
    early == 0 && ran.halts > 0 && ran.end == End::AllEnded
}

/// Tasks that are cut off while known values are in their vector registers. Every second one uses
/// none. If they are never saved, the values have to be gone, or this would not notice anything.
pub fn vectors(way: Way, bits: u64, saved: Saved) -> bool {
    const TURN_US: u64 = 1000;
    const TIME_US: u64 = 200_000;
    static COMPARED: AtomicU64 = AtomicU64::new(0);
    static UNTIL: AtomicU64 = AtomicU64::new(0);
    static ROUNDS: AtomicU64 = AtomicU64::new(0);

    fn use_vectors(bits: u64) {
        let task = tasks::running() as u64;
        let mut turn = 0;
        while cpu::now() < UNTIL.load(Relaxed) {
            let mut values: [u64; known::VECTOR_WORDS] = known::values(task, turn);
            // Rounding differs from task to task. All exceptions are masked.
            let rounding = task / 2 % 4;
            values[64] = (0x1f80 | rounding << 13) | (0x037f | rounding << 10) << 32;
            let mut found = [0; known::VECTOR_WORDS];
            let keep = if bits == 128 {
                known::vectors_128_over_time
            } else {
                known::vectors_256_over_time
            };
            let before = tasks::turns();
            keep(&values, &mut found, ROUNDS.load(Relaxed));
            COMPARED.fetch_add(tasks::turns() - before, Relaxed);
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
        compute_until(UNTIL.load(Relaxed));
    }

    tasks::begin(way, timer::from_us(TURN_US));
    tasks::save_vectors(saved);
    ROUNDS.store(rounds_in(TURN_US / 8), Relaxed);
    UNTIL.store(cpu::now() + timer::from_us(TIME_US), Relaxed);
    for task in 0..TASKS {
        let uses = task % 2 == 0;
        let work = if uses { use_vectors } else { use_none };
        tasks::start(task, work, bits).expect("a free number");
        if uses {
            tasks::uses_vectors(task);
        }
    }
    let ran = tasks::run(timer::from_us(LIMIT_US));
    let [changed, compared] = [&CHANGED, &COMPARED].map(|counter| counter.swap(0, Relaxed));
    println!(
        "TRY vectors way={way} bits={bits} saved={saved:?} compared={compared} cuts={} \
         changed_words={changed} end={:?}",
        ran.cuts, ran.end
    );
    let as_expected = (changed == 0) == (saved != Saved::Never);
    as_expected && compared >= ENOUGH && ran.end == End::AllEnded
}
