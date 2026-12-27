// SPDX-License-Identifier: GPL-2.0-or-later
//! All tasks add to one number in memory: read, add, write.

use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::cpu::InterruptsOff;
use crate::stacks::TASKS;
use crate::tasks::{self, HeldBack, Way};
use crate::timer;

use super::{TURN_US, cooperate, is_time_left, report, run_for, unless_time_is_over};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Protection {
    None,
    InterruptsOff,
    HeldBack,
}

impl Protection {
    const ALL: [Protection; 3] = [
        Protection::None,
        Protection::InterruptsOff,
        Protection::HeldBack,
    ];
}

pub static NUMBER: AtomicU64 = AtomicU64::new(0);

/// In steps, because the compiler could make one instruction of it, and that cannot be cut. The jump
/// changes nothing for a CPU. QEMU without KVM translates code in blocks that end at a jump, and takes
/// interrupts only between two blocks: without it no addition was ever lost there.
pub fn add_one() {
    // SAFETY: only writes to the number, which any value fits.
    unsafe {
        asm!(
            "mov {value}, [rip + {number}]",
            "jmp 2f",
            "2:",
            "add {value}, 1",
            "mov [rip + {number}], {value}",
            value = out(reg) _,
            number = sym NUMBER,
            options(nostack),
        );
    }
}

pub fn additions(way: Way, protection: Protection) -> bool {
    /// Between two looks at the clock. Then the task gives up or looks, in the ways where it has to.
    const AT_ONCE: u64 = 1000;
    static MADE: AtomicU64 = AtomicU64::new(0);

    /// Gets both as one number, their places in the two lists.
    fn add(told: u64) {
        let way = Way::ALL[told as usize % 4];
        let protection = Protection::ALL[told as usize / 4];
        let mut made = 0;
        while is_time_left() {
            for _ in 0..AT_ONCE {
                match protection {
                    Protection::None => add_one(),
                    Protection::InterruptsOff => {
                        let _off = InterruptsOff::new();
                        add_one();
                    }
                    Protection::HeldBack => {
                        let _held_back = HeldBack::new();
                        add_one();
                    }
                }
            }
            made += AT_ONCE;
            cooperate(way);
        }
        // One instruction, so it cannot be cut.
        MADE.fetch_add(made, Relaxed);
    }

    let told = way as u64 + 4 * protection as u64;
    NUMBER.store(0, Relaxed);
    MADE.store(0, Relaxed);
    tasks::begin(way, timer::from_us(TURN_US));
    for task in 0..TASKS {
        tasks::start(task, add, told).expect("a free number");
    }
    let ran = run_for(100_000);
    let made = MADE.load(Relaxed);
    let lost = made - NUMBER.load(Relaxed);
    let turns: u64 = ran.counts.turns.iter().sum();
    let came_out = match lost {
        _ if turns < 2 * TASKS as u64 => "too_few_turns",
        0 => "right",
        _ => "some_lost",
    };
    let expected = if way.cuts_off() && protection == Protection::None {
        "some_lost"
    } else {
        "right"
    };
    report(
        format_args!("additions way={way} protection={protection:?}"),
        expected,
        unless_time_is_over(ran.end, came_out),
        format_args!(
            "made={made} lost={lost} turns={turns} cuts={}",
            ran.counts.cuts
        ),
    )
}
