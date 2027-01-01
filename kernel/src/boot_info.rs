// SPDX-License-Identifier: GPL-2.0-or-later
//! What the loader hands over: docs/boot-info.md v0.1 of uefi-elf-loader, section 2.
//! Addresses are physical unless a comment says otherwise.

use core::mem::{align_of, offset_of, size_of};

pub const MAGIC: u64 = 0xeea6_e7b4_1e72_6fd4;
pub const MAJOR: u16 = 0;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BootInfo {
    pub magic: u64,
    pub major: u16,
    pub minor: u16,
    pub total_size: u32,
    pub flags: u64,
    /// Virtual address of physical address 0 in the direct map.
    pub hhdm_offset: u64,
    pub memmap_addr: u64,
    pub memmap_count: u64,
    pub memmap_stride: u64,
    pub fb_addr: u64,
    pub fb_size: u64,
    pub fb_width: u32,
    pub fb_height: u32,
    pub fb_pitch: u32,
    pub fb_bpp: u16,
    pub reserved0: u16,
    pub fb_red_mask: u32,
    pub fb_green_mask: u32,
    pub fb_blue_mask: u32,
    pub reserved1: u32,
    pub rsdp_addr: u64,
    pub kernel_phys_base: u64,
    /// Virtual address.
    pub kernel_virt_base: u64,
    pub kernel_size: u64,
    pub efi_system_table: u64,
    pub efi_memmap_addr: u64,
    pub efi_memmap_size: u64,
    pub efi_desc_size: u32,
    pub efi_desc_version: u32,
}

impl BootInfo {
    /// Stops the kernel if this is not a BootInfo it knows.
    ///
    /// # Safety
    /// `info` is the address the loader passed to the entry point.
    pub unsafe fn check(info: *const BootInfo) -> &'static BootInfo {
        // SAFETY: the address is mapped and aligned.
        let magic = unsafe { (*info).magic };
        assert!(magic == MAGIC, "BootInfo has magic {magic:#x}");
        // SAFETY: the magic is right, so this is a BootInfo, and `major` has the same place in all.
        let major = unsafe { (*info).major };
        assert!(major == MAJOR, "BootInfo has major version {major}");
        // SAFETY: as above, for this major version.
        let total_size = unsafe { (*info).total_size };
        assert!(
            total_size as usize >= size_of::<BootInfo>(),
            "BootInfo has {total_size} bytes"
        );
        // SAFETY: all fields lie within `total_size`, and nothing writes to them.
        unsafe { &*info }
    }
}

const _: () = {
    assert!(size_of::<BootInfo>() == 168);
    assert!(align_of::<BootInfo>() == 8);
    assert!(offset_of!(BootInfo, magic) == 0);
    assert!(offset_of!(BootInfo, major) == 8);
    assert!(offset_of!(BootInfo, minor) == 10);
    assert!(offset_of!(BootInfo, total_size) == 12);
    assert!(offset_of!(BootInfo, flags) == 16);
    assert!(offset_of!(BootInfo, hhdm_offset) == 24);
    assert!(offset_of!(BootInfo, memmap_addr) == 32);
    assert!(offset_of!(BootInfo, memmap_count) == 40);
    assert!(offset_of!(BootInfo, memmap_stride) == 48);
    assert!(offset_of!(BootInfo, fb_addr) == 56);
    assert!(offset_of!(BootInfo, fb_size) == 64);
    assert!(offset_of!(BootInfo, fb_width) == 72);
    assert!(offset_of!(BootInfo, fb_height) == 76);
    assert!(offset_of!(BootInfo, fb_pitch) == 80);
    assert!(offset_of!(BootInfo, fb_bpp) == 84);
    assert!(offset_of!(BootInfo, reserved0) == 86);
    assert!(offset_of!(BootInfo, fb_red_mask) == 88);
    assert!(offset_of!(BootInfo, fb_green_mask) == 92);
    assert!(offset_of!(BootInfo, fb_blue_mask) == 96);
    assert!(offset_of!(BootInfo, reserved1) == 100);
    assert!(offset_of!(BootInfo, rsdp_addr) == 104);
    assert!(offset_of!(BootInfo, kernel_phys_base) == 112);
    assert!(offset_of!(BootInfo, kernel_virt_base) == 120);
    assert!(offset_of!(BootInfo, kernel_size) == 128);
    assert!(offset_of!(BootInfo, efi_system_table) == 136);
    assert!(offset_of!(BootInfo, efi_memmap_addr) == 144);
    assert!(offset_of!(BootInfo, efi_memmap_size) == 152);
    assert!(offset_of!(BootInfo, efi_desc_size) == 160);
    assert!(offset_of!(BootInfo, efi_desc_version) == 164);
};
