// SPDX-License-Identifier: GPL-2.0-or-later
//! A task is cut off at every place of a stretch of code, one after the other, by the trap flag: with
//! it the CPU raises a debug exception after each instruction.
//!
//! At the chosen place the handler of that exception makes the CPU send itself the interrupt of the
//! timer. Interrupts are off in the handler, so it comes when the handler returns, before the next
//! instruction of the stretch. From there on everything is as with the timer.

use core::arch::naked_asm;
use core::array;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};

use crate::cpu::{self, InterruptsOff};
use crate::exceptions::{self, set_handler};
use crate::known;
use crate::segments;
use crate::stacks::Stack;
use crate::tasks::{self, HeldBack, Way};
use crate::timer;

use super::locks::Waiting;
use super::memory::{NUMBER, add_one, add_one_again, started_again};
use super::{LIMIT_US, report, unless_time_is_over};

const TRAP: u64 = 1 << 8;
const INTERRUPTS: u64 = 1 << 9;

/// What the CPU pushes.
#[repr(C)]
struct Frame {
    rip: u64,
    cs: u64,
    rflags: u64,
    rsp: u64,
    ss: u64,
}

/// Handler of the debug exception. 5 and 9 words: the stack is aligned for the call.
#[unsafe(naked)]
extern "C" fn after_instruction() {
    naked_asm!(
        "push rax", "push rcx", "push rdx", "push rsi", "push rdi",
        "push r8", "push r9", "push r10", "push r11",
        "cld",
        "lea rdi, [rsp + 9 * 8]",
        "call {step}",
        "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rax",
        "iretq",
        step = sym step,
    )
}

extern "C" fn step(frame: &mut Frame) {
    if LOOKING.load(Relaxed) {
        look_at(frame.rip);
    } else if Stack::Task(STEPPED).range().contains(&frame.rsp) {
        // A switch that is a call does not exchange the flags, so the next task is stepped as well.
        choose(frame);
    }
}

/// The task that is cut off.
const STEPPED: usize = 0;

/// Instructions of the stretch so far, and places among them where an interrupt could have come.
static STEPS: AtomicU64 = AtomicU64::new(0);
static PLACES: AtomicU64 = AtomicU64::new(0);
/// The number of the place where the task is to be cut off, from 1 on, and its address.
static CHOSEN: AtomicU64 = AtomicU64::new(0);
static CHOSEN_ADDRESS: AtomicU64 = AtomicU64::new(0);
/// Whether the interrupt came exactly there.
static CAME_THERE: AtomicBool = AtomicBool::new(false);
/// Address of the instruction that was carried out last, and whether interrupts were on before it.
static LAST: AtomicU64 = AtomicU64::new(0);
static WERE_ON: AtomicBool = AtomicBool::new(false);

fn choose(frame: &mut Frame) {
    const STI: u8 = 0xfb;

    STEPS.fetch_add(1, Relaxed);
    let on = frame.rflags & INTERRUPTS != 0;
    let were_on = WERE_ON.swap(on, Relaxed);
    let last = LAST.swap(frame.rip, Relaxed);
    // SAFETY: the address of an instruction of the kernel. Its code can be read.
    let turned_on_now = !were_on && last != 0 && unsafe { *(last as *const u8) } == STI;
    // Directly after it no interrupt comes, but the debug exception may.
    if !on || turned_on_now {
        return;
    }
    if PLACES.fetch_add(1, Relaxed) + 1 == CHOSEN.load(Relaxed) {
        CHOSEN_ADDRESS.store(frame.rip, Relaxed);
        frame.rflags &= !TRAP;
        timer::interrupt_now();
    }
}

fn came(address: u64) {
    let there = address == CHOSEN_ADDRESS.load(Relaxed);
    CAME_THERE.store(there, Relaxed);
}

