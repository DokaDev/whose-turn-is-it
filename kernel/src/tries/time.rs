// SPDX-License-Identifier: GPL-2.0-or-later
//! Who has the CPU, for how long, and what happens when nobody needs it.

use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::cpu::{self, InterruptsOff};
use crate::stacks::TASKS;
use crate::tasks::{self, End, Way};
use crate::timer;

use super::{LIMIT_US, TURN_US, compute_until, cooperate, report, unless_time_is_over};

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

    tasks::begin(way, timer::from_us(TURN_US));
    for task in 0..3 {
        tasks::start(task, sleep, 3000 + 1000 * task as u64).expect("a free number");
    }
    let ran = tasks::run(timer::from_us(LIMIT_US));
    let [early, latest] = [&EARLY, &LATEST].map(|counter| counter.swap(0, Relaxed));
    let came_out = match (early, ran.counts.halts) {
        (0, 0) => "never_halted",
        (0, _) => "none_early",
        _ => "too_early",
    };
    report(
        format_args!("asleep way={way}"),
        "none_early",
        unless_time_is_over(ran.end, came_out),
        format_args!(
            "sleeps={} early={early} latest_us={} halts={}",
            3 * SLEEPS,
            timer::to_us(latest),
            ran.counts.halts
        ),
    )
}

/// Task 0 computes until the time is over. The others give up and look whenever they can.
pub fn one_never_gives_up(way: Way) -> bool {
    const TIME_US: u64 = 50_000;
    static STARTED: AtomicU64 = AtomicU64::new(0);
    /// When another task ran first, and how many turns task 0 and how many ticks there were by then.
    static OTHER_RAN: AtomicU64 = AtomicU64::new(0);
    static TURNS_BEFORE: AtomicU64 = AtomicU64::new(0);
    static TICKS_BEFORE: AtomicU64 = AtomicU64::new(0);

    fn never(_: u64) {
        STARTED.store(cpu::now(), Relaxed);
        compute_until(u64::MAX);
    }
    fn others(asked: u64) {
        if OTHER_RAN.load(Relaxed) == 0 {
            let counts = tasks::counts();
            TURNS_BEFORE.store(counts.turns[0], Relaxed);
            TICKS_BEFORE.store(counts.ticks, Relaxed);
            OTHER_RAN.store(cpu::now(), Relaxed);
        }
        loop {
            cooperate(if asked != 0 {
                Way::Asked
            } else {
                Way::GivingUp
            });
        }
    }

    OTHER_RAN.store(0, Relaxed);
    tasks::begin(way, timer::from_us(TURN_US));
    tasks::start(0, never, 0).expect("a free number");
    for task in 1..3 {
        let asked = way == Way::Asked || way == Way::AskedFirst;
        tasks::start(task, others, u64::from(asked)).expect("a free number");
    }
    let ran = tasks::run(timer::from_us(TIME_US));
    let other_ran = OTHER_RAN.load(Relaxed);
    let waited_us = timer::to_us(other_ran.saturating_sub(STARTED.load(Relaxed)));
    let [turns, ticks] = [&TURNS_BEFORE, &TICKS_BEFORE].map(|counter| counter.load(Relaxed));
    let came_out = match (other_ran, turns, ticks) {
        _ if ran.end != End::Limit => "ended",
        (0, ..) => "others_never_ran",
        (_, 1, 1) => "next_ran_after_one_turn",
        (_, 1, 2) => "next_ran_after_two_turns",
        _ => "next_ran_later",
    };
    let expected = match way {
        Way::GivingUp | Way::Asked => "others_never_ran",
        Way::CutOffOtherFrame | Way::CutOffSwitchInside => "next_ran_after_one_turn",
        Way::AskedFirst => "next_ran_after_two_turns",
    };
    report(
        format_args!("one_never_gives_up way={way}"),
        expected,
        came_out,
        format_args!(
            "waited_us={waited_us} turns={:?} time_us={TIME_US}",
            &ran.counts.turns[..3]
        ),
    )
}

