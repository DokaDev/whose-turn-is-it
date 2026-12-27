// SPDX-License-Identifier: GPL-2.0-or-later
//! What is added to a switch: vector registers saved for one task and loaded for the other, and other
//! page tables.
//!
//! A CPU may leave out parts of the registers that are not in use, or have not changed since they
//! were loaded. So the rows say what the registers were used for. Which parts the CPU saw as being in
//! use and which it left out is found out for each row, and stands behind the bar.

use core::arch::x86_64::__cpuid_count;
use core::arch::{asm, naked_asm};
use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::known;
use crate::stacks::Stack;
use crate::switch::first;
use crate::tasks::Way;
use crate::vectors::Saved;

use super::switch::{Form, GivenUp, as_a_task, both, form};
use super::{Rows, TRIES, fill, fill_after};

const AT_ONCE: u64 = 100;

/// Bits of `XCR0`: x87, 128 bits, 256 bits.
const PARTS_128: u32 = 0b011;
const PARTS_256: u32 = 0b111;
/// A word of each part in an area, not one of the control registers: the first x87 register, the first
/// vector register, and the upper half of that.
const WORD_OF_PART: [usize; 3] = [32 / 8, 160 / 8, 576 / 8];
/// Where the area says which parts were in use.
const IN_USE: usize = 512 / 8;

const WORDS: usize = 128;

#[repr(align(64))]
struct Area([AtomicU64; WORDS]);

/// None of the values that the registers have.
const MARK: u64 = 0x5555;

/// One for each of two tasks.
static AREAS: [Area; 2] = [const { Area([const { AtomicU64::new(0) }; WORDS]) }; 2];

pub fn all(rows: &mut Rows) {
    vectors(rows);
    top_tables(rows);
    for given_up in &GIVEN_UP {
        as_a_task(rows, given_up);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Used {
    Not,
    /// 128 bits written before each save. The upper halves are 0.
    Written128,
    Written256,
    /// All 256 bits have values, but nobody has written them since they were loaded.
    Unchanged,
}

impl fmt::Display for Used {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Used::Not => "not_used",
            Used::Written128 => "128_written",
            Used::Written256 => "256_written",
            Used::Unchanged => "256_unchanged",
        })
    }
}

