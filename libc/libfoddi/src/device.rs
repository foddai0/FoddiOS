//! Access to devices for userspace drivers: I/O ports and interrupts, both
//! guarded by capabilities.

use crate::ipc::Handle;
use crate::syscall::*;

/// Reads a byte from an I/O port covered by the capability `ports`.
pub fn port_in(ports: Handle, port: u16) -> Result<u8, i64> {
    let r = syscall2(PORT_IN, ports as u64, port as u64);
    if r < 0 { Err(r) } else { Ok(r as u8) }
}

/// Writes a byte to an I/O port covered by the capability `ports`.
pub fn port_out(ports: Handle, port: u16, value: u8) -> Result<(), i64> {
    let r = syscall3(PORT_OUT, ports as u64, port as u64, value as u64);
    if r < 0 { Err(r) } else { Ok(()) }
}

/// Delivers the interrupt `irq` as `bits` on the notification `n`.
pub fn irq_bind(irq: Handle, n: Handle, bits: u64) -> Result<(), i64> {
    let r = syscall3(IRQ_BIND, irq as u64, n as u64, bits);
    if r < 0 { Err(r) } else { Ok(()) }
}

/// Re-enables the interrupt line after the device has been serviced.
pub fn irq_ack(irq: Handle) -> Result<(), i64> {
    let r = syscall1(IRQ_ACK, irq as u64);
    if r < 0 { Err(r) } else { Ok(()) }
}

/// Reads a 32-bit value from an I/O port.
pub fn port_in32(ports: Handle, port: u16) -> Result<u32, i64> {
    let r = syscall2(PORT_IN, ports as u64, port as u64 | (4 << 16));
    if r < 0 { Err(r) } else { Ok(r as u32) }
}

/// Writes a 32-bit value to an I/O port.
pub fn port_out32(ports: Handle, port: u16, value: u32) -> Result<(), i64> {
    let r = syscall3(PORT_OUT, ports as u64, port as u64 | (4 << 16), value as u64);
    if r < 0 { Err(r) } else { Ok(()) }
}

/// Reads a 16-bit value from an I/O port.
pub fn port_in16(ports: Handle, port: u16) -> Result<u16, i64> {
    let r = syscall2(PORT_IN, ports as u64, port as u64 | (2 << 16));
    if r < 0 { Err(r) } else { Ok(r as u16) }
}

/// Writes a 16-bit value to an I/O port.
pub fn port_out16(ports: Handle, port: u16, value: u16) -> Result<(), i64> {
    let r = syscall3(PORT_OUT, ports as u64, port as u64 | (2 << 16), value as u64);
    if r < 0 { Err(r) } else { Ok(()) }
}

/// Makes a copy of an I/O port capability limited to `[base, base + count)`,
/// which must lie inside the original range.
pub fn ports_narrow(ports: Handle, base: u16, count: u16) -> Result<Handle, i64> {
    let r = syscall3(PORTS_NARROW, ports as u64, base as u64, count as u64);
    if r < 0 { Err(r) } else { Ok(r as Handle) }
}