/// How many turns of tasks that are asked first end with cutting off, if all look often enough and if
/// none ever does.
pub fn asked_first(looks: bool) -> bool {
    fn compute(looks: u64) {
        loop {
            compute_until(cpu::now() + timer::from_us(TURN_US / 8));
            if looks != 0 {
                tasks::look();
            }
        }
    }

    tasks::begin(Way::AskedFirst, timer::from_us(TURN_US));
    for task in 0..3 {
        tasks::start(task, compute, u64::from(looks)).expect("a free number");
    }
    let ran = tasks::run(timer::from_us(100_000));
    // The last turn ends with the time.
    let turns = ran.counts.turns.iter().sum::<u64>() - 1;
    let [cuts, ticks] = [ran.counts.cuts, ran.counts.ticks];
    // The machine itself may be interrupted between the tick and the look.
    let came_out = match cuts {
        _ if turns < 10 => "too_few_turns",
        _ if cuts * 10 <= turns => "hardly_ever_cut_off",
        // The first tick of each turn asks.
        _ if cuts == turns && ticks >= 2 * turns => "cut_off_each_time",
        _ => "cut_off_now_and_then",
    };
    let expected = if looks {
        "hardly_ever_cut_off"
    } else {
        "cut_off_each_time"
    };
    report(
        format_args!("asked_first looks={looks}"),
        expected,
        came_out,
        format_args!("turns={turns} ticks={ticks} cuts={cuts}"),
    )
}

/// Tasks that never give up.
pub fn shares(way: Way) -> bool {
    const COUNT: usize = 5;
    const TIME_US: u64 = 300_000;
    fn never(_: u64) {
        compute_until(u64::MAX);
    }

    tasks::begin(way, timer::from_us(TURN_US));
    for task in 0..COUNT {
        tasks::start(task, never, 0).expect("a free number");
    }
    let ran = tasks::run(timer::from_us(TIME_US));
    let apart = |of: &[u64; TASKS]| {
        let of = &of[..COUNT];
        of.iter().max().unwrap_or(&0) - of.iter().min().unwrap_or(&0)
    };
    let turns_apart = apart(&ran.counts.turns);
    // Late ticks make single turns longer, but not all of them by half.
    let in_all_us = ran.counts.turns.iter().sum::<u64>() * TURN_US;
    let came_out = match (ran.end, ran.counts.turns[0], turns_apart) {
        _ if in_all_us * 3 / 2 < TIME_US => "turns_too_long",
        (End::Limit, 10.., 0..=1) => "within_one_turn",
        (End::Limit, 10.., _) => "further_apart",
        _ => "too_few_turns",
    };
    report(
        format_args!("shares way={way}"),
        "within_one_turn",
        came_out,
        format_args!(
            "turns={:?} turns_apart={turns_apart} time_apart_us={}",
            &ran.counts.turns[..COUNT],
            timer::to_us(apart(&ran.counts.used))
        ),
    )
}

/// A tick that does not end the turn, and after which the timer has to be set once more. Asked: the
/// task takes the mark away by a call that does not switch, so the next tick is due already. Cut off:
/// the timer comes too early.
pub fn tick_out_of_turn(way: Way) -> bool {
    /// After how many ticks.
    static OTHER_RAN: AtomicU64 = AtomicU64::new(0);
    const NOT_IN_TIME: u64 = u64::MAX;

    fn one(asked: u64) {
        let start = cpu::now();
        if asked != 0 {
            while tasks::counts().ticks == 0 {}
            tasks::lock(0);
            tasks::unlock(0);
        } else {
            timer::set(start + timer::from_us(TURN_US / 10));
        }
        while OTHER_RAN.load(Relaxed) == 0 && cpu::now() < start + timer::from_us(20 * TURN_US) {
            if asked != 0 {
                tasks::look();
            }
        }
        let _ = OTHER_RAN.compare_exchange(0, NOT_IN_TIME, Relaxed, Relaxed);
    }
    fn other(_: u64) {
        let ticks = tasks::counts().ticks;
        let _ = OTHER_RAN.compare_exchange(0, ticks, Relaxed, Relaxed);
    }

    OTHER_RAN.store(0, Relaxed);
    tasks::begin(way, timer::from_us(TURN_US));
    tasks::start(0, one, u64::from(way == Way::Asked)).expect("a free number");
    tasks::start(1, other, 0).expect("a free number");
    let ran = tasks::run(timer::from_us(LIMIT_US));
    let ticks = OTHER_RAN.load(Relaxed);
    let came_out = if ticks == NOT_IN_TIME {
        "turn_not_ended"
    } else {
        "turn_ended"
    };
    report(
        format_args!("tick_out_of_turn way={way}"),
        "turn_ended",
        unless_time_is_over(ran.end, came_out),
        format_args!("ticks={ticks}"),
    )
}

