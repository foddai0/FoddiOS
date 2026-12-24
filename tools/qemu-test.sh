#!/usr/bin/env bash
# Boots an ISO headless in QEMU and checks its serial output.
# Usage: tools/qemu-test.sh <iso> <bios|uefi> <expected-status> <expected-text>...
#   expected-status: "pass" (kernel reported success), "fail" (kernel reported
#   failure, e.g. an expected panic), "timeout" (kernel kept running) or
#   "off" (the system turned the machine off or restarted it: QEMU ended
#   by itself, as it does for a restart with -no-reboot).
# Environment: QEMU_CPU picks the CPU model (default qemu64), QEMU_MEM the memory (default 512M: every boot starts dozens of Windows test programs at once);
#   QEMU_COM2=1 adds COM2, logged to <log>.com2; QEMU_ISO_USB=1 boots the ISO from a USB stick on EHCI instead of a CD; QEMU_R710=1 emulates a Dell PowerEdge R710 (see below) and QEMU_RAID puts the disks on a MegaRAID controller; QEMU_BOOT_DISK=1 boots from QEMU_DISK without the ISO (2: from QEMU_DISK2, a second SATA disk, or NVMe with QEMU_DISK2_NVME=1); QEMU_NET=1 adds a virtio network card (QEMU_NIC=e1000|e1000e|igb|virtio-intx another model; QEMU_NET=v6peer an IPv6-only link, see below); QEMU_DISK attaches a raw disk image as virtio-blk (QEMU_DISK3: a third SATA disk), or as a SATA disk with QEMU_SATA=1 (QEMU_DISK_RW=1 keeps its changes); QEMU_GPU=n uses a virtio GPU with n screens; QEMU_KEYS
#   drives keys, mouse and screenshots (see tools/qemu-keys.py) after QEMU_KEYS_AFTER appears on the serial port.
#   QEMU_HOSTFWD adds port forwards to the network card (QEMU syntax, comma separated, e.g.
#   "tcp:127.0.0.1:17007-:7"); QEMU_HOST_CHECK is a host command run during the boot (it gets the serial
#   log path in $SERIAL_LOG) that must exit 0.
#   QEMU_USB=1 adds an xHCI controller with a USB keyboard and mouse (which then get QEMU's input),
#   behind a USB hub with QEMU_USB_HUB=1; QEMU_USB_DISK attaches a raw image as a USB stick (changes kept).
#   QEMU_CUT=1 kills QEMU at once at the end of a "timeout" run, as a power cut would.
#   QEMU_AUDIO=<file.wav> adds an Intel HD Audio controller (QEMU_AUDIO_CTRL=ich9-intel-hda for the ICH9
#   one) with two codecs: a line-out one recorded into the WAV file, and a duplex one whose line in
#   records silence (QEMU has no file input).
#   QEMU_VARS=<file> starts UEFI from flash, with its variables (boot entries) kept in that file: a copy of
#   OVMF_VARS_4M.fd. QEMU_BOOT_DISK=firmware boots without the ISO and leaves the choice to the firmware.
#   QEMU_FAIL_WRITE=<sector> makes writes of QEMU_DISK there fail.
set -uo pipefail

ISO="$1"; FIRMWARE="$2"; EXPECT="$3"; shift 3
NAME="$(basename "$ISO" .iso)-$FIRMWARE"
LOG="$(dirname "$ISO")/$NAME.log"
TIMEOUT="${QEMU_TIMEOUT:-60}"
# "timeout" runs: QEMU_IDLE_TIMEOUT is the most they may last; they end
# early once the expected lines are all in the log, QEMU_SETTLE seconds
# later (default 1; more when the guest must still write to its disk).
[[ "$EXPECT" == "timeout" ]] && TIMEOUT="${QEMU_IDLE_TIMEOUT:-15}"

# QEMU_SMP: number of processors (default 2, so every test runs with
# threads on several processors; ADR-0141).
QEMU_ARGS=(-M q35 -m "${QEMU_MEM:-512M}" -cpu "${QEMU_CPU:-qemu64}" -smp "${QEMU_SMP:-2}"
    -serial "file:$LOG" -display none
    -device isa-debug-exit,iobase=0xf4,iosize=0x04)
