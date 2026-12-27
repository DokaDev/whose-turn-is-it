// SPDX-License-Identifier: GPL-2.0-or-later
//! Without this a change of link.ld alone does not build the kernel again.

fn main() {
    println!("cargo::rerun-if-changed=link.ld");
}
