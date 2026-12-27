// SPDX-License-Identifier: GPL-2.0-or-later
//! All sequences of calls up to a small length. A refused call changes nothing, which is compared,
//! so no sequence goes on after one.

use crate::model::Call;
use crate::pair::{History, Pair};

#[derive(Default)]
struct Count {
    sequences: u64,
    refused: u64,
}

fn calls(now: u64, tasks: usize, locks: usize) -> Vec<Call> {
    let mut calls = vec![Call::Tick, Call::GiveUp];
    // With a turn of one unit: until now, until the turn ends if it began now, and longer.
    calls.extend((now..=now + 2).map(Call::Sleep));
    for lock in 0..locks {
        calls.extend([Call::Lock(lock), Call::Unlock(lock)]);
    }
    for task in 0..tasks {
        calls.extend([
            Call::Start(task),
            Call::Wake(task),
            Call::End(task),
            Call::StackLeft(task),
        ]);
    }
    calls
}

/// One unit of time that passes counts as a step, like a call.
fn go_on<const TASKS: usize, const LOCKS: usize>(
    from: &Pair<TASKS, LOCKS>,
    steps: u32,
    history: &mut History,
    count: &mut Count,
) {
    if steps == 0 {
        count.sequences += 1;
        return;
    }
    let mut later = from.clone();
    later.now += 1;
    go_on(&later, steps - 1, history, count);

    for call in calls(from.now, TASKS, LOCKS) {
        let mut pair = from.clone();
        history.0.push((from.now, call));
        match pair.call(call) {
            Ok(()) => go_on(&pair, steps - 1, history, count),
            Err(_) => count.refused += 1,
        }
        history.0.pop();
    }
}

fn run<const TASKS: usize, const LOCKS: usize>(turn: u64, started: bool, steps: u32) {
    let mut pair = Pair::<TASKS, LOCKS>::new(turn);
    let mut history = History::default();
    if started {
        for task in 0..TASKS {
            pair.call(Call::Start(task)).unwrap();
        }
        pair.call(Call::Tick).unwrap();
    }
    let mut count = Count::default();
    go_on(&pair, steps, &mut history, &mut count);
    let Count { sequences, refused } = count;
    println!(
        "{TASKS} tasks, {LOCKS} locks, turn {turn}, started: {started}: \
         {sequences} sequences of {steps} steps, {refused} calls refused on the way"
    );
}

#[test]
fn two_tasks_from_nothing() {
    run::<2, 1>(1, false, 9);
}

#[test]
fn two_tasks_running() {
    run::<2, 1>(1, true, 8);
}

/// Only here a task can wake in the middle of a turn.
#[test]
fn two_tasks_with_longer_turns() {
    run::<2, 1>(2, true, 7);
}

#[test]
fn three_tasks_running() {
    run::<3, 1>(1, true, 7);
}

/// Each can hold a lock that the other one wants.
#[test]
fn two_locks() {
    run::<2, 2>(1, true, 7);
}
