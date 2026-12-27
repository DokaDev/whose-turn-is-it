// SPDX-License-Identifier: GPL-2.0-or-later
//! The measurements of docs/plan.md. Only with the feature `measure`, and with one like
//! `measure-switch` that part alone.
//!
//! Each row is one line:
//!
//! `ROW <name> at_once=<n> tries=<n> median=<ns> p1= p99= largest= mean= empty= exit=<yes|no|unclear|none|-> outside=<n|-> | <what is in it>`
//!
//! - All times are ns for one time the work was done. A try does it `at_once` times in a row, and its
//!   time is divided by that. The largest one too: what came from outside is spread over all of them.
//! - `mean` is that of the tries between p1 and p99. The counter goes up in steps (`resolution`) that
//!   are longer than a switch, and every median is a multiple of one. The mean of many tries is not.
//! - `empty` is the mean of tries with nothing in them, divided in the same way. It is not subtracted.
//! - `exit`: whether the virtual machine is left each time the work is done. `CPUID` always leaves it.
//!   If even the fastest try took more than half of that longer than an empty one, for each time the
//!   work was done, the answer is yes, and below a tenth of it no. In between it is unclear: there may
//!   be ways out that are shorter than the one of `CPUID`. Without KVM there is nothing to leave.
//!   `-` for times between two events.
//! - `outside`: how many tries took more than that half longer than the median. Something came from
//!   outside then, mostly an interrupt of the real machine: about one for each half ms that was
//!   measured. Many more than that are the memory, which others use too. `-` if the tries differ by
//!   more than that by themselves: unless `exit=no`, and if they take longer than ten exits.
//!
//! `SAME` lines have one number found in two ways, and the larger one divided by the smaller. `SHARE`
//! lines are described in turns.rs. `FAILED` lines make the boot fail. Nothing is printed between the
//! tries of a row. Lines with other names have what was found out before a part began.

mod added;
mod caches;
mod protection;
mod switch;
mod ticks;
mod turns;

use core::arch::asm;
use core::arch::x86_64::__cpuid;
use core::fmt;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use crate::boot_info::BootInfo;
use crate::cpu::{self, Shared};
use crate::tasks::{End, Ran};
use crate::{machine, timer};

/// The most a row can have.
const TRIES: usize = 10_000;
const MILLION: u64 = 1_000_000;
const NOT_WRITTEN: u64 = u64::MAX;

/// How many rows can be measured in one go.
const AT_A_TIME: usize = 4;

/// The times of the rows, in steps of the time stamp counter.
static TIMES: [[AtomicU64; TRIES]; AT_A_TIME] =
    [const { [const { AtomicU64::new(NOT_WRITTEN) }; TRIES] }; AT_A_TIME];
/// How many of them a row wants.
static WANTED: [AtomicUsize; AT_A_TIME] = [const { AtomicUsize::new(0) }; AT_A_TIME];
static SORTED: Shared<[u64; TRIES]> = Shared::new([0; TRIES]);

/// Returns the number of rows, and how many of them nothing was wrong with.
pub fn all(info: &'static BootInfo) -> (usize, usize) {
    let mut rows = Rows::start(info);
    type Part = (bool, fn(&mut Rows));
    let parts: [Part; 6] = [
        (cfg!(feature = "measure-switch"), switch::all),
        (cfg!(feature = "measure-added"), added::all),
        (cfg!(feature = "measure-caches"), caches::all),
        (cfg!(feature = "measure-protection"), protection::all),
        (cfg!(feature = "measure-ticks"), ticks::all),
        (cfg!(feature = "measure-turns"), turns::all),
    ];
    let one_alone = parts.iter().any(|(chosen, _)| *chosen);
    for (chosen, part) in parts {
        if chosen || !one_alone {
            part(&mut rows);
        }
    }
    rows.end()
}

/// How it is found out whether the virtual machine was left.
#[derive(Clone, Copy, PartialEq)]
enum Left {
    ByTime,
    /// For work that takes longer than the way out: the longest time between two looks at the clock on
    /// the way.
    ByGap(u64),
    /// The row is not about work, but about the time between two events.
    NotAsked,
}

