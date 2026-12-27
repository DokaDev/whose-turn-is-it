// SPDX-License-Identifier: GPL-2.0-or-later
//! Decides which of several tasks has the CPU, and for how long.
//!
//! Nothing here touches the hardware, and there is no clock: the time comes in as a number, in any
//! unit. So all of it also runs in an ordinary program.
//!
//! The rules:
//! - One task runs, or none. The next one is the ready task that has waited longest.
//! - All turns are equally long, counted from when they begin. A tick at the end of a turn puts the
//!   running task behind all others. If nobody else is ready it goes on, with a new turn.
//! - A sleeping task is ready at the first tick or switch at or after its time, before the running
//!   one is put at the back. Of several, the earliest time comes first, and for equal times the one
//!   that went to sleep first.
//! - A lock is handed over in the order of asking.
//! - A refused call changes nothing.
//!
//! What the caller has to guarantee:
//! - One call at a time. In a kernel: interrupts are off during a call, and stay off until the CPU
//!   is on the stack of the task that the call returned.
//! - The task that a call returned is the one that goes on. With `None` the CPU halts, and the next
//!   interrupt calls [`Tasks::tick`].
//! - The time never goes back.
//! - After every call that takes the time, the timer is set to [`Tasks::next_tick`].
//! - [`Tasks::stack_left`] comes only when the CPU is on another stack. Nothing here can check that.
//!
//! What a call costs is given in the number of tasks. "Due" are the sleeping tasks whose time has
//! come since the last call that looked: usually none, at worst all but one.
#![no_std]
#![forbid(unsafe_code)]

mod queue;

use queue::{Queue, Slot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// No task has this number.
    Free,
    Ready,
    Running,
    /// Until this time.
    Asleep(u64),
    /// For the lock with this number.
    Waiting(usize),
    /// The CPU may still be on its stack.
    Ended,
}

/// Why a call was refused. Nothing has changed then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// There is no task or no lock with this number.
    NoSuchNumber,
    /// The call does not fit the state that the task is in.
    WrongState(State),
    /// The call is one that only a running task can make.
    NobodyRunning,
    /// The running task would wait for itself.
    AlreadyHolds,
    /// The running task does not hold the lock.
    NotHolder,
    /// The task would end with this lock, and nobody could unlock it any more.
    StillHolds(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Lock {
    holder: Option<usize>,
    waiting: Queue,
}

/// Tasks have the numbers 0 to `TASKS` - 1, locks 0 to `LOCKS` - 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tasks<const TASKS: usize, const LOCKS: usize> {
    slots: [Slot; TASKS],
    running: Option<usize>,
    ready: Queue,
    /// The first of the sleeping tasks. They are linked in the order in which they wake.
    asleep: Option<usize>,
    locks: [Lock; LOCKS],
    turn: u64,
    /// Means something only while a task is running.
    turn_ends: u64,
}

impl<const TASKS: usize, const LOCKS: usize> Tasks<TASKS, LOCKS> {
    /// No tasks, all locks free. `turn` is the length of a turn. With 0 every tick ends a turn, with
    /// `u64::MAX` none does.
    pub const fn new(turn: u64) -> Self {
        Self {
            slots: [const { Slot::FREE }; TASKS],
            running: None,
            ready: Queue::EMPTY,
            asleep: None,
            locks: [const {
                Lock {
                    holder: None,
                    waiting: Queue::EMPTY,
                }
            }; LOCKS],
            turn,
            turn_ends: 0,
        }
    }

    /// Constant.
    pub fn running(&self) -> Option<usize> {
        self.running
    }

    /// Constant.
    pub fn state(&self, task: usize) -> Result<State, Error> {
        let slot = self.slots.get(task).ok_or(Error::NoSuchNumber)?;
        Ok(slot.state)
    }

    /// When the next tick is needed: at the end of the turn, or earlier if a task wakes before that.
    /// May lie in the past. `None` if nobody runs and nobody sleeps. Constant.
    pub fn next_tick(&self) -> Option<u64> {
        let turn_ends = self.running.map(|_| self.turn_ends);
        let wakes = self.asleep.and_then(|first| self.slots[first].wakes());
        turn_ends.into_iter().chain(wakes).min()
    }

    /// A new task with a free number, behind all that are ready. It does not run before the next
    /// call that takes the time, also if nobody else does. Constant.
    pub fn start(&mut self, task: usize) -> Result<(), Error> {
        self.expect(task, State::Free)?;
        self.make_ready(task);
        Ok(())
    }

    /// Wakes who is due. Then, if the turn is over or nobody runs, the next one gets a turn, which
    /// begins now. That can be the same task again. Returns who runs.
    ///
    /// Can be called at any time. Costs as much as there are tasks due.
    #[must_use = "the CPU has to go on with this task"]
    pub fn tick(&mut self, now: u64) -> Option<usize> {
        while let Some(first) = self.asleep
            && self.slots[first].wakes_by(now)
        {
            self.asleep = self.slots[first].next;
            self.make_ready(first);
        }
        if let Some(running) = self.running {
            if now < self.turn_ends {
                return self.running;
            }
            self.make_ready(running);
        }
        self.running = self.ready.pop(&self.slots);
        if let Some(next) = self.running {
            self.slots[next].state = State::Running;
            self.turn_ends = now.saturating_add(self.turn);
        }
        self.running
    }

