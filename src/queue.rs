// SPDX-License-Identifier: GPL-2.0-or-later
//! First in, first out. The links are in the slots of the tasks: a task is in one list at most.

use crate::State;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub state: State,
    /// Means something only while the task is in a list.
    pub next: Option<usize>,
}

impl Slot {
    pub const FREE: Self = Self {
        state: State::Free,
        next: None,
    };

    pub fn wakes(&self) -> Option<u64> {
        match self.state {
            State::Asleep(until) => Some(until),
            _ => None,
        }
    }

    pub fn wakes_by(&self, time: u64) -> bool {
        self.wakes().is_some_and(|until| until <= time)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Queue {
    first: Option<usize>,
    /// Means something only while there is a first one.
    last: usize,
}

impl Queue {
    pub const EMPTY: Self = Self {
        first: None,
        last: 0,
    };

    pub fn push(&mut self, slots: &mut [Slot], task: usize) {
        slots[task].next = None;
        match self.first {
            Some(_) => slots[self.last].next = Some(task),
            None => self.first = Some(task),
        }
        self.last = task;
    }

    pub fn pop(&mut self, slots: &[Slot]) -> Option<usize> {
        let first = self.first?;
        self.first = slots[first].next;
        Some(first)
    }
}
