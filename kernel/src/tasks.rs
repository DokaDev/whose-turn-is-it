// SPDX-License-Identifier: GPL-2.0-or-later
//! The tasks: whose turn it is comes from the library, this makes the CPU follow.
//!
//! What called `run` keeps the main stack. It has the CPU while no task is ready, and halts it.

use core::array;
use core::fmt;
use core::mem;
use core::ops::Range;
use core::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{Relaxed, SeqCst},
    compiler_fence,
};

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
    /// Where it looks at the mark. If it has not done so by the next tick, anywhere, as before.
    AskedFirst,
}

impl Way {
    /// Those of which every try has something to say.
    pub const ALL: [Way; 4] = [
        Way::GivingUp,
        Way::Asked,
        Way::CutOffOtherFrame,
        Way::CutOffSwitchInside,
    ];

    pub fn cuts_off(self) -> bool {
        !matches!(self, Way::GivingUp | Way::Asked)
    }
}

impl fmt::Display for Way {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Way::GivingUp => "giving_up",
            Way::Asked => "asked",
            Way::CutOffOtherFrame => "cut_off_other_frame",
            Way::CutOffSwitchInside => "cut_off_switch_inside",
            Way::AskedFirst => "asked_first",
        })
    }
}

/// What `run` returns.
pub struct Ran {
    pub end: End,
    pub counts: Counts,
}

/// Since `begin`.
#[derive(Clone, Copy)]
pub struct Counts {
    /// Interrupts of the timer.
    pub ticks: u64,
    /// How often a task was cut off for another one.
    pub cuts: u64,
    /// How often the CPU was halted because no task was ready.
    pub halts: u64,
    /// How often each task got the CPU, and for how long it had it.
    pub turns: [u64; TASKS],
    pub used: [u64; TASKS],
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum End {
    AllEnded,
    /// The time was over. The tasks were left where they were and are gone.
    Limit,
    /// The same after an exception that was expected.
    Exception,
}

struct Now {
    way: Way,
    queue: Queue,
    work: [Option<Work>; TASKS],
    /// Has ended. The CPU was on its stack when this was written.
    ended: Option<usize>,
    /// When `run` ends, whatever the tasks do.
    limit: u64,
    /// Set before the CPU leaves a task for the main stack for good.
    end: Option<End>,
    /// What the timer is set to, if it has not come yet.
    timer: Option<u64>,
    counts: Counts,
    /// When the CPU last went from one to another.
    since: u64,
    /// What `run` does when no task is ready, with interrupts off.
    halt: fn(),
    /// As `begin` got it.
    turn: u64,
    /// A task that is cut off in this code goes on at its start.
    starts_again: Range<u64>,
    /// Called at each interrupt of the timer, before anything else is looked at, with the address of
    /// the instruction before which it came.
    at_tick: Option<fn(u64)>,
    /// The timer is only set to the limit.
    no_ticks: bool,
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
            end: None,
            timer: None,
            counts: Counts {
                ticks: 0,
                cuts: 0,
                halts: 0,
                turns: [0; TASKS],
                used: [0; TASKS],
            },
            since: 0,
            halt: cpu::halt_until_interrupt,
            turn,
            starts_again: 0..0,
            at_tick: None,
            no_ticks: false,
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
        let next = match self.queue.next_tick() {
            Some(next) if !self.no_ticks => next.min(self.limit),
            _ => self.limit,
        };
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
    fn hand_over(&mut self, time: u64, from: usize, to: usize) -> (*mut u64, u64) {
        if from != MAIN {
            self.counts.used[from] += time - self.since;
        }
        self.since = time;
        if to != MAIN {
            self.counts.turns[to] += 1;
        }
        let all = self.way.cuts_off();
        if self.saves_vectors(from) {
            if all {
                vectors::save(from);
            } else {
                vectors::save_control(from);
            }
        }
        if self.saves_vectors(to) {
            if all {
                vectors::load(to);
            } else {
                vectors::load_control(to);
            }
        }
        (
            STACK_POINTERS[from].as_ptr(),
            STACK_POINTERS[to].load(Relaxed),
        )
    }
}

static NOW: Shared<Now> = Shared::new(Now::new(Way::GivingUp, 0));

/// The timer came in the way "asked" and the task has not looked yet, or while switching was held back.
static MARK: AtomicBool = AtomicBool::new(false);

/// How many `HeldBack` there are. Not 0: the timer only leaves a mark.
static HELD_BACK: AtomicU64 = AtomicU64::new(0);

/// No other task gets the CPU while this lives. Interrupts stay on. The turn is over when it is
/// dropped, if the timer came in between.
pub struct HeldBack(());

impl HeldBack {
    pub fn new() -> Self {
        // Not one step, but whoever cuts in between leaves the count as it was.
        HELD_BACK.store(HELD_BACK.load(Relaxed) + 1, Relaxed);
        compiler_fence(SeqCst);
        HeldBack(())
    }

