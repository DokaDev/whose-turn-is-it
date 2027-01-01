// SPDX-License-Identifier: GPL-2.0-or-later
//! Started by the loader of uefi-elf-loader. Lets several tasks share the CPU.
#![no_std]
#![no_main]

#[macro_use]
mod machine;
mod boot_info;
mod cpu;
mod exceptions;
mod known;
mod measure;
mod segments;
mod stacks;
mod switch;
mod tasks;
mod timer;
mod tries;
mod vectors;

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
        tries::fill_stack();
    }
    assert!(tries::switch_alone(), "everything else needs the switch");
    if !timer::start() || !vectors::start() {
        machine::exit(machine::FAILURE);
    }
    let (made, as_expected) = if cfg!(feature = "measure") {
        measure::all(info)
    } else {
        tries::all()
    };
    println!(
        "KERNEL_END tries={made} as_expected={as_expected} interrupts_nobody_asked_for={}",
        timer::nobody_asked_count()
    );
    // A run that is made for an exception does not get here.
    let made_for_exception = cfg!(any(feature = "page-fault", feature = "main-overflow"));
    machine::exit(if made == as_expected && !made_for_exception {
        machine::SUCCESS
    } else {
        machine::FAILURE
    })
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("\nPANIC {info}");
    machine::exit(machine::FAILURE)
}
