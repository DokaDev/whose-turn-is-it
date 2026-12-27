// SPDX-License-Identifier: GPL-2.0-or-later
//! A lock whose holder has lost the CPU.

use core::hint::spin_loop;
use core::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

use crate::cpu::{self, InterruptsOff};
use crate::tasks::{self, Way};
use crate::timer;

use super::{LIMIT_US, TURN_US, compute_until, report, unless_time_is_over};

static TAKEN: AtomicBool = AtomicBool::new(false);

/// What a task does while the lock is taken.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Waiting {
    InALoop,
    GivingUp,
    /// Has no turns until the lock is handed to it. That is the lock of the library.
    Asleep,
}

impl Waiting {
    pub fn take(self) {
        match self {
            Waiting::InALoop => while TAKEN.swap(true, Acquire) {},
            Waiting::GivingUp => {
                while TAKEN.swap(true, Acquire) {
                    tasks::give_up();
                }
            }
            Waiting::Asleep => tasks::lock(0),
        }
    }

    pub fn give_back(self) {
        match self {
            Waiting::InALoop | Waiting::GivingUp => TAKEN.store(false, Release),
            Waiting::Asleep => tasks::unlock(0),
        }
    }

    pub const ALL: [Waiting; 3] = [Waiting::InALoop, Waiting::GivingUp, Waiting::Asleep];
}

/// Task 0 is cut off with the lock, then task 1 wants it. How much of its own time does task 1 lose
/// until it has the lock?
pub fn holder_is_cut_off(way: Way, waiting: Waiting) -> bool {
    const ROUNDS: usize = 5;
    const HALF_A_TURN: u64 = TURN_US / 2;
    static HELD: AtomicU64 = AtomicU64::new(0);
    static DONE: AtomicU64 = AtomicU64::new(0);
    static LOST: [AtomicU64; ROUNDS] = [const { AtomicU64::new(0) }; ROUNDS];

    fn holder(waiting: u64) {
        let waiting = Waiting::ALL[waiting as usize];
        for round in 1..=ROUNDS as u64 {
            waiting.take();
            let turns = tasks::counts().turns[0];
            HELD.store(round, Relaxed);
            while tasks::counts().turns[0] == turns {}
            waiting.give_back();
            while DONE.load(Relaxed) < round {
                tasks::give_up();
            }
        }
    }
    fn wanter(waiting: u64) {
        let waiting = Waiting::ALL[waiting as usize];
        for round in 1..=ROUNDS as u64 {
            while HELD.load(Relaxed) < round {
                tasks::give_up();
            }
            let before = tasks::counts().used[1];
            waiting.take();
            let lost = tasks::counts().used[1] - before;
            waiting.give_back();
            LOST[round as usize - 1].store(lost, Relaxed);
            DONE.store(round, Relaxed);
        }
    }

    HELD.store(0, Relaxed);
    DONE.store(0, Relaxed);
    TAKEN.store(false, Relaxed);
    tasks::begin(way, timer::from_us(TURN_US));
    tasks::start(0, holder, waiting as u64).expect("a free number");
    tasks::start(1, wanter, waiting as u64).expect("a free number");
    let ran = tasks::run(timer::from_us(LIMIT_US));
    let mut lost = LOST.each_ref().map(|lost| timer::to_us(lost.load(Relaxed)));
    lost.sort_unstable();
    // The one in the middle: the machine itself may be interrupted in a round, before or while task 1
    // waits, which makes it less or more.
    let came_out = match lost[ROUNDS / 2] {
        ..HALF_A_TURN => "little_lost",
        _ => "a_turn_lost",
    };
    let expected = if waiting == Waiting::InALoop {
        "a_turn_lost"
    } else {
        "little_lost"
    };
    report(
        format_args!("holder_is_cut_off way={way} waiting={waiting:?}"),
        expected,
        unless_time_is_over(ran.end, came_out),
        format_args!("lost_us={lost:?} turn_us={TURN_US}"),
    )
}

