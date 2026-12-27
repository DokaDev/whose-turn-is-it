// SPDX-License-Identifier: GPL-2.0-or-later
//! The interrupt of the timer: setting it, the way into the handler, ending it, the way back, and
//! waking up from `HLT`. The same for an interrupt that the CPU sends to itself.
//!
//! The handler here does nothing but look at the clock and end the interrupt. The timer is due so many
//! counts after the look at the clock before it was set. In a virtual machine it begins to run only
//! when the host has it, so about half of the time to leave the machine is in `late` as well.

use core::arch::{asm, naked_asm};
use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::cpu;
use crate::exceptions::set_handler;
use crate::timer::{self, CURRENT_COUNT, END_OF_INTERRUPT, INITIAL_COUNT};

use super::{Left, Rows, fill, prepare, record_in, time_stamp, with_warm};

/// When the handler began, and when it had ended the interrupt.
static BEGAN: AtomicU64 = AtomicU64::new(0);
static ENDED: AtomicU64 = AtomicU64::new(0);
static INTERRUPTS: AtomicU64 = AtomicU64::new(0);

/// `time_stamp`, into `rax`.
macro_rules! time_stamp_to_rax {
    () => {
        "lfence
        rdtsc
        lfence
        shl rdx, 32
        or rax, rdx"
    };
}

#[unsafe(naked)]
extern "C" fn look_and_end() {
    naked_asm!(
        "push rax",
        "push rdx",
        time_stamp_to_rax!(),
        "mov [rip + {began}], rax",
        "push rcx",
        "mov ecx, {end}",
        "xor eax, eax",
        "xor edx, edx",
        "wrmsr",
        "inc qword ptr [rip + {interrupts}]",
        time_stamp_to_rax!(),
        "mov [rip + {ended}], rax",
        "pop rcx",
        "pop rdx",
        "pop rax",
        "iretq",
        began = sym BEGAN,
        ended = sym ENDED,
        interrupts = sym INTERRUPTS,
        end = const END_OF_INTERRUPT,
    )
}

/// What the CPU does until the interrupt comes.
#[derive(Clone, Copy, PartialEq)]
enum Waiting {
    /// Looks at the clock again and again.
    Computing,
    Halted,
}

pub fn all(rows: &mut Rows) {
    set_handler(timer::TIMER, look_and_end);
    let counts_per_step = Ratio::measure();

    let far = cpu::now() + timer::from_us(1_000_000);
    fill(1000, || timer::set(far));
    rows.row(
        format_args!("timer do=set"),
        1,
        "timer::set: the clock, two divisions, the initial count written",
    );
    fill(1000, timer::end_of_interrupt);
    rows.row(
        format_args!("timer do=end_of_interrupt in_service=no"),
        1,
        "the register written, no interrupt to end",
    );
    // SAFETY: 0 stops the timer.
    unsafe { timer::write(INITIAL_COUNT, 0) };

    to_itself(rows);
    for (microseconds, tries) in [(10, 5000), (100, 3000), (1000, 1000), (10_000, 200)] {
        for waiting in [Waiting::Computing, Waiting::Halted] {
            due(rows, &counts_per_step, microseconds, tries, waiting);
        }
    }
}

/// Counts of the timer for steps of the time stamp counter. Measured longer than in timer.rs: an error
/// of 0.1 % there is 10 us in the longest row here.
struct Ratio {
    counts: u64,
    steps: u64,
}

impl Ratio {
    fn measure() -> Ratio {
        // SAFETY: interrupts are off, and the count ends long after this is over.
        unsafe { timer::write(INITIAL_COUNT, u64::from(u32::MAX)) };
        // Reading the count leaves the virtual machine. The shortest of some tries is the one with
        // the count and the clock closest together.
        let both = || {
            let one = |_| {
                let before = time_stamp();
                // SAFETY: reading it changes nothing.
                let count = unsafe { timer::read(CURRENT_COUNT) };
                let after = time_stamp();
                (after - before, before.midpoint(after), count)
            };
            let (_, time, count) = (0..100).map(one).min().expect("a hundred");
            (time, count)
        };
        let (start, first_count) = both();
        while cpu::now() < start + timer::from_us(500_000) {}
        let (end, last_count) = both();
        // SAFETY: 0 stops the timer.
        unsafe { timer::write(INITIAL_COUNT, 0) };
        let ratio = Ratio {
            counts: first_count - last_count,
            steps: end - start,
        };
        println!("RATIO timer_counts={} steps={}", ratio.counts, ratio.steps);
        ratio
    }

    fn steps(&self, counts: u64) -> u64 {
        (u128::from(counts) * u128::from(self.steps) / u128::from(self.counts)) as u64
    }
}