    /// The wrong order, for a try. A mark that is left after the look at it stays until the next tick.
    pub fn end_looking_first(self) {
        let mark = MARK.load(Relaxed);
        compiler_fence(SeqCst);
        HELD_BACK.store(HELD_BACK.load(Relaxed) - 1, Relaxed);
        if mark && HELD_BACK.load(Relaxed) == 0 {
            look();
        }
        mem::forget(self);
    }
}

impl Drop for HeldBack {
    fn drop(&mut self) {
        compiler_fence(SeqCst);
        HELD_BACK.store(HELD_BACK.load(Relaxed) - 1, Relaxed);
        if HELD_BACK.load(Relaxed) == 0 {
            look();
        }
    }
}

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
    HELD_BACK.store(0, Relaxed);
    *NOW.borrow() = Now::new(way, turn);
}

/// After `begin`. Without it they are never saved.
pub fn save_vectors(saved: Saved) {
    let _off = InterruptsOff::new();
    NOW.borrow().vectors = saved;
}

/// After `begin`. Runs instead of halting when no task is ready.
pub fn halt_with(halt: fn()) {
    let _off = InterruptsOff::new();
    NOW.borrow().halt = halt;
}

/// After `begin`. Runs at each interrupt of the timer.
pub fn at_tick(work: fn(u64)) {
    let _off = InterruptsOff::new();
    NOW.borrow().at_tick = Some(work);
}

/// After `begin`. A task that is cut off before any instruction of this code but the first goes on at
/// the first one.
pub fn start_again_in(code: Range<u64>) {
    let _off = InterruptsOff::new();
    NOW.borrow().starts_again = code;
}

