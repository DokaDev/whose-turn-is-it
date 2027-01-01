// SPDX-License-Identifier: GPL-2.0-or-later
//! One switch: between two stacks and nothing else, and as a task gives up.
//!
//! The bare forms go back and forth between the main stack and the one of task 0, with interrupts off.
//! Both sides run the same function, as tasks do that all switch in the same place of the kernel. Then
//! the CPU guesses right where `ret` goes. With `place=other` they do not, and it guesses wrong.

use core::arch::{asm, naked_asm};
use core::fmt;
use core::hint::black_box;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};

use context_switching::Tasks;

use crate::exceptions::set_handler;
use crate::known;
use crate::stacks::{Stack, TASKS};
use crate::switch::{
    self, SWITCH_FRAME, first, first_frame, pop_all_and_return, push_all, switch_frame,
};
use crate::tasks::{self, Way};
use crate::timer;
use crate::vectors::Saved;

use super::{
    MILLION, Rows, TRIES, Times, fill, prepare, record, time_million, time_stamp, wanted_with_warm,
    with_warm,
};

/// Switches in one try. It takes so long that the steps of the counter do not matter, and so short
/// that few tries are hit by an interrupt of the real machine.
const AT_ONCE: u64 = 200;

/// Vectors of the forms that the kernel itself does not have.
const SWITCH_INSIDE: u64 = 0x42;
const SWITCH_INSIDE_CONTROL: u64 = 0x43;
const FRAME_CONTROL: u64 = 0x44;
const NOTHING: u64 = 0x45;

/// Where the main stack goes on, then where the other one does.
static SIDES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// How often each side has switched away, since its loop began.
static SWITCHED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// The address, for the check that both sides are in the same place.
static MAIN_GOES_ON_AT: AtomicU64 = AtomicU64::new(0);
/// Of the switch that is timed alone.
static START: AtomicU64 = AtomicU64::new(0);
static NUMBER: AtomicUsize = AtomicUsize::new(0);
static DONE: AtomicBool = AtomicBool::new(false);
/// For the tasks that give up: whether each does it from a place of its own, and where that was.
static OWN_PLACES: AtomicBool = AtomicBool::new(false);
static PLACES: [AtomicU64; TASKS] = [const { AtomicU64::new(0) }; TASKS];

pub fn all(rows: &mut Rows) {
    set_handler(SWITCH_FRAME, switch::switch_frame_entry);
    set_handler(SWITCH_INSIDE, switch_inside_entry);
    set_handler(SWITCH_INSIDE_CONTROL, switch_inside_control_entry);
    set_handler(FRAME_CONTROL, frame_control_entry);
    set_handler(NOTHING, nothing_entry);

    // What `same values` in the rows says.
    let before = known::read_control();
    rows.check(
        format_args!("control_words"),
        "at the start",
        before,
        known::control(0),
    );
    both::<Bare>(rows, "");
    other_place(rows);
    both::<BareControl>(rows, "");
    interrupt_alone(rows);
    both::<OtherFrame>(rows, "");
    both::<OtherFrameControl>(rows, "");
    both::<SwitchInside>(rows, "");
    both::<SwitchInsideControl>(rows, "");
    let after = known::read_control();
    rows.check(
        format_args!("control_words"),
        "at the end",
        after,
        known::control(0),
    );
    library_alone(rows);
    for given_up in &GIVEN_UP {
        as_a_task(rows, given_up);
    }
}

/// A way from one stack to the other.
pub trait Form {
    /// Words on the stack of a side that waits, below its return address: registers, for a software
    /// interrupt what the CPU pushes and one word so that this is aligned, and the call inside.
    const DEPTH: u64;
    const NAME: &str;
    const WHAT: &str;
    /// Fills the stack for the first switch to it.
    ///
    /// # Safety
    /// As for `switch::first`.
    unsafe fn first(stack: Stack, entry: extern "C" fn() -> !) -> u64;
    /// # Safety
    /// As for `switch::switch`, with `first` of the same form.
    unsafe fn go(save: *mut u64, load: u64);
}

macro_rules! form {
    ($form:ident, $go:path, $first:expr, $depth:expr, $name:literal, $what:literal) => {
        struct $form;
        impl Form for $form {
            const DEPTH: u64 = $depth;
            const NAME: &str = $name;
            const WHAT: &str = $what;
            unsafe fn first(stack: Stack, entry: extern "C" fn() -> !) -> u64 {
                // SAFETY: the caller answers for it.
                unsafe { $first(stack, entry) }
            }
            #[inline(always)]
            unsafe fn go(save: *mut u64, load: u64) {
                // SAFETY: the caller answers for it.
                unsafe { $go(save, load) }
            }
        }
    };
}