struct Rows {
    info: &'static BootInfo,
    empty: Times,
    /// How long it takes to leave the virtual machine and to come back, for `CPUID`. In steps of the
    /// time stamp counter, `None` if there is nothing to leave.
    exit: Option<u64>,
    count: usize,
    failed: usize,
}

/// In steps of the time stamp counter, for the whole try.
#[derive(Clone, Copy)]
struct Times {
    tries: usize,
    /// How often the work was done in each.
    at_once: u64,
    smallest: u64,
    p1: u64,
    median: u64,
    p99: u64,
    largest: u64,
    /// In thousandths of a step.
    mean: u64,
}

impl Rows {
    fn start(info: &'static BootInfo) -> Rows {
        fill(TRIES, || {});
        let empty = Times::take(0, 1).expect("all tries");
        let resolution = SORTED
            .borrow()
            .iter()
            .copied()
            .fold(0, greatest_common_divisor);
        fill(1000, || {
            __cpuid(0);
        });
        let cpuid = Times::take(0, 1).expect("all tries");
        println!(
            "MEASURE resolution={} empty: median={} p1={} p99={} largest={} mean={} cpuid: smallest={} median={} p99={} kvm={}",
            Ns::of(resolution, 1),
            Ns::of(empty.median, 1),
            Ns::of(empty.p1, 1),
            Ns::of(empty.p99, 1),
            Ns::of(empty.largest, 1),
            Ns::of(empty.mean, 1000),
            Ns::of(cpuid.smallest, 1),
            Ns::of(cpuid.median, 1),
            Ns::of(cpuid.p99, 1),
            is_kvm()
        );
        // If it were left for reading the time, an empty try would take about as long.
        let longer = cpuid.smallest.saturating_sub(empty.smallest);
        assert!(
            !is_kvm() || longer > 10 * empty.smallest,
            "no difference between leaving the virtual machine and staying"
        );
        let rows = Rows {
            info,
            empty,
            exit: is_kvm().then_some(longer),
            count: 0,
            failed: 0,
        };
        let known = (rows.left(0), rows.left(longer));
        assert!(
            !is_kvm() || known == ("no", "yes"),
            "nothing and CPUID leave the virtual machine: {known:?}"
        );
        rows
    }