# QEMU_REBOOT=1 lets the machine restart (the monitor's system_reset keeps
# its memory) instead of ending QEMU.
[[ -z "${QEMU_REBOOT:-}" ]] && QEMU_ARGS+=(-no-reboot)
# QEMU_R710=1: as close to a Dell PowerEdge R710 as QEMU gets: two
# Westmere sockets of 4 cores and 2 threads each, two NUMA nodes, more
# memory (QEMU_MEM, default 4G), and QEMU_DISK on a MegaRAID controller
# (QEMU_RAID=megasas: PERC 6/i, megasas-gen2: PERC H700).
if [[ -n "${QEMU_R710:-}" ]]; then
    MEM="${QEMU_MEM:-4G}"
    HALF="$(( ${MEM%G} / 2 ))G"
    QEMU_ARGS=(-M q35 -m "$MEM" -cpu Westmere -smp 16,sockets=2,cores=4,threads=2
        -object "memory-backend-ram,id=mem0,size=$HALF" -object "memory-backend-ram,id=mem1,size=$HALF"
        -numa node,nodeid=0,cpus=0-7,memdev=mem0 -numa node,nodeid=1,cpus=8-15,memdev=mem1
        -serial "file:$LOG" -display none -no-reboot
        -device isa-debug-exit,iobase=0xf4,iosize=0x04)
fi
if [[ -n "${QEMU_COM2:-}" ]]; then
    # A second serial port (COM2) written to $LOG.com2.
    QEMU_ARGS+=(-serial "file:$LOG.com2")
fi
# QEMU_ACCEL=kvm runs the guest on the host CPU's virtualization instead of
# emulating it (tools/docker-gate.sh sets it when /dev/kvm is usable). The
# default stays TCG, which every machine has. The R710 machine stays on TCG:
# its Intel Westmere CPU model is not faithful under KVM on an AMD host, and
# there the first boot of the installed system shows nothing (BACKLOG.md).
if [[ -n "${QEMU_ACCEL:-}" && -z "${QEMU_R710:-}" ]]; then
    QEMU_ARGS+=(-accel "$QEMU_ACCEL")
fi
if [[ "${QEMU_BOOT_DISK:-}" == 2 ]]; then
    # An installed system on the second disk (which gets the boot index).
    :
elif [[ "${QEMU_BOOT_DISK:-}" == firmware ]]; then
    :
elif [[ -n "${QEMU_BOOT_DISK:-}" ]]; then
    # An installed system: no CD, boot from the disk (the ISO path still
    # names the log).
    QEMU_ARGS+=(-boot c)
elif [[ -n "${QEMU_ISO_USB:-}" ]]; then
    # The ISO written to a USB stick (as Rufus in DD mode or dd do), on a
    # USB 2 (EHCI) controller like an older server's, and booted by the
    # BIOS from there.
    QEMU_ARGS+=(-device usb-ehci,id=ehci
        -drive "if=none,id=isostick,format=raw,readonly=on,file=$ISO"
        -device usb-storage,bus=ehci.0,drive=isostick,bootindex=0)
elif [[ -n "${QEMU_VARS:-}" ]]; then
    # The firmware keeps its own boot order: the CD goes first by its boot
    # index. The first disk has one too (below), because OVMF drops from its
    # boot order the entries of devices without one.
    QEMU_ARGS+=(-drive "file=$ISO,if=none,format=raw,media=cdrom,id=cd0" -device ide-cd,drive=cd0,bus=ide.2,bootindex=0)
else
    QEMU_ARGS+=(-cdrom "$ISO" -boot d)
fi
# snapshot=on: writes (e.g. OVMF saving its variables) never reach the
# disk images, unless QEMU_DISK_RW=1 asks to keep them (persistence tests).
SNAPSHOT=on
[[ -n "${QEMU_DISK_RW:-}" ]] && SNAPSHOT=off
if [[ -n "${QEMU_DISK:-}" ]]; then
    # A disk on a transitional virtio-blk device (legacy I/O interface on).
    if [[ -n "${QEMU_FAIL_WRITE:-}" ]]; then
        printf '[inject-error]\nevent = "pwritev"\niotype = "write"\nerrno = "5"\nsector = "%s"\n' \
            "$QEMU_FAIL_WRITE" > "$LOG.blkdebug"
        QEMU_ARGS+=(-blockdev "driver=raw,node-name=disk0,file.driver=blkdebug,file.config=$LOG.blkdebug,file.image.driver=file,file.image.filename=$QEMU_DISK")
    else
        QEMU_ARGS+=(-drive "file=$QEMU_DISK,if=none,format=raw,id=disk0,snapshot=$SNAPSHOT,discard=unmap")
    fi
    if [[ -n "${QEMU_RAID:-}" ]]; then
        # Virtual disk 0 of a MegaRAID controller; QEMU_DISK2 becomes
        # virtual disk 1 of the same controller.
        QEMU_ARGS+=(-device "$QEMU_RAID,id=raid" -device scsi-hd,drive=disk0,bus=raid.0,scsi-id=0)
    elif [[ -n "${QEMU_SATA:-}" ]]; then
        # On the q35 chipset's own AHCI controller, as in VirtualBox.
        DISK_INDEX=""
        [[ -n "${QEMU_VARS:-}" && -z "${QEMU_BOOT_DISK:-}" ]] && DISK_INDEX=",bootindex=1"
        QEMU_ARGS+=(-device "ide-hd,drive=disk0,bus=ide.1$DISK_INDEX")
    else
        QEMU_ARGS+=(-device virtio-blk-pci,drive=disk0,disable-legacy=off)
    fi
