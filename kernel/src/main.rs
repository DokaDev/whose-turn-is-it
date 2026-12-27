// SPDX-License-Identifier: GPL-2.0-or-later
//! Started by the loader of first-light. Lets several tasks share the CPU.
#![no_std]
#![no_main]

#[macro_use]
mod machine;
mod boot_info;
mod cpu;
mod exceptions;
mod known;
mod segments;
mod stacks;
mod switch;
mod tasks;
mod tries;

use core::arch::naked_asm;
use core::panic::PanicInfo;

use boot_info::BootInfo;

/// Leaves the stack of the loader, which has no guard page. BootInfo stays in `rdi`.
#[unsafe(naked)]
#[unsafe(no_mangle)]
extern "C" fn _start(info: *const BootInfo) -> ! {
    naked_asm!(
        "lea rsp, [rip + main_stack_top]",
        "xor ebp, ebp",
        "call {main}",
        "ud2",
        main = sym main,
    )
}

extern "C" fn main(info: *const BootInfo) -> ! {
    machine::Serial::start();
    println!("\nKERNEL_START");
    segments::start();
    exceptions::start();
    stacks::check();
    // SAFETY: the loader passes the mapped, aligned address of BootInfo.
    let info = unsafe { BootInfo::check(info) };
    println!(
        "KERNEL virt={:#x} phys={:#x} size={:#x}",
        info.kernel_virt_base, info.kernel_phys_base, info.kernel_size
    );
    #[cfg(feature = "page-fault")]
    {
        let behind = info.kernel_virt_base + info.kernel_size;
        exceptions::expect(exceptions::PAGE_FAULT, behind..behind + 1);
        // SAFETY: not sound, and meant to be: nothing is mapped behind the image, and the report of
        // the page fault is what this run is for.
        unsafe { (behind as *const u8).read_volatile() };
    }
    #[cfg(feature = "main-overflow")]
    {
        exceptions::expect(exceptions::DOUBLE_FAULT, stacks::Stack::Main.guard());
        overflow(0);
    }
    #[cfg(feature = "task-overflow")]
    {
        exceptions::expect(exceptions::DOUBLE_FAULT, stacks::Stack::Task(3).guard());
        for task in 0..stacks::TASKS {
            tasks::start(task, overflow_third, 0).expect("a free number");
        }
        tasks::run();
    }
    assert!(tries::switch_alone(), "everything else needs the switch");
    let success = tries::giving_up();
    let made_for_exception = cfg!(any(
        feature = "page-fault",
        feature = "main-overflow",
        feature = "task-overflow"
    ));
    println!("KERNEL_END");
    machine::exit(if success && !made_for_exception {
        machine::SUCCESS
    } else {
        machine::FAILURE
    })
}

/// All tasks give up some turns, then one of them fills its stack.
#[cfg(feature = "task-overflow")]
fn overflow_third(_: u64) {
    for _ in 0..10 {
        tasks::give_up();
    }
    if tasks::running() == Some(3) {
        overflow(0);
    }
}

/// Calls itself until the stack is full.
#[cfg(any(feature = "main-overflow", feature = "task-overflow"))]
#[inline(never)]
#[allow(unconditional_recursion)]
fn overflow(depth: u64) -> u64 {
    use core::hint::black_box;
    black_box(overflow(black_box(depth) + 1)) + depth
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("\nPANIC {info}");
    machine::exit(machine::FAILURE)
}