form!(
    Bare,
    switch::switch,
    first,
    6,
    "bare",
    "a number written, call, 6 registers and the stack pointer, ret"
);
form!(
    BareControl,
    switch_control,
    first_control,
    7,
    "bare_control_words",
    "as bare, and mxcsr and the x87 control word saved and loaded, same values"
);
form!(
    OtherFrame,
    switch_frame,
    first_frame,
    15 + 5 + 1,
    "other_frame",
    "a number written, call, int, 15 registers and the stack pointer, iretq, ret"
);
form!(
    OtherFrameControl,
    switch_frame_control,
    first_frame_control,
    1 + 15 + 5 + 1,
    "other_frame_control_words",
    "as other_frame, and both control words"
);
form!(
    SwitchInside,
    switch_inside,
    first,
    6 + 1 + 9 + 5 + 1,
    "switch_inside",
    "a number written, call, int, 9 registers, the bare switch, iretq, ret"
);
form!(
    SwitchInsideControl,
    switch_inside_control,
    first_control,
    7 + 1 + 9 + 5 + 1,
    "switch_inside_control_words",
    "as switch_inside, with bare_control_words in it"
);

pub(super) use form;

macro_rules! save_control_words {
    () => {
        "sub rsp, 8
        stmxcsr [rsp]
        fnstcw [rsp + 4]"
    };
}

macro_rules! load_control_words {
    () => {
        "ldmxcsr [rsp]
        fldcw [rsp + 4]
        add rsp, 8"
    };
}

/// `switch::switch` with the control words.
#[unsafe(naked)]
unsafe extern "C" fn switch_control(save: *mut u64, load: u64) {
    naked_asm!(
        "push rbx",
        "push rbp",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        save_control_words!(),
        "mov [rdi], rsp",
        "mov rsp, rsi",
        load_control_words!(),
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbp",
        "pop rbx",
        "ret",
    )
}

/// `switch::switch_frame_entry` with the control words.
#[unsafe(naked)]
extern "C" fn frame_control_entry() {
    naked_asm!(
        push_all!(),
        save_control_words!(),
        "mov [rdi], rsp",
        "mov rsp, rsi",
        load_control_words!(),
        pop_all_and_return!(),
    )
}

macro_rules! switch_inside_entry {
    ($name:ident, $switch:path) => {
        /// `switch::timer_switch_inside` without the timer. `rdi` and `rsi` go on to the switch.
        #[unsafe(naked)]
        extern "C" fn $name() {
            naked_asm!(
                "push rax", "push rcx", "push rdx", "push rsi", "push rdi",
                "push r8", "push r9", "push r10", "push r11",
                "cld",
                "call {switch}",
                "pop r11", "pop r10", "pop r9", "pop r8",
                "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rax",
                "iretq",
                switch = sym $switch,
            )
        }
    };
}
switch_inside_entry!(switch_inside_entry, switch::switch);
switch_inside_entry!(switch_inside_control_entry, switch_control);

#[unsafe(naked)]
extern "C" fn nothing_entry() {
    naked_asm!("iretq")
}

macro_rules! by_interrupt {
    ($name:ident, $vector:expr) => {
        #[unsafe(naked)]
        unsafe extern "C" fn $name(save: *mut u64, load: u64) {
            naked_asm!("int {}", "ret", const $vector)
        }
    };
}
by_interrupt!(switch_frame_control, FRAME_CONTROL);
by_interrupt!(switch_inside, SWITCH_INSIDE);
by_interrupt!(switch_inside_control, SWITCH_INSIDE_CONTROL);
by_interrupt!(interrupt, NOTHING);

/// # Safety
/// As for `switch::first`.
unsafe fn first_control(stack: Stack, entry: extern "C" fn() -> !) -> u64 {
    // SAFETY: the caller answers for it.
    with_control_words(unsafe { first(stack, entry) })
}

/// # Safety
/// As for `switch::first_frame`.
unsafe fn first_frame_control(stack: Stack, entry: extern "C" fn() -> !) -> u64 {
    // SAFETY: the caller answers for it.
    with_control_words(unsafe { first_frame(stack, entry) })
}

