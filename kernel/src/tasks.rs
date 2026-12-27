// SPDX-License-Identifier: GPL-2.0-or-later
//! The tasks: whose turn it is comes from the library, this makes the CPU follow.
//!
//! What called `run` keeps the main stack. It has the CPU while no task is ready, and halts it.

use core::array;
use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use whose_turn_is_it::{Error, State, Tasks};

use crate::cpu::{self, InterruptsOff, Shared};
use crate::exceptions::set_handler;
use crate::stacks::{Stack, TASKS};
use crate::switch::{self, first, first_frame};
use crate::timer;
use crate::vectors::{self, Saved};

const LOCKS: usize = 1;

type Queue = Tasks<TASKS, LOCKS>;

/// What a task does, and a number for it. The task ends when it returns.
type Work = (fn(u64), u64);

/// How a task loses the CPU, beside calling for a switch.
#[derive(Clone, Copy, PartialEq)]
pub enum Way {
    GivingUp,
    /// Where it looks at the mark of the timer.
    Asked,
    /// Anywhere. The interrupt returns with the frame of another task.
    CutOffOtherFrame,
    /// Anywhere. The interrupt calls the same switch as a task that gives up.
    CutOffSwitchInside,
}

impl Way {
    pub const ALL: [Way; 4] = [
        Way::GivingUp,
        Way::Asked,
        Way::CutOffOtherFrame,
        Way::CutOffSwitchInside,
    ];

    pub fn cuts_off(self) -> bool {
        matches!(self, Way::CutOffOtherFrame | Way::CutOffSwitchInside)
    }
}

impl fmt::Display for Way {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Way::GivingUp => "giving_up",
            Way::Asked => "asked",
            Way::CutOffOtherFrame => "cut_off_other_frame",
            Way::CutOffSwitchInside => "cut_off_switch_inside",
        })
    }
}

/// What `run` returns.
pub struct Ran {
    pub end: End,
    /// How often a task was cut off for another one.
    pub cuts: u64,
    /// How often the CPU was halted because no task was ready.
    pub halts: u64,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum End {
    AllEnded,
    /// The time was over. The tasks were left where they were and are gone.
    Limit,
}

struct Now {
    way: Way,
    queue: Queue,
    work: [Option<Work>; TASKS],
    /// Has ended. The CPU was on its stack when this was written.
    ended: Option<usize>,
    /// When `run` ends, whatever the tasks do.
    limit: u64,
    limit_reached: bool,
    /// What the timer is set to, if it has not come yet.
    timer: Option<u64>,
    /// How often each task got the CPU.
    turns: [u64; TASKS],
    cuts: u64,
    halts: u64,
    vectors: Saved,
    uses_vectors: [bool; TASKS],
}

impl Now {
    const fn new(way: Way, turn: u64) -> Self {
        Now {
            way,
            queue: Tasks::new(turn),
            work: [None; TASKS],
            ended: None,
            limit: u64::MAX,
            limit_reached: false,
            timer: None,
            turns: [0; TASKS],
            cuts: 0,
            halts: 0,
            vectors: Saved::Never,
            uses_vectors: [false; TASKS],
        }
    }

    /// Called on the stack of a task that is running, or on the main stack. So the CPU has left the
    /// stack of the one that ended.
    fn stack_was_left(&mut self) {
        if let Some(task) = self.ended.take() {
            self.queue.stack_left(task).expect("a task that ended");
        }
    }

    /// Setting the timer leaves the virtual machine, so not again for the same time.
    fn set_timer(&mut self) {
        let next = self.queue.next_tick().unwrap_or(u64::MAX).min(self.limit);
        if self.timer != Some(next) {
            timer::set(next);
            self.timer = Some(next);
        }
    }

    fn saves_vectors(&self, owner: usize) -> bool {
        match self.vectors {
            Saved::Never => false,
            Saved::ForUsers => owner != MAIN && self.uses_vectors[owner],
            Saved::Always => true,
        }
    }

