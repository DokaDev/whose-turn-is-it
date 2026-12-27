// SPDX-License-Identifier: GPL-2.0-or-later
//! The time after a switch: a task reads its own memory twice in each turn, one word of every 64
//! bytes, and all others do the same with theirs. What the first time takes longer than the second is
//! what the others have pushed out of the caches.
//!
//! `order=forward` goes from the first address to the last. The CPU sees that, reads ahead, and works on
//! several reads at once. With `order=chain` each word says where the next one is, in an order that looks
//! random, so each read has to wait for the one before.
//!
//! The memory is part of the image, in pages of 4 KiB. All tasks use the same tables, so nothing is
//! removed from the TLB at a switch, but the pages of 8 tasks may be more than it holds. The rows with
//! `pages=2MiB` read the same memory through the direct map, where the pages are larger: what they take
//! less is the TLB. The code is the same for all tasks: a task with code of its own has to read that
//! again too.

use core::fmt;
use core::hint::black_box;
use core::slice;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use crate::cpu::{InterruptsOff, Shared};
use crate::stacks::TASKS;
use crate::tasks::{self, Way};
use crate::timer;

use super::added::{look_up, top_table};
use super::{Left, Rows, SORTED, prepare, record_in, time_stamp, wanted_with_warm, with_warm};

/// Words in the 64 bytes that a cache holds in one piece.
const LINE: usize = 8;
const LARGEST_KIB: usize = 4096;
const WORDS: usize = LARGEST_KIB * 1024 / 8;
/// 2 MiB before and behind it that nobody reads: at the ends of the image the direct map has small
/// pages.
const MARGIN: usize = (2 << 20) / 8;

/// The parts that the tasks use lie one behind the other, without gaps for the smaller sizes too:
/// at distances of 4 MiB they would all lie in the same few places of a cache.
static MEMORY: [AtomicU64; MARGIN + WORDS * TASKS + MARGIN] =
    [const { AtomicU64::new(0) }; MARGIN + WORDS * TASKS + MARGIN];
static DONE: AtomicBool = AtomicBool::new(false);
/// From the memory in the image to the same in the direct map.
static DISTANCE: AtomicU64 = AtomicU64::new(0);
/// How often a pass did not read every line once, or a task had not its own memory.
static WRONG: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
enum Order {
    Forward,
    Chain,
}

impl fmt::Display for Order {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Order::Forward => "forward",
            Order::Chain => "chain",
        })
    }
}

#[derive(Clone, Copy)]
enum Pages {
    Small,
    Large,
}

impl fmt::Display for Pages {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Pages::Small => "4KiB",
            Pages::Large => "2MiB",
        })
    }
}

/// What the tasks read, and how.
#[derive(Clone, Copy)]
struct Reading {
    kib: usize,
    order: Order,
    pages: Pages,
}

pub fn all(rows: &mut Rows) {
    find_direct_map(rows);
    for (kib, tries) in [
        (4, 10_000),
        (32, 10_000),
        (256, 1000),
        (1024, 300),
        (LARGEST_KIB, 100),
    ] {
        for order in [Order::Forward, Order::Chain] {
            let reading = Reading {
                kib,
                order,
                pages: Pages::Small,
            };
            one_size(rows, reading, tries, &[1, 2, TASKS]);
        }
    }
    for (kib, tries) in [(1024, 300), (LARGEST_KIB, 100)] {
        let reading = Reading {
            kib,
            order: Order::Chain,
            pages: Pages::Large,
        };
        one_size(rows, reading, tries, &[1, TASKS]);
    }
}

