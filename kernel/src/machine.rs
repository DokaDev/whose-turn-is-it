// SPDX-License-Identifier: GPL-2.0-or-later
//! COM1 at 115200 8N1, and the QEMU device that ends the virtual machine.

use core::arch::asm;
use core::fmt;

const COM1: u16 = 0x3f8;
const LINE_STATUS: u16 = COM1 + 5;
const HOLDING_EMPTY: u8 = 1 << 5;
const ALL_SENT: u8 = 1 << 6;

/// Writing to the port cannot fail, so the result is ignored.
macro_rules! print {
    ($($text:tt)*) => {{
        let _ = core::fmt::Write::write_fmt(&mut $crate::machine::Serial, format_args!($($text)*));
    }};
}

macro_rules! println {
    () => {
        print!("\n")
    };
    ($($text:tt)*) => {
        print!("{}\n", format_args!($($text)*))
    };
}

pub struct Serial;

impl Serial {
    /// Waits for the last output of the firmware, then sets up the port.
    pub fn start() {
        wait_for(ALL_SENT);
        for (offset, value) in [
            (1, 0x00), // no interrupts
            (3, 0x80), // the next two writes set the divisor
            (0, 0x01), // 115200 baud
            (1, 0x00),
            (3, 0x03), // 8N1
            (2, 0x07), // FIFO on and empty
        ] {
            // SAFETY: these are the registers of the first serial port, and nothing else uses it.
            unsafe { out8(COM1 + offset, value) };
        }
    }
}

impl fmt::Write for Serial {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            wait_for(HOLDING_EMPTY);
            // SAFETY: the data register of the first serial port takes any byte.
            unsafe { out8(COM1, byte) };
        }
        Ok(())
    }
}

pub const SUCCESS: u32 = 0x10;
pub const FAILURE: u32 = 0x11;

/// QEMU ends with the status `value * 2 + 1`. A machine without the device stops here.
pub fn exit(value: u32) -> ! {
    wait_for(ALL_SENT);
    // SAFETY: port 0xf4 belongs to isa-debug-exit in the virtual machine this kernel is made for.
    unsafe {
        asm!("out dx, eax", in("dx") 0xf4_u16, in("eax") value, options(nomem, nostack, preserves_flags));
    }
    loop {
        // SAFETY: stops the CPU with interrupts off; no memory is touched.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}

/// What `clock` says at the start and at the end of 50 ms, by the third channel of the programmable
/// interval timer.
pub fn over_50_ms<T>(clock: impl Fn() -> T) -> (T, T) {
    /// It counts down at 1193182 Hz.
    const COUNTER: u16 = 0x42;
    const COMMAND: u16 = 0x43;
    /// Bit 0 lets the channel count, bit 1 is the speaker, bit 5 the output of the channel.
    const CONTROL: u16 = 0x61;
    const ENDED: u8 = 1 << 5;

    let [low, high] = ((1_193_182 / 20) as u16).to_le_bytes();
    // SAFETY: nothing else uses this channel, and it raises no interrupt.
    unsafe {
        // Only bits 0 to 3 can be written.
        out8(CONTROL, in8(CONTROL) & 0b1100 | 1);
        // Both bytes of the count, and one run after which the output goes up.
        out8(COMMAND, 0b1011_0000);
        out8(COUNTER, low);
        out8(COUNTER, high);
        let start = clock();
        while in8(CONTROL) & ENDED == 0 {}
        (start, clock())
    }
}

fn wait_for(status: u8) {
    // SAFETY: reading the line status register only clears its error bits.
    while unsafe { in8(LINE_STATUS) } & status == 0 {}
}

/// # Safety
/// The write must not make a device break memory or code that is in use.
pub unsafe fn out8(port: u16, value: u8) {
    // SAFETY: the caller answers for the effect of the write.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

/// # Safety
/// The read must not make a device break memory or code that is in use.
unsafe fn in8(port: u16) -> u8 {
    let value;
    // SAFETY: the caller answers for the effect of the read.
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    }
    value
}