fn with_control_words(stack_pointer: u64) -> u64 {
    let place = stack_pointer - 8;
    // SAFETY: the word below what `first` wrote lies in the same stack, which nobody uses.
    unsafe { (place as *mut u64).write(known::control(0)) };
    place
}

/// The rows of one form, many in a row and one alone, and the time of a million.
pub fn both<F: Form>(rows: &mut Rows, more: impl fmt::Display) {
    let name = format_args!("switch form={}{more}", F::NAME);
    start_other_side::<F>(back_and_forth::<F>);
    let times = in_a_row::<F>(rows, name, F::WHAT);
    let million = time_million(|| switches::<F>(black_box(0), black_box(MILLION / 2)));
    check_count(rows, name, 3 * MILLION);
    if let Some(times) = times {
        rows.same(
            name,
            &times,
            (million, MILLION),
            "the fastest of three times a million",
        );
    }
    check_places::<F>(rows, name, switches::<F>, true);

    start_other_side::<F>(alone_on_other_side::<F>);
    NUMBER.store(0, Relaxed);
    prepare(TRIES);
    alone::<F>(black_box(0), black_box(with_warm(TRIES) as u64));
    rows.row(name, 1, F::WHAT);
    check_places::<F>(rows, name, alone::<F>, true);
}

/// The other side switches back in a place of its own.
fn other_place(rows: &mut Rows) {
    let name = format_args!("switch form={} place=other", Bare::NAME);
    start_other_side::<Bare>(back_and_forth_elsewhere);
    in_a_row::<Bare>(
        rows,
        name,
        "as bare, but ret goes to another place than the last call came from",
    );
    check_count(rows, name, 0);
    check_places::<Bare>(rows, name, switches::<Bare>, false);
}

fn start_other_side<F: Form>(entry: extern "C" fn() -> !) {
    // SAFETY: no task is running, and what was on that stack before is not needed any more.
    SIDES[1].store(unsafe { F::first(Stack::Task(0), entry) }, Relaxed);
    SWITCHED[1].store(0, Relaxed);
}

fn in_a_row<F: Form>(rows: &mut Rows, name: fmt::Arguments, what: &str) -> Option<Times> {
    fill(TRIES, || {
        switches::<F>(black_box(0), black_box(AT_ONCE / 2))
    });
    rows.row(name, AT_ONCE, what)
}

/// The other side has switched back once for each time the main stack switched to it.
fn check_count(rows: &mut Rows, name: fmt::Arguments, more: u64) {
    rows.check(
        name,
        "switches in both directions",
        2 * SWITCHED[1].load(Relaxed),
        with_warm(TRIES) as u64 * AT_ONCE + more,
    );
}

/// Switches to the other side so many times, and comes back as often.
#[inline(never)]
fn switches<F: Form>(side: usize, count: u64) {
    for number in 1..=count {
        // For both sides. With a condition here the compiler makes two loops, and the sides are not in
        // the same place any more.
        SWITCHED[side].store(number, Relaxed);
        // SAFETY: the other side is new or waits in this form of a switch, and interrupts are off.
        unsafe { F::go(SIDES[side].as_ptr(), SIDES[1 - side].load(Relaxed)) };
    }
}

extern "C" fn back_and_forth<F: Form>() -> ! {
    MAIN_GOES_ON_AT.store(return_address::<F>(0), Relaxed);
    switches::<F>(black_box(1), black_box(u64::MAX));
    unreachable!("so many switches")
}

extern "C" fn back_and_forth_elsewhere() -> ! {
    MAIN_GOES_ON_AT.store(return_address::<Bare>(0), Relaxed);
    let mut number = 0;
    loop {
        number += 1;
        SWITCHED[1].store(number, Relaxed);
        // SAFETY: as in `switches`.
        unsafe { Bare::go(SIDES[1].as_ptr(), SIDES[0].load(Relaxed)) };
    }
}

/// Both sides wait in `place`, one of the functions here. If the row is about another form than its name
/// says, there is no return address where it is looked for.
fn check_places<F: Form>(rows: &mut Rows, name: fmt::Arguments, place: fn(usize, u64), same: bool) {
    let found = return_address::<F>(1);
    let main = MAIN_GOES_ON_AT.load(Relaxed);
    rows.check(
        name,
        "same place",
        u64::from(found == main),
        u64::from(same),
    );
    let start = place as usize as u64;
    let inside = (start..start + 512).contains(&main);
    rows.check(
        name,
        "switches in the form of its name",
        u64::from(inside),
        1,
    );
}