/// Sets the trap flag, calls `work`, and clears it. The first place is after the first instruction
/// behind the `popfq` that sets it.
#[unsafe(naked)]
extern "C" fn in_steps(work: extern "C" fn()) {
    naked_asm!(
        "sub rsp, 8",
        "pushfq",
        "or qword ptr [rsp], {trap}",
        "popfq",
        "call rdi",
        "pushfq",
        "and qword ptr [rsp], ~{trap}",
        "popfq",
        "add rsp, 8",
        "ret",
        trap = const TRAP,
    )
}

/// Both tasks do the same work once. Afterwards the number is 2 and no register has changed, or the
/// place where the first one was cut off is one where something went wrong. If the second one has not
/// begun when the first one is done, the first one kept the CPU although its turn was over: late.
pub struct Stretch {
    name: &'static str,
    work: extern "C" fn(),
    /// At how many places something goes wrong.
    expected: &'static str,
}

const RIGHT: &str = "right_at_all_places";
const WRONG_AT_3: &str = "wrong_at_3_places";
const LATE: &str = "right_but_late_at_some_places";

pub static STRETCHES: [Stretch; 8] = [
    Stretch {
        name: "addition",
        work: addition,
        // After the read, after the jump and after the addition.
        expected: WRONG_AT_3,
    },
    Stretch {
        name: "addition_interrupts_off",
        work: addition_interrupts_off,
        expected: RIGHT,
    },
    Stretch {
        name: "addition_held_back",
        work: addition_held_back,
        expected: RIGHT,
    },
    Stretch {
        name: "addition_held_back_looking_first",
        work: addition_held_back_looking_first,
        expected: LATE,
    },
    Stretch {
        name: "addition_started_again",
        work: add_one_again,
        expected: RIGHT,
    },
    Stretch {
        name: "lock_asleep",
        work: lock_asleep,
        expected: RIGHT,
    },
    Stretch {
        name: "lock_giving_up",
        work: lock_giving_up,
        expected: RIGHT,
    },
    Stretch {
        name: "give_up",
        work: give_up,
        expected: RIGHT,
    },
];

extern "C" fn addition() {
    add_one();
}

extern "C" fn addition_interrupts_off() {
    let _off = InterruptsOff::new();
    add_one();
}

extern "C" fn addition_held_back() {
    let _held_back = HeldBack::new();
    add_one();
}

extern "C" fn addition_held_back_looking_first() {
    let held_back = HeldBack::new();
    add_one();
    held_back.end_looking_first();
}

extern "C" fn lock_asleep() {
    Waiting::Asleep.take();
    add_one();
    Waiting::Asleep.give_back();
}

extern "C" fn lock_giving_up() {
    Waiting::GivingUp.take();
    add_one();
    Waiting::GivingUp.give_back();
}

static CHANGED: AtomicU64 = AtomicU64::new(0);

extern "C" fn give_up() {
    extern "C" fn call(_: *mut u64, _: u64) {
        tasks::give_up();
    }
    let _count = InterruptsOff::new();
    add_one();
    drop(_count);
    let values = known::values(cpu::stack_pointer(), CHOSEN.load(Relaxed));
    let mut found = [0; 6];
    // SAFETY: the call takes no notice of its arguments and comes back at the next turn.
    unsafe { known::over_call(&values, &mut found, call, ptr::null_mut(), 0) };
    CHANGED.fetch_add(u64::from(values != found), Relaxed);
}

/// Which stretch, and for the second task: how often it has done its work.
static CURRENT: AtomicUsize = AtomicUsize::new(0);
static OTHER_BEGAN: AtomicU64 = AtomicU64::new(0);
static OTHER_DONE: AtomicU64 = AtomicU64::new(0);
static FINISHED: AtomicBool = AtomicBool::new(false);

/// What comes out of all places together: how often the interrupt came where it was meant to, how
/// often the other task began before the work was over, and how often the result was wrong.
static CUT: AtomicU64 = AtomicU64::new(0);
static OTHER_BETWEEN: AtomicU64 = AtomicU64::new(0);
static WRONG: AtomicU64 = AtomicU64::new(0);

