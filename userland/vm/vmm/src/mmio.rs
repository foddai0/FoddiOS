//! Memory-mapped device registers: finds and decodes the guest instruction
//! that touched one (AMD64 APM volume 3, chapter 1 and appendix A). Only
//! the moves and exchanges that operating systems use on the APICs'
//! registers are known; the monitor stops the machine on any other.

use crate::guest::Memory;
use libfoddi::vm::{Run, SystemState, seg};

/// The access an instruction makes, with the register it involves.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    /// Memory to register, zero-extended to 64 bits.
    Load {
        reg: u8,
    },
    Store {
        value: u32,
    },
    /// The register's value and the memory's change places.
    Exchange {
        reg: u8,
    },
}

/// Guest-virtual to guest-physical, through the guest's 4-level page
/// tables. `None` when the address is not mapped or not in RAM.
fn translate(mem: &Memory, cr3: u64, va: u64) -> Option<u64> {
    const FRAME: u64 = 0x000f_ffff_ffff_f000;
    let mut table = cr3 & FRAME;
    for level in (0..4).rev() {
        let shift = 12 + 9 * level;
        let entry = mem.read64(table + 8 * (va >> shift & 0x1ff))?;
        if entry & 1 == 0 {
            return None;
        }
        if level == 0 || (level < 3 && entry & 0x80 != 0) {
            let offset = (1u64 << shift) - 1;
            return Some(entry & FRAME & !offset | va & offset);
        }
        table = entry & FRAME;
    }
    None
}

/// The bytes at the guest's instruction pointer; returns how many.
fn fetch(mem: &Memory, state: &SystemState, rip: u64, out: &mut [u8; 15]) -> usize {
    for (i, b) in out.iter_mut().enumerate() {
        let va = rip.wrapping_add(i as u64);
        let byte = translate(mem, state.cr3, va).and_then(|pa| mem.slice(pa as usize, 1));
        match byte {
            Some(s) => *b = s[0],
            None => return i,
        }
    }
    out.len()
}

/// Decodes the instruction `code` of a 64-bit guest: its access and its
/// length.
fn decode(code: &[u8], gprs: &[u64; 16]) -> Option<(Access, u64)> {
    let mut at = 0;
    while matches!(code.get(at)?, 0xf0 | 0x2e | 0x3e | 0x26 | 0x36 | 0x64 | 0x65) {
        at += 1;
    }
    let rex = match code[at] {
        r @ 0x40..=0x4f => {
            at += 1;
            r
        }
        _ => 0,
    };
    // 64-bit accesses to these registers are not defined.
    if rex & 8 != 0 {
        return None;
    }
    let opcode = *code.get(at)?;
    at += 1;
    if opcode == 0xa1 || opcode == 0xa3 {
        // EAX and an absolute 64-bit address.
        let access = match opcode {
            0xa1 => Access::Load { reg: 0 },
            _ => Access::Store { value: gprs[0] as u32 },
        };
        return Some((access, at as u64 + 8)).filter(|(_, n)| *n <= code.len() as u64);
    }
    let modrm = *code.get(at)?;
    at += 1;
    let (mode, rm) = (modrm >> 6, modrm & 7);
    let reg = modrm >> 3 & 7 | (rex & 4) << 1;
    let mut base = rm;
    if mode == 3 {
        return None;
    }
    if rm == 4 {
        base = code.get(at)? & 7; // SIB
        at += 1;
    }
    at += match mode {
        0 if base == 5 => 4,
        0 => 0,
        1 => 1,
        _ => 4,
    };
    let access = match opcode {
        0x89 => Access::Store { value: gprs[reg as usize] as u32 },
        0x8b => Access::Load { reg },
        0x87 => Access::Exchange { reg },
        0xc7 if reg & 7 == 0 => {
            let imm = code.get(at..at + 4)?;
            at += 4;
            Access::Store { value: u32::from_le_bytes(imm.try_into().ok()?) }
        }
        _ => return None,
    };
    Some((access, at as u64)).filter(|(_, n)| *n <= code.len() as u64)
}

/// The access that made vCPU exit `run`, and the length of its
/// instruction. `None` if it is not one of the known ones.
pub fn access(mem: &Memory, state: &SystemState, run: &Run) -> Option<(Access, u64)> {
    let long = state.efer & 1 << 10 != 0 && state.segments[seg::CS].word >> 25 & 1 != 0;
    if !long {
        return None;
    }
    let given = (run.info[2] as usize).min(run.insn.len());
    if given > 0
        && let Some(r) = decode(&run.insn[..given], &run.gprs)
    {
        return Some(r);
    }
    let mut code = [0u8; 15];
    let n = fetch(mem, state, run.rip, &mut code);
    decode(&code[..n], &run.gprs)
}
