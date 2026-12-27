// SPDX-License-Identifier: GPL-2.0-or-later
//! The length of a turn: how long the turns really are, what is lost between two of them, how long a
//! task waits for its next one, and which share of the time is lost for the work.
//!
//! All tasks together do a number of rounds that is the same with and without the timer. In a round
//! a task computes for about 50 ns, looks at the mark, and looks at the clock. The time until the last
//! task has ended is compared with the time that one task takes for all rounds without a timer, right
//! before and right after that. The share is found in two ways:
//! - `by_work`: from the two times, `1 - without / with`.
//! - `by_time`: how much less of the time lies between two looks at the clock of the same task that
//!   follow each other directly.
//!
//! `without_timer` is the part of the time that is not between such looks although nothing interrupts:
//! what the real machine takes for itself. `apart` is how much the two times without a timer differ: a
//! share smaller than that says nothing.
//!
//! `SHARE <name> by_work=<%> by_time=<%> without_timer=<%> apart=<%> ticks=<n> turns=<n>`
//!
//! `WITHOUT_LOOK <name> turns=<n> of=<n>`: turns that were over before the task looked at the clock, because
//! the real machine had taken the CPU away.
//!
//! The rows are about the time in which all tasks have work. After that the turns of the others come
//! sooner.

use core::arch::asm;
use core::fmt;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use crate::stacks::TASKS;
use crate::tasks::{self, Way};
use crate::timer;

use super::{Left, MILLION, Rows, TRIES, Times, gather, gathered, prepare, time_stamp};

/// Looks that follow each other directly are not further apart.
const DIRECTLY_US: u64 = 2;

/// Series.
const LENGTH: usize = 0;
const LOST: usize = 1;
const WAIT: usize = 2;

/// Of each task.
static ROUNDS: AtomicU64 = AtomicU64::new(0);
/// Made by all tasks, and the time between looks that follow each other directly.
static MADE: AtomicU64 = AtomicU64::new(0);
static WORKING: AtomicU64 = AtomicU64::new(0);

/// The last look at the clock, whoever made it, and the first one of this turn.
static LAST_LOOK: AtomicU64 = AtomicU64::new(0);
static BEGAN: AtomicU64 = AtomicU64::new(0);
/// How many turns began that were not the first of a task.
static TURNS: AtomicUsize = AtomicUsize::new(0);

/// When the first task ended, 0 before that. Then how many turns there had been, and the difference
/// between the task that had the most and the one that had the fewest.
static FIRST_END: AtomicU64 = AtomicU64::new(0);
static TURNS_THEN: AtomicU64 = AtomicU64::new(0);
static APART_THEN: AtomicU64 = AtomicU64::new(0);

struct Case {
    way: Way,
    turn_us: u64,
    tasks: usize,
}

impl fmt::Display for Case {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let Case {
            way,
            turn_us,
            tasks,
        } = self;
        write!(f, "turn us={turn_us} tasks={tasks} way={way}")
    }
}

pub fn all(rows: &mut Rows) {
    let rounds_in_ms = without_timer(rows, 1_000_000).in_a_ms();
    for (turn_us, time_ms) in [(100, 250), (1000, 500), (10_000, 1000), (100_000, 2800)] {
        let rounds = (rounds_in_ms * time_ms).next_multiple_of(TASKS as u64);
        let mut before = without_timer(rows, rounds);
        for way in [
            Way::CutOffOtherFrame,
            Way::CutOffSwitchInside,
            Way::AskedFirst,
        ] {
            for tasks in [2, TASKS] {
                let case = Case {
                    way,
                    turn_us,
                    tasks,
                };
                let ran = run(way, turn_us, tasks, rounds);
                // Before the next run, which uses the same places.
                turns(rows, &case, &ran);
                let after = without_timer(rows, rounds);
                share(rows, &case, &ran, [&before, &after]);
                before = after;
            }
        }
    }
}