pub fn cut_everywhere(way: Way, stretch: &'static Stretch) -> bool {
    fn first(_: u64) {
        let stretch = &STRETCHES[CURRENT.load(Relaxed)];
        for place in 1.. {
            for counter in [&NUMBER, &STEPS, &PLACES, &LAST, &CHANGED, &CHOSEN_ADDRESS] {
                counter.store(0, Relaxed);
            }
            WERE_ON.store(true, Relaxed);
            CAME_THERE.store(false, Relaxed);
            CHOSEN.store(place, Relaxed);
            in_steps(stretch.work);
            let between = OTHER_BEGAN.load(Relaxed) == place;
            while OTHER_DONE.load(Relaxed) < place {
                tasks::give_up();
            }
            let wrong = NUMBER.load(Relaxed) != 2 || CHANGED.load(Relaxed) != 0;
            if PLACES.load(Relaxed) < place {
                // There is no such place any more. This time nobody was cut off.
                assert!(!wrong, "wrong without being cut off");
                break;
            }
            CUT.fetch_add(u64::from(CAME_THERE.load(Relaxed)), Relaxed);
            OTHER_BETWEEN.fetch_add(u64::from(between), Relaxed);
            WRONG.fetch_add(u64::from(wrong), Relaxed);
        }
        FINISHED.store(true, Relaxed);
    }
    fn second(_: u64) {
        let stretch = &STRETCHES[CURRENT.load(Relaxed)];
        while !FINISHED.load(Relaxed) {
            let place = CHOSEN.load(Relaxed);
            if OTHER_DONE.load(Relaxed) < place {
                OTHER_BEGAN.store(place, Relaxed);
                (stretch.work)();
                OTHER_DONE.store(place, Relaxed);
            }
            tasks::give_up();
        }
    }

    let number = STRETCHES.iter().position(|other| ptr::eq(other, stretch));
    CURRENT.store(number.expect("one of the list"), Relaxed);
    for counter in [
        &CHOSEN,
        &OTHER_BEGAN,
        &OTHER_DONE,
        &CUT,
        &OTHER_BETWEEN,
        &WRONG,
    ] {
        counter.store(0, Relaxed);
    }
    FINISHED.store(false, Relaxed);
    set_handler(exceptions::DEBUG, after_instruction);
    // Every tick ends a turn.
    tasks::begin(way, 0);
    tasks::no_ticks();
    tasks::start_again_in(started_again());
    tasks::at_tick(came);
    tasks::start(0, first, 0).expect("a free number");
    tasks::start(1, second, 0).expect("a free number");
    let start = cpu::now();
    let ran = tasks::run(timer::from_us(LIMIT_US));
    let time_us = timer::to_us(cpu::now() - start);
    exceptions::report(exceptions::DEBUG);

    let [steps, places, cut, between, wrong] =
        [&STEPS, &PLACES, &CUT, &OTHER_BETWEEN, &WRONG].map(|counter| counter.load(Relaxed));
    let late = cut - between;
    let came_out = match (wrong, late) {
        _ if places == 0 || cut != places => "not_cut_everywhere",
        (0, 0) => RIGHT,
        (3, 0) => WRONG_AT_3,
        (0, _) => LATE,
        _ => "wrong_at_other_places",
    };
    report(
        format_args!("every_instruction way={way} stretch={}", stretch.name),
        stretch.expected,
        unless_time_is_over(ran.end, came_out),
        format_args!(
            "instructions={steps} places={places} cut={cut} wrong={wrong} late={late} \
             time_us={time_us}"
        ),
    )
}

