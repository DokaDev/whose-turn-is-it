// SPDX-License-Identifier: GPL-2.0-or-later
//! The rules that are easy to get wrong, written out. Only the library, without the slow version:
//! both could have the same rule wrong.

use context_switching::{Error, State, Tasks};

/// All started in the order of their numbers, and task 0 runs since time 0.
fn all_started<const TASKS: usize, const LOCKS: usize>(turn: u64) -> Tasks<TASKS, LOCKS> {
    let mut tasks = Tasks::new(turn);
    for task in 0..TASKS {
        tasks.start(task).unwrap();
    }
    assert_eq!(tasks.running(), None);
    assert_eq!(tasks.tick(0), Some(0));
    tasks
}

/// Who gets the CPU, one after the other, if everybody gives it up at once.
fn order<const TASKS: usize, const LOCKS: usize>(
    tasks: &mut Tasks<TASKS, LOCKS>,
    now: u64,
) -> [usize; TASKS] {
    [(); TASKS].map(|()| tasks.give_up(now).unwrap().unwrap())
}

#[test]
fn a_turn_ends_at_its_time_and_not_before() {
    let mut tasks = all_started::<2, 0>(10);
    assert_eq!(tasks.next_tick(), Some(10));
    assert_eq!(tasks.tick(9), Some(0));
    assert_eq!(tasks.tick(10), Some(1));
    assert_eq!(tasks.next_tick(), Some(20));
}

#[test]
fn a_turn_given_up_early_changes_nothing_for_the_next() {
    let mut tasks = all_started::<2, 0>(10);
    assert_eq!(tasks.give_up(3), Ok(Some(1)));
    // Not at 10, where the turn of task 0 would have ended.
    assert_eq!(tasks.next_tick(), Some(13));
    assert_eq!(tasks.tick(10), Some(1));
    assert_eq!(tasks.tick(13), Some(0));
}

#[test]
fn missed_ticks_come_as_one() {
    let mut tasks = all_started::<3, 0>(10);
    // Two turns late: task 1 is not skipped, and has its turn in full.
    assert_eq!(tasks.tick(35), Some(1));
    assert_eq!(tasks.next_tick(), Some(45));
    assert_eq!(tasks.tick(35), Some(1));
}

#[test]
fn alone_it_goes_on_with_a_new_turn() {
    let mut tasks = all_started::<1, 0>(10);
    assert_eq!(tasks.tick(10), Some(0));
    assert_eq!(tasks.next_tick(), Some(20));
    assert_eq!(tasks.give_up(12), Ok(Some(0)));
    assert_eq!(tasks.next_tick(), Some(22));
    assert_eq!(tasks.sleep(15, 15), Ok(Some(0)));
    assert_eq!(tasks.next_tick(), Some(25));
}

#[test]
fn turns_of_no_length_and_without_end() {
    let mut always = all_started::<2, 0>(0);
    assert_eq!(always.tick(0), Some(1));
    assert_eq!(always.tick(0), Some(0));
    let mut never = all_started::<2, 0>(u64::MAX);
    assert_eq!(never.tick(u64::MAX - 1), Some(0));
    assert_eq!(never.give_up(1 << 63), Ok(Some(1)));
    assert_eq!(never.tick(u64::MAX - 1), Some(1));
}

#[test]
fn waking_does_not_cut_off_the_running_one() {
    let mut tasks = all_started::<2, 0>(10);
    assert_eq!(tasks.sleep(0, 5), Ok(Some(1)));
    // The timer has to come for the sleeping one before the turn ends.
    assert_eq!(tasks.next_tick(), Some(5));
    assert_eq!(tasks.tick(4), Some(1));
    assert_eq!(tasks.state(0), Ok(State::Asleep(5)));
    assert_eq!(tasks.tick(5), Some(1));
    assert_eq!(tasks.state(0), Ok(State::Ready));
    assert_eq!(tasks.next_tick(), Some(10));
    assert_eq!(tasks.tick(10), Some(0));
}

/// The running one goes to the back, so behind those that wake at the same tick.
#[test]
fn who_wakes_at_the_end_of_a_turn_is_before_the_one_whose_turn_it_was() {
    let mut tasks = all_started::<2, 0>(10);
    assert_eq!(tasks.sleep(0, 10), Ok(Some(1)));
    assert_eq!(tasks.tick(10), Some(0));

    let mut tasks = all_started::<2, 0>(10);
    assert_eq!(tasks.sleep(0, 10), Ok(Some(1)));
    assert_eq!(tasks.give_up(10), Ok(Some(0)));
}

