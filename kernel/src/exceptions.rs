// SPDX-License-Identifier: GPL-2.0-or-later
//! The interrupt table, and the report every exception ends in.

use core::arch::{asm, global_asm};
use core::ops::Range;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use crate::machine;
use crate::segments::{self, Table};
use crate::stacks::Stack;
use crate::tasks;

/// Of the exceptions.
const COUNT: usize = 32;
pub const DEBUG: u64 = 1;
pub const DOUBLE_FAULT: u64 = 8;
#[cfg(feature = "page-fault")]
pub const PAGE_FAULT: u64 = 14;

/// Two words for each vector. One without a gate ends in a general protection fault, and the error
/// code has the vector from bit 3 on.
static GATES: [AtomicU64; 256 * 2] = [const { AtomicU64::new(0) }; 256 * 2];

/// Vector, and first and last address in `cr2`, of the exception this run is made for.
static EXPECTED: [AtomicU64; 3] = [
    AtomicU64::new(u64::MAX),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
static IN_TASK: AtomicBool = AtomicBool::new(false);

const NAMES: [&str; COUNT] = [
    "DE", "DB", "NMI", "BP", "OF", "BR", "UD", "NM", "DF", "9", "TS", "NP", "SS", "GP", "PF", "15",
    "MF", "AC", "MC", "XM", "VE", "CP", "22", "23", "24", "25", "26", "27", "HV", "VC", "SX", "31",
];

const REGISTERS: [&str; 15] = [
    "r15", "r14", "r13", "r12", "r11", "r10", "r9", "r8", "rdi", "rsi", "rbp", "rbx", "rdx", "rcx",
    "rax",
];

/// What lies on the stack when `exception` is called, the same for all 32.
#[repr(C)]
struct Frame {
    /// In the order of `REGISTERS`.
    registers: [u64; 15],
    vector: u64,
    /// 0 for the exceptions without one.
    error_code: u64,
    /// Undefined for a double fault.
    rip: u64,
    cs: u64,
    rflags: u64,
    rsp: u64,
    ss: u64,
}

// The CPU pushes ss, rsp, rflags, cs, rip, and an error code for some exceptions. The entries push
// a 0 for the others, then the number. Every entry has 16 bytes. The CPU aligns the stack to 16
// before it pushes, and 22 words later it is aligned again, as a call needs it.
global_asm!(
    r#"
    .pushsection .text.exception_entries, "ax", @progbits
    .balign 16
exception_entries:
    .irp vector, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    .balign 16
    .if ({with_error_code} >> \vector) & 1 == 0
    push 0
    .endif
    push \vector
    jmp 2f
    .endr
    .balign 16
2:
    push rax
    push rcx
    push rdx
    push rbx
    push rbp
    push rsi
    push rdi
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    mov rdi, rsp
    mov rsi, cr2
    cld
    call {exception}
    ud2
    .popsection
    "#,
    // 8, 10 to 14, 17, 21, 29, 30.
    with_error_code = const 0x6022_7d00_u32,
    exception = sym exception,
);

unsafe extern "C" {
    static exception_entries: u8;
}

pub fn start() {
    for vector in 0..COUNT as u64 {
        report(vector);
    }
    let table = Table::new(&GATES);
    // SAFETY: the table is static and all gates lead to the entries above.
    unsafe {
        asm!("lidt [{}]", in(reg) &table, options(readonly, nostack, preserves_flags));
    }
}

/// The exception ends in the report. So do all until `set_handler`.
pub fn report(vector: u64) {
    let stack = if vector == DOUBLE_FAULT {
        segments::DOUBLE_FAULT_STACK
    } else {
        0
    };
    let entry = &raw const exception_entries as u64 + vector * 16;
    set_gate(vector, entry, stack);
}

/// `handler` runs on the stack of what it interrupts, with interrupts off, and ends with `iretq`.
pub fn set_handler(vector: u64, handler: extern "C" fn()) {
    set_gate(vector, handler as usize as u64, 0);
}

/// `stack` is a number of a stack in the task state segment, or 0 to stay on the current one.
fn set_gate(vector: u64, entry: u64, stack: u8) {
    // An interrupt gate, present: interrupts stay off in the handler.
    let low = entry & 0xffff
        | u64::from(segments::CODE) << 16
        | u64::from(stack) << 32
        | 0x8e << 40
        | (entry >> 16 & 0xffff) << 48;
    let gate = vector as usize * 2;
    GATES[gate].store(low, Relaxed);
    GATES[gate + 1].store(entry >> 32, Relaxed);
}

/// From now on this exception, with an address in this range, is what the run is made for.
pub fn expect(vector: u64, addresses: Range<u64>) {
    EXPECTED[1].store(addresses.start, Relaxed);
    EXPECTED[2].store(addresses.end - 1, Relaxed);
    EXPECTED[0].store(vector, Relaxed);
}

/// The same in a task. The report does not end the machine, but `tasks::run`.
pub fn expect_in_task(vector: u64, addresses: Range<u64>) {
    IN_TASK.store(true, Relaxed);
    expect(vector, addresses);
}

/// Called by the entries. Ends the machine, or the tasks if one of them is expected to cause this.
extern "C" fn exception(frame: &Frame, cr2: u64) -> ! {
    println!(
        "\nEXCEPTION vector={} name={} error={:#x} cr2={cr2:#x} rip={:#x} rsp={:#x}",
        frame.vector, NAMES[frame.vector as usize], frame.error_code, frame.rip, frame.rsp,
    );
    print!(
        "REGISTERS cs={:#x} ss={:#x} rflags={:#x}",
        frame.cs, frame.ss, frame.rflags
    );
    for (name, value) in REGISTERS.iter().zip(frame.registers).rev() {
        print!(" {name}={value:#x}");
    }
    println!();
    if let Some(stack) = Stack::all().find(|stack| stack.guard().contains(&cr2)) {
        println!("STACK_OVERFLOW stack={stack}");
    }
    let [vector, first, last] = EXPECTED.each_ref().map(|word| word.load(Relaxed));
    let expected = frame.vector == vector && (first..=last).contains(&cr2);
    println!("EXCEPTION_EXPECTED {expected}");
    if expected && IN_TASK.swap(false, Relaxed) {
        EXPECTED[0].store(u64::MAX, Relaxed);
        // The CPU keeps no record of being in a handler, so it can be left for another stack.
        tasks::abandon();
    }
    machine::exit(if expected {
        machine::SUCCESS
    } else {
        machine::FAILURE
    })
}
