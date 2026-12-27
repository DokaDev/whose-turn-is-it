// SPDX-License-Identifier: GPL-2.0-or-later
//! The registers that the kernel itself does not use: vector registers of 128 and 256 bits with their
//! control register, and those of the x87 unit. Each task has a place to keep them.

use core::arch::asm;
use core::arch::x86_64::{__cpuid, __cpuid_count};
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::stacks::TASKS;

/// Which tasks get them saved and loaded at a switch.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Saved {
    Never,
    /// Those that said they use them.
    ForUsers,
    Always,
}

/// Bits of `XCR0`: x87, 128 bits, 256 bits.
const PARTS: u32 = 0b111;

const WORDS: usize = 128;

/// `xsave` and `xrstor` want an address that is a multiple of 64.
#[repr(align(64))]
struct Area([AtomicU64; WORDS]);

/// One for each task, then one for the main stack.
static AREAS: [Area; TASKS + 1] = [const { Area([const { AtomicU64::new(0) }; WORDS]) }; TASKS + 1];

/// Turns them on. Returns whether the CPU has them.
pub fn start() -> bool {
    const XSAVE: u32 = 1 << 26;
    const AVX: u32 = 1 << 28;
    if __cpuid(1).ecx & (XSAVE | AVX) != XSAVE | AVX {
        println!("NO_VECTORS the CPU has no xsave or no registers of 256 bits");
        return false;
    }
    // SAFETY: the CPU has all of it, the kernel uses none of it, and the bits are those that turn the
    // registers on: in CR0 no emulation, no exception at the first use, errors as exceptions; in CR4
    // the 128-bit registers, their exception, and `xsave`.
    unsafe {
        asm!(
            "mov {word}, cr0",
            "and {word}, {cr0_off}",
            "or {word}, {cr0_on}",
            "mov cr0, {word}",
            "mov {word}, cr4",
            "or {word}, {cr4_on}",
            "mov cr4, {word}",
            "xsetbv",
            word = out(reg) _,
            cr0_off = const !(1_i64 << 2 | 1 << 3),
            cr0_on = const 1 << 1 | 1 << 5,
            cr4_on = const 1 << 9 | 1 << 10 | 1 << 18,
            in("ecx") 0,
            in("eax") PARTS,
            in("edx") 0,
            options(nostack),
        );
    }
    // For the parts that are on now.
    let size = __cpuid_count(0xd, 0).ebx;
    println!("VECTORS bytes={size}");
    assert!(
        size as usize <= size_of::<Area>(),
        "more than there is room for"
    );
    true
}

/// Everything as after a reset, for a new task.
pub fn reset(owner: usize) {
    /// All exceptions masked, rounding to the nearest.
    const CONTROL: u64 = 0x1f80;
    const CONTROL_X87: u64 = 0x037f;
    let words = &AREAS[owner].0;
    // The bits that say which parts are there are 0 as well. Then `xrstor` gives the parts their
    // first values, but takes the control register from here. `load_control` takes both.
    words.iter().for_each(|word| word.store(0, Relaxed));
    words[0].store(CONTROL_X87, Relaxed);
    words[3].store(CONTROL, Relaxed);
}

pub fn save(owner: usize) {
    // SAFETY: the area is aligned and large enough, and belongs to the owner alone.
    unsafe {
        asm!("xsave64 [{}]", in(reg) &AREAS[owner], in("eax") PARTS, in("edx") 0, options(nostack, preserves_flags));
    }
}

pub fn load(owner: usize) {
    // SAFETY: the area was written by `reset` or `save`. The kernel itself keeps nothing in them.
    unsafe {
        asm!("xrstor64 [{}]", in(reg) &AREAS[owner], in("eax") PARTS, in("edx") 0, options(nostack, preserves_flags));
    }
}

/// Only the two control registers, in the same places as `save`. That is enough for code that calls a
/// switch: a call may change all the rest, but has to leave the way of rounding as it was.
pub fn save_control(owner: usize) {
    // SAFETY: as in `save`.
    unsafe {
        asm!("fnstcw [{0}]", "stmxcsr [{0} + 24]", in(reg) &AREAS[owner], options(nostack, preserves_flags));
    }
}

pub fn load_control(owner: usize) {
    // SAFETY: as in `load`.
    unsafe {
        asm!("fldcw [{0}]", "ldmxcsr [{0} + 24]", in(reg) &AREAS[owner], options(nostack, preserves_flags));
    }
}