#[test]
fn every_call_that_switches_wakes_who_is_due() {
    let mut ends = all_started::<2, 1>(10);
    ends.sleep(0, 5).unwrap();
    assert_eq!(ends.end(5, 1), Ok(Some(0)));

    let mut waits = all_started::<3, 1>(10);
    waits.lock(0, 0).unwrap();
    waits.sleep(0, 5).unwrap();
    waits.sleep(0, 100).unwrap();
    assert_eq!(waits.lock(5, 0), Ok(Some(0)));
}

#[test]
fn several_due_at_once() {
    let mut tasks = all_started::<5, 0>(10);
    // Task 0 wakes last. Tasks 1 and 3 wake at the same time, 1 went to sleep first.
    tasks.sleep(0, 9).unwrap();
    tasks.sleep(0, 7).unwrap();
    tasks.sleep(0, 5).unwrap();
    tasks.sleep(0, 7).unwrap();
    assert_eq!(tasks.running(), Some(4));
    assert_eq!(tasks.next_tick(), Some(5));
    assert_eq!(tasks.tick(20), Some(2));
    assert_eq!(order(&mut tasks, 20), [1, 3, 0, 4, 2]);
}

#[test]
fn sleeping_until_a_time_that_has_passed() {
    let mut tasks = all_started::<3, 0>(10);
    assert_eq!(tasks.sleep(4, 2), Ok(Some(1)));
    assert_eq!(tasks.state(0), Ok(State::Ready));
    assert_eq!(order(&mut tasks, 4), [2, 0, 1]);
}

#[test]
fn nobody_is_ready() {
    let mut tasks = all_started::<2, 0>(10);
    tasks.sleep(1, 30).unwrap();
    assert_eq!(tasks.sleep(2, 20), Ok(None));
    assert_eq!(tasks.running(), None);
    assert_eq!(tasks.next_tick(), Some(20));
    assert_eq!(tasks.tick(19), None);
    // The turn begins when the task wakes, not when the last one ended.
    assert_eq!(tasks.tick(21), Some(1));
    assert_eq!(tasks.next_tick(), Some(30));
    assert_eq!(tasks.tick(30), Some(1));
    assert_eq!(tasks.tick(31), Some(0));
}

#[test]
fn woken_before_its_time() {
    let mut tasks = all_started::<4, 0>(10);
    tasks.sleep(0, 50).unwrap();
    tasks.sleep(0, 60).unwrap();
    tasks.sleep(0, 70).unwrap();
    assert_eq!(tasks.wake(1), Ok(()));
    assert_eq!(tasks.running(), Some(3));
    assert_eq!(tasks.wake(1), Err(Error::WrongState(State::Ready)));
    assert_eq!(tasks.give_up(5), Ok(Some(1)));
    // Its old time means nothing any more, the others keep theirs.
    assert_eq!(tasks.sleep(5, 100), Ok(Some(3)));
    assert_eq!(tasks.sleep(5, 200), Ok(None));
    assert_eq!(tasks.tick(65), Some(0));
    assert_eq!(tasks.state(1), Ok(State::Asleep(100)));
    assert_eq!(tasks.sleep(65, 200), Ok(None));
    assert_eq!(tasks.tick(70), Some(2));
}

#[test]
fn a_lock_is_handed_over_in_the_order_of_asking() {
    let mut tasks = all_started::<4, 1>(10);
    assert_eq!(tasks.lock(0, 0), Ok(Some(0)));
    assert_eq!(tasks.give_up(0), Ok(Some(1)));
    // Task 2 asks before task 1.
    assert_eq!(tasks.give_up(0), Ok(Some(2)));
    assert_eq!(tasks.lock(0, 0), Ok(Some(3)));
    assert_eq!(tasks.give_up(0), Ok(Some(0)));
    assert_eq!(tasks.give_up(0), Ok(Some(1)));
    assert_eq!(tasks.lock(0, 0), Ok(Some(3)));
    assert_eq!(tasks.give_up(0), Ok(Some(0)));

    // Task 0 goes on. It cannot have the lock again before the others had it.
    assert_eq!(tasks.unlock(0), Ok(()));
    assert_eq!(tasks.running(), Some(0));
    assert_eq!(tasks.state(2), Ok(State::Ready));
    assert_eq!(tasks.state(1), Ok(State::Waiting(0)));
    assert_eq!(tasks.unlock(0), Err(Error::NotHolder));
    assert_eq!(tasks.lock(0, 0), Ok(Some(3)));
    assert_eq!(tasks.give_up(0), Ok(Some(2)));
    // It holds the lock without asking again.
    assert_eq!(tasks.lock(0, 0), Err(Error::AlreadyHolds));
    assert_eq!(tasks.unlock(0), Ok(()));
    assert_eq!(tasks.state(1), Ok(State::Ready));
    assert_eq!(tasks.state(0), Ok(State::Waiting(0)));
}

