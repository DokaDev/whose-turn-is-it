#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# Build the kernel, start it in QEMU with the loader of uefi-elf-loader, print the serial output:
#   tools/boot.sh [kvm|tcg] [MiB] [run]
# A run is a feature of kernel/Cargo.toml. Without one the kernel makes all tries of docs/plan.md.
#     page-fault      ends in the report of a page fault
#     main-overflow   the main stack runs over its end: a double fault, and the report names the stack
#     measure         times instead of tries, measure-switch and others: one part of it alone
# Runs on the host. Exit status 0 only if the kernel reported success. Leaves kernel.log in build/.
# BOOT_LIMIT changes the limit in time, in seconds.
set -eu
accel=${1:-kvm} memory=${2:-256} run=${3:-}
case $accel in
    kvm) cpu=host limit=60 ;;
    tcg) cpu=max limit=240 ;;
    *) echo "usage: tools/boot.sh [kvm|tcg] [MiB] [run]" >&2; exit 2 ;;
esac
case $run in measure*) limit=$((limit * 3)) ;; esac
limit=${BOOT_LIMIT:-$limit}
root=$(cd "$(dirname "$0")/.." && pwd)
loader=$root/uefi-elf-loader
if [ ! -e "$loader/dev" ]; then
    echo "boot.sh: uefi-elf-loader/ is empty, fetch it with: git submodule update --init" >&2
    exit 2
fi

# shellcheck disable=SC2016
"$root/dev" sh -c 'cd kernel &&
    cargo build --release --features "$1" --target-dir /work/build/target-kernel' sh "$run"
mkdir -p "$loader/build"
cp "$root/build/target-kernel/x86_64-unknown-none/release/kernel" "$loader/build/kernel.elf"
cd "$loader"
./dev sh -c 'zig build loader &&
    tools/mkimage.sh build/kernel.img zig-out/bin/BOOTX64.efi build/kernel.elf'

# The same virtual machine as in tests/machine.py of uefi-elf-loader.
status=0
# shellcheck disable=SC2016
./dev sh -c 'cp /usr/share/OVMF/OVMF_VARS_4M.fd /tmp/vars.fd
    exec timeout -k 5 "$4" qemu-system-x86_64 -machine q35 -accel "$1" -cpu "$2" -m "$3" \
        -smp 2 -nodefaults -vga std -display none -no-reboot \
        -drive if=pflash,format=raw,unit=0,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd \
        -drive if=pflash,format=raw,unit=1,file=/tmp/vars.fd \
        -drive format=raw,snapshot=on,file=build/kernel.img \
        -serial stdio -device isa-debug-exit,iobase=0xf4,iosize=0x04' \
    sh "$accel" "$cpu" "$memory" "$limit" </dev/null >"$root/build/kernel.log" || status=$?

# The firmware moves the cursor and clears the screen.
sed 's/\x1b\[[0-9;?=]*[A-Za-z]//g; s/\r//g' "$root/build/kernel.log"
if [ "$status" -ne 33 ]; then
    echo "boot.sh: QEMU ended with status $status, 33 is success" >&2
    exit 1
fi