fn find_direct_map(rows: &mut Rows) {
    let direct_map = rows.info.hhdm_offset;
    let top = top_table();
    let image = MEMORY.as_ptr() as u64;
    let physical = look_up(direct_map, top, image).physical;
    DISTANCE.store((direct_map + physical).wrapping_sub(image), Relaxed);
    // The addresses that the tasks use.
    let start = |pages| {
        let reading = Reading {
            kib: LARGEST_KIB,
            order: Order::Chain,
            pages,
        };
        memory(0, reading).as_ptr() as u64
    };
    let mut wrong = 0;
    let mut small = 0;
    for offset in (0..(WORDS * TASKS * 8) as u64).step_by(4096) {
        let expected = physical + (MARGIN * 8) as u64 + offset;
        let in_image = look_up(direct_map, top, start(Pages::Small) + offset);
        let in_direct_map = look_up(direct_map, top, start(Pages::Large) + offset);
        let same = in_image.physical == expected && in_direct_map.physical == expected;
        wrong += u64::from(!same || in_image.size != 4 << 10);
        small += u64::from(in_direct_map.size != 2 << 20);
    }
    let name = format_args!("read pages=2MiB");
    rows.check(name, "pages in another place", wrong, 0);
    rows.check(name, "small pages", small, 0);
}

fn memory(task: usize, Reading { kib, pages, .. }: Reading) -> &'static [AtomicU64] {
    let words = kib * 1024 / 8;
    let memory = &MEMORY[MARGIN + task * words..][..words];
    match pages {
        Pages::Small => memory,
        Pages::Large => {
            let address = (memory.as_ptr() as u64).wrapping_add(DISTANCE.load(Relaxed));
            // SAFETY: the same memory, as `find_direct_map` has looked up page by page. It is only used
            // as atomic numbers, and never goes away.
            unsafe { slice::from_raw_parts(address as *const AtomicU64, words) }
        }
    }
}

/// The first word of each line gets the number of the line that is next in the chain. The chain visits
/// every line once and ends where it began: that is so for a power of two lines, a factor that is 1
/// modulo 4, and an odd number that is added. Returns how many lines it has until it is back at the
/// first one, without those that lie right behind the one before: the sum of what is read is the same
/// for some shorter chains.
fn make_chain(memory: &[AtomicU64]) -> usize {
    let lines = memory.len() / LINE;
    for line in 0..lines {
        let next = (line * 1_664_525 + 1_013_904_223) % lines;
        memory[line * LINE].store(next as u64, Relaxed);
    }
    let (mut line, mut visited) = (0, 0);
    for _ in 0..lines {
        let next = memory[line * LINE].load(Relaxed) as usize;
        visited += usize::from(next != line + 1);
        line = next;
        if line == 0 {
            break;
        }
    }
    visited
}

/// Reads so many lines of the chain from this one on. Returns the sum of what was read, and the next line.
fn read_chain(memory: &[AtomicU64], mut line: u64, count: usize) -> (u64, u64) {
    let mut sum = 0;
    for _ in 0..count {
        line = memory[line as usize * LINE].load(Relaxed);
        sum += line;
    }
    (sum, line)
}

/// The same sum as with the chain.
fn read_forward(memory: &[AtomicU64]) -> u64 {
    let lines = memory.iter().step_by(LINE);
    lines.map(|word| word.load(Relaxed)).sum()
}

#[inline(never)]
fn read_all(order: Order, memory: &[AtomicU64]) -> u64 {
    match order {
        Order::Forward => read_forward(memory),
        Order::Chain => read_chain(memory, 0, memory.len() / LINE).0,
    }
}

/// The numbers of all lines together.
fn expected_sum(memory: &[AtomicU64]) -> u64 {
    let lines = (memory.len() / LINE) as u64;
    lines * (lines - 1) / 2
}