/// Each multiplication waits for the one before.
#[inline(always)]
fn compute() {
    // SAFETY: changes only the two registers.
    unsafe {
        asm!(
            "2:",
            "imul {value}, {value}, 12345",
            "dec {count:e}",
            "jnz 2b",
            value = inout(reg) 1_u64 => _,
            count = inout(reg) 64 => _,
            options(nomem, nostack),
        );
    }
}

fn work(_: u64) {
    let directly = timer::from_us(DIRECTLY_US);
    let mut working = 0;
    let mut last = time_stamp();
    LAST_LOOK.store(last, Relaxed);
    BEGAN.store(last, Relaxed);
    for _ in 0..ROUNDS.load(Relaxed) {
        compute();
        tasks::look();
        let now = time_stamp();
        // One instruction: whether somebody else had the CPU, also if that was right before it.
        match LAST_LOOK.compare_exchange(last, now, Relaxed, Relaxed) {
            Ok(_) => {
                if now - last < directly {
                    working += now - last;
                }
                last = now;
            }
            Err(end_of_other) => last = turn_begins(last, end_of_other),
        }
    }
    MADE.fetch_add(ROUNDS.load(Relaxed), Relaxed);
    WORKING.fetch_add(working, Relaxed);
    if FIRST_END.load(Relaxed) == 0 {
        let turns = tasks::counts().turns;
        let of_tasks = || turns.into_iter().filter(|turns| *turns > 0);
        let most = of_tasks().max().unwrap_or(0);
        APART_THEN.store(most - of_tasks().min().unwrap_or(0), Relaxed);
        TURNS_THEN.store(of_tasks().sum(), Relaxed);
        FIRST_END.store(time_stamp(), Relaxed);
    }
}

/// The task has the CPU again. Returns its first look at the clock.
fn turn_begins(own_last: u64, end_of_other: u64) -> u64 {
    let now = time_stamp();
    let began = BEGAN.swap(now, Relaxed);
    LAST_LOOK.store(now, Relaxed);
    if FIRST_END.load(Relaxed) == 0 {
        let turn = TURNS.load(Relaxed);
        gather(LENGTH, turn, end_of_other - began);
        gather(LOST, turn, now - end_of_other);
        gather(WAIT, turn, now - own_last);
        TURNS.store(turn + 1, Relaxed);
    }
    now
}

struct Ran {
    ran: tasks::Ran,
    /// In steps, from the first look at the clock to the end of the last task.
    time: u64,
    until_first_end: u64,
    rounds: u64,
    working: u64,
}

impl Ran {
    /// The part of the time between two looks that follow each other directly, in millionths.
    fn working(&self) -> u64 {
        part(self.working, self.time)
    }

    fn in_a_ms(&self) -> u64 {
        self.rounds * timer::from_us(1000) / self.time
    }
}

fn run(way: Way, turn_us: u64, count: usize, rounds: u64) -> Ran {
    for number in [&MADE, &WORKING, &FIRST_END] {
        number.store(0, Relaxed);
    }
    TURNS.store(0, Relaxed);
    ROUNDS.store(rounds / count as u64, Relaxed);
    prepare(TRIES);
    tasks::begin(way, timer::from_us(turn_us));
    if count == 1 {
        tasks::no_ticks();
    }
    for task in 0..count {
        tasks::start(task, work, 0).expect("a free number");
    }
    let start = time_stamp();
    let ran = tasks::run(timer::from_us(60_000_000));
    Ran {
        ran,
        time: time_stamp() - start,
        until_first_end: FIRST_END.load(Relaxed).saturating_sub(start),
        rounds: MADE.load(Relaxed),
        working: WORKING.load(Relaxed),
    }
}

fn without_timer(rows: &mut Rows, rounds: u64) -> Ran {
    let name = format_args!("turn without_timer");
    let ran = run(Way::CutOffSwitchInside, 1000, 1, rounds);
    rows.all_ended(name, &ran.ran);
    rows.check(name, "rounds", ran.rounds, rounds);
    rows.check(name, "ticks", ran.ran.counts.ticks, 0);
    ran
}

