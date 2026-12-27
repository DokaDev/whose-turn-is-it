// SPDX-License-Identifier: GPL-2.0-or-later
//! Started by the loader of first-light. Lets several tasks share the CPU.
#![no_std]
#![no_main]

#[macro_use]
mod machine;
mod boot_info;
mod exceptions;
mod segments;
mod stacks;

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
    let made_for_exception = cfg!(any(feature = "page-fault", feature = "main-overflow"));
    println!("KERNEL_END");
    machine::exit(if made_for_exception {
        machine::FAILURE
    } else {
        machine::SUCCESS
    })
}

/// Calls itself until the stack is full.
#[cfg(feature = "main-overflow")]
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
