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

.PHONY: all iso kernel limine run run-uefi test clean distclean docker-image docker-%

all: iso

kernel:
	cargo build --release -p foddios-kernel

limine:
	tools/limine.sh

iso: kernel limine
	rm -rf build/iso_root
	mkdir -p build/iso_root/boot/limine build/iso_root/EFI/BOOT
	cp $(KERNEL) build/iso_root/boot/kernel
	cp boot/limine.conf build/iso_root/boot/limine/
	cp $(LIMINE)/share/limine/limine-bios.sys \
	   $(LIMINE)/share/limine/limine-bios-cd.bin \
	   $(LIMINE)/share/limine/limine-uefi-cd.bin build/iso_root/boot/limine/
	cp $(LIMINE)/share/limine/BOOTX64.EFI build/iso_root/EFI/BOOT/
	xorriso -as mkisofs -R -r -J -V FODDIOS \
	    -b boot/limine/limine-bios-cd.bin -no-emul-boot -boot-load-size 4 -boot-info-table \
	    -hfsplus -apm-block-size 2048 \
	    --efi-boot boot/limine/limine-uefi-cd.bin -efi-boot-part --efi-boot-image \
	    --protective-msdos-label build/iso_root -o $(ISO) 2>/dev/null
	$(LIMINE)/bin/limine bios-install $(ISO) 2>/dev/null
	@echo "==> $(ISO) ready"

run: iso
	qemu-system-x86_64 -M q35 -m 256M -cdrom $(ISO) -boot d -serial stdio

run-uefi: iso
	qemu-system-x86_64 -M q35 -m 256M -bios $(OVMF) -cdrom $(ISO) -boot d -serial stdio

test: iso
	tools/qemu-test.sh $(ISO) "FoddiOS M0: kernel reached" bios
	tools/qemu-test.sh $(ISO) "FoddiOS M0: kernel reached" uefi

clean:
	cargo clean
	rm -rf build/iso_root $(ISO) build/*.log

distclean: clean
	rm -rf build

docker-image:
	docker build -t $(IMAGE) tools/docker

docker-%: docker-image
	docker run --rm -v "$(CURDIR)":/src -w /src $(IMAGE) make $*