/// After `begin`. The timer does not come at the end of a turn. Somebody else sends its interrupt.
pub fn no_ticks() {
    let _off = InterruptsOff::new();
    NOW.borrow().no_ticks = true;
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
    assert!(
        !Stack::Task(task).range().contains(&cpu::stack_pointer()),
        "the CPU is on the stack of the new task"
    );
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

/// With the turn that is not over yet.
pub fn counts() -> Counts {
    let _off = InterruptsOff::new();
    let now = NOW.borrow();
    let mut counts = now.counts;
    if let Some(running) = now.queue.running() {
        counts.used[running] += cpu::now() - now.since;
    }
    counts
}

pub fn give_up() {
    change(|queue, time| queue.give_up(time));
}

/// Waits without having turns until the lock is free, and takes it.
pub fn lock(lock: usize) {
    change(|queue, time| queue.lock(time, lock));
}

/// The lock goes to the one that has waited longest. The caller goes on.
pub fn unlock(lock: usize) {
    let _off = InterruptsOff::new();
    let unlocked = NOW.borrow().queue.unlock(lock);
    unlocked.expect("a lock that the caller holds");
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
        let end = if let Some(end) = now.end {
            end
        } else if cpu::now() >= now.limit {
            End::Limit
        } else if (0..TASKS).all(|task| now.queue.state(task) == Ok(State::Free)) {
            End::AllEnded
        } else {
            now.counts.halts += 1;
            let halt = now.halt;
            drop(now);
            halt();
            continue;
        };
        return Ran {
            end,
            counts: now.counts,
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
        let time = cpu::now();
        let to = call(&mut now.queue, time).expect("a call that fits");
        if let Some(from) = from
            && now.queue.state(from) == Ok(State::Ended)
        {
            now.ended = Some(from);
        }
        now.set_timer();
        if from == to {
            return;
        }
        assert!(HELD_BACK.load(Relaxed) == 0, "a switch that is held back");
        let pointers = now.hand_over(time, from.unwrap_or(MAIN), to.unwrap_or(MAIN));
        (now.way, pointers)
    };
    // SAFETY: the library returns a task that waits in the same function, was cut off in the form
    // that goes with it, or is new. It returns `None` only if there is the main stack, which called
    // `run`. Interrupts are off.
    unsafe { switch_in(way, save, load) };
}

/// The interrupt of the timer, with the address where the task goes on. If the CPU goes to somebody
/// else, returns what `hand_over` does.
fn tick(address: &mut u64) -> Option<(*mut u64, u64)> {
    // Before the switch: the next task runs outside of this interrupt.
    timer::end_of_interrupt();
    let at_tick = NOW.borrow().at_tick;
    if let Some(work) = at_tick {
        work(*address);
    }
    let mut now = NOW.borrow();
    now.counts.ticks += 1;
    now.timer = None;
    // On the main stack `run` looks again after its halt.
    let from = now.queue.running()?;
    now.stack_was_left();
    let time = cpu::now();
    if time >= now.limit {
        now.end = Some(End::Limit);
        return Some(now.hand_over(time, from, MAIN));
    }
    let asks = match now.way {
        Way::Asked => true,
        Way::AskedFirst => !MARK.load(Relaxed),
        _ => false,
    };
    let only_marks = asks || HELD_BACK.load(Relaxed) != 0;
    if only_marks && now.queue.next_tick().is_some_and(|next| next <= time) {
        MARK.store(true, Relaxed);
        // If the task has not looked by then, it is cut off or the mark is set once more.
        let next = if now.no_ticks {
            now.limit
        } else {
            time.saturating_add(now.turn).min(now.limit)
        };
        timer::set(next);
        now.timer = Some(next);
        return None;
    }
    let to = if only_marks {
        from
    } else {
        MARK.store(false, Relaxed);
        now.queue.tick(time).expect("at least the one that ran")
    };
    now.set_timer();
    if from == to {
        return None;
    }
    now.counts.cuts += 1;
    if now.starts_again.contains(address) {
        *address = now.starts_again.start;
    }
    Some(now.hand_over(time, from, to))
}

pub extern "C" fn tick_switch_inside(address: &mut u64) {
    if let Some((save, load)) = tick(address) {
        // SAFETY: as in `change`.
        unsafe { switch::switch(save, load) };
    }
}

pub extern "C" fn tick_other_frame(frame: u64, address: &mut u64) -> u64 {
    match tick(address) {
        None => frame,
        Some((save, load)) => {
            // SAFETY: the place for the stack pointer of the task that was cut off.
            unsafe { save.write(frame) };
            load
        }
    }
}

/// Leaves the running task where it is, and `run` returns. For the handler of an exception.
pub fn abandon() -> ! {
    let (way, (save, load)) = {
        let mut now = NOW.borrow();
        now.end = Some(End::Exception);
        let from = now.queue.running().expect("a task that runs");
        (now.way, now.hand_over(cpu::now(), from, MAIN))
    };
    // SAFETY: the main stack waits in `run`. Nobody goes on with what is saved here.
    unsafe { switch_in(way, save, load) };
    unreachable!("a task that was abandoned goes on")
}

/// # Safety
/// As for `switch`. The other one lost the CPU in the same way.
unsafe fn switch_in(way: Way, save: *mut u64, load: u64) {
    // SAFETY: the caller answers for it.
    unsafe {
        match way {
            Way::CutOffOtherFrame => switch::switch_frame(save, load),
            _ => switch::switch(save, load),
        }
    }
}

/// The states of all tasks.
pub fn states() -> [State; TASKS] {
    let _off = InterruptsOff::new();
    let now = NOW.borrow();
    array::from_fn(|task| now.queue.state(task).expect("a number of a task"))
}
