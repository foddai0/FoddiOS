# FoddiOS top-level build.
#   make iso   - build build/foddios.iso
#   make run   - boot the ISO in QEMU (BIOS); `make run-uefi` for UEFI
#   make test  - boot headless in QEMU (BIOS and UEFI) and check serial output
#   make lint  - rustfmt and clippy for every Rust workspace
#   make docker-<target> - run any target inside the pinned build container

ISO       := build/foddios.iso
KERNEL    := kernel/target/x86_64-unknown-none/release/kernel
USER_BIN  := userland/target/x86_64-unknown-none/release
USER_PROGRAMS := init display ps2 setup fault peek-kernel bad-syscall ipc-server ipc-client devmgr \
                 virtio-blk initfs fat vfs fs-check virtio-net netd net-check
INITRD    := build/initrd.tar
DISK      := build/disk.img
LIMINE    := build/limine
OVMF      ?= /usr/share/ovmf/OVMF.fd
IMAGE     := foddios-build
WORKSPACES := kernel userland

.PHONY: all iso test-isos disk kernel userland initrd limine run run-uefi test lint clean distclean docker-image docker-%

all: iso

kernel:
	cd kernel && cargo build --release

userland:
	cd userland && cargo build --release

initrd: userland
	rm -rf build/initrd
	mkdir -p build/initrd
	cp $(addprefix $(USER_BIN)/,$(USER_PROGRAMS)) build/initrd/
	tar --format=ustar --owner=0 --group=0 -cf $(INITRD) -C build/initrd $(USER_PROGRAMS)

limine:
	tools/limine.sh

iso: kernel initrd limine
	tools/mkiso.sh $(KERNEL) $(INITRD) $(ISO)

test-isos: kernel initrd limine
	tools/mkiso.sh $(KERNEL) $(INITRD) build/test/selftest.iso selftest
	tools/mkiso.sh $(KERNEL) $(INITRD) build/test/panictest.iso panictest
	tools/mkiso.sh $(KERNEL) $(INITRD) build/test/divtest.iso divtest
	tools/mkiso.sh $(KERNEL) $(INITRD) build/test/pftest.iso pftest
	tools/mkiso.sh $(KERNEL) $(INITRD) build/test/stacktest.iso stacktest
	tools/mkiso.sh $(KERNEL) $(INITRD) build/test/usertest.iso usertest
	tools/mkiso.sh $(KERNEL) $(INITRD) build/test/ipctest.iso ipctest
	tools/mkiso.sh $(KERNEL) $(INITRD) build/test/crashtest.iso crashtest
	tools/mkiso.sh $(KERNEL) $(INITRD) build/test/nettest.iso nettest

QEMU_DEVICE_ARGS := -drive file=$(DISK),if=none,format=raw,id=disk0 \
                  -device virtio-blk-pci,drive=disk0,disable-legacy=off \
                  -netdev user,id=net0 -device virtio-net-pci,netdev=net0,disable-legacy=off

run: iso $(DISK)
	qemu-system-x86_64 -M q35 -m 256M -cdrom $(ISO) -boot d -serial stdio $(QEMU_DEVICE_ARGS)

run-uefi: iso $(DISK)
	qemu-system-x86_64 -M q35 -m 256M -bios $(OVMF) -cdrom $(ISO) -boot d -serial stdio $(QEMU_DEVICE_ARGS)

