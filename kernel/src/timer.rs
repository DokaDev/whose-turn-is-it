// SPDX-License-Identifier: GPL-2.0-or-later
//! The local interrupt controller in x2APIC mode, where its registers are model specific registers,
//! its timer, and the old interrupt controller out of the way.
//!
//! The timer runs once for each time it is set. Times are steps of the time stamp counter.

use core::arch::asm;
use core::arch::x86_64::__cpuid;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::cpu;
use crate::exceptions::set_handler;
use crate::machine::{self, out8};

/// Vectors. The old controller gets 0x20 to 0x2f.
pub const TIMER: u64 = 0x40;
const SPURIOUS: u64 = 0xff;
const OLD: u8 = 0x20;

const APIC_BASE: u32 = 0x1b;
const ENABLED: u64 = 1 << 11;
const X2APIC: u64 = 1 << 10;

pub const END_OF_INTERRUPT: u32 = 0x80b;
const SPURIOUS_VECTOR: u32 = 0x80f;
const SOFTWARE_ENABLE: u64 = 1 << 8;
/// Each has 256 bits in eight registers.
const IN_SERVICE: u32 = 0x810;
const REQUESTED: u32 = 0x820;
const TIMER_VECTOR: u32 = 0x832;
const MASKED: u64 = 1 << 16;
pub const INITIAL_COUNT: u32 = 0x838;
pub const CURRENT_COUNT: u32 = 0x839;
const DIVIDE: u32 = 0x83e;
const TO_ITSELF: u32 = 0x83f;
const DIVIDE_BY_1: u64 = 0b1011;

/// Steps of the time stamp counter, and of the timer, in `MEASURED_MS`.
static STEPS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
const MEASURED_MS: u64 = 50;

/// How often an interrupt came that nobody asked for: from the old controller or the spurious one.
static NOBODY_ASKED: AtomicU64 = AtomicU64::new(0);

/// Returns whether the CPU has what is needed. Interrupts stay off.
pub fn start() -> bool {
    let features = __cpuid(1);
    if features.ecx & 1 << 21 == 0 {
        println!("NO_TIMER the CPU has no x2APIC mode");
        return false;
    }
    for vector in [SPURIOUS, u64::from(OLD) + 7, u64::from(OLD) + 15] {
        set_handler(vector, nobody_asked);
    }
    // SAFETY: nothing else uses either controller, interrupts are off, and the two vectors at which
    // the masked old one can still raise its line 7 have gates.
    unsafe {
        move_old_controller();
        // From "registers in memory" this takes one write, from "off" it takes two.
        let base = read(APIC_BASE) | ENABLED;
        write(APIC_BASE, base);
        write(APIC_BASE, base | X2APIC);
        write(SPURIOUS_VECTOR, SOFTWARE_ENABLE | SPURIOUS);
        write(TIMER_VECTOR, MASKED | TIMER);
        write(DIVIDE, DIVIDE_BY_1);
    }
    // What the firmware left there would come as soon as interrupts are on.
    let left = |first| {
        // SAFETY: reading them changes nothing.
        (0..8).any(|word| unsafe { read(first + word) } != 0)
    };
    println!(
        "LEFT_BY_FIRMWARE requested={} in_service={}",
        left(REQUESTED),
        left(IN_SERVICE)
    );
    measure();
    // SAFETY: as above. The count is 0, so nothing comes before `set`.
    unsafe { write(TIMER_VECTOR, TIMER) };
    true
}

/// Both rates against the interval timer, which has a known one.
fn measure() {
    // SAFETY: the timer is masked, so only its count changes.
    unsafe { write(INITIAL_COUNT, u64::from(u32::MAX)) };
    let clock = || {
        // SAFETY: reading the count changes nothing.
        let count = u64::from(u32::MAX) - unsafe { read(CURRENT_COUNT) };
        (cpu::now(), count)
    };
    let (start, end) = machine::over_50_ms(clock);
    // SAFETY: as above. 0 stops it.
    unsafe { write(INITIAL_COUNT, 0) };
    STEPS[0].store(end.0 - start.0, Relaxed);
    STEPS[1].store(end.1 - start.1, Relaxed);
    println!(
        "RATES time_stamp_kHz={} timer_kHz={}",
        (end.0 - start.0) / MEASURED_MS,
        (end.1 - start.1) / MEASURED_MS
    );
}

