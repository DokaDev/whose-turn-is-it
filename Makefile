# SPDX-License-Identifier: GPL-2.0-or-later
.PHONY: check test boot measure clean

# Runs that end in the report of an exception, each a feature of the kernel.
RUNS = page-fault main-overflow

# Everything except the boot.
check:
	./dev sh -c 'cargo fmt --check && \
	    cargo clippy --all-targets -- -D warnings && \
	    cargo build --lib --target x86_64-unknown-none && \
	    cargo test && \
	    tests/kernel_mistakes.py list > /dev/null && \
	    cd kernel && cargo fmt --check && \
	    for run in "" $(RUNS) measure; do \
	        cargo clippy --target-dir /work/build/target-kernel --features "$$run" -- -D warnings && \
	        cargo build --release --target-dir /work/build/target-kernel --features "$$run" || exit 1; \
	    done'

test:
	./dev cargo test

# In QEMU with the loader of uefi-elf-loader. Needs /dev/kvm; tools/boot.sh tcg does not.
boot:
	tools/boot.sh kvm
	for run in $(RUNS); do tools/boot.sh kvm 256 $$run || exit 1; done

# Takes about two minutes. Nothing else should run on the machine.
measure:
	tools/boot.sh kvm 256 measure

clean:
	rm -rf build
