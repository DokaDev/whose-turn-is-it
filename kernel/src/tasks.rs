// SPDX-License-Identifier: GPL-2.0-or-later
//! The tasks: whose turn it is comes from the library, this makes the CPU follow.
//!
//! What called `run` keeps the main stack. It has the CPU while no task is ready.

use core::array;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use whose_turn_is_it::{Error, State, Tasks};

use crate::cpu::{self, InterruptsOff, Shared};
use crate::stacks::{Stack, TASKS};
use crate::switch::{first, switch};

const LOCKS: usize = 1;

type Queue = Tasks<TASKS, LOCKS>;

/// What a task does, and a number for it. The task ends when it returns.
type Work = (fn(u64), u64);

struct Now {
    queue: Queue,
    work: [Option<Work>; TASKS],
    /// Has ended. The CPU was on its stack when this was written.
    ended: Option<usize>,
}

/// No turn ends by itself.
const ENDLESS: u64 = u64::MAX;

static NOW: Shared<Now> = Shared::new(Now {
    queue: Tasks::new(ENDLESS),
    work: [None; TASKS],
    ended: None,
});

/// Where each task goes on, then where the main stack does.
static STACK_POINTERS: [AtomicU64; TASKS + 1] = [const { AtomicU64::new(0) }; TASKS + 1];

impl Now {
    /// Called on the stack of a task that is running, or on the main stack. So the CPU has left the
    /// stack of the one that ended.
    fn stack_was_left(&mut self) {
        if let Some(task) = self.ended.take() {
            self.queue.stack_left(task).expect("a task that ended");
        }
    }
}

/// Starts a task with this number, behind all that are ready. The number must be free.
pub fn start(task: usize, work: fn(u64), argument: u64) -> Result<(), Error> {
    let _off = InterruptsOff::new();
    let mut now = NOW.borrow();
    now.stack_was_left();
    now.queue.start(task)?;
    now.work[task] = Some((work, argument));
    // SAFETY: the number was free, so the CPU has left the stack for good.
    let stack_pointer = unsafe { first(Stack::Task(task), first_turn) };
    STACK_POINTERS[task].store(stack_pointer, Relaxed);
    Ok(())
}

/// Where a new task begins, with interrupts off.
extern "C" fn first_turn() -> ! {
    let (task, (work, argument)) = {
        let mut now = NOW.borrow();
        now.stack_was_left();
        let task = now.queue.running().expect("a task that runs");
        (task, now.work[task].take().expect("work for a new task"))
    };
    work(argument);
    change(|queue, time| queue.end(time, task));
    unreachable!("a task that ended has the CPU")
}

/// The task that is running, or `None` on the main stack.
pub fn running() -> Option<usize> {
    let _off = InterruptsOff::new();
    NOW.borrow().queue.running()
}

pub fn give_up() {
    change(|queue, time| queue.give_up(time));
}

/// Goes on with the tasks until all have ended.
pub fn run() {
    loop {
        change(|queue, time| Ok(queue.tick(time)));
        let _off = InterruptsOff::new();
        let mut now = NOW.borrow();
        now.stack_was_left();
        if (0..TASKS).all(|task| now.queue.state(task) == Ok(State::Free)) {
            return;
        }
    }
}

/// Makes one call to the library and gives the CPU to the task it returns. Comes back when the
/// caller has its next turn.
fn change(call: impl FnOnce(&mut Queue, u64) -> Result<Option<usize>, Error>) {
    let _off = InterruptsOff::new();
    let (from, to) = {
        let mut now = NOW.borrow();
        now.stack_was_left();
        let from = now.queue.running();
        let to = call(&mut now.queue, cpu::now()).expect("a call that fits");
        if let Some(from) = from
            && now.queue.state(from) == Ok(State::Ended)
        {
            now.ended = Some(from);
        }
        (from, to)
    };
    if from != to {
        let [from, to] = [from, to].map(|task| &STACK_POINTERS[task.unwrap_or(TASKS)]);
        // SAFETY: the library returns a task that waits in `switch` or is new, and `None` only if
        // there is the main stack, which called `run`. Interrupts are off.
        unsafe { switch(from.as_ptr(), to.load(Relaxed)) };
    }
}

/// The states of all tasks, for the report.
pub fn states() -> [State; TASKS] {
    let _off = InterruptsOff::new();
    let now = NOW.borrow();
    array::from_fn(|task| now.queue.state(task).expect("a number of a task"))
}