fi
if [[ -n "${QEMU_DISK2:-}" ]]; then
    # A second disk, SATA or NVMe (QEMU_DISK2_NVME=1); QEMU_BOOT_DISK=2
    # boots from it.
    QEMU_ARGS+=(-drive "file=$QEMU_DISK2,if=none,format=raw,id=disk1,snapshot=$SNAPSHOT,discard=unmap")
    if [[ -n "${QEMU_RAID:-}" ]]; then
        DEV2=(-device scsi-hd,drive=disk1,bus=raid.0,scsi-id=1)
    elif [[ -n "${QEMU_DISK2_NVME:-}" ]]; then
        # QEMU_NVME_BLOCK=4096 formats the namespace with 4 KiB blocks.
        DEV2=(-device "nvme,serial=foddios0002,drive=disk1${QEMU_NVME_BLOCK:+,logical_block_size=$QEMU_NVME_BLOCK,physical_block_size=$QEMU_NVME_BLOCK}")
    else
        # QEMU_DISK2_MODEL sets the model name the disk reports.
        DEV2=(-device "ide-hd,drive=disk1,bus=ide.3${QEMU_DISK2_MODEL:+,model=$QEMU_DISK2_MODEL}")
    fi
    # QEMU_R710=1: as close to a Dell PowerEdge R710 as QEMU gets: two
# Westmere sockets of 4 cores and 2 threads each, two NUMA nodes, more
# memory (QEMU_MEM, default 4G), and QEMU_DISK on a MegaRAID controller
# (QEMU_RAID=megasas: PERC 6/i, megasas-gen2: PERC H700).
if [[ -n "${QEMU_R710:-}" ]]; then
    MEM="${QEMU_MEM:-4G}"
    HALF="$(( ${MEM%G} / 2 ))G"
    QEMU_ARGS=(-M q35 -m "$MEM" -cpu Westmere -smp 16,sockets=2,cores=4,threads=2
        -object "memory-backend-ram,id=mem0,size=$HALF" -object "memory-backend-ram,id=mem1,size=$HALF"
        -numa node,nodeid=0,cpus=0-7,memdev=mem0 -numa node,nodeid=1,cpus=8-15,memdev=mem1
        -serial "file:$LOG" -display none -no-reboot
        -device isa-debug-exit,iobase=0xf4,iosize=0x04)
fi
if [[ "${QEMU_BOOT_DISK:-}" == 2 ]]; then
        DEV2[1]+=",bootindex=0"
    fi
    QEMU_ARGS+=("${DEV2[@]}")
fi
if [[ -n "${QEMU_DISK3:-}" ]]; then
    # A third SATA disk; QEMU_DISK3_MODEL sets its model name.
    # QEMU_DISK3_SSD=1 makes it report itself as an SSD (no rotation).
    QEMU_ARGS+=(-drive "file=$QEMU_DISK3,if=none,format=raw,id=disk2,snapshot=$SNAPSHOT,discard=unmap")
    QEMU_ARGS+=(-device "ide-hd,drive=disk2,bus=ide.4${QEMU_DISK3_MODEL:+,model=$QEMU_DISK3_MODEL}${QEMU_DISK3_SSD:+,rotation_rate=1}")