    /// Whether the virtual machine is left by work that takes so long.
    fn left(&self, time: u64) -> &'static str {
        match self.exit {
            None => "none",
            Some(exit) if time > exit / 2 => "yes",
            Some(exit) if time > exit / 10 => "unclear",
            Some(_) => "no",
        }
    }

    /// Prints what was recorded since `prepare`.
    fn row(
        &mut self,
        name: fmt::Arguments,
        at_once: u64,
        what: impl fmt::Display,
    ) -> Option<Times> {
        self.row_of(0, Left::ByTime, name, at_once, what)
    }

    /// The same for one of several rows that were measured in one go.
    fn row_of(
        &mut self,
        which: usize,
        left: Left,
        name: fmt::Arguments,
        at_once: u64,
        what: impl fmt::Display,
    ) -> Option<Times> {
        self.count += 1;
        let Some(times) = Times::take(which, at_once) else {
            self.fail(name, format_args!("a try is missing"));
            return None;
        };
        let one = times.smallest.saturating_sub(self.empty.smallest) / at_once;
        let exit = match left {
            Left::ByTime => self.left(one),
            Left::ByGap(longest) => self.left(longest),
            Left::NotAsked => "-",
        };
        let half = self
            .exit
            .filter(|all| exit == "no" && times.median < 10 * all)
            .map(|all| all / 2);
        let outside = half.map(|half| {
            let sorted = SORTED.borrow();
            let longer = |time: &&u64| **time > times.median + half;
            sorted[..times.tries].iter().filter(longer).count()
        });
        println!(
            "ROW {name} at_once={at_once} tries={} median={} p1={} p99={} largest={} mean={} empty={} exit={exit} outside={} | {what}",
            times.tries,
            Ns::of(times.median, at_once),
            Ns::of(times.p1, at_once),
            Ns::of(times.p99, at_once),
            Ns::of(times.largest, at_once),
            Ns::of(times.mean, at_once * 1000),
            Ns::of(self.empty.mean, at_once * 1000),
            OrNone(outside),
        );
        Some(times)
    }

    fn check(&mut self, name: fmt::Arguments, what: &str, found: u64, expected: u64) {
        if found != expected {
            self.fail(name, format_args!("{what}: {found}, expected {expected}"));
        }
    }

    /// The same number from the median of a row and in another way: steps for so many times the work was
    /// done.
    fn same(&mut self, name: fmt::Arguments, row: &Times, other: (u64, u64), other_way: &str) {
        let one = Ns::of(row.median, row.at_once);
        let two = Ns::of(other.0, other.1);
        let (less, more) = (one.0.min(two.0), one.0.max(two.0));
        let ratio = more * 100 / less.max(1);
        println!(
            "SAME {name} median={one} other={two} ratio={}.{:02} | other: {other_way}",
            ratio / 100,
            ratio % 100
        );
        // Wrong by a factor, not by what else the machine had to do. A bare switch takes between 1.5
        // and 2.5 ns from one boot to the next, so 2 ns are always allowed. Without KVM the times
        // say nothing about a CPU, and differ by more than that by themselves.
        if self.exit.is_some() && more * 2 > less * 3 && more - less > 2000 {
            self.fail(name, format_args!("{one} and {two} are not the same"));
        }
        // Less than half a cycle: the compiler has removed the loop.
        if less < 100 {
            self.fail(name, format_args!("{one} and {two}, nothing was done"));
        }
    }

    fn all_ended(&mut self, name: fmt::Arguments, ran: &Ran) {
        if ran.end != End::AllEnded {
            self.fail(name, format_args!("the tasks ended with {:?}", ran.end));
        }
    }

    fn fail(&mut self, name: fmt::Arguments, why: fmt::Arguments) {
        self.failed += 1;
        println!("FAILED {name}: {why}");
    }

    fn end(mut self) -> (usize, usize) {
        // All times rest on the rate of the counter, which was measured once at the start, and on the
        // way from there to what is printed.
        const NS: u64 = 50_000_000;
        let (start, end) = machine::over_50_ms(cpu::now);
        let found = Ns::of(end - start, 1);
        println!("CLOCK ns_in_50_ms={found}");
        // Without KVM the end of the 50 ms is seen late by more than that.
        let parts = if self.exit.is_some() { 1000 } else { 100 };
        if found.0.abs_diff(NS * 1000) > NS * 1000 / parts {
            self.fail(format_args!("clock"), format_args!("50 ms are {found} ns"));
        }
        println!("MEASURE_END rows={} failed={}", self.count, self.failed);
        (self.count, self.count.saturating_sub(self.failed))
    }
}

impl Times {
    /// Sorts what was recorded, and empties the places, so that no row is printed twice. `None` if
    /// one was not written.
    fn take(which: usize, at_once: u64) -> Option<Times> {
        let tries = WANTED[which].load(Relaxed);
        let mut sorted = SORTED.borrow();
        let sorted = &mut sorted[..tries];
        for (sorted, time) in sorted.iter_mut().zip(&TIMES[which]) {
            *sorted = time.swap(NOT_WRITTEN, Relaxed);
        }
        sorted.sort_unstable();
        if sorted.last().is_none_or(|last| *last == NOT_WRITTEN) {
            return None;
        }
        let middle = &sorted[tries / 100..=tries * 99 / 100];
        Some(Times {
            tries,
            at_once,
            mean: middle.iter().sum::<u64>() * 1000 / middle.len() as u64,
            smallest: sorted[0],
            p1: sorted[tries / 100],
            median: sorted[tries / 2],
            p99: sorted[tries * 99 / 100],
            largest: sorted[tries - 1],
        })
    }
}

struct OrNone(Option<usize>);

impl fmt::Display for OrNone {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.0 {
            Some(number) => number.fmt(f),
            None => f.write_str("-"),
        }
    }
}

