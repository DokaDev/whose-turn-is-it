# SPDX-License-Identifier: GPL-2.0-or-later
.PHONY: check boot clean

# Runs that end in the report of an exception, each a feature of the kernel.
RUNS = page-fault main-overflow

# Everything except the boot.
check:
	./dev sh -c 'cd kernel && cargo fmt --check && \
	    for run in "" $(RUNS); do \
	        cargo clippy --target-dir /work/build/target-kernel --features "$$run" -- -D warnings && \
	        cargo build --release --target-dir /work/build/target-kernel --features "$$run" || exit 1; \
	    done'

# In QEMU with the loader of first-light. Needs /dev/kvm; tools/boot.sh tcg does not.
boot:
	tools/boot.sh kvm
	for run in $(RUNS); do tools/boot.sh kvm 256 $$run || exit 1; done

clean:
	rm -rf build