fi
if [[ -n "${QEMU_NET:-}" ]]; then
    # User-mode networking: gateway 10.0.2.2 (the host), DNS 10.0.2.3;
    # IPv6 prefix fec0::/64 by router advertisements.
    NETDEV="user,id=net0"
    IFS=',' read -ra FWDS <<< "${QEMU_HOSTFWD:-}"
    for fwd in "${FWDS[@]}"; do NETDEV+=",hostfwd=$fwd"; done
    # QEMU_NET=v6peer joins a link with tools/net6peer.py (started by the
    # caller, listening on UDP 127.0.0.1:47600) instead: an IPv6-only
    # network.
    if [[ "$QEMU_NET" == v6peer ]]; then
        NETDEV="socket,id=net0,udp=127.0.0.1:47600,localaddr=127.0.0.1:47601"
    fi
    # QEMU_NIC picks another card model (e1000, e1000e, igb), or
    # virtio-intx: a virtio card without MSI-X (its legacy INTx line, as on
    # VirtualBox's default chipset).
    if [[ "${QEMU_NIC:-}" == virtio-intx ]]; then
        QEMU_ARGS+=(-netdev "$NETDEV" -device virtio-net-pci,netdev=net0,disable-legacy=off,vectors=0)
    elif [[ -n "${QEMU_NIC:-}" ]]; then
        QEMU_ARGS+=(-netdev "$NETDEV" -device "$QEMU_NIC,netdev=net0")
    else
        QEMU_ARGS+=(-netdev "$NETDEV" -device virtio-net-pci,netdev=net0,disable-legacy=off)
    fi
else
    QEMU_ARGS+=(-nic none)
fi
if [[ -n "${QEMU_USB:-}" ]]; then
    QEMU_ARGS+=(-device qemu-xhci,id=xhci)
    if [[ -n "${QEMU_USB_HUB:-}" ]]; then
        QEMU_ARGS+=(-device usb-hub,bus=xhci.0,port=1 -device usb-kbd,bus=xhci.0,port=1.1,id=usbkbd
            -device usb-mouse,bus=xhci.0,port=1.2,id=usbmouse)
    else
        QEMU_ARGS+=(-device usb-kbd,bus=xhci.0,id=usbkbd -device usb-mouse,bus=xhci.0,id=usbmouse)
    fi
    if [[ -n "${QEMU_USB_DISK:-}" ]]; then
        # A -blockdev survives `device_del usbstick`, so the test can plug
        # the stick in again with `device_add usb-storage,drive=stick,...`.
        QEMU_ARGS+=(-blockdev "driver=raw,node-name=stick,file.driver=file,file.filename=$QEMU_USB_DISK"
            -device usb-storage,bus=xhci.0,drive=stick,id=usbstick)
    fi
fi
if [[ -n "${QEMU_AUDIO:-}" ]]; then
    rm -f "$QEMU_AUDIO"
    QEMU_ARGS+=(-device "${QEMU_AUDIO_CTRL:-intel-hda},id=hda0"
        -audiodev "wav,id=snd0,path=$QEMU_AUDIO,out.frequency=48000,out.channels=2"
        -device hda-output,audiodev=snd0,bus=hda0.0,cad=0
        -audiodev none,id=snd1 -device hda-duplex,audiodev=snd1,bus=hda0.0,cad=1)
fi
SCREEN_PIDS=()
# QEMU_NO_SCREEN=1: no graphics card at all, as a server with nothing
# attached: the bootloader finds no framebuffer.
if [[ -n "${QEMU_NO_SCREEN:-}" ]]; then
    QEMU_ARGS+=(-vga none)
fi
if [[ -n "${QEMU_GPU:-}" ]]; then
    # A virtio GPU with that many screens instead of the standard VGA card.
    # Screens after the first are turned on through a VNC server each
    # (tools/vnc-screen.py): 1280x800, then 1024x768.
    QEMU_ARGS+=(-vga none -device "virtio-vga,max_outputs=$QEMU_GPU,id=gpu0")
    for ((head = 1; head < QEMU_GPU; head++)); do
        SOCK="$(dirname "$ISO")/$NAME.vnc$head"
        rm -f "$SOCK"
        QEMU_ARGS+=(-vnc "unix:$SOCK,display=gpu0,head=$head")
        if ((head == 1)); then SIZE="1280 800"; else SIZE="1024 768"; fi
        # shellcheck disable=SC2086
        python3 "$(dirname "$0")/vnc-screen.py" "$SOCK" $SIZE &
        SCREEN_PIDS+=($!)
    done
fi
if [[ "$FIRMWARE" == "uefi" ]]; then
    if [[ -n "${QEMU_VARS:-}" ]]; then
        QEMU_ARGS+=(-drive "if=pflash,format=raw,unit=0,readonly=on,file=${OVMF_CODE:-/usr/share/OVMF/OVMF_CODE_4M.fd}"
            -drive "if=pflash,format=raw,unit=1,file=$QEMU_VARS")
    else
        QEMU_ARGS+=(-bios "${OVMF:-/usr/share/ovmf/OVMF.fd}")
    fi