$(DISK): tools/mkdisk.sh $(wildcard tools/disk/*)
	tools/mkdisk.sh $(DISK)

disk: $(DISK)

test: iso test-isos $(DISK)
	cd libc/locale && cargo test --quiet --target-dir ../../build/host-target
	@python3 tools/nethelper.py & HELPER=$$!; trap 'kill $$HELPER' EXIT; \
	for fw in bios uefi; do \
	  QEMU_IDLE_TIMEOUT=40 QEMU_NET=1 QEMU_DISK=$(DISK) QEMU_KEYS_AFTER="setup: ready" \
	  QEMU_KEYS="wait:1 dump:build/screen-welcome-$$fw.ppm move:-2000,-2000 move:574,399 press release until:setup:_language_it shift-v a l e r i o ret until:setup:_name wait:1 dump:build/screen-hello-$$fw.ppm" \
	    tools/qemu-test.sh $(ISO) $$fw timeout "FoddiOS M11: kernel boot complete" "[thread B] step 3" "init: starting system services" "PCI devices found" "init: devmgr (pid" "init: all services running" \
	      "display: ready (1280x800)" "ps2: keyboard ready" "ps2: mouse ready" "setup: ready" "setup: click at 574,399" "setup: language it" "setup: name 'Valerio' language it" \
	      "virtio-blk: ready, 131072 sectors" "fat: FAT32 volume mounted" "fs-check: /boot/init (file" \
	      "fs-check: /disk/hello.txt: Ciao dal disco di FoddiOS!" "fs-check: /disk/docs/A long file name.txt: Long file names work too." \
	      "fs-check: /disk/big.bin 200000 bytes, content ok" "fs-check: done" \
	      "virtio-net: ready" "netd: DHCP lease 10.0.2.15" "net-check: ping 10.0.2.2: reply in" "net-check: done" || exit 1; \
	  grep -h "net-check" build/foddios-$$fw.log | sed 's/^/    /'; \
	  python3 tools/check-screen.py build/screen-welcome-$$fw.ppm 5,5=f5f6fd 640,400=0f1115 has=2453c4 || exit 1; \
	  python3 tools/check-screen.py build/screen-hello-$$fw.ppm 5,5=f5f6fd 574,399=0f1115 has=2453c4 || exit 1; \
	  QEMU_IDLE_TIMEOUT=30 QEMU_NET=1 tools/qemu-test.sh build/test/nettest.iso $$fw timeout "net-check: foddios.test is 10.0.2.2" \
	      "net-check: local: HTTP/1.0 200 OK" "net-check: local: body: Ciao dall'host!" "net-check: done" || exit 1; \
	  QEMU_KEYS="until:setup:_ready h i ret" QEMU_KEYS_AFTER="init: restarted ps2" \
	    tools/qemu-test.sh build/test/crashtest.iso $$fw timeout "ps2: crash test" "init: ps2 (pid" "exited with code -1" "init: restarted ps2" "setup: name 'hi' language en" || exit 1; \
	  tools/qemu-test.sh build/test/selftest.iso $$fw pass "ALL TESTS PASSED" || exit 1; \
	  tools/qemu-test.sh build/test/panictest.iso $$fw fail "KERNEL PANIC" "panic test requested" || exit 1; \
	  tools/qemu-test.sh build/test/divtest.iso $$fw fail "CPU exception: Divide error" "RIP 0xffffffff8" || exit 1; \
	  tools/qemu-test.sh build/test/pftest.iso $$fw fail "Page fault at 0xffffe000dead0000 (page not present, read, kernel mode)" || exit 1; \
	  tools/qemu-test.sh build/test/stacktest.iso $$fw fail "Kernel stack overflow (page fault at 0xffffe8" || exit 1; \
	  tools/qemu-test.sh build/test/usertest.iso $$fw pass "(fault) killed: Page fault at address 0x0" "(peek-kernel) killed: Page fault at address 0xffffffff80000000" "rejected as expected" "user tests done, kernel still alive" || exit 1; \
	  QEMU_TIMEOUT=300 tools/qemu-test.sh build/test/ipctest.iso $$fw pass "ipc-client: all IPC checks passed" "ipc-server: stopping" "ipc test done" || exit 1; \
	done
	@echo "==> all boot tests passed"

lint:
	@for ws in $(WORKSPACES); do \
	  (cd $$ws && cargo fmt --check && cargo clippy --release -- -D warnings) || exit 1; \
	done

clean:
	for ws in $(WORKSPACES); do (cd $$ws && cargo clean); done
	rm -rf $(ISO) $(INITRD) $(DISK) build/initrd build/test build/*.log build/screen-*

distclean: clean
	rm -rf build

docker-image:
	docker build -t $(IMAGE) tools/docker

docker-%: docker-image
	docker run --rm -v "$(CURDIR)":/src -w /src $(IMAGE) make $*
