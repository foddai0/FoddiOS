//! `vmm`: the virtual machine monitor. One process runs one virtual
//! machine (ADR-0015): it gives the guest its memory, loads its kernel,
//! runs its virtual CPU through the hypervisor system calls and emulates
//! its devices:
//! - a 16550-style serial port at 0x3f8 (output goes to the FoddiOS log,
//!   one line at a time, prefixed with the VM's name);
//! - PCI configuration mechanism 1 (ports 0xcf8/0xcfc) with one device;
//! - a virtio network card (legacy interface, `net.rs`) connected to a
//!   port of the virtual switch in netd, so the guest is its own station
//!   on the network with its own MAC and IP address.
//!
//! The guest kernel is an ELF64 file, entered directly in 64-bit mode with
//! the first GiB identity-mapped (direct boot, like a boot loader would).
//!
//! Capabilities: 0 = hypervisor, 1 = vfs (send), 2 = netd (send, its own
//! badge). Start arguments: 0 = VM number (1-255, gives the MAC address
//! 02:fd:00:00:00:NN and the name "vmNN").

#![no_std]
#![no_main]

mod guest;
mod net;

use guest::Memory;
use libfoddi::fs::Mount;
use libfoddi::ipc::{self, Handle};
use libfoddi::println;
use libfoddi::vm::{self, Run, Segment, exit, reg, seg};

libfoddi::entry!(main);

const HYPERVISOR: Handle = 0;
const VFS: Handle = 1;
const NETD: Handle = 2;

const RAM_AT: u64 = 0x10_0000_0000;
const RAM_SIZE: u64 = 16 << 20;
const FS_BUF_AT: u64 = 0x2000_0000;
const NET_BUF_AT: u64 = 0x3000_0000;
/// Where the kernel file is read to before its segments are copied.
const STAGING: u64 = 0xa0_0000;
const GUEST_PATH: &str = "vm-guest";

/// The serial port's line, printed at each newline.
struct Serial {
    line: [u8; 160],
    len: usize,
}

impl Serial {
    fn out(&mut self, name: u64, b: u8) {
        if b != b'\n' && self.len < self.line.len() {
            self.line[self.len] = b;
            self.len += 1;
        }
        if b == b'\n' || self.len == self.line.len() {
            let text = core::str::from_utf8(&self.line[..self.len]).unwrap_or("?");
            println!("vm{name}: {text}");
            self.len = 0;
        }
    }
}

/// PCI configuration space: slot 1 is the network card.
struct Pci {
    address: u32,
}

const NET_SLOT: u32 = 1;
pub const NET_IO_BASE: u16 = 0xc000;

impl Pci {
    fn read(&self, nic: &net::Nic, offset: u32) -> u32 {
        if self.address & 0x8000_0000 == 0 {
            return u32::MAX;
        }
        let (bus, slot, func) =
            ((self.address >> 16) & 0xff, (self.address >> 11) & 0x1f, (self.address >> 8) & 7);
        if bus != 0 || slot != NET_SLOT || func != 0 {
            return u32::MAX;
        }
        let reg = (self.address & 0xfc) + (offset & !3);
        match reg {
            0x00 => 0x1000_1af4,            // transitional virtio-net
            0x04 => nic.pci_command as u32, // status 0
            0x08 => 0x0200_0000,            // network controller, revision 0
            0x0c => 0,
            0x10 => nic.bar0,
            0x2c => 0x0001_1af4, // subsystem: virtio network
            0x3c => 0x0000_010b, // INTA#, line 11
            _ => 0,
        }
    }

    fn write(&mut self, nic: &mut net::Nic, value: u32) {
        let reg = self.address & 0xfc;
        let slot = (self.address >> 11) & 0x1f;
        if self.address >> 16 & 0xff != 0 || slot != NET_SLOT {
            return;
        }
        match reg {
            0x04 => nic.pci_command = value as u16,
            // The BAR is 32 ports; sizing writes all ones and reads the mask.
            0x10 => nic.bar0 = if value == u32::MAX { 0xffff_ffe1 } else { NET_IO_BASE as u32 | 1 },
            _ => {}
        }
    }
}