/// Reads all of it 20 times with a look at the clock every 8 lines. Returns the longest time between
/// two looks. For each place it is the shortest of the 20: an interrupt of the real machine does not
/// come in the same place every time.
fn longest_gap(order: Order, memory: &[AtomicU64]) -> u64 {
    const AT_ONCE: usize = 8;
    let mut gaps = SORTED.borrow();
    let gaps = &mut gaps[..memory.len() / LINE / AT_ONCE];
    gaps.fill(u64::MAX);
    for _ in 0..20 {
        let mut line = 0;
        let mut last = time_stamp();
        for (part, gap) in memory.chunks(AT_ONCE * LINE).zip(gaps.iter_mut()) {
            match order {
                Order::Forward => {
                    black_box(read_forward(part));
                }
                Order::Chain => (_, line) = read_chain(memory, line, AT_ONCE),
            }
            let now = time_stamp();
            *gap = now.saturating_sub(last).min(*gap);
            last = now;
        }
    }
    gaps.iter().copied().max().expect("at least one")
}

fn one_size(rows: &mut Rows, reading: Reading, tries: usize, counts: &[usize]) {
    for task in 0..TASKS {
        let memory = memory(task, reading);
        let lines = (memory.len() / LINE) as u64;
        let name = format_args!("read KiB={}", reading.kib);
        rows.check(name, "lines in the chain", make_chain(memory) as u64, lines);
    }
    let longest_gap = longest_gap(reading.order, memory(0, reading));
    for count in counts {
        one_count(rows, reading, tries, *count, longest_gap);
    }
}

fn one_count(rows: &mut Rows, reading: Reading, tries: usize, count: usize, longest_gap: u64) {
    /// What all tasks read.
    static READING: Shared<Option<Reading>> = Shared::new(None);
    fn turns(_: u64) {
        let own = tasks::running();
        let reading = {
            let _off = InterruptsOff::new();
            READING.borrow().expect("written before the start")
        };
        let memory = memory(own, reading);
        let expected = expected_sum(memory);
        // In a word that nobody reads: this memory belongs to one task alone.
        let mark = &memory[1];
        mark.store(own as u64, Relaxed);
        let mut number = 0;
        while !DONE.load(Relaxed) {
            for which in [0, 1] {
                let start = time_stamp();
                let sum = read_all(reading.order, memory);
                let time = time_stamp() - start;
                if own == 0 {
                    record_in(which, number, time);
                }
                if sum != expected {
                    WRONG.fetch_add(1, Relaxed);
                }
            }
            number += 1;
            if own == 0 && number == wanted_with_warm() {
                DONE.store(true, Relaxed);
            }
            tasks::give_up();
        }
        if mark.load(Relaxed) != own as u64 {
            WRONG.fetch_add(1, Relaxed);
        }
    }

    *READING.borrow() = Some(reading);
    DONE.store(false, Relaxed);
    prepare(tries);
    tasks::begin(Way::GivingUp, 0);
    for task in 0..count {
        tasks::start(task, turns, 0).expect("a free number");
    }
    let ran = tasks::run(timer::from_us(60_000_000));

    let Reading { kib, order, pages } = reading;
    let name = format_args!("read KiB={kib} order={order} tasks={count} pages={pages}");
    let mut row = |which, pass| {
        rows.row_of(
            which,
            Left::ByGap(longest_gap),
            format_args!("{name} pass={pass}"),
            1,
            "one word of each 64 bytes, right after the switch or right after that",
        )
    };
    let passes = (row(0, "first"), row(1, "second"));
    // Nothing that the others do makes the second one longer.
    if let (Some(first), Some(second)) = passes
        && rows.exit.is_some()
        && second.mean > first.mean / 2 * 3
    {
        rows.fail(name, format_args!("the second pass took longer"));
    }
    rows.all_ended(name, &ran);
    rows.check(
        name,
        "passes that did not read every line of their own",
        WRONG.swap(0, Relaxed),
        0,
    );
    // Task 0 sees that it is done one turn later. Alone it gives up, but there is no switch.
    let rounds = with_warm(tries) as u64;
    for (task, turns) in ran.counts.turns.into_iter().enumerate().take(count) {
        let expected = match (count, task) {
            (1, _) => 1,
            (_, 0) => rounds + 1,
            _ => rounds,
        };
        rows.check(name, "turns", turns, expected);
    }
}