/// `step` only writes down whether the debug exception came at one of the places below.
static LOOKING: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    /// Behind the instruction of that name in `instructions`. Only the addresses mean something.
    static step_after_nop: u8;
    static step_after_sti: u8;
    static step_after_popfq: u8;
    static step_after_iretq: u8;
    static step_after_mov_ss: u8;
    static step_after_int: u8;
    static step_after_hlt: u8;
}

const NAMES: [&str; 7] = ["nop", "sti", "popfq", "iretq", "mov_ss", "int", "hlt"];
static SEEN: [AtomicBool; NAMES.len()] = [const { AtomicBool::new(false) }; NAMES.len()];

fn look_at(address: u64) {
    let places = [
        &raw const step_after_nop,
        &raw const step_after_sti,
        &raw const step_after_popfq,
        &raw const step_after_iretq,
        &raw const step_after_mov_ss,
        &raw const step_after_int,
        &raw const step_after_hlt,
    ];
    if let Some(number) = places.iter().position(|place| *place as u64 == address) {
        SEEN[number].store(true, Relaxed);
    }
}

/// Vector of a handler that only returns.
const RETURNS: u64 = 0x42;

#[unsafe(naked)]
extern "C" fn returns() {
    naked_asm!("iretq")
}

/// Each instruction in question with the trap flag set, and interrupts on after it. All that set
/// flags set the trap flag again.
#[unsafe(naked)]
extern "C" fn instructions() {
    naked_asm!(
        "push rbx",
        "pushfq",
        "pop rbx",
        "or rbx, {on}",
        "push rbx",
        "popfq",
        "nop",
        ".global step_after_nop", "step_after_nop:",
        "cli",
        "sti",
        ".global step_after_sti", "step_after_sti:",
        "nop",
        "cli",
        "push rbx",
        "popfq",
        ".global step_after_popfq", "step_after_popfq:",
        "nop",
        "mov rax, rsp",
        "push {data}",
        "push rax",
        "push rbx",
        "push {code}",
        "lea rcx, [rip + step_after_iretq]",
        "push rcx",
        "iretq",
        ".global step_after_iretq", "step_after_iretq:",
        "nop",
        "mov eax, ss",
        "mov ss, eax",
        ".global step_after_mov_ss", "step_after_mov_ss:",
        "nop",
        "int {returns}",
        ".global step_after_int", "step_after_int:",
        "nop",
        "hlt",
        ".global step_after_hlt", "step_after_hlt:",
        "nop",
        "cli",
        "pushfq",
        "and qword ptr [rsp], ~{trap}",
        "popfq",
        "pop rbx",
        "ret",
        on = const TRAP | INTERRUPTS,
        trap = const TRAP,
        data = const segments::DATA,
        code = const segments::CODE,
        returns = const RETURNS,
    )
}

/// After which instructions the debug exception comes. That is up to the machine, so nothing is
/// expected here. It is what `choose` and the reading of its numbers rest on.
pub fn show_places() {
    const TIMER_US: u64 = 5000;
    // The interrupt that ends the halt, if there is one, finds no tasks.
    tasks::begin(Way::CutOffSwitchInside, 0);
    set_handler(exceptions::DEBUG, after_instruction);
    set_handler(RETURNS, returns);
    LOOKING.store(true, Relaxed);
    let start = cpu::now();
    timer::set(start + timer::from_us(TIMER_US));
    instructions();
    let time_us = timer::to_us(cpu::now() - start);
    LOOKING.store(false, Relaxed);
    exceptions::report(exceptions::DEBUG);
    let seen: [&str; NAMES.len()] =
        array::from_fn(|number| ["no", "yes"][usize::from(SEEN[number].load(Relaxed))]);
    print!("DEBUG_EXCEPTION_AFTER");
    for (name, seen) in NAMES.iter().zip(seen) {
        print!(" {name}={seen}");
    }
    let halted = if time_us >= TIMER_US {
        "until_the_timer"
    } else {
        "not"
    };
    println!(" halted={halted} time_us={time_us}");
}