/// Of a side that waits in this form of a switch.
fn return_address<F: Form>(side: usize) -> u64 {
    let address = SIDES[side].load(Relaxed) + F::DEPTH * 8;
    // SAFETY: this side is waiting, and its stack goes on above that.
    unsafe { (address as *const u64).read_volatile() }
}

/// Times each switch, in both directions, until there are so many.
#[inline(never)]
fn alone<F: Form>(side: usize, count: u64) {
    loop {
        START.store(time_stamp(), Relaxed);
        // SAFETY: as in `switches`.
        unsafe { F::go(SIDES[side].as_ptr(), SIDES[1 - side].load(Relaxed)) };
        // The other side has started this one.
        if record_since_start() as u64 >= count {
            return;
        }
    }
}

extern "C" fn alone_on_other_side<F: Form>() -> ! {
    MAIN_GOES_ON_AT.store(return_address::<F>(0), Relaxed);
    alone::<F>(black_box(1), black_box(u64::MAX));
    unreachable!("so many switches")
}

/// Returns how many there are now.
#[inline(always)]
fn record_since_start() -> usize {
    let time = time_stamp() - START.load(Relaxed);
    let number = NUMBER.load(Relaxed);
    record(number, time);
    NUMBER.store(number + 1, Relaxed);
    number + 1
}

/// What an interrupt takes that does nothing.
fn interrupt_alone(rows: &mut Rows) {
    const WHAT: &str = "call, int, iretq, ret, no switch";
    let name = format_args!("interrupt form=nothing");
    // SAFETY: the handler only returns, and does not look at the two values.
    let interrupts = |count| (0..count).for_each(|_| unsafe { interrupt(ptr::null_mut(), 0) });
    fill(TRIES, || interrupts(AT_ONCE));
    let times = rows.row(name, AT_ONCE, WHAT);
    let million = time_million(|| interrupts(MILLION));
    if let Some(times) = times {
        rows.same(
            name,
            &times,
            (million, MILLION),
            "the fastest of three times a million",
        );
    }
    fill(TRIES, || interrupts(1));
    rows.row(name, 1, WHAT);
}

/// The part of the library, without a kernel around it.
fn library_alone(rows: &mut Rows) {
    for count in [2, TASKS] {
        let name = format_args!("library call=give_up tasks={count}");
        let mut queue = Tasks::<TASKS, 1>::new(u64::MAX);
        for task in 0..count {
            queue.start(task).expect("a free number");
        }
        let mut time = 0;
        let mut turns_of_first = u64::from(queue.tick(time) == Some(0));
        fill(TRIES, || {
            for _ in 0..AT_ONCE {
                time += 1;
                let next = black_box(&mut queue)
                    .give_up(time)
                    .expect("a task that runs");
                turns_of_first += u64::from(next == Some(0));
            }
        });
        rows.row(name, AT_ONCE, "who is next, nothing else");
        rows.check(
            name,
            "turns of the first",
            turns_of_first,
            time / count as u64 + 1,
        );
    }
}

/// `tasks::give_up`, by tasks that do nothing else.
pub struct GivenUp {
    pub way: Way,
    pub tasks: usize,
    /// Whether the timer is set to the end of each turn.
    pub ticks: bool,
    pub saved: Saved,
    /// Whether each task gives up in a place of its own, as real tasks do. If not, the CPU has seen
    /// the call from the place that it returns to, although another task has made it.
    pub own_places: bool,
    /// How often each task gives up in one try.
    pub rounds: u64,
    pub tries: usize,
    pub what: &'static str,
}

const GIVEN_UP: [GivenUp; 6] = [
    GivenUp {
        way: Way::GivingUp,
        tasks: 2,
        ticks: false,
        saved: Saved::Never,
        own_places: true,
        rounds: 100,
        tries: TRIES,
        what: "interrupts off and on, the clock, the library, counting, the bare switch",
    },
    GivenUp {
        way: Way::GivingUp,
        tasks: TASKS,
        ticks: false,
        saved: Saved::Never,
        own_places: true,
        rounds: 25,
        tries: TRIES,
        what: "the same",
    },
    GivenUp {
        way: Way::GivingUp,
        tasks: 2,
        ticks: false,
        saved: Saved::Never,
        own_places: false,
        rounds: 100,
        tries: TRIES,
        what: "the same, and all tasks call from one place",
    },
    GivenUp {
        way: Way::GivingUp,
        tasks: TASKS,
        ticks: false,
        saved: Saved::Never,
        own_places: false,
        rounds: 25,
        tries: TRIES,
        what: "the same, and all tasks call from one place",
    },
    GivenUp {
        way: Way::CutOffOtherFrame,
        tasks: 2,
        ticks: false,
        saved: Saved::Never,
        own_places: true,
        rounds: 100,
        tries: TRIES,
        what: "the same with places of their own, with other_frame for the bare switch",
    },
    GivenUp {
        way: Way::CutOffSwitchInside,
        tasks: 2,
        ticks: true,
        saved: Saved::Never,
        own_places: true,
        rounds: 10,
        tries: 1000,
        what: "the same, with the bare switch, and the timer set to the end of the new turn",
    },
];