#[test]
fn a_free_lock_costs_no_turn() {
    let mut tasks = all_started::<2, 1>(10);
    assert_eq!(tasks.lock(3, 0), Ok(Some(0)));
    assert_eq!(tasks.unlock(0), Ok(()));
    assert_eq!(tasks.lock(4, 0), Ok(Some(0)));
    assert_eq!(tasks.next_tick(), Some(10));
}

#[test]
fn two_that_wait_for_each_other() {
    let mut tasks = all_started::<2, 2>(10);
    tasks.lock(0, 0).unwrap();
    tasks.give_up(0).unwrap();
    tasks.lock(0, 1).unwrap();
    assert_eq!(tasks.lock(0, 0), Ok(Some(0)));
    assert_eq!(tasks.lock(0, 1), Ok(None));
    assert_eq!(tasks.next_tick(), None);
    assert_eq!(tasks.tick(1000), None);
}

#[test]
fn a_number_is_free_only_after_its_stack_was_left() {
    let mut tasks = all_started::<2, 0>(10);
    assert_eq!(tasks.end(0, 0), Ok(Some(1)));
    assert_eq!(tasks.start(0), Err(Error::WrongState(State::Ended)));
    assert_eq!(tasks.wake(0), Err(Error::WrongState(State::Ended)));
    assert_eq!(tasks.end(0, 0), Err(Error::WrongState(State::Ended)));
    assert_eq!(tasks.stack_left(1), Err(Error::WrongState(State::Running)));
    assert_eq!(tasks.stack_left(0), Ok(()));
    assert_eq!(tasks.stack_left(0), Err(Error::WrongState(State::Free)));
    assert_eq!(tasks.running(), Some(1));
    assert_eq!(tasks.start(0), Ok(()));
    assert_eq!(tasks.start(0), Err(Error::WrongState(State::Ready)));
    assert_eq!(tasks.tick(10), Some(0));
}

/// The number could be used again, and the new task would hold a lock it never asked for.
#[test]
fn a_task_does_not_end_with_a_lock() {
    let mut tasks = all_started::<2, 2>(10);
    tasks.lock(0, 1).unwrap();
    assert_eq!(tasks.end(0, 0), Err(Error::StillHolds(1)));
    assert_eq!(tasks.running(), Some(0));
    tasks.unlock(1).unwrap();
    assert_eq!(tasks.end(0, 0), Ok(Some(1)));
}

#[test]
fn numbers_that_do_not_exist() {
    let mut tasks = all_started::<2, 1>(10);
    assert_eq!(tasks.state(2), Err(Error::NoSuchNumber));
    assert_eq!(tasks.start(2), Err(Error::NoSuchNumber));
    assert_eq!(tasks.wake(2), Err(Error::NoSuchNumber));
    assert_eq!(tasks.end(0, 2), Err(Error::NoSuchNumber));
    assert_eq!(tasks.stack_left(2), Err(Error::NoSuchNumber));
    assert_eq!(tasks.lock(0, 1), Err(Error::NoSuchNumber));
    assert_eq!(tasks.unlock(1), Err(Error::NoSuchNumber));
}

#[test]
fn calls_of_a_running_task_while_nobody_runs() {
    let mut tasks = Tasks::<1, 1>::new(10);
    assert_eq!(tasks.next_tick(), None);
    assert_eq!(tasks.tick(0), None);
    tasks.start(0).unwrap();
    assert_eq!(tasks.give_up(0), Err(Error::NobodyRunning));
    assert_eq!(tasks.sleep(0, 5), Err(Error::NobodyRunning));
    assert_eq!(tasks.lock(0, 0), Err(Error::NobodyRunning));
    assert_eq!(tasks.unlock(0), Err(Error::NobodyRunning));
    assert_eq!(tasks.end(0, 0), Err(Error::WrongState(State::Ready)));
    assert_eq!(tasks.tick(0), Some(0));
}