/// Waits for the one interrupt that is on its way. Returns the looks at the clock directly before and
/// after it. Interrupts are on only in here.
#[inline(always)]
fn wait(waiting: Waiting) -> (u64, u64) {
    let seen = INTERRUPTS.load(Relaxed);
    match waiting {
        Waiting::Computing => {
            let mut last = time_stamp();
            cpu::interrupts_on();
            let both = loop {
                let now = time_stamp();
                if INTERRUPTS.load(Relaxed) != seen {
                    // It can also have come after this look at the clock.
                    let before = now < BEGAN.load(Relaxed);
                    break if before {
                        (now, time_stamp())
                    } else {
                        (last, now)
                    };
                }
                last = now;
            };
            // SAFETY: as before `wait`.
            unsafe { asm!("cli", options(nostack)) };
            both
        }
        Waiting::Halted => {
            let last = time_stamp();
            cpu::halt_until_interrupt();
            (last, time_stamp())
        }
    }
}

const PARTS: [(&str, &str); 3] = [
    (
        "end",
        "from the first look at the clock in the handler to the last: the interrupt ended",
    ),
    (
        "back",
        "from the last look in the handler to the next one outside: 3 registers, iretq",
    ),
    (
        "all",
        "between two looks outside, one before the interrupt and one after it",
    ),
];

/// What must not happen, how often it did.
#[derive(Default)]
struct Wrong {
    early: u64,
    order: u64,
}

impl Wrong {
    fn check(&self, rows: &mut Rows, name: fmt::Arguments) {
        rows.check(name, "too early", self.early, 0);
        rows.check(name, "looks at the clock out of order", self.order, 0);
    }
}

/// Series 0 is the way in. The others are `PARTS`.
fn record_parts(number: usize, due: u64, (before, after): (u64, u64), wrong: &mut Wrong) {
    let (began, ended) = (BEGAN.load(Relaxed), ENDED.load(Relaxed));
    record_in(0, number, began.saturating_sub(due));
    record_in(1, number, ended.saturating_sub(began));
    record_in(2, number, after.saturating_sub(ended));
    record_in(3, number, after.saturating_sub(before));
    wrong.early += u64::from(began < due);
    wrong.order += u64::from(!(before <= began && began <= ended && ended <= after));
}

/// The interrupt is requested with interrupts on, so it comes right after that.
fn to_itself(rows: &mut Rows) {
    const TRIES: usize = 5000;
    let name = format_args!("interrupt from=itself");
    let interrupts = INTERRUPTS.load(Relaxed);
    let mut wrong = Wrong::default();
    prepare(TRIES);
    for number in 0..with_warm(TRIES) {
        cpu::interrupts_on();
        let start = time_stamp();
        timer::interrupt_now();
        let after = time_stamp();
        // SAFETY: as before.
        unsafe { asm!("cli", options(nostack)) };
        record_parts(number, start, (start, after), &mut wrong);
    }
    rows.row(
        format_args!("{name} part=in"),
        1,
        "from before the request to the first look at the clock in the handler",
    );
    print_parts(rows, name, &PARTS);
    wrong.check(rows, name);
    let came = INTERRUPTS.load(Relaxed) - interrupts;
    rows.check(name, "interrupts", came, with_warm(TRIES) as u64);
}

fn print_parts(rows: &mut Rows, name: fmt::Arguments, parts: &[(&str, &str)]) {
    for (which, (part, what)) in parts.iter().enumerate() {
        rows.row_of(
            which + 1,
            Left::ByTime,
            format_args!("{name} part={part}"),
            1,
            what,
        );
    }
}

fn due(rows: &mut Rows, ratio: &Ratio, microseconds: u64, tries: usize, waiting: Waiting) {
    let cpu = match waiting {
        Waiting::Computing => "computing",
        Waiting::Halted => "halted",
    };
    let name = format_args!("interrupt from=timer after_us={microseconds} cpu={cpu}");
    let steps = timer::from_us(microseconds);
    let count = (u128::from(steps) * u128::from(ratio.counts) / u128::from(ratio.steps)) as u64;
    let steps = ratio.steps(count);
    let interrupts = INTERRUPTS.load(Relaxed);
    let mut wrong = Wrong::default();
    prepare(tries);
    for number in 0..with_warm(tries) {
        let due = time_stamp() + steps;
        // SAFETY: the vector has a handler, and interrupts are off until `wait`.
        unsafe { timer::write(INITIAL_COUNT, count) };
        let around = wait(waiting);
        record_parts(number, due, around, &mut wrong);
    }
    let late = rows.row(
        format_args!("{name} part=late"),
        1,
        "from the time it was due to the first look at the clock in the handler",
    );
    // The counts are not those of the timer, or the handler is not where the time goes.
    if let Some(late) = late
        && rows.exit.is_some()
        && late.median > timer::from_us(200)
    {
        rows.fail(name, format_args!("too late to be true"));
    }
    // The rest does not depend on how long it took until then. The last part of a halted CPU would be
    // the halt itself.
    if microseconds == 100 {
        let parts = match waiting {
            Waiting::Computing => &PARTS[..],
            Waiting::Halted => &PARTS[..2],
        };
        print_parts(rows, name, parts);
    }
    wrong.check(rows, name);
    let came = INTERRUPTS.load(Relaxed) - interrupts;
    rows.check(name, "interrupts", came, with_warm(tries) as u64);
}
