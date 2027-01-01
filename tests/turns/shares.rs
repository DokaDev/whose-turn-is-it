// SPDX-License-Identifier: GPL-2.0-or-later
//! How far the times that the tasks have had the CPU are apart, looked at in every unit of time.

use context_switching::Tasks;

const TURN: u64 = 10;

/// The first `greedy` tasks never give up. The others give up after 3 units of their turn. Every
/// tick comes too late by what `late` says. Returns the largest difference between two greedy tasks
/// at any moment, and the longest time one of them waited.
fn run<const TASKS: usize>(greedy: usize, rounds: u64, late: impl Fn(u64) -> u64) -> [u64; 2] {
    let mut tasks = Tasks::<TASKS, 0>::new(TURN);
    for task in 0..TASKS {
        tasks.start(task).unwrap();
    }
    let mut running = tasks.tick(0).unwrap();
    let mut had = [0; TASKS];
    let mut ran_last = [0; TASKS];
    let mut turn_began = 0;
    let mut ticks = 0;
    let [mut apart, mut waited] = [0, 0];
    for now in 1..=rounds * TASKS as u64 * TURN {
        had[running] += 1;
        ran_last[running] = now;
        let next = if running >= greedy && now == turn_began + 3 {
            tasks.give_up(now).unwrap().unwrap()
        } else if now >= tasks.next_tick().unwrap() + late(ticks) {
            ticks += 1;
            tasks.tick(now).unwrap()
        } else {
            running
        };
        if next != running {
            if next < greedy {
                waited = waited.max(now - ran_last[next]);
            }
            turn_began = now;
            running = next;
        }
        let had = &had[..greedy];
        apart = apart.max(had.iter().max().unwrap() - had.iter().min().unwrap());
    }
    [apart, waited]
}

fn never_give_up<const TASKS: usize>() {
    let [apart, waited] = run::<TASKS>(TASKS, 1000, |_| 0);
    println!("{TASKS} tasks: at most {apart} apart, waited at most {waited}, a turn is {TURN}");
    assert_eq!(apart, if TASKS == 1 { 0 } else { TURN });
    assert_eq!(waited, (TASKS as u64 - 1) * TURN);
}

#[test]
fn shares_are_at_most_a_turn_apart() {
    never_give_up::<1>();
    never_give_up::<2>();
    never_give_up::<3>();
    never_give_up::<8>();
    never_give_up::<50>();
}

#[test]
fn others_that_give_up_early_do_not_change_that() {
    let [apart, waited] = run::<5>(3, 1000, |_| 0);
    println!("3 greedy, 2 others: at most {apart} apart, waited at most {waited}");
    assert_eq!([apart, waited], [TURN, 2 * TURN + 2 * 3]);
}

/// A turn begins when it begins, and what the last one had too much is not taken off anywhere. So
/// ticks that are late for always the same task add up.
#[test]
fn late_ticks_add_up() {
    let [apart, _] = run::<2>(2, 1000, |_| 1);
    println!("2 tasks, every tick late by 1: at most {apart} apart");
    assert_eq!(apart, TURN + 1);

    let [apart, _] = run::<2>(2, 1000, |tick| u64::from(tick % 2 == 0));
    println!("2 tasks, every second tick late by 1: at most {apart} apart after 1000 rounds");
    assert!(apart > 900);
}