fn main() -> i32 {
    let id = libfoddi::start_args()[0].clamp(1, 255);
    match run(id) {
        Ok(()) => 0,
        Err(e) => {
            println!("vm{id}: stopped: {e}");
            1
        }
    }
}

fn run(id: u64) -> Result<(), &'static str> {
    // Memory, and the guest kernel in it.
    let ram_obj = ipc::mem_create(RAM_SIZE).map_err(|_| "no memory for the guest")?;
    ipc::mem_map(ram_obj, RAM_AT).map_err(|_| "cannot map the guest memory")?;
    // SAFETY: the object was mapped at RAM_AT, RAM_SIZE bytes, writable;
    // only this program and the guest (while it runs) touch it.
    let mut mem = unsafe { Memory::new(RAM_AT as *mut u8, RAM_SIZE as usize) };
    let entry = load_kernel(&mut mem)?;
    guest::identity_map(&mut mem);

    // The network: a port on netd's virtual switch.
    let mac = [0x02, 0xfd, 0, 0, 0, id as u8];
    let wake = ipc::notify_create().map_err(|_| "no notification")?;
    let port = net::Port::open(NETD, NET_BUF_AT, mac, wake);
    if port.is_none() {
        println!("vm{id}: no virtual switch, the guest runs without network");
    }
    // FoddiOS's own address, which the test guest pings.
    let host_ip = port.as_ref().map_or(0, |p| p.host_address());
    let mut nic = net::Nic::new(mac, port);

    let vm_h = vm::vm_create(HYPERVISOR).map_err(|_| "no hardware virtualization")?;
    vm::vm_map(vm_h, ram_obj, 0, 0).map_err(|_| "cannot give the guest its memory")?;
    let cpu = vm::vcpu_create(vm_h).map_err(|_| "cannot create a virtual CPU")?;
    vm::vcpu_set_state(cpu, &long_mode_state()).map_err(|_| "bad CPU state")?;
    println!("vm{id}: started, {} MiB, entry {entry:#x}", RAM_SIZE >> 20);

    let mut run = Run { rip: entry, rflags: 2, ..Run::default() };
    run.gprs[reg::RSP] = RAM_SIZE - 8;
    run.gprs[reg::RDI] = host_ip as u64;
    let mut serial = Serial { line: [0; 160], len: 0 };
    let mut pci = Pci { address: 0 };
    loop {
        vm::vcpu_run(cpu, &mut run, Some(wake)).map_err(|_| "vcpu_run failed")?;
        match run.reason {
            exit::IO => {
                let port = (run.info[0] & 0xffff) as u16;
                let size = (run.info[0] >> 16 & 0xff) as u32;
                let is_in = run.info[0] >> 24 & 1 != 0;
                if run.info[0] >> 25 & 1 != 0 {
                    return Err("string port I/O is not supported");
                }
                let mask = if size == 4 { u32::MAX } else { (1u32 << (size * 8)) - 1 };
                if is_in {
                    let v = match port {
                        0x3fd => 0x60, // transmitter empty
                        0xcf8 => pci.address,
                        0xcfc..=0xcff => pci.read(&nic, port as u32 - 0xcfc) >> ((port & 3) * 8),
                        p if (NET_IO_BASE..NET_IO_BASE + 0x20).contains(&p) => {
                            nic.read(&mut mem, p - NET_IO_BASE, size)
                        }
                        _ => u32::MAX,
                    } & mask;
                    let rax = &mut run.gprs[reg::RAX];
                    *rax = if size == 4 { v as u64 } else { (*rax & !(mask as u64)) | v as u64 };
                } else {
                    let v = run.gprs[reg::RAX] as u32 & mask;
                    match port {
                        0x3f8 => serial.out(id, v as u8),
                        0xcf8 if size == 4 => pci.address = v,
                        0xcfc => pci.write(&mut nic, v),
                        p if (NET_IO_BASE..NET_IO_BASE + 0x20).contains(&p) => {
                            nic.write(&mut mem, p - NET_IO_BASE, size, v)
                        }
                        _ => {}
                    }
                }
                run.rip = run.next_rip;
            }
            exit::NOTIFIED => nic.deliver(&mut mem),
            exit::HLT => {
                println!("vm{id}: guest halted");
                return Ok(());
            }
            exit::CPUID => {
                // A plain 64-bit processor with no extras.
                for r in [reg::RAX, reg::RBX, reg::RCX, reg::RDX] {
                    run.gprs[r] = 0;
                }
                run.rip = if run.next_rip != 0 { run.next_rip } else { run.rip + 2 };
            }
            exit::MSR_READ => {
                run.gprs[reg::RAX] = 0;
                run.gprs[reg::RDX] = 0;
                run.rip = if run.next_rip != 0 { run.next_rip } else { run.rip + 2 };
            }
            exit::MSR_WRITE => run.rip = if run.next_rip != 0 { run.next_rip } else { run.rip + 2 },
            exit::MMIO => {
                println!("vm{id}: access to unbacked guest memory at {:#x}", run.info[0]);
                return Err("unhandled MMIO");
            }
            exit::SHUTDOWN => return Err("the guest shut down (triple fault)"),
            exit::FAILED => return Err("the processor refused the guest state"),
            _ => {
                println!(
                    "vm{id}: exit {} (hardware {:#x}) at {:#x}",
                    run.reason, run.hw_code, run.rip
                );
                return Err("unhandled exit");
            }
        }
    }
}