/// Gives up so many times, from a call that no other task uses if they have places of their own.
#[inline(never)]
fn give_up_here(task: usize, rounds: u64) {
    // The text differs, or the compiler could make one call of all.
    macro_rules! places {
        ($($place:literal)*) => {
            match if OWN_PLACES.load(Relaxed) { task } else { 0 } {
                $($place => for _ in 0..rounds {
                    tasks::give_up();
                    let place: u64;
                    // SAFETY: only reads the address of this instruction.
                    unsafe {
                        asm!(
                            concat!("lea {}, [rip] # ", $place),
                            out(reg) place,
                            options(nomem, nostack, preserves_flags),
                        );
                    }
                    PLACES[task].store(place, Relaxed);
                },)*
                _ => unreachable!("a place for each task"),
            }
        };
    }
    const { assert!(TASKS == 8) };
    places!(0 1 2 3 4 5 6 7);
}

pub fn as_a_task(rows: &mut Rows, given_up: &GivenUp) {
    /// The one that looks at the clock.
    fn times_itself(rounds: u64) {
        let own = tasks::running();
        for number in 0..wanted_with_warm() {
            let start = time_stamp();
            give_up_here(own, rounds);
            record(number, time_stamp() - start);
        }
        DONE.store(true, Relaxed);
    }
    fn others(rounds: u64) {
        let own = tasks::running();
        while !DONE.load(Relaxed) {
            give_up_here(own, rounds);
        }
    }
    fn each_alone(_: u64) {
        let own = tasks::running();
        while !DONE.load(Relaxed) {
            START.store(time_stamp(), Relaxed);
            give_up_here(own, 1);
            if record_since_start() >= wanted_with_warm() {
                DONE.store(true, Relaxed);
            }
        }
    }

    let &GivenUp {
        way,
        tasks: count,
        ticks,
        saved,
        own_places,
        rounds,
        tries,
        what,
    } = given_up;
    let name = format_args!(
        "give_up way={way} tasks={count} timer_set={ticks} saved={saved:?} own_places={own_places}"
    );
    let run = |first: fn(u64), others: fn(u64)| {
        DONE.store(false, Relaxed);
        NUMBER.store(0, Relaxed);
        OWN_PLACES.store(own_places, Relaxed);
        prepare(tries);
        tasks::begin(way, timer::from_us(1000));
        tasks::save_vectors(saved);
        if !ticks {
            tasks::no_ticks();
        }
        tasks::start(0, first, rounds).expect("a free number");
        for task in 1..count {
            tasks::start(task, others, rounds).expect("a free number");
        }
        let start = time_stamp();
        let ran = tasks::run(timer::from_us(10_000_000));
        let time = time_stamp() - start;
        (time, ran)
    };

    let (time, ran) = run(times_itself, others);
    let turns = &ran.counts.turns[..count];
    let at_once = rounds * count as u64;
    let times = rows.row(name, at_once, what);
    // Each has one turn more than it gave up: the one in which it ended.
    let expected = with_warm(tries) as u64 * rounds + 1;
    rows.all_ended(name, &ran);
    for turns in turns {
        rows.check(name, "turns", *turns, expected);
    }
    let mut places = 0;
    for (task, place) in PLACES[..count].iter().enumerate() {
        let seen = |other: &AtomicU64| other.load(Relaxed) == place.load(Relaxed);
        places += u64::from(!PLACES[..task].iter().any(seen));
    }
    let expected = if own_places { count as u64 } else { 1 };
    rows.check(name, "places", places, expected);
    if let Some(times) = times {
        rows.same(
            name,
            &times,
            (time, turns.iter().sum()),
            "the whole run, divided by the turns that the kernel counted",
        );
    }

    let (_, ran) = run(each_alone, each_alone);
    rows.row(name, 1, what);
    rows.all_ended(name, &ran);
}