impl Used {
    /// What a task does in its turn.
    #[inline(always)]
    fn turn(self) {
        match self {
            Used::Not | Used::Unchanged => {}
            Used::Written128 => write_128(),
            Used::Written256 => write_256(),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Instruction {
    Xsave,
    Xsaveopt,
}

impl Instruction {
    #[inline(always)]
    fn save(self, task: usize, parts: u32) {
        let area = &AREAS[task];
        // SAFETY: the area is aligned, and large enough for all parts that are on: `vectors::start`
        // has compared the same size.
        unsafe {
            match self {
                Instruction::Xsave => {
                    asm!("xsave64 [{}]", in(reg) area, in("eax") parts, in("edx") 0, options(nostack, preserves_flags));
                }
                Instruction::Xsaveopt => {
                    asm!("xsaveopt64 [{}]", in(reg) area, in("eax") parts, in("edx") 0, options(nostack, preserves_flags));
                }
            }
        }
    }
}

#[inline(always)]
fn load(task: usize, parts: u32) {
    // SAFETY: the area was written by `reset` or `save`. The kernel itself keeps nothing in them.
    unsafe {
        asm!("xrstor64 [{}]", in(reg) &AREAS[task], in("eax") parts, in("edx") 0, options(nostack, preserves_flags));
    }
}

/// Everything as after a reset.
fn reset(task: usize) {
    let words = &AREAS[task].0;
    words.iter().for_each(|word| word.store(0, Relaxed));
    words[0].store(known::control(0) >> 32, Relaxed);
    words[3].store(known::control(0) & 0xffff_ffff, Relaxed);
}

macro_rules! write_registers {
    ($name:ident, $register:literal) => {
        /// The values do not matter, only that they are not 0.
        #[inline(always)]
        fn $name() {
            static VALUES: [u64; 4] = [1, 2, 3, 4];
            // SAFETY: the kernel itself keeps nothing in these registers.
            unsafe {
                asm!(
                    ".irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15",
                    concat!("vmovdqu ", $register, "\\n, [{}]"),
                    ".endr",
                    in(reg) &VALUES,
                    options(nostack, preserves_flags, readonly),
                );
            }
        }
    };
}
write_registers!(write_128, "xmm");
write_registers!(write_256, "ymm");

fn vectors(rows: &mut Rows) {
    use Instruction::{Xsave, Xsaveopt};

    // What the rows with registers that are written have in them beside the saving.
    for used in [Used::Written128, Used::Written256] {
        let name = format_args!("vectors save=nothing registers={used}");
        fill(TRIES, || (0..AT_ONCE).for_each(|_| used.turn()));
        rows.row(name, AT_ONCE, "16 registers written, not saved");
    }
    let has_xsaveopt = __cpuid_count(0xd, 1).eax & 1 != 0;
    if !has_xsaveopt {
        println!("NO_XSAVEOPT the CPU does not have it, no rows with it");
    }
    for (instruction, name) in [(Xsave, "xsave"), (Xsaveopt, "xsaveopt")] {
        if instruction == Xsaveopt && !has_xsaveopt {
            continue;
        }
        for (parts, bits, used) in [
            (PARTS_128, 128, Used::Not),
            (PARTS_128, 128, Used::Written128),
            (PARTS_256, 256, Used::Not),
            (PARTS_256, 256, Used::Written128),
            (PARTS_256, 256, Used::Written256),
            (PARTS_256, 256, Used::Unchanged),
        ] {
            let name = format_args!("vectors save={name} parts={bits} registers={used}");
            save_and_load(rows, name, instruction, parts, used);
        }
    }
    halves(rows);
}

/// Each half alone, and the same registers moved one by one. The areas are used for that as they are.
fn halves(rows: &mut Rows) {
    fn row(rows: &mut Rows, name: &str, what: &str, mut work: impl FnMut()) {
        fill(TRIES, || (0..AT_ONCE).for_each(|_| work()));
        rows.row(
            format_args!("vectors only={name} registers=256_written"),
            AT_ONCE,
            what,
        );
    }
    write_256();
    const AGAIN: &str = "all parts, to the same place again and again";
    row(rows, "xsave", AGAIN, || {
        Instruction::Xsave.save(0, PARTS_256)
    });
    row(rows, "xrstor", AGAIN, || load(0, PARTS_256));
    const WITHOUT_X87: u32 = PARTS_256 & !1;
    const LESS: &str = "the same without the x87 registers";
    row(rows, "xsave_without_x87", LESS, || {
        Instruction::Xsave.save(0, WITHOUT_X87)
    });
    row(rows, "xrstor_without_x87", LESS, || load(0, WITHOUT_X87));
    let x87 = &AREAS[0].0[WORD_OF_PART[0]];
    let before = x87.swap(MARK, Relaxed);
    Instruction::Xsave.save(0, WITHOUT_X87);
    rows.check(
        format_args!("vectors only=xsave_without_x87"),
        "the word of x87",
        x87.swap(before, Relaxed),
        MARK,
    );
    row(
        rows,
        "vmovdqu",
        "16 registers of 256 bits stored in one place, loaded from another",
        || {
            // SAFETY: each area has room for the 16 registers, and the kernel keeps nothing in them.
            unsafe {
                asm!(
                    ".irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15",
                    "vmovdqu [{} + 32 * \\n], ymm\\n",
                    ".endr",
                    ".irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15",
                    "vmovdqu ymm\\n, [{} + 32 * \\n]",
                    ".endr",
                    in(reg) &AREAS[0],
                    in(reg) &AREAS[1],
                    options(nostack, preserves_flags),
                );
            }
        },
    );
}

/// Two tasks in turn: the registers of one are saved, those of the other loaded.
fn save_and_load(
    rows: &mut Rows,
    name: fmt::Arguments,
    instruction: Instruction,
    parts: u32,
    used: Used,
) {
    [0, 1].into_iter().for_each(reset);
    load(0, PARTS_256);
    if used == Used::Unchanged {
        write_256();
        [0, 1]
            .into_iter()
            .for_each(|task| Instruction::Xsave.save(task, parts));
        load(0, parts);
    }
    let mut running = 0;
    let mut switch = || {
        instruction.save(running, parts);
        running = 1 - running;
        load(running, parts);
    };

    fill(TRIES, || {
        for _ in 0..AT_ONCE {
            used.turn();
            switch();
        }
    });
    let written = match used {
        Used::Not | Used::Unchanged => "",
        Used::Written128 | Used::Written256 => ", and 16 registers written before",
    };
    let seen = Seen::now(instruction, parts, used);
    rows.row(name, AT_ONCE, format_args!("save, load{written}; {seen}"));
    // Alone the writing is not in the time.
    fill_after(TRIES, || used.turn(), &mut switch);
    rows.row(name, 1, format_args!("save, load; {seen}"));

    // The registers that the row speaks of were in use, or it says something else than it measured. A
    // CPU may take more for being in use, and QEMU without KVM always says all.
    let expected = match used {
        Used::Not => 0b000,
        Used::Written128 => 0b010,
        Used::Written256 | Used::Unchanged => 0b110,
    };
    rows.check(name, "parts in use", seen.in_use & expected, expected);
    // That is what this instruction is there for. QEMU without KVM says that all parts are in use.
    if instruction == Instruction::Xsaveopt && used == Used::Not && rows.exit.is_some() {
        rows.check(name, "parts left out", seen.left_out, u64::from(parts));
    }
    for task in [0, 1] {
        let words = WORD_OF_PART.map(|word| AREAS[task].0[word].load(Relaxed));
        rows.check(
            name,
            "a word of 128 bits",
            words[1],
            u64::from(expected & 0b010 != 0),
        );
        let upper = if parts == PARTS_256 && expected & 0b100 != 0 {
            3
        } else {
            0
        };
        rows.check(name, "a word of the upper halves", words[2], upper);
    }
}

/// What the CPU does with registers in this state.
struct Seen {
    in_use: u64,
    /// Not written to memory.
    left_out: u64,
}

impl Seen {
    fn now(instruction: Instruction, parts: u32, used: Used) -> Seen {
        load(0, parts);
        used.turn();
        let words = &AREAS[0].0;
        let before = WORD_OF_PART.map(|word| words[word].swap(MARK, Relaxed));
        instruction.save(0, parts);
        let mut left_out = 0;
        for (part, (word, before)) in WORD_OF_PART.into_iter().zip(before).enumerate() {
            if words[word].load(Relaxed) == MARK {
                left_out |= 1 << part;
                words[word].store(before, Relaxed);
            }
        }
        Seen {
            in_use: words[IN_USE].load(Relaxed),
            left_out: left_out & u64::from(parts),
        }
    }
}

impl fmt::Display for Seen {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let Seen { in_use, left_out } = self;
        write!(
            f,
            "parts (256, 128, x87) in use {in_use:03b}, left out {left_out:03b}"
        )
    }
}

#[repr(align(4096))]
struct Table([AtomicU64; 512]);

/// The same entries as the top table of the loader.
static SECOND_TOP: Table = Table([const { AtomicU64::new(0) }; 512]);
/// What a switch changes in `CR3`. 0: the same value is written again.
static TOP_DIFFERENCE: AtomicU64 = AtomicU64::new(0);

const PRESENT: u64 = 1;
const LARGE: u64 = 1 << 7;
const GLOBAL: u64 = 1 << 8;
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;

form!(
    BareTopTable,
    switch_top_table,
    first,
    6,
    "bare_top_table",
    "as bare, and cr3 read and written; what is read next needs its translation again"
);

/// `switch::switch` with other page tables.
#[unsafe(naked)]
unsafe extern "C" fn switch_top_table(save: *mut u64, load: u64) {
    naked_asm!(
        "push rbx",
        "push rbp",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov [rdi], rsp",
        "mov rax, cr3",
        "xor rax, [rip + {difference}]",
        "mov cr3, rax",
        "mov rsp, rsi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbp",
        "pop rbx",
        "ret",
        difference = sym TOP_DIFFERENCE,
    )
}

fn top_tables(rows: &mut Rows) {
    let direct_map = rows.info.hhdm_offset;
    let first_top = read_cr3();
    let top = top_table();
    for (index, entry) in SECOND_TOP.0.iter().enumerate() {
        entry.store(read_entry(direct_map, top, index as u64), Relaxed);
    }
    let second = look_up(direct_map, top, SECOND_TOP.0.as_ptr() as u64);
    let second_top = first_top & !ADDRESS | second.physical;
    println!(
        "TOP_TABLES first={first_top:#x} second={second_top:#x} global_pages={}",
        second.global
    );

    for (value, other) in [("same", first_top), ("other", second_top)] {
        let name = format_args!("cr3 value={value}");
        let is_other = u64::from(other != first_top);
        rows.check(name, "another table", is_other, u64::from(value == "other"));
        let mut next = [other, first_top].into_iter().cycle();
        let mut write = || write_cr3(next.next().expect("no end"));
        const WHAT: &str = "cr3 written, the code and data of the row translated again";
        fill(TRIES, || (0..AT_ONCE).for_each(|_| write()));
        rows.row(name, AT_ONCE, WHAT);
        fill(TRIES, &mut write);
        rows.row(name, 1, WHAT);
        rows.check(
            name,
            "cr3 after an even number of writes",
            read_cr3(),
            first_top,
        );
        write();
        rows.check(name, "cr3 after one more", read_cr3(), other);
        write_cr3(first_top);

        TOP_DIFFERENCE.store(first_top ^ other, Relaxed);
        both::<BareTopTable>(rows, format_args!(" cr3={value}"));
        rows.check(name, "cr3 after the switches", read_cr3(), first_top);
        write_cr3(first_top);
    }
}

/// The physical address of the table in use.
pub fn top_table() -> u64 {
    read_cr3() & ADDRESS
}

fn read_cr3() -> u64 {
    let value;
    // SAFETY: reading it changes nothing.
    unsafe { asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

#[inline(always)]
fn write_cr3(value: u64) {
    // SAFETY: called with one of two tables that lead to the same places.
    unsafe { asm!("mov cr3, {}", in(reg) value, options(nostack, preserves_flags)) };
}

fn read_entry(direct_map: u64, table: u64, index: u64) -> u64 {
    // SAFETY: a table in use, which lies in the direct map.
    unsafe { ((direct_map + table + index * 8) as *const u64).read_volatile() }
}

pub struct Page {
    /// Of the address that was looked up.
    pub physical: u64,
    pub size: u64,
    pub global: bool,
}

pub fn look_up(direct_map: u64, top: u64, address: u64) -> Page {
    let mut table = top;
    for shift in [39, 30, 21, 12] {
        let entry = read_entry(direct_map, table, address >> shift & 511);
        assert!(entry & PRESENT != 0, "{address:#x} is not mapped");
        if shift == 12 || shift < 39 && entry & LARGE != 0 {
            let within = (1 << shift) - 1;
            return Page {
                physical: entry & ADDRESS & !within | address & within,
                size: 1 << shift,
                global: entry & GLOBAL != 0,
            };
        }
        table = entry & ADDRESS;
    }
    unreachable!("the lowest level has no tables below")
}

/// The same in the kernel itself, with tasks that do not use the registers.
const GIVEN_UP: [GivenUp; 2] = [
    GivenUp {
        way: Way::GivingUp,
        tasks: 2,
        ticks: false,
        saved: Saved::Always,
        own_places: true,
        rounds: 100,
        tries: TRIES,
        what: "as with saved=Never, and both control words",
    },
    GivenUp {
        way: Way::CutOffSwitchInside,
        tasks: 2,
        ticks: false,
        saved: Saved::Always,
        own_places: true,
        rounds: 100,
        tries: TRIES,
        what: "as way=giving_up with saved=Never, and xsave and xrstor of all parts, not in use",
    },
];