pub fn from_us(microseconds: u64) -> u64 {
    scale(microseconds, STEPS[0].load(Relaxed), MEASURED_MS * 1000)
}

pub fn to_us(steps: u64) -> u64 {
    scale(steps, MEASURED_MS * 1000, STEPS[0].load(Relaxed))
}

fn scale(value: u64, by: u64, of: u64) -> u64 {
    (u128::from(value) * u128::from(by) / u128::from(of)) as u64
}

/// The interrupt comes at this time, or at once if it has passed. Replaces what was set before. If
/// the count is too short for the time, the interrupt comes earlier: who gets it looks at the clock.
pub fn set(time: u64) {
    let steps = time.saturating_sub(cpu::now());
    let [clock, timer] = STEPS.each_ref().map(|steps| steps.load(Relaxed));
    // A count of 0 would stop the timer.
    let count = (scale(steps, timer, clock) + 1).min(u64::from(u32::MAX));
    // SAFETY: the vector has a gate since `tasks::begin`.
    unsafe { write(INITIAL_COUNT, count) };
}

/// Whether an interrupt of the timer waits for interrupts to be turned on.
pub fn is_waiting() -> bool {
    // SAFETY: reading it changes nothing.
    let requested = unsafe { read(REQUESTED + TIMER as u32 / 32) };
    requested >> (TIMER % 32) & 1 != 0
}

/// The CPU sends itself an interrupt that looks like one of the timer.
pub fn interrupt_now() {
    // SAFETY: as in `set`.
    unsafe { write(TO_ITSELF, TIMER) };
}

/// Without it no other interrupt of the timer comes.
pub fn end_of_interrupt() {
    // SAFETY: called once in each interrupt of the timer.
    unsafe { write(END_OF_INTERRUPT, 0) };
}

pub fn nobody_asked_count() -> u64 {
    NOBODY_ASKED.load(Relaxed)
}

/// Neither of the two controllers has marked such an interrupt as being in service, so there is
/// nothing to end.
#[unsafe(naked)]
extern "C" fn nobody_asked() {
    core::arch::naked_asm!("inc qword ptr [rip + {}]", "iretq", sym NOBODY_ASKED)
}

/// Moves its vectors away from those of the exceptions and masks all its lines.
///
/// # Safety
/// Nothing uses it.
unsafe fn move_old_controller() {
    for (port, value) in [
        (0x20, 0x11), // the next three writes to each set it up
        (0xa0, 0x11),
        (0x21, OLD), // vectors
        (0xa1, OLD + 8),
        (0x21, 0x04), // the second one is at line 2 of the first
        (0xa1, 0x02),
        (0x21, 0x01), // mode
        (0xa1, 0x01),
        (0x21, 0xff), // masks
        (0xa1, 0xff),
    ] {
        // SAFETY: the caller answers for it.
        unsafe { out8(port, value) };
    }
}

/// # Safety
/// The register exists.
pub unsafe fn read(register: u32) -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: the caller answers for it. Reading these registers changes nothing.
    unsafe {
        asm!("rdmsr", in("ecx") register, out("eax") low, out("edx") high, options(nomem, nostack, preserves_flags));
    }
    u64::from(high) << 32 | u64::from(low)
}

/// # Safety
/// The register exists, takes the value, and what the CPU does then breaks nothing.
pub unsafe fn write(register: u32, value: u64) {
    // SAFETY: the caller answers for it.
    unsafe {
        asm!("wrmsr", in("ecx") register, in("eax") value as u32, in("edx") (value >> 32) as u32, options(nostack, preserves_flags));
    }
}
