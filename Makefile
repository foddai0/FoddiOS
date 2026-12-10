# FoddiOS top-level build.
#   make iso   - build build/foddios.iso
#   make run   - boot the ISO in QEMU (BIOS); `make run-uefi` for UEFI
#   make test  - boot headless in QEMU (BIOS and UEFI) and check serial output
#   make docker-<target> - run any target inside the pinned build container

ISO     := build/foddios.iso
KERNEL  := target/x86_64-unknown-none/release/kernel
LIMINE  := build/limine
OVMF    ?= /usr/share/ovmf/OVMF.fd
IMAGE   := foddios-build

.PHONY: all iso test-isos kernel limine run run-uefi test clean distclean docker-image docker-%

all: iso

kernel:
	cargo build --release -p foddios-kernel

limine:
	tools/limine.sh

iso: kernel limine
	tools/mkiso.sh $(KERNEL) $(ISO)

test-isos: kernel limine
	tools/mkiso.sh $(KERNEL) build/test/selftest.iso selftest
	tools/mkiso.sh $(KERNEL) build/test/panictest.iso panictest
	tools/mkiso.sh $(KERNEL) build/test/divtest.iso divtest
	tools/mkiso.sh $(KERNEL) build/test/pftest.iso pftest
	tools/mkiso.sh $(KERNEL) build/test/stacktest.iso stacktest

run: iso
	qemu-system-x86_64 -M q35 -m 256M -cdrom $(ISO) -boot d -serial stdio

run-uefi: iso
	qemu-system-x86_64 -M q35 -m 256M -bios $(OVMF) -cdrom $(ISO) -boot d -serial stdio

test: iso test-isos
	@for fw in bios uefi; do \
	  tools/qemu-test.sh $(ISO) $$fw timeout "FoddiOS M4: boot complete" "[thread B] step 3" || exit 1; \
	  tools/qemu-test.sh build/test/selftest.iso $$fw pass "ALL TESTS PASSED" || exit 1; \
	  tools/qemu-test.sh build/test/panictest.iso $$fw fail "KERNEL PANIC" "panic test requested" || exit 1; \
	  tools/qemu-test.sh build/test/divtest.iso $$fw fail "CPU exception: Divide error" "RIP 0xffffffff8" || exit 1; \
	  tools/qemu-test.sh build/test/pftest.iso $$fw fail "Page fault at 0xffffe000dead0000 (page not present, read, kernel mode)" || exit 1; \
	  tools/qemu-test.sh build/test/stacktest.iso $$fw fail "Kernel stack overflow (page fault at 0xffffe8" || exit 1; \
	done
	@echo "==> all boot tests passed"

clean:
	cargo clean
	rm -rf $(ISO) build/test build/*.log

distclean: clean
	rm -rf build

docker-image:
	docker build -t $(IMAGE) tools/docker

docker-%: docker-image
	docker run --rm -v "$(CURDIR)":/src -w /src $(IMAGE) make $*