fi

KEYS_PID=""
if [[ -n "${QEMU_KEYS:-}" ]]; then
    # Type keys once the marker shows up on the serial port.
    MON="$(dirname "$ISO")/$NAME.monitor"
    rm -f "$MON" "$LOG"
    QEMU_ARGS+=(-monitor "unix:$MON,server,nowait")
    # shellcheck disable=SC2086
    python3 "$(dirname "$0")/qemu-keys.py" "$MON" "$LOG" "${QEMU_KEYS_AFTER:-ps2: keyboard ready}" $QEMU_KEYS &
    KEYS_PID=$!
fi

HOST_PID=""
if [[ -n "${QEMU_HOST_CHECK:-}" ]]; then
    rm -f "$LOG"
    SERIAL_LOG="$LOG" bash -c "$QEMU_HOST_CHECK" > "$LOG.host" 2>&1 &
    HOST_PID=$!
fi

timeout "$TIMEOUT" qemu-system-x86_64 "${QEMU_ARGS[@]}" &
QEMU_PID=$!
EARLY=""
if [[ "$EXPECT" == "timeout" ]]; then
    # Stop as soon as the key script is done and every expected line is in
    # the log, instead of waiting for the whole timeout.
    while kill -0 "$QEMU_PID" 2>/dev/null; do
        sleep 1
        if [[ -n "$KEYS_PID" ]] && kill -0 "$KEYS_PID" 2>/dev/null; then
            continue
        fi
        if [[ -n "$HOST_PID" ]] && kill -0 "$HOST_PID" 2>/dev/null; then
            continue
        fi
        all=1
        for text in "$@"; do
            grep -qF -- "$text" "$LOG" 2>/dev/null || { all=0; break; }
        done
        if [[ $all -eq 1 ]]; then
            sleep "${QEMU_SETTLE:-1}"
            EARLY=1
            # QEMU_CUT=1: a power cut, in the middle of whatever QEMU does.
            [[ -n "${QEMU_CUT:-}" ]] && pkill -KILL -P "$QEMU_PID"
            kill "$QEMU_PID" 2>/dev/null
            break
        fi
    done
fi
wait "$QEMU_PID"
STATUS=$?
if [[ "$EXPECT" == "timeout" && -z "$EARLY" && $STATUS -eq 0 ]]; then
    # The system restarted or powered off by itself (QEMU runs with
    # -no-reboot) between two looks at the log, right after printing the
    # last expected line, as the update test's restart does: that counts
    # as stopped early when every line is there.
    EARLY=1
    for text in "$@"; do
        grep -qF -- "$text" "$LOG" 2>/dev/null || { EARLY=""; break; }
    done
fi
[[ -n "$EARLY" ]] && STATUS=124
[[ -n "$KEYS_PID" ]] && wait "$KEYS_PID" 2>/dev/null
HOST_STATUS=0
if [[ -n "$HOST_PID" ]]; then
    kill "$HOST_PID" 2>/dev/null
    wait "$HOST_PID"
    HOST_STATUS=$?
fi
for pid in "${SCREEN_PIDS[@]}"; do wait "$pid" 2>/dev/null; done

case "$EXPECT" in
    pass) WANT=33 ;;     # (0x10 << 1) | 1
    fail) WANT=35 ;;     # (0x11 << 1) | 1
    timeout) WANT=124 ;; # killed by `timeout`
    off) WANT=0 ;;       # QEMU ended by itself
    *) echo "unknown expectation $EXPECT"; exit 2 ;;
esac

OK=1
[[ $STATUS -eq $WANT ]] || OK=0
if [[ $HOST_STATUS -ne 0 ]]; then
    echo "host check failed (status $HOST_STATUS):"
    cat "$LOG.host"
    OK=0
elif [[ -n "$HOST_PID" ]]; then
    sed 's/^/    /' "$LOG.host"
fi
for text in "$@"; do
    grep -qF -- "$text" "$LOG" || { echo "missing: $text"; OK=0; }
done

if [[ $OK -eq 1 ]]; then
    echo "PASS $NAME"
    exit 0
fi
echo "FAIL $NAME: QEMU status $STATUS (wanted $WANT). Serial log:"
cat "$LOG"
exit 1