/// Reads the guest kernel (ELF64) from /boot and copies its segments into
/// guest memory. Returns the entry point.
fn load_kernel(mem: &mut Memory) -> Result<u64, &'static str> {
    let mut boot = Mount::connect(VFS, "boot", FS_BUF_AT).map_err(|_| "no /boot")?;
    let file = boot.open(GUEST_PATH).map_err(|_| "no guest kernel in /boot")?;
    let size = file.size as usize;
    let staging = STAGING as usize;
    if size < 64 || staging + size > mem.len() {
        return Err("guest kernel too small or too large");
    }
    let mut done = 0;
    while done < size {
        let chunk =
            mem.slice_mut(staging + done, (size - done).min(32 * 1024)).ok_or("bad size")?;
        let n = boot.read(&file, done as u64, chunk).map_err(|_| "read error")?;
        if n == 0 {
            return Err("short read");
        }
        done += n;
    }
    boot.close(file);
    let entry = guest::load_elf(mem, staging, size)?;
    // Segments end below the staging copy (`load_elf` checks): clear it.
    if let Some(s) = mem.slice_mut(staging, size) {
        s.fill(0);
    }
    Ok(entry)
}

/// 64-bit mode with paging (tables built by `guest::identity_map`).
fn long_mode_state() -> vm::SystemState {
    let mut s = vm::SystemState {
        cr0: 0x8001_0031, // PG, WP, NE, ET, PE
        cr3: guest::PML4,
        cr4: 0x20,   // PAE
        efer: 0x500, // LME, LMA
        pat: 0x0007_0406_0007_0406,
        dr7: 0x400,
        ..Default::default()
    };
    s.segments[seg::CS] = Segment::new(0x08, 0xa9b, 0xffff_ffff, 0);
    for i in [seg::DS, seg::ES, seg::SS, seg::FS, seg::GS] {
        s.segments[i] = Segment::new(0x10, 0xc93, 0xffff_ffff, 0);
    }
    s.segments[seg::TR] = Segment::new(0x18, 0x8b, 0x67, 0);
    s.segments[seg::LDTR] = Segment::new(0, 0x82, 0, 0);
    s
}