/// Task 0 has interrupts off for three and a half turns. In that time the timer comes once, and the
/// CPU sends itself the same interrupt twice more, as a timer that goes on by itself would.
pub fn interrupts_off(way: Way) -> bool {
    const REQUESTS: u64 = 3;
    static DUE: AtomicU64 = AtomicU64::new(0);
    static TICKS_BEFORE: AtomicU64 = AtomicU64::new(0);
    static TICKS_AFTER: AtomicU64 = AtomicU64::new(0);
    static LATE: AtomicU64 = AtomicU64::new(0);

    fn off(_: u64) {
        let _off = InterruptsOff::new();
        let turn = timer::from_us(TURN_US);
        let start = cpu::now();
        DUE.store(start + turn, Relaxed);
        TICKS_BEFORE.store(tasks::counts().ticks, Relaxed);
        // The first one is that of the timer.
        while !timer::is_waiting() {}
        for number in 1..REQUESTS {
            compute_until(start + number * turn + turn / 2);
            timer::interrupt_now();
        }
        compute_until(start + REQUESTS * turn + turn / 2);
    }
    fn next(_: u64) {
        LATE.store(cpu::now() - DUE.load(Relaxed), Relaxed);
        TICKS_AFTER.store(tasks::counts().ticks, Relaxed);
    }

    tasks::begin(way, timer::from_us(TURN_US));
    tasks::start(0, off, 0).expect("a free number");
    tasks::start(1, next, 0).expect("a free number");
    let ran = tasks::run(timer::from_us(LIMIT_US));
    let ticks = TICKS_AFTER.load(Relaxed) - TICKS_BEFORE.load(Relaxed);
    let late_us = timer::to_us(LATE.load(Relaxed));
    let came_out = match (ticks, late_us) {
        (1, late) if late >= 2 * TURN_US => "late_and_one_tick",
        (1, _) => "not_late",
        _ => "other_number_of_ticks",
    };
    report(
        format_args!("interrupts_off_for_long way={way}"),
        "late_and_one_tick",
        unless_time_is_over(ran.end, came_out),
        format_args!("requested={REQUESTS} ticks={ticks} late_us={late_us}"),
    )
}

/// The only task sleeps, and the tick that wakes it is waiting when the CPU is about to halt. After
/// that nothing comes until the time is over.
pub fn tick_before_halt(way: Way, one_step: bool) -> bool {
    const SLEEP_US: u64 = 2000;
    const TIME_US: u64 = 50_000;
    static LIMIT: AtomicU64 = AtomicU64::new(0);

    fn wait_for_tick() {
        while !timer::is_waiting() {}
        // Has come already, so this does not take it back.
        timer::set(LIMIT.load(Relaxed));
    }
    fn halt_in_one_step() {
        wait_for_tick();
        cpu::halt_until_interrupt();
    }
    fn halt_in_two_steps() {
        wait_for_tick();
        // SAFETY: as in `halt_until_interrupt`. The interrupt comes before the halt here.
        unsafe { asm!("sti", "nop", "hlt", "cli", options(nostack)) };
    }
    fn sleep(_: u64) {
        tasks::sleep_until(cpu::now() + timer::from_us(SLEEP_US));
    }

    tasks::begin(way, timer::from_us(TURN_US));
    tasks::halt_with(if one_step {
        halt_in_one_step
    } else {
        halt_in_two_steps
    });
    tasks::start(0, sleep, 0).expect("a free number");
    let start = cpu::now();
    LIMIT.store(start + timer::from_us(TIME_US), Relaxed);
    let ran = tasks::run(timer::from_us(TIME_US));
    let time_us = timer::to_us(cpu::now() - start);
    let steps = if one_step { "one" } else { "two" };
    report(
        format_args!("tick_before_halt way={way} steps={steps}"),
        if one_step { "woke" } else { "tick_lost" },
        if ran.end == End::AllEnded {
            "woke"
        } else {
            "tick_lost"
        },
        format_args!("time_us={time_us} halts={}", ran.counts.halts),
    )
}