fn turns(rows: &mut Rows, case: &Case, ran: &Ran) {
    let name = format_args!("{case}");
    let turns = TURNS.load(Relaxed);
    (LENGTH..=WAIT).for_each(|which| gathered(which, turns));
    let mut row = |which, time, what| {
        let name = format_args!("{name} time={time}");
        rows.row_of(which, Left::NotAsked, name, 1, what)
    };
    let length = row(
        LENGTH,
        "length",
        "of a turn, between its first and its last look",
    );
    let lost = row(
        LOST,
        "lost",
        "between two turns: from the last look of one task to the first of the next",
    );
    let wait = row(WAIT, "wait", "of a task between two of its turns");

    rows.all_ended(name, &ran.ran);
    rows.check(name, "halts", ran.ran.counts.halts, 0);
    let turns_then = TURNS_THEN.load(Relaxed);
    // The first turn of each task is not among those that were recorded. If the real machine takes the
    // CPU away at the start of a short turn, it can be over before the task looks at the clock.
    let without_look = (turns_then - case.tasks as u64).abs_diff(turns as u64);
    println!("WITHOUT_LOOK {name} turns={without_look} of={turns_then}");
    if without_look > turns_then / 100 {
        rows.fail(name, format_args!("too many turns without a look"));
    }
    let apart = APART_THEN.load(Relaxed);
    rows.check(name, "tasks more than one turn apart", apart, apart.min(1));
    let (Some(length), Some(lost), Some(wait)) = (length, lost, wait) else {
        return;
    };
    let both = Times {
        median: length.median + lost.median,
        ..length
    };
    rows.same(
        name,
        &both,
        (ran.until_first_end, turns_then),
        "the time until the first task ended, divided by the turns",
    );
    // Setting the timer takes a part of each turn, before the first look.
    let turn = timer::from_us(case.turn_us);
    let others = (case.tasks as u64 - 1) * turn;
    for (what, time, least, most) in [
        ("short turns", length.p1, turn / 2, turn * 2),
        ("median of the turns", length.median, turn / 5 * 4, turn * 2),
        ("short waits", wait.p1, others / 10 * 9, others * 2),
        (
            "median of the waits",
            wait.median,
            others / 10 * 9,
            others * 2,
        ),
    ] {
        // Without KVM the timer comes later than that.
        if time < least || rows.exit.is_some() && time > most {
            rows.fail(name, format_args!("{what}: {} us", timer::to_us(time)));
        }
    }
}

fn share(rows: &mut Rows, case: &Case, ran: &Ran, without: [&Ran; 2]) {
    let name = format_args!("{case}");
    rows.check(name, "rounds", ran.rounds, without[0].rounds);
    let less = |this, than| MILLION as i64 - part(this, than) as i64;
    let by_work = less(without[0].time.midpoint(without[1].time), ran.time);
    let working = without[0].working().midpoint(without[1].working());
    let by_time = less(ran.working(), working);
    println!(
        "SHARE {name} by_work={} by_time={} without_timer={} apart={} ticks={} turns={}",
        Percent(by_work),
        Percent(by_time),
        Percent(less(working, MILLION)),
        Percent(less(without[0].time, without[1].time).abs()),
        ran.ran.counts.ticks,
        ran.ran.counts.turns.iter().sum::<u64>(),
    );
    // Without KVM the two differ by more than that by themselves.
    if rows.exit.is_some() && by_work.abs_diff(by_time) > 30_000 {
        rows.fail(name, format_args!("the two shares are not the same"));
    }
}

/// In millionths.
fn part(this: u64, of: u64) -> u64 {
    (u128::from(this) * u128::from(MILLION) / u128::from(of)) as u64
}

/// Holds millionths.
struct Percent(i64);

impl fmt::Display for Percent {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let sign = if self.0 < 0 { "-" } else { "" };
        let value = self.0.unsigned_abs();
        write!(f, "{sign}{}.{:03}", value / 10_000, value % 10_000 / 10)
    }
}