/// Tasks that hold the same lock most of the time, wait for it in a loop, and look at the mark while
/// they do not hold it. How many turns pass with nothing but waiting?
pub fn often_held(way: Way) -> bool {
    const COUNT: usize = 4;
    /// How much of its time each task has had the lock, and how often. A wait may never end.
    static HELD: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];
    static TIMES: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];
    static CUT_WITH_LOCK: AtomicU64 = AtomicU64::new(0);

    fn hold_often(_: u64) {
        let own = tasks::running();
        loop {
            Waiting::InALoop.take();
            let taken = tasks::counts();
            compute_until(cpu::now() + timer::from_us(TURN_US / 10));
            let now = tasks::counts();
            Waiting::InALoop.give_back();
            HELD[own].fetch_add(now.used[own] - taken.used[own], Relaxed);
            TIMES[own].fetch_add(1, Relaxed);
            CUT_WITH_LOCK.fetch_add(u64::from(now.turns[own] != taken.turns[own]), Relaxed);
            tasks::look();
        }
    }

    TAKEN.store(false, Relaxed);
    tasks::begin(way, timer::from_us(TURN_US));
    for task in 0..COUNT {
        tasks::start(task, hold_often, 0).expect("a free number");
    }
    let ran = tasks::run(timer::from_us(200_000));
    let held: u64 = HELD.iter().map(|held| held.swap(0, Relaxed)).sum();
    let times = TIMES.each_ref().map(|times| times.swap(0, Relaxed));
    let cut_with_lock = CUT_WITH_LOCK.swap(0, Relaxed);
    let share = 100 - 100 * held / ran.counts.used.iter().sum::<u64>();
    let turns: u64 = ran.counts.turns.iter().sum();
    let came_out = match share {
        _ if turns < 20 => "too_few_turns",
        ..20 => "little_lost",
        50.. => "more_than_half_lost",
        _ => "some_lost",
    };
    let expected = if way == Way::AskedFirst {
        "little_lost"
    } else {
        "more_than_half_lost"
    };
    report(
        format_args!("often_held way={way}"),
        expected,
        came_out,
        format_args!(
            "turns={turns} cuts={} cut_with_lock={cut_with_lock} had_it={times:?} \
             waited_percent={share}",
            ran.counts.cuts
        ),
    )
}

/// The interrupt of the timer waits in a loop for a lock that the task holds which it interrupted.
/// Then nobody can give it back, so the loop has a limit of its own.
pub fn interrupt_wants_it(way: Way, interrupts_off: bool) -> bool {
    const WAITED_US: u64 = 20_000;
    static GOT_IT: AtomicU64 = AtomicU64::new(0);
    static STOPPED_WAITING: AtomicU64 = AtomicU64::new(0);

    fn want(_: u64) {
        let limit = cpu::now() + timer::from_us(WAITED_US);
        while TAKEN.swap(true, Acquire) {
            if cpu::now() > limit {
                STOPPED_WAITING.fetch_add(1, Relaxed);
                return;
            }
        }
        TAKEN.store(false, Release);
        GOT_IT.fetch_add(1, Relaxed);
    }
    fn hold(interrupts_off: u64) {
        let _off = (interrupts_off != 0).then(InterruptsOff::new);
        Waiting::InALoop.take();
        // Until the tick has come, or waits for interrupts to be turned on.
        while !timer::is_waiting() && STOPPED_WAITING.load(Relaxed) == 0 {
            spin_loop();
        }
        Waiting::InALoop.give_back();
    }

    TAKEN.store(false, Relaxed);
    GOT_IT.store(0, Relaxed);
    STOPPED_WAITING.store(0, Relaxed);
    tasks::begin(way, timer::from_us(TURN_US));
    tasks::at_tick(want);
    tasks::start(0, hold, u64::from(interrupts_off)).expect("a free number");
    let ran = tasks::run(timer::from_us(LIMIT_US));
    let [got_it, stopped] = [&GOT_IT, &STOPPED_WAITING].map(|counter| counter.load(Relaxed));
    let came_out = match (got_it, stopped) {
        (0, 0) => "no_tick",
        (_, 0) => "got_it",
        _ => "never_ends",
    };
    let expected = if interrupts_off {
        "got_it"
    } else {
        "never_ends"
    };
    report(
        format_args!("interrupt_wants_lock way={way} held_with_interrupts_off={interrupts_off}"),
        expected,
        unless_time_is_over(ran.end, came_out),
        format_args!("got_it={got_it} stopped_after_limit={stopped} limit_us={WAITED_US}"),
    )
}