/// With two digits behind the point. Holds ps.
#[derive(Clone, Copy)]
struct Ns(u64);

impl Ns {
    fn of(steps: u64, times: u64) -> Ns {
        // us for a million times as many steps are ps.
        Ns(timer::to_us(steps * 1_000_000) / times)
    }
}

impl fmt::Display for Ns {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}.{:02}", self.0 / 1000, self.0 % 1000 / 10)
    }
}

/// Before the first `record` of a row.
fn prepare(tries: usize) {
    for time in TIMES.as_flattened() {
        time.store(NOT_WRITTEN, Relaxed);
    }
    for wanted in &WANTED {
        wanted.store(tries, Relaxed);
    }
}

/// With the tries before those that count. They bring code and data into the caches.
fn with_warm(tries: usize) -> usize {
    tries + warm(tries)
}

fn warm(tries: usize) -> usize {
    (tries / 100).max(3)
}

/// How often tasks have to do the work that they time themselves.
fn wanted_with_warm() -> usize {
    with_warm(WANTED[0].load(Relaxed))
}

/// `number` counts from 0, with those that only warm up. There may be more than are wanted.
fn record(number: usize, time: u64) {
    record_in(0, number, time);
}

fn record_in(which: usize, number: usize, time: u64) {
    let wanted = WANTED[which].load(Relaxed);
    if let Some(place) = number.checked_sub(warm(wanted))
        && place < wanted
    {
        TIMES[which][place].store(time, Relaxed);
    }
}

/// For what comes by itself, so that its number is not known before. Each `place` once, from 0 on.
fn gather(which: usize, place: usize, time: u64) {
    if let Some(entry) = TIMES[which].get(place) {
        entry.store(time, Relaxed);
    }
}

/// How many came, after `prepare` and `gather`.
fn gathered(which: usize, count: usize) {
    WANTED[which].store(count.min(TRIES), Relaxed);
}

/// Times the work.
fn fill(tries: usize, work: impl FnMut()) {
    fill_after(tries, || {}, work);
}

/// The same with something before each try that is not in its time.
fn fill_after(tries: usize, mut before: impl FnMut(), mut work: impl FnMut()) {
    prepare(tries);
    for number in 0..with_warm(tries) {
        before();
        let start = time_stamp();
        work();
        record(number, time_stamp() - start);
    }
}

/// A run of tasks leaves the timer set, and its interrupt may be waiting already. Without this it comes
/// into what is measured next. Interrupts are off, and the timer has a handler if it was ever set.
fn end_timer_of_last_run() {
    // SAFETY: 0 stops the timer. The interrupt that waits comes after the `nop`.
    unsafe {
        timer::write(timer::INITIAL_COUNT, 0);
        asm!("sti", "nop", "cli", options(nostack));
    }
}

/// Times work that is done a million times. The shortest of three: what comes from outside only makes
/// it longer.
fn time_million(mut work: impl FnMut()) -> u64 {
    let time = |_| {
        let start = time_stamp();
        work();
        time_stamp() - start
    };
    (0..3).map(time).min().expect("three")
}

/// The CPU has finished all instructions before the first `LFENCE`, and starts none behind the second
/// one before the time is read. A write to memory may still wait to go into the cache.
#[inline(always)]
fn time_stamp() -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: reads a counter. No `nomem`, so the compiler moves no access to memory over it.
    unsafe {
        asm!("lfence", "rdtsc", "lfence", out("eax") low, out("edx") high, options(nostack, preserves_flags));
    }
    u64::from(high) << 32 | u64::from(low)
}

/// Without it the CPU is a program, or a real one: nothing to leave.
fn is_kvm() -> bool {
    let hypervisor = __cpuid(1).ecx & 1 << 31 != 0;
    let name = __cpuid(0x4000_0000);
    hypervisor
        && [name.ebx, name.ecx, name.edx].map(u32::to_le_bytes) == [*b"KVMK", *b"VMKV", *b"M\0\0\0"]
}

fn greatest_common_divisor(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}
