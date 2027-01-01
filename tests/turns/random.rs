// SPDX-License-Identifier: GPL-2.0-or-later
//! Long random sequences of calls. Another seed: `SEED=7 cargo test random`.

use std::collections::BTreeMap;

use context_switching::State;

use crate::model::Call;
use crate::pair::{History, Pair};

/// SplitMix64: the same seed gives the same numbers on every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// 0 to `limit` - 1. Slightly uneven, which does not matter here.
    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }

    /// Now and then one more than there are.
    fn number(&mut self, count: usize) -> usize {
        if self.below(100) == 0 {
            count
        } else {
            self.below(count as u64) as usize
        }
    }
}

#[derive(Default)]
struct Count {
    /// Carried out and refused, by the name of the call.
    calls: BTreeMap<String, [u64; 2]>,
    /// Calls that woke more than one sleeping task.
    several_woken: u64,
    /// Calls after which nobody ran.
    nobody: u64,
    rounds: u64,
}

fn any_call<const T: usize, const L: usize>(rng: &mut Rng, pair: &Pair<T, L>, turn: u64) -> Call {
    match rng.below(20) {
        0..5 => Call::Tick,
        5..7 => Call::GiveUp,
        // Few different times, so that several tasks wake at the same one.
        7..10 => {
            let half_turns = rng.below(2 * T as u64 + 2);
            Call::Sleep((pair.now + half_turns * turn / 2).saturating_sub(rng.below(2)))
        }
        10 | 11 => Call::Wake(rng.number(T)),
        12 => Call::Lock(rng.number(L)),
        13..16 => Call::Unlock(rng.number(L)),
        16 => match pair.model.running() {
            // Among many tasks it would hardly ever be hit.
            Some(running) if rng.below(4) != 0 => Call::End(running),
            _ => Call::End(rng.number(T)),
        },
        17 => Call::StackLeft(rng.number(T)),
        _ => Call::Start(rng.number(T)),
    }
}

fn time_passes<const T: usize, const L: usize>(rng: &mut Rng, pair: &mut Pair<T, L>, turn: u64) {
    let due = pair.model.next_tick().unwrap_or(0);
    let then = match rng.below(8) {
        0..3 => pair.now,
        3 => pair.now + rng.below(turn + 1),
        4 => due.saturating_sub(1),
        5 | 6 => due,
        // Too late, sometimes by more than a turn.
        _ => due + rng.below(2 * turn + 1),
    };
    pair.now = pair.now.max(then);
}

fn asleep<const T: usize, const L: usize>(pair: &Pair<T, L>) -> usize {
    (0..T)
        .filter(|task| matches!(pair.model.state(*task), State::Asleep(_)))
        .count()
}

/// Up to 50000 calls. Ends earlier when all tasks wait for each other's locks.
fn round<const T: usize, const L: usize>(rng: &mut Rng, calls_left: &mut u64, count: &mut Count) {
    let turn = [0, 1, 2, 10, 1000][rng.below(5) as usize];
    let mut pair = Pair::<T, L>::new(turn);
    let mut history = History::default();
    count.rounds += 1;
    for _ in 0..rng.below(50_000) {
        if *calls_left == 0 || (0..T).all(|t| matches!(pair.model.state(t), State::Waiting(_))) {
            return;
        }
        *calls_left -= 1;
        time_passes(rng, &mut pair, turn);
        let mut call = any_call(rng, &pair, turn);
        // Most of the calls are to do something.
        while !pair.model.reasons_against(call).is_empty() && rng.below(12) != 0 {
            call = any_call(rng, &pair, turn);
        }
        history.0.push((pair.now, call));

        let asleep_before = asleep(&pair) + usize::from(matches!(call, Call::Sleep(_)));
        let done = pair.call(call).is_ok();
        let name = format!("{call:?}");
        let name = name.split('(').next().unwrap().to_owned();
        count.calls.entry(name).or_default()[usize::from(!done)] += 1;
        count.several_woken += u64::from(done && asleep_before > asleep(&pair) + 1);
        count.nobody += u64::from(done && pair.model.running().is_none());
    }
}

fn run<const TASKS: usize, const LOCKS: usize>(default_seed: u64) {
    let seed = match std::env::var("SEED") {
        Ok(seed) => seed.parse().expect("SEED is a number"),
        Err(_) => default_seed,
    };
    println!("seed {seed}, {TASKS} tasks, {LOCKS} locks");
    let mut rng = Rng(seed);
    let mut count = Count::default();
    let mut calls_left = 1_000_000;
    while calls_left > 0 {
        round::<TASKS, LOCKS>(&mut rng, &mut calls_left, &mut count);
    }
    println!(
        "{} rounds, {} times several woken at once, {} times nobody ran",
        count.rounds, count.several_woken, count.nobody
    );
    for (name, [done, refused]) in &count.calls {
        println!("  {name}: {done} done, {refused} refused");
        assert!(*done > 200 && (*refused > 200 || name == "Tick"));
    }
    assert_eq!(count.calls.len(), 9, "every call was tried");
    assert!(count.several_woken > 200 || TASKS == 1);
}

#[test]
fn random_one_task() {
    run::<1, 1>(1);
}

#[test]
fn random_two_tasks() {
    run::<2, 1>(2);
}

#[test]
fn random_three_tasks() {
    run::<3, 2>(3);
}

#[test]
fn random_eight_tasks() {
    run::<8, 2>(4);
}

#[test]
fn random_many_tasks() {
    run::<20, 1>(5);
}
