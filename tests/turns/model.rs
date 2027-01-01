// SPDX-License-Identifier: GPL-2.0-or-later
//! The rules once more, slow and sharing no code with the library: no links between tasks, only
//! when each one came into its state, and searching.

use context_switching::{Error, State};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    Start(usize),
    Tick,
    GiveUp,
    /// Until this time.
    Sleep(u64),
    Wake(usize),
    Lock(usize),
    Unlock(usize),
    End(usize),
    StackLeft(usize),
}

#[derive(Clone)]
struct Task {
    state: State,
    /// Counts all changes of state. The smaller number was there earlier.
    since: u64,
}

#[derive(Clone)]
pub struct Model {
    tasks: Vec<Task>,
    holders: Vec<Option<usize>>,
    changes: u64,
    turn: u64,
    turn_began: u64,
}

impl Model {
    pub fn new(tasks: usize, locks: usize, turn: u64) -> Self {
        let free = Task {
            state: State::Free,
            since: 0,
        };
        Self {
            tasks: vec![free; tasks],
            holders: vec![None; locks],
            changes: 0,
            turn,
            turn_began: 0,
        }
    }

    pub fn state(&self, task: usize) -> State {
        self.tasks[task].state
    }

    /// Those in this state, the longest there first.
    fn all(&self, state: State) -> Vec<usize> {
        let mut found: Vec<usize> = (0..self.tasks.len())
            .filter(|task| self.state(*task) == state)
            .collect();
        found.sort_by_key(|task| self.tasks[*task].since);
        found
    }

    pub fn running(&self) -> Option<usize> {
        let running = self.all(State::Running);
        assert!(running.len() <= 1);
        running.first().copied()
    }

    /// Time to wake and number of each sleeping task, in the order in which they wake.
    fn sleepers(&self) -> Vec<(u64, usize)> {
        let mut sleepers = Vec::new();
        for (number, task) in self.tasks.iter().enumerate() {
            if let State::Asleep(until) = task.state {
                sleepers.push((until, number));
            }
        }
        sleepers.sort_by_key(|(until, number)| (*until, self.tasks[*number].since));
        sleepers
    }

    pub fn next_tick(&self) -> Option<u64> {
        let wakes = self.sleepers().first().map(|(until, _)| *until);
        let turn_ends = self.running().map(|_| self.turn_began + self.turn);
        match (wakes, turn_ends) {
            (Some(wakes), Some(turn_ends)) => Some(wakes.min(turn_ends)),
            (wakes, turn_ends) => wakes.or(turn_ends),
        }
    }

    /// Everything that speaks against the call. If there is more than one reason, the library may
    /// give any of them.
    pub fn reasons_against(&self, call: Call) -> Vec<Error> {
        let mut reasons = Vec::new();
        let mut must_be = |task: usize, fits: fn(State) -> bool| match self.tasks.get(task) {
            None => reasons.push(Error::NoSuchNumber),
            Some(task) if !fits(task.state) => reasons.push(Error::WrongState(task.state)),
            Some(_) => {}
        };
        match call {
            Call::Start(task) => must_be(task, |state| state == State::Free),
            Call::Wake(task) => must_be(task, |state| matches!(state, State::Asleep(_))),
            Call::End(task) => must_be(task, |state| state == State::Running),
            Call::StackLeft(task) => must_be(task, |state| state == State::Ended),
            Call::Tick | Call::GiveUp | Call::Sleep(_) | Call::Lock(_) | Call::Unlock(_) => {}
        }
        let running = self.running();
        let by_running = matches!(
            call,
            Call::GiveUp | Call::Sleep(_) | Call::Lock(_) | Call::Unlock(_)
        );
        if by_running && running.is_none() {
            reasons.push(Error::NobodyRunning);
        }
        if let Call::Lock(lock) | Call::Unlock(lock) = call {
            match self.holders.get(lock) {
                None => reasons.push(Error::NoSuchNumber),
                Some(holder) => {
                    let own = running.is_some() && *holder == running;
                    if own && call == Call::Lock(lock) {
                        reasons.push(Error::AlreadyHolds);
                    }
                    if !own && call == Call::Unlock(lock) {
                        reasons.push(Error::NotHolder);
                    }
                }
            }
        }
        if let Call::End(task) = call {
            for (lock, holder) in self.holders.iter().enumerate() {
                if *holder == Some(task) {
                    reasons.push(Error::StillHolds(lock));
                }
            }
        }
        reasons
    }

    fn set(&mut self, task: usize, state: State) {
        self.changes += 1;
        self.tasks[task] = Task {
            state,
            since: self.changes,
        };
    }

    /// Only for calls that nothing speaks against.
    pub fn carry_out(&mut self, now: u64, call: Call) {
        let running = self.running();
        match call {
            Call::Start(task) | Call::Wake(task) => self.set(task, State::Ready),
            Call::StackLeft(task) => self.set(task, State::Free),
            Call::Tick => {
                self.wake_sleepers(now);
                match running {
                    Some(task) if now - self.turn_began >= self.turn => {
                        self.set(task, State::Ready);
                        self.next(now);
                    }
                    Some(_) => {}
                    None => self.next(now),
                }
            }
            Call::GiveUp => {
                self.wake_sleepers(now);
                self.set(running.unwrap(), State::Ready);
                self.next(now);
            }
            Call::Sleep(until) => {
                self.set(running.unwrap(), State::Asleep(until));
                self.wake_sleepers(now);
                self.next(now);
            }
            Call::End(task) => {
                self.set(task, State::Ended);
                self.wake_sleepers(now);
                self.next(now);
            }
            Call::Lock(lock) if self.holders[lock].is_none() => self.holders[lock] = running,
            Call::Lock(lock) => {
                self.set(running.unwrap(), State::Waiting(lock));
                self.wake_sleepers(now);
                self.next(now);
            }
            Call::Unlock(lock) => {
                self.holders[lock] = self.all(State::Waiting(lock)).first().copied();
                if let Some(task) = self.holders[lock] {
                    self.set(task, State::Ready);
                }
            }
        }
    }

    fn wake_sleepers(&mut self, now: u64) {
        for (until, task) in self.sleepers() {
            if until <= now {
                self.set(task, State::Ready);
            }
        }
    }

    fn next(&mut self, now: u64) {
        if let Some(task) = self.all(State::Ready).first() {
            self.set(*task, State::Running);
            self.turn_began = now;
        }
    }
}