    /// The running task ends its turn. Returns who runs. Costs as much as `tick`.
    pub fn give_up(&mut self, now: u64) -> Result<Option<usize>, Error> {
        self.running.ok_or(Error::NobodyRunning)?;
        self.turn_ends = now;
        Ok(self.tick(now))
    }

    /// The running task sleeps. If the time has come already, it is ready again at once, behind the
    /// others. Returns who runs. Costs as much as there are tasks asleep.
    pub fn sleep(&mut self, now: u64, until: u64) -> Result<Option<usize>, Error> {
        let running = self.running.ok_or(Error::NobodyRunning)?;
        let mut before = None;
        // Also past those with the same time: they went to sleep earlier.
        while let Some(other) = *self.sleeper_after(before)
            && self.slots[other].wakes_by(until)
        {
            before = Some(other);
        }
        let after = self.sleeper_after(before).replace(running);
        self.slots[running].next = after;
        self.slots[running].state = State::Asleep(until);
        self.running = None;
        Ok(self.tick(now))
    }

    /// A sleeping task is ready before its time, behind the others. As with `start` it does not run
    /// yet. Costs as much as there are tasks asleep.
    pub fn wake(&mut self, task: usize) -> Result<(), Error> {
        let state = self.state(task)?;
        if !matches!(state, State::Asleep(_)) {
            return Err(Error::WrongState(state));
        }
        let mut before = None;
        while let Some(other) = *self.sleeper_after(before)
            && other != task
        {
            before = Some(other);
        }
        *self.sleeper_after(before) = self.slots[task].next;
        self.make_ready(task);
        Ok(())
    }

    /// The running task takes the lock and goes on, or waits for it. Once it runs again the lock is
    /// its own. Returns who runs. Costs as much as `tick`.
    ///
    /// Tasks that wait for each other's locks wait for ever. That is not noticed here.
    pub fn lock(&mut self, now: u64, lock: usize) -> Result<Option<usize>, Error> {
        let running = self.running.ok_or(Error::NobodyRunning)?;
        let wanted = self.locks.get_mut(lock).ok_or(Error::NoSuchNumber)?;
        match wanted.holder {
            None => {
                wanted.holder = Some(running);
                Ok(self.running)
            }
            Some(holder) if holder == running => Err(Error::AlreadyHolds),
            Some(_) => {
                wanted.waiting.push(&mut self.slots, running);
                self.slots[running].state = State::Waiting(lock);
                self.running = None;
                Ok(self.tick(now))
            }
        }
    }

    /// The lock goes to the one that has waited longest for it, which is then ready, behind the
    /// others. The running task goes on. Constant.
    pub fn unlock(&mut self, lock: usize) -> Result<(), Error> {
        let running = self.running.ok_or(Error::NobodyRunning)?;
        let held = self.locks.get_mut(lock).ok_or(Error::NoSuchNumber)?;
        if held.holder != Some(running) {
            return Err(Error::NotHolder);
        }
        held.holder = held.waiting.pop(&self.slots);
        if let Some(next) = held.holder {
            self.make_ready(next);
        }
        Ok(())
    }

    /// The running task ends. It says its number, so that a second call is not taken for the end of
    /// the next one. Returns who runs. Costs as much as `tick`, and looks at every lock.
    pub fn end(&mut self, now: u64, task: usize) -> Result<Option<usize>, Error> {
        self.expect(task, State::Running)?;
        if let Some(lock) = self.locks.iter().position(|l| l.holder == Some(task)) {
            return Err(Error::StillHolds(lock));
        }
        self.slots[task].state = State::Ended;
        self.running = None;
        Ok(self.tick(now))
    }

    /// The CPU is no longer on the stack of this task, which has ended. Number and stack can be used
    /// again. Constant.
    pub fn stack_left(&mut self, task: usize) -> Result<(), Error> {
        self.expect(task, State::Ended)?;
        self.slots[task].state = State::Free;
        Ok(())
    }

    fn expect(&self, task: usize, expected: State) -> Result<(), Error> {
        let state = self.state(task)?;
        if state == expected {
            Ok(())
        } else {
            Err(Error::WrongState(state))
        }
    }

    /// The task is in no list any more.
    fn make_ready(&mut self, task: usize) {
        self.slots[task].state = State::Ready;
        self.ready.push(&mut self.slots, task);
    }

    /// The link to the sleeping task after this one, or to the first.
    fn sleeper_after(&mut self, before: Option<usize>) -> &mut Option<usize> {
        match before {
            Some(task) => &mut self.slots[task].next,
            None => &mut self.asleep,
        }
    }
}