    /// What all forms do before the stack changes. Returns where the stack pointer has to be kept and
    /// the one to go on with.
    fn hand_over(&mut self, from: usize, to: usize) -> (*mut u64, u64) {
        if to != MAIN {
            self.turns[to] += 1;
        }
        if self.saves_vectors(from) {
            vectors::save(from);
        }
        if self.saves_vectors(to) {
            vectors::load(to);
        }
        (
            STACK_POINTERS[from].as_ptr(),
            STACK_POINTERS[to].load(Relaxed),
        )
    }
}

static NOW: Shared<Now> = Shared::new(Now::new(Way::GivingUp, 0));

/// The timer came in the way "asked", and the task has not looked yet.
static MARK: AtomicBool = AtomicBool::new(false);

/// Where each task goes on, then where the main stack does.
static STACK_POINTERS: [AtomicU64; TASKS + 1] = [const { AtomicU64::new(0) }; TASKS + 1];

/// The number of the main stack in it.
const MAIN: usize = TASKS;

/// Before the first `start`. With `GivingUp` a turn has no end, and the timer only wakes tasks.
pub fn begin(way: Way, turn: u64) {
    let _off = InterruptsOff::new();
    let turn = if way == Way::GivingUp { u64::MAX } else { turn };
    let entry = match way {
        Way::CutOffOtherFrame => switch::timer_other_frame,
        _ => switch::timer_switch_inside,
    };
    set_handler(timer::TIMER, entry);
    set_handler(switch::SWITCH_FRAME, switch::switch_frame_entry);
    MARK.store(false, Relaxed);
    *NOW.borrow() = Now::new(way, turn);
}

/// After `begin`. Without it they are never saved.
pub fn save_vectors(saved: Saved) {
    let _off = InterruptsOff::new();
    NOW.borrow().vectors = saved;
}

/// The task with this number uses vector registers.
pub fn uses_vectors(task: usize) {
    let _off = InterruptsOff::new();
    NOW.borrow().uses_vectors[task] = true;
}

/// Starts a task with this number, behind all that are ready. The number must be free.
pub fn start(task: usize, work: fn(u64), argument: u64) -> Result<(), Error> {
    let _off = InterruptsOff::new();
    let mut now = NOW.borrow();
    now.stack_was_left();
    now.queue.start(task)?;
    now.work[task] = Some((work, argument));
    let make = match now.way {
        Way::CutOffOtherFrame => first_frame,
        _ => first,
    };
    // SAFETY: the number was free, so the CPU has left the stack for good.
    let stack_pointer = unsafe { make(Stack::Task(task), first_turn) };
    STACK_POINTERS[task].store(stack_pointer, Relaxed);
    vectors::reset(task);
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
    cpu::interrupts_on();
    work(argument);
    change(|queue, time| queue.end(time, task));
    unreachable!("a task that ended has the CPU")
}

/// The number of the task that calls this.
pub fn running() -> usize {
    let _off = InterruptsOff::new();
    let running = NOW.borrow().queue.running();
    running.expect("called by a task")
}

/// How often the task that calls this got the CPU.
pub fn turns() -> u64 {
    let _off = InterruptsOff::new();
    let now = NOW.borrow();
    now.turns[now.queue.running().expect("called by a task")]
}

pub fn give_up() {
    change(|queue, time| queue.give_up(time));
}

/// Gives up if the timer left a mark.
pub fn look() {
    if MARK.load(Relaxed) {
        change(|queue, time| Ok(queue.tick(time)));
    }
}

pub fn sleep_until(until: u64) {
    change(|queue, time| queue.sleep(time, until));
}

/// Goes on with the tasks until all have ended or the time is over. Called on the main stack.
pub fn run(limit: u64) -> Ran {
    let _off = InterruptsOff::new();
    NOW.borrow().limit = cpu::now().saturating_add(limit);
    loop {
        change(|queue, time| Ok(queue.tick(time)));
        // Nobody is ready. From this check to the halt interrupts are off.
        let mut now = NOW.borrow();
        now.stack_was_left();
        let end = if now.limit_reached || cpu::now() >= now.limit {
            End::Limit
        } else if (0..TASKS).all(|task| now.queue.state(task) == Ok(State::Free)) {
            End::AllEnded
        } else {
            now.halts += 1;
            drop(now);
            cpu::halt_until_interrupt();
            continue;
        };
        return Ran {
            end,
            cuts: now.cuts,
            halts: now.halts,
        };
    }
}

/// Makes one call to the library and gives the CPU to the task it returns. Comes back when the
/// caller has its next turn.
fn change(call: impl FnOnce(&mut Queue, u64) -> Result<Option<usize>, Error>) {
    let _off = InterruptsOff::new();
    let (way, (save, load)) = {
        let mut now = NOW.borrow();
        now.stack_was_left();
        let from = now.queue.running();
        MARK.store(false, Relaxed);
        let to = call(&mut now.queue, cpu::now()).expect("a call that fits");
        if let Some(from) = from
            && now.queue.state(from) == Ok(State::Ended)
        {
            now.ended = Some(from);
        }
        now.set_timer();
        if from == to {
            return;
        }
        let pointers = now.hand_over(from.unwrap_or(MAIN), to.unwrap_or(MAIN));
        (now.way, pointers)
    };
    // SAFETY: the library returns a task that waits in the same function, was cut off in the form
    // that goes with it, or is new. It returns `None` only if there is the main stack, which called
    // `run`. Interrupts are off.
    unsafe {
        match way {
            Way::CutOffOtherFrame => switch::switch_frame(save, load),
            _ => switch::switch(save, load),
        }
    }
}

/// The interrupt of the timer. If the CPU goes to somebody else, returns what `hand_over` does.
fn tick() -> Option<(*mut u64, u64)> {
    // Before the switch: the next task runs outside of this interrupt.
    timer::end_of_interrupt();
    let mut now = NOW.borrow();
    now.timer = None;
    // On the main stack `run` looks again after its halt.
    let from = now.queue.running()?;
    now.stack_was_left();
    let time = cpu::now();
    if time >= now.limit {
        now.limit_reached = true;
        return Some(now.hand_over(from, MAIN));
    }
    if now.way == Way::Asked && now.queue.next_tick().is_some_and(|next| next <= time) {
        MARK.store(true, Relaxed);
        // The next one is set when the task has looked. Until then only the limit counts.
        let limit = now.limit;
        timer::set(limit);
        now.timer = Some(limit);
        return None;
    }
    let to = if now.way == Way::Asked {
        from
    } else {
        now.queue.tick(time).expect("at least the one that ran")
    };
    now.set_timer();
    if from == to {
        return None;
    }
    now.cuts += 1;
    Some(now.hand_over(from, to))
}

pub extern "C" fn tick_switch_inside() {
    if let Some((save, load)) = tick() {
        // SAFETY: as in `change`.
        unsafe { switch::switch(save, load) };
    }
}

pub extern "C" fn tick_other_frame(frame: u64) -> u64 {
    match tick() {
        None => frame,
        Some((save, load)) => {
            // SAFETY: the place for the stack pointer of the task that was cut off.
            unsafe { save.write(frame) };
            load
        }
    }
}

/// The states of all tasks.
pub fn states() -> [State; TASKS] {
    let _off = InterruptsOff::new();
    let now = NOW.borrow();
    array::from_fn(|task| now.queue.state(task).expect("a number of a task"))
}
