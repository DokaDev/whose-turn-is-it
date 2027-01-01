// SPDX-License-Identifier: GPL-2.0-or-later
//! The library and the slow version, side by side.

use context_switching::{Error, Tasks};

use crate::model::{Call, Model};

/// The calls so far with their times. Printed when a comparison fails.
#[derive(Default)]
pub struct History(pub Vec<(u64, Call)>);

impl Drop for History {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let first = self.0.len().saturating_sub(50);
            println!("call {}, the last ones:", self.0.len());
            for (now, call) in &self.0[first..] {
                println!("  at {now}: {call:?}");
            }
        }
    }
}

#[derive(Clone)]
pub struct Pair<const TASKS: usize, const LOCKS: usize> {
    pub library: Tasks<TASKS, LOCKS>,
    pub model: Model,
    pub now: u64,
}

impl<const TASKS: usize, const LOCKS: usize> Pair<TASKS, LOCKS> {
    pub fn new(turn: u64) -> Self {
        Self {
            library: Tasks::new(turn),
            model: Model::new(TASKS, LOCKS, turn),
            now: 0,
        }
    }

    /// Makes the call in both and compares everything that can be seen from outside.
    pub fn call(&mut self, call: Call) -> Result<(), Error> {
        let now = self.now;
        let library = &mut self.library;
        let reasons = self.model.reasons_against(call);
        let before = (!reasons.is_empty()).then(|| library.clone());

        // Who runs afterwards, for the calls that say it.
        let result = match call {
            Call::Tick => Ok(Some(library.tick(now))),
            Call::GiveUp => library.give_up(now).map(Some),
            Call::Sleep(until) => library.sleep(now, until).map(Some),
            Call::Lock(lock) => library.lock(now, lock).map(Some),
            Call::End(task) => library.end(now, task).map(Some),
            Call::Start(task) => library.start(task).map(|()| None),
            Call::Wake(task) => library.wake(task).map(|()| None),
            Call::Unlock(lock) => library.unlock(lock).map(|()| None),
            Call::StackLeft(task) => library.stack_left(task).map(|()| None),
        };

        match result {
            Ok(runs) => {
                assert_eq!(reasons, [], "{call:?} has to be refused");
                self.model.carry_out(now, call);
                if let Some(runs) = runs {
                    assert_eq!(runs, self.model.running(), "{call:?} returned another task");
                }
                self.compare();
                Ok(())
            }
            Err(error) => {
                assert!(reasons.contains(&error), "{call:?}: {error:?}, {reasons:?}");
                assert_eq!(
                    before.as_ref(),
                    Some(&*library),
                    "{call:?} changed something"
                );
                Err(error)
            }
        }
    }

    fn compare(&self) {
        for task in 0..TASKS {
            let state = self.library.state(task);
            assert_eq!(state, Ok(self.model.state(task)), "state of task {task}");
        }
        assert_eq!(self.library.running(), self.model.running());
        assert_eq!(self.library.next_tick(), self.model.next_tick());
    }
}
