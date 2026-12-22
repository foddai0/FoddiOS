//! DXBC shader bytecode (ADR-0090): the container, the input and output
//! signatures, and an interpreter for Shader Model 4 and 5 programs.
//! Written from Microsoft's public documentation of the tokenized program
//! format of the Direct3D driver kit and of the HLSL assembly
//! instructions; the container and signature layouts are the interface
//! facts published in Microsoft's open-source DirectXShaderCompiler
//! (`DxilContainer.h`). No code was copied.
//!
//! A program is decoded once, when the shader is created, into a list of
//! instructions with resolved jumps; the rasterizer then runs it for each
//! vertex and each pixel. Registers hold 32-bit patterns; each instruction
//! reads them as floats or integers.

#![allow(clippy::upper_case_acronyms)]

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

pub const PIXEL: u32 = 0;
pub const VERTEX: u32 = 1;

// Operand types.
const TEMP: u8 = 0;
const INPUT: u8 = 1;
const OUTPUT: u8 = 2;
const INDEXABLE_TEMP: u8 = 3;
const IMM32: u8 = 4;
const CONSTANT_BUFFER: u8 = 8;
const IMMEDIATE_CONSTANT_BUFFER: u8 = 9;
const OUTPUT_DEPTH: u8 = 12;
const NULL: u8 = 13;

// Opcodes.
const ADD: u16 = 0;
const AND: u16 = 1;
const BREAK: u16 = 2;
const BREAKC: u16 = 3;
const CONTINUE: u16 = 7;
const CONTINUEC: u16 = 8;
const DERIV_RTX: u16 = 11;
const DERIV_RTY: u16 = 12;
const DISCARD: u16 = 13;
const DIV: u16 = 14;
const DP2: u16 = 15;
const DP3: u16 = 16;
const DP4: u16 = 17;
const ELSE: u16 = 18;
const ENDIF: u16 = 21;
const ENDLOOP: u16 = 22;
const EQ: u16 = 24;
const EXP: u16 = 25;
const FRC: u16 = 26;
const FTOI: u16 = 27;
const FTOU: u16 = 28;
const GE: u16 = 29;
const IADD: u16 = 30;
const IF: u16 = 31;
const IEQ: u16 = 32;
const IGE: u16 = 33;
const ILT: u16 = 34;
const IMAD: u16 = 35;
const IMAX: u16 = 36;
const IMIN: u16 = 37;
const IMUL: u16 = 38;
const INE: u16 = 39;
const INEG: u16 = 40;
const ISHL: u16 = 41;
const ISHR: u16 = 42;
const ITOF: u16 = 43;
const LOG: u16 = 47;
const LOOP: u16 = 48;
const LT: u16 = 49;
const MAD: u16 = 50;
const MIN: u16 = 51;
const MAX: u16 = 52;
const CUSTOMDATA: u16 = 53;
const MOV: u16 = 54;
const MOVC: u16 = 55;
const MUL: u16 = 56;
const NE: u16 = 57;
const NOP: u16 = 58;
const NOT: u16 = 59;
const OR: u16 = 60;
const RET: u16 = 62;
const RETC: u16 = 63;
const ROUND_NE: u16 = 64;
const ROUND_NI: u16 = 65;
const ROUND_PI: u16 = 66;
const ROUND_Z: u16 = 67;
const RSQ: u16 = 68;
const SQRT: u16 = 75;
const SINCOS: u16 = 77;
const UDIV: u16 = 78;
const ULT: u16 = 79;
const UGE: u16 = 80;
const UMUL: u16 = 81;
const UMAD: u16 = 82;
const UMAX: u16 = 83;
const UMIN: u16 = 84;
const USHR: u16 = 85;
const UTOF: u16 = 86;
const XOR: u16 = 87;
const DCL_CONSTANT_BUFFER: u16 = 89;
const DCL_INPUT: u16 = 95;
const DCL_INPUT_SGV: u16 = 96;
const DCL_INPUT_SIV: u16 = 97;
const DCL_INPUT_PS: u16 = 98;
const DCL_INPUT_PS_SGV: u16 = 99;
const DCL_INPUT_PS_SIV: u16 = 100;
const DCL_OUTPUT: u16 = 101;
const DCL_OUTPUT_SGV: u16 = 102;
const DCL_OUTPUT_SIV: u16 = 103;
const DCL_TEMPS: u16 = 104;
const DCL_INDEXABLE_TEMP: u16 = 105;
const DCL_GLOBAL_FLAGS: u16 = 106;

/// Interpolation modes of pixel shader inputs.
pub const CONSTANT: u8 = 1;
pub const LINEAR_NOPERSPECTIVE: u8 = 4;

/// `D3D_NAME_POSITION` and friends, as signatures and declarations
/// give them.
pub const NAME_POSITION: u32 = 1;
pub const NAME_VERTEX_ID: u32 = 6;
pub const NAME_PRIMITIVE_ID: u32 = 7;
pub const NAME_INSTANCE_ID: u32 = 8;
pub const NAME_IS_FRONT_FACE: u32 = 9;

/// One element of an input or output signature.
#[derive(Clone, Debug)]
pub struct Element {
    /// The semantic name in upper case.
    pub name: String,
    pub index: u32,
    pub system: u32,
    pub register: u32,
}

/// A register index: an immediate, plus a register component when the
/// index is relative.
#[derive(Clone, Debug, Default)]
struct Index {
    imm: u32,
    rel: Option<Box<Operand>>,
}

#[derive(Clone, Debug, Default)]
struct Operand {
    ty: u8,
    /// The write mask of a destination.
    mask: u8,
    /// Which register component each of the four lanes reads.
    swizzle: [u8; 4],
    index: Vec<Index>,
    imm: [u32; 4],
    neg: bool,
    abs: bool,
}

#[derive(Clone, Debug)]
struct Inst {
    op: u16,
    sat: bool,
    /// `_nz` rather than `_z` for the tests of `if`, `discard`, `breakc`,
    /// `continuec` and `retc`.
    nz: bool,
    ops: Vec<Operand>,
    /// Where control goes: the matching `else` or `endif` for `if`, the
    /// `endif` for `else`, the `endloop` for `loop`, `break` and
    /// `continue`, the `loop` for `endloop`.
    jump: usize,
}

/// A decoded program.
pub struct Program {
    pub kind: u32,
    pub inputs: Vec<Element>,
    pub outputs: Vec<Element>,
    /// The interpolation mode of each pixel shader input register.
    pub interpolation: [u8; 32],
    /// The system value declared on each input register (0 for none).
    pub input_system: [u32; 32],
    /// The output register a vertex shader writes `SV_Position` to.
    pub position: Option<u32>,
    pub writes_depth: bool,
    pub may_discard: bool,
    temps: usize,
    indexable: Vec<(u32, u32)>,
    icb: Vec<[u32; 4]>,
    code: Vec<Inst>,
}

/// The registers of one invocation.
pub struct Regs {
    pub v: [[u32; 4]; 32],
    pub o: [[u32; 4]; 32],
    pub depth: u32,
    pub discarded: bool,
    r: Vec<[u32; 4]>,
    x: Vec<Vec<[u32; 4]>>,
}

impl Regs {
    pub fn new(p: &Program) -> Regs {
        let mut x = Vec::new();
        for &(n, len) in &p.indexable {
            while x.len() <= n as usize {
                x.push(Vec::new());
            }
            x[n as usize] = alloc::vec![[0u32; 4]; len as usize];
        }
        Regs {
            v: [[0; 4]; 32],
            o: [[0; 4]; 32],
            depth: 0,
            discarded: false,
            r: alloc::vec![[0u32; 4]; p.temps],
            x,
        }
    }
}

// ---- The container ------------------------------------------------------------------

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The chunks of a DXBC container, by four-character code. The checksum
/// is not checked: winrun trusts the program it runs.
fn chunks(b: &[u8]) -> Option<Vec<([u8; 4], &[u8])>> {
    if b.get(..4)? != b"DXBC" {
        return None;
    }
    let total = u32_at(b, 24)? as usize;
    let b = b.get(..total)?;
    let n = u32_at(b, 28)? as usize;
    let mut out = Vec::new();
    for i in 0..n {
        let at = u32_at(b, 32 + 4 * i)? as usize;
        let code: [u8; 4] = b.get(at..at + 4)?.try_into().ok()?;
        let size = u32_at(b, at + 4)? as usize;
        out.push((code, b.get(at + 8..at + 8 + size)?));
    }
    Some(out)
}

/// A signature chunk (`ISGN`, `OSGN`, `OSG5`, `ISG1`, `OSG1`).
fn signature(c: &[u8], stride: usize, skip: usize) -> Option<Vec<Element>> {
    let n = u32_at(c, 0)? as usize;
    let mut out = Vec::new();
    for i in 0..n {
        let e = 8 + stride * i + skip;
        let name_at = u32_at(c, e)? as usize;
        let name: String = c
            .get(name_at..)?
            .iter()
            .take_while(|&&ch| ch != 0)
            .map(|&ch| (ch as char).to_ascii_uppercase())
            .collect();
        out.push(Element {
            name,
            index: u32_at(c, e + 4)?,
            system: u32_at(c, e + 8)?,
            register: u32_at(c, e + 16)?,
        });
    }
    Some(out)
}

/// The signatures of a shader's bytecode, as `CreateInputLayout` needs
/// them.
pub fn input_signature(bytecode: &[u8]) -> Option<Vec<Element>> {
    for (code, c) in chunks(bytecode)? {
        match &code {
            b"ISGN" => return signature(c, 24, 0),
            b"ISG1" => return signature(c, 32, 4),
            _ => {}
        }
    }
    None
}

/// Decodes a shader's bytecode, or says why it cannot.
pub fn parse(bytecode: &[u8]) -> Result<Program, &'static str> {
    let ch = chunks(bytecode).ok_or("not a DXBC container")?;
    let mut code = None;
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    for (c, data) in ch {
        match &c {
            b"SHDR" | b"SHEX" => code = Some(data),
            b"ISGN" => inputs = signature(data, 24, 0).ok_or("bad input signature")?,
            b"ISG1" => inputs = signature(data, 32, 4).ok_or("bad input signature")?,
            b"OSGN" => outputs = signature(data, 24, 0).ok_or("bad output signature")?,
            b"OSG5" => outputs = signature(data, 28, 4).ok_or("bad output signature")?,
            b"OSG1" => outputs = signature(data, 32, 4).ok_or("bad output signature")?,
            _ => {}
        }
    }
    let code = code.ok_or("no shader code")?;
    let words: Vec<u32> =
        code.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
    let mut p = Decoder { w: &words, at: 2 }.program(words.first().copied().unwrap_or(0))?;
    p.inputs = inputs;
    p.outputs = outputs;
    Ok(p)
}

struct Decoder<'a> {
    w: &'a [u32],
    at: usize,
}

impl Decoder<'_> {
    fn next(&mut self) -> Result<u32, &'static str> {
        let v = *self.w.get(self.at).ok_or("truncated shader")?;
        self.at += 1;
        Ok(v)
    }

    fn operand(&mut self) -> Result<Operand, &'static str> {
        let t = self.next()?;
        let mut o = Operand { swizzle: [0, 1, 2, 3], mask: 0xf, ..Default::default() };
        let comps = t & 3;
        if comps == 2 {
            match (t >> 2) & 3 {
                0 => o.mask = ((t >> 4) & 0xf) as u8,
                1 => o.swizzle = core::array::from_fn(|i| ((t >> (4 + 2 * i)) & 3) as u8),
                _ => o.swizzle = [((t >> 4) & 3) as u8; 4],
            }
        } else if comps == 1 {
            o.swizzle = [0; 4];
            o.mask = 1;
        }
        o.ty = ((t >> 12) & 0xff) as u8;
        let dims = ((t >> 20) & 3) as usize;
        let mut ext = t & 0x8000_0000 != 0;
        while ext {
            let e = self.next()?;
            if e & 0x3f == 1 {
                let m = (e >> 6) & 0xff;
                o.neg = m & 1 != 0;
                o.abs = m & 2 != 0;
            }
            ext = e & 0x8000_0000 != 0;
        }
        if o.ty == IMM32 {
            let n = if comps == 1 { 1 } else { 4 };
            for i in 0..n {
                o.imm[i] = self.next()?;
            }
            if n == 1 {
                o.imm = [o.imm[0]; 4];
            }
        }
        for d in 0..dims {
            let rep = (t >> (22 + 3 * d)) & 7;
            let mut ix = Index::default();
            match rep {
                0 => ix.imm = self.next()?,
                1 => {
                    ix.imm = self.next()?;
                    self.next()?;
                }
                2 => ix.rel = Some(Box::new(self.operand()?)),
                3 => {
                    ix.imm = self.next()?;
                    ix.rel = Some(Box::new(self.operand()?));
                }
                _ => return Err("64-bit relative register indices are not supported"),
            }
            o.index.push(ix);
        }
        Ok(o)
    }

    fn reg(o: &Operand) -> u32 {
        o.index.first().map_or(0, |i| i.imm)
    }

    fn program(&mut self, version: u32) -> Result<Program, &'static str> {
        let kind = version >> 16;
        if kind != PIXEL && kind != VERTEX {
            return Err("only vertex and pixel shaders are supported");
        }
        let len = (*self.w.get(1).ok_or("truncated shader")? as usize).min(self.w.len());
        let mut p = Program {
            kind,
            inputs: Vec::new(),
            outputs: Vec::new(),
            interpolation: [0; 32],
            input_system: [0; 32],
            position: None,
            writes_depth: false,
            may_discard: false,
            temps: 0,
            indexable: Vec::new(),
            icb: Vec::new(),
            code: Vec::new(),
        };
        while self.at < len {
            let start = self.at;
            let t = self.next()?;
            let op = (t & 0x7ff) as u16;
            if op == CUSTOMDATA {
                let n = self.next()? as usize;
                if t >> 11 == 3 {
                    // The immediate constant buffer.
                    let data = self.w.get(start + 2..start + n).ok_or("truncated shader")?;
                    p.icb = data
                        .chunks(4)
                        .map(|c| core::array::from_fn(|i| c.get(i).copied().unwrap_or(0)))
                        .collect();
                }
                self.at = start + n.max(2);
                continue;
            }
            let n = ((t >> 24) & 0x7f) as usize;
            let end = start + n.max(1);
            let mut ext = t & 0x8000_0000 != 0;
            while ext {
                ext = self.next()? & 0x8000_0000 != 0;
            }
            match op {
                DCL_TEMPS => p.temps = self.next()? as usize,
                DCL_INDEXABLE_TEMP => {
                    let reg = self.next()?;
                    let size = self.next()?;
                    p.indexable.push((reg, size));
                }
                DCL_INPUT_PS | DCL_INPUT_PS_SIV | DCL_INPUT_PS_SGV => {
                    let o = self.operand()?;
                    let r = Self::reg(&o) as usize % 32;
                    p.interpolation[r] = ((t >> 11) & 0xf) as u8;
                    if op != DCL_INPUT_PS {
                        p.input_system[r] = self.next()?;
                    }
                }
                DCL_INPUT_SIV | DCL_INPUT_SGV => {
                    let o = self.operand()?;
                    p.input_system[Self::reg(&o) as usize % 32] = self.next()?;
                }
                DCL_OUTPUT_SIV | DCL_OUTPUT_SGV => {
                    let o = self.operand()?;
                    if self.next()? == NAME_POSITION {
                        p.position = Some(Self::reg(&o));
                    }
                }
                DCL_OUTPUT => {
                    let o = self.operand()?;
                    if o.ty == OUTPUT_DEPTH {
                        p.writes_depth = true;
                    }
                }
                DCL_INPUT | DCL_CONSTANT_BUFFER | DCL_GLOBAL_FLAGS => {}
                88..=106 => {}
                _ => {
                    let count = operand_count(op).ok_or("an instruction is not supported yet")?;
                    let mut ops = Vec::new();
                    for _ in 0..count {
                        ops.push(self.operand()?);
                    }
                    if op == DISCARD {
                        p.may_discard = true;
                    }
                    p.code.push(Inst {
                        op,
                        sat: t & (1 << 13) != 0,
                        nz: t & (1 << 18) != 0,
                        ops,
                        jump: 0,
                    });
                }
            }
            self.at = end;
        }
        // The vertex shader may name its position output only in the
        // signature.
        if p.position.is_none() && kind == VERTEX {
            p.position = p.outputs.iter().find(|e| e.system == NAME_POSITION).map(|e| e.register);
        }
        link(&mut p.code)?;
        Ok(p)
    }
}

/// The number of operands of each instruction the interpreter runs.
fn operand_count(op: u16) -> Option<usize> {
    Some(match op {
        BREAK | CONTINUE | ELSE | ENDIF | ENDLOOP | LOOP | NOP | RET => 0,
        BREAKC | CONTINUEC | DISCARD | IF | RETC => 1,
        DERIV_RTX | DERIV_RTY | EXP | FRC | FTOI | FTOU | INEG | ITOF | LOG | MOV | NOT
        | ROUND_NE | ROUND_NI | ROUND_PI | ROUND_Z | RSQ | SQRT | UTOF => 2,
        ADD | AND | DIV | DP2 | DP3 | DP4 | EQ | GE | IADD | IEQ | IGE | ILT | IMAX | IMIN
        | INE | ISHL | ISHR | LT | MIN | MAX | MUL | NE | OR | ULT | UGE | UMAX | UMIN | USHR
        | XOR => 3,
        IMAD | MAD | MOVC | UMAD | SINCOS => 4,
        IMUL | UDIV | UMUL => 4,
        _ => return None,
    })
}

/// Resolves the jumps of the structured control flow.
fn link(code: &mut [Inst]) -> Result<(), &'static str> {
    let mut ifs: Vec<usize> = Vec::new();
    let mut loops: Vec<(usize, Vec<usize>)> = Vec::new();
    for i in 0..code.len() {
        match code[i].op {
            IF => ifs.push(i),
            ELSE => {
                let at = *ifs.last().ok_or("else without if")?;
                code[at].jump = i;
                *ifs.last_mut().unwrap() = i;
            }
            ENDIF => {
                let at = ifs.pop().ok_or("endif without if")?;
                code[at].jump = i;
            }
            LOOP => loops.push((i, Vec::new())),
            BREAK | BREAKC | CONTINUE | CONTINUEC => {
                loops.last_mut().ok_or("break outside a loop")?.1.push(i);
            }
            ENDLOOP => {
                let (start, exits) = loops.pop().ok_or("endloop without loop")?;
                code[i].jump = start;
                code[start].jump = i;
                for e in exits {
                    code[e].jump = match code[e].op {
                        BREAK | BREAKC => i,
                        _ => start,
                    };
                }
            }
            _ => {}
        }
    }
    if !ifs.is_empty() || !loops.is_empty() {
        return Err("unbalanced control flow");
    }
    Ok(())
}

// ---- Running a program ----------------------------------------------------------------

fn f(v: u32) -> f32 {
    f32::from_bits(v)
}

fn b(v: f32) -> u32 {
    v.to_bits()
}

fn mask(c: bool) -> u32 {
    if c { u32::MAX } else { 0 }
}

/// Inputs to a run besides the registers.
pub struct Bound<'a> {
    /// The bytes of each bound constant buffer.
    pub constants: &'a [&'a [u8]],
}

struct Run<'a, 'b> {
    p: &'a Program,
    r: &'a mut Regs,
    k: &'a Bound<'b>,
}

/// What an instruction's integer and float modifiers do to a lane.
fn modify(o: &Operand, v: u32, int: bool) -> u32 {
    let mut v = v;
    if int {
        if o.abs {
            v = (v as i32).wrapping_abs() as u32;
        }
        if o.neg {
            v = (v as i32).wrapping_neg() as u32;
        }
    } else {
        if o.abs {
            v &= 0x7fff_ffff;
        }
        if o.neg {
            v ^= 0x8000_0000;
        }
    }
    v
}

impl Run<'_, '_> {
    fn index(&self, i: &Index) -> u32 {
        match &i.rel {
            None => i.imm,
            Some(o) => i.imm.wrapping_add(self.read(o, true)[0]),
        }
    }

    fn register(&self, o: &Operand) -> [u32; 4] {
        let ix = |n: usize| o.index.get(n).map_or(0, |i| self.index(i));
        match o.ty {
            TEMP => self.r.r.get(ix(0) as usize).copied().unwrap_or_default(),
            INPUT => self.r.v.get(ix(0) as usize).copied().unwrap_or_default(),
            OUTPUT => self.r.o.get(ix(0) as usize).copied().unwrap_or_default(),
            INDEXABLE_TEMP => self
                .r
                .x
                .get(ix(0) as usize)
                .and_then(|x| x.get(ix(1) as usize))
                .copied()
                .unwrap_or_default(),
            IMM32 => o.imm,
            CONSTANT_BUFFER => {
                let slot = ix(0) as usize;
                let at = ix(1) as usize * 16;
                let Some(cb) = self.k.constants.get(slot) else { return [0; 4] };
                core::array::from_fn(|i| u32_at(cb, at + 4 * i).unwrap_or(0))
            }
            IMMEDIATE_CONSTANT_BUFFER => {
                self.p.icb.get(ix(0) as usize).copied().unwrap_or_default()
            }
            _ => [0; 4],
        }
    }

    /// A source operand's four lanes, swizzled and modified.
    fn read(&self, o: &Operand, int: bool) -> [u32; 4] {
        let reg = self.register(o);
        core::array::from_fn(|i| modify(o, reg[o.swizzle[i] as usize], int))
    }

    fn write(&mut self, o: &Operand, v: [u32; 4], sat: bool) {
        let ix = |s: &Self, n: usize| o.index.get(n).map_or(0, |i| s.index(i));
        let v = if sat { v.map(|x| b(saturate(f(x)))) } else { v };
        let target: &mut [u32; 4] = match o.ty {
            TEMP => {
                let n = ix(self, 0) as usize;
                match self.r.r.get_mut(n) {
                    Some(t) => t,
                    None => return,
                }
            }
            OUTPUT => {
                let n = ix(self, 0) as usize;
                match self.r.o.get_mut(n) {
                    Some(t) => t,
                    None => return,
                }
            }
            INDEXABLE_TEMP => {
                let (a, e) = (ix(self, 0) as usize, ix(self, 1) as usize);
                match self.r.x.get_mut(a).and_then(|x| x.get_mut(e)) {
                    Some(t) => t,
                    None => return,
                }
            }
            OUTPUT_DEPTH => {
                self.r.depth = v[0];
                return;
            }
            _ => return,
        };
        for (i, t) in target.iter_mut().enumerate() {
            if o.mask & (1 << i) != 0 {
                *t = v[i];
            }
        }
    }

    /// Whether the test of a conditional instruction passes.
    fn test(&self, i: &Inst) -> bool {
        (self.read(&i.ops[0], true)[0] != 0) == i.nz
    }

    fn run(&mut self) {
        let code = &self.p.code;
        let mut pc = 0;
        while pc < code.len() {
            let i = &code[pc];
            pc += 1;
            match i.op {
                IF => {
                    if !self.test(i) {
                        pc = i.jump + 1;
                    }
                }
                ELSE => pc = i.jump + 1,
                ENDIF | LOOP | NOP => {}
                ENDLOOP | CONTINUE => pc = i.jump + 1,
                BREAK => pc = i.jump + 1,
                BREAKC | CONTINUEC => {
                    if self.test(i) {
                        pc = i.jump + 1;
                    }
                }
                RET => return,
                RETC => {
                    if self.test(i) {
                        return;
                    }
                }
                DISCARD => {
                    if self.test(i) {
                        self.r.discarded = true;
                        return;
                    }
                }
                _ => self.alu(i),
            }
        }
    }

    fn alu(&mut self, i: &Inst) {
        let int = matches!(
            i.op,
            AND | OR
                | XOR
                | NOT
                | IADD
                | IEQ
                | IGE
                | ILT
                | IMAD
                | IMAX
                | IMIN
                | IMUL
                | INE
                | INEG
                | ISHL
                | ISHR
                | ITOF
                | UDIV
                | ULT
                | UGE
                | UMUL
                | UMAD
                | UMAX
                | UMIN
                | USHR
                | UTOF
                | MOVC
        );
        // Two-destination instructions.
        if matches!(i.op, SINCOS | IMUL | UMUL | UDIV) {
            let a = self.read(&i.ops[2], int);
            let c = self.read(&i.ops[3], int);
            let (hi, lo): ([u32; 4], [u32; 4]) = match i.op {
                SINCOS => (
                    a.map(|x| b(foddi_math::sin(f(x) as f64) as f32)),
                    a.map(|x| b(foddi_math::cos(f(x) as f64) as f32)),
                ),
                IMUL => {
                    let p: [i64; 4] =
                        core::array::from_fn(|k| a[k] as i32 as i64 * c[k] as i32 as i64);
                    (p.map(|v| (v >> 32) as u32), p.map(|v| v as u32))
                }
                UMUL => {
                    let p: [u64; 4] = core::array::from_fn(|k| a[k] as u64 * c[k] as u64);
                    (p.map(|v| (v >> 32) as u32), p.map(|v| v as u32))
                }
                _ => (
                    core::array::from_fn(|k| a[k].checked_div(c[k]).unwrap_or(u32::MAX)),
                    core::array::from_fn(|k| a[k].checked_rem(c[k]).unwrap_or(u32::MAX)),
                ),
            };
            if i.ops[0].ty != NULL {
                self.write(&i.ops[0], hi, i.sat);
            }
            if i.ops[1].ty != NULL {
                self.write(&i.ops[1], lo, i.sat);
            }
            return;
        }
        let a = self.read(&i.ops[1], int && i.op != MOVC);
        let bb = i.ops.get(2).map(|o| self.read(o, int)).unwrap_or_default();
        let c = i.ops.get(3).map(|o| self.read(o, int)).unwrap_or_default();
        let dot = |n: usize| {
            let mut s = 0.0f32;
            for k in 0..n {
                s += f(a[k]) * f(bb[k]);
            }
            [b(s); 4]
        };
        let lanes = |g: &dyn Fn(u32, u32, u32) -> u32| -> [u32; 4] {
            core::array::from_fn(|k| g(a[k], bb[k], c[k]))
        };
        let v: [u32; 4] = match i.op {
            DP2 => dot(2),
            DP3 => dot(3),
            DP4 => dot(4),
            MOV => a,
            MOVC => {
                let (t, e) = (
                    i.ops.get(2).map(|o| self.read(o, false)).unwrap_or_default(),
                    i.ops.get(3).map(|o| self.read(o, false)).unwrap_or_default(),
                );
                core::array::from_fn(|k| if a[k] != 0 { t[k] } else { e[k] })
            }
            ADD => lanes(&|x, y, _| b(f(x) + f(y))),
            MUL => lanes(&|x, y, _| b(f(x) * f(y))),
            MAD => lanes(&|x, y, z| b(f(x) * f(y) + f(z))),
            DIV => lanes(&|x, y, _| b(f(x) / f(y))),
            MIN => lanes(&|x, y, _| b(fmin(f(x), f(y)))),
            MAX => lanes(&|x, y, _| b(fmax(f(x), f(y)))),
            EQ => lanes(&|x, y, _| mask(f(x) == f(y))),
            NE => lanes(&|x, y, _| mask(f(x) != f(y))),
            LT => lanes(&|x, y, _| mask(f(x) < f(y))),
            GE => lanes(&|x, y, _| mask(f(x) >= f(y))),
            RSQ => lanes(&|x, _, _| b(1.0 / foddi_math::sqrt(f(x) as f64) as f32)),
            SQRT => lanes(&|x, _, _| b(foddi_math::sqrt(f(x) as f64) as f32)),
            EXP => lanes(&|x, _, _| b(foddi_math::pow(2.0, f(x) as f64) as f32)),
            LOG => lanes(&|x, _, _| b(foddi_math::log2(f(x) as f64) as f32)),
            FRC => lanes(&|x, _, _| {
                let v = f(x) as f64;
                b((v - foddi_math::floor(v)) as f32)
            }),
            ROUND_NE => lanes(&|x, _, _| b(round_even(f(x)))),
            ROUND_NI => lanes(&|x, _, _| b(foddi_math::floor(f(x) as f64) as f32)),
            ROUND_PI => lanes(&|x, _, _| b(foddi_math::ceil(f(x) as f64) as f32)),
            ROUND_Z => lanes(&|x, _, _| b(foddi_math::trunc(f(x) as f64) as f32)),
            FTOI => lanes(&|x, _, _| f(x) as i32 as u32),
            FTOU => lanes(&|x, _, _| f(x) as u32),
            ITOF => lanes(&|x, _, _| b(x as i32 as f32)),
            UTOF => lanes(&|x, _, _| b(x as f32)),
            DERIV_RTX | DERIV_RTY => [0; 4],
            AND => lanes(&|x, y, _| x & y),
            OR => lanes(&|x, y, _| x | y),
            XOR => lanes(&|x, y, _| x ^ y),
            NOT => lanes(&|x, _, _| !x),
            IADD => lanes(&|x, y, _| x.wrapping_add(y)),
            INEG => lanes(&|x, _, _| (x as i32).wrapping_neg() as u32),
            IMAD | UMAD => lanes(&|x, y, z| x.wrapping_mul(y).wrapping_add(z)),
            IEQ => lanes(&|x, y, _| mask(x == y)),
            INE => lanes(&|x, y, _| mask(x != y)),
            ILT => lanes(&|x, y, _| mask((x as i32) < (y as i32))),
            IGE => lanes(&|x, y, _| mask((x as i32) >= (y as i32))),
            ULT => lanes(&|x, y, _| mask(x < y)),
            UGE => lanes(&|x, y, _| mask(x >= y)),
            IMAX => lanes(&|x, y, _| (x as i32).max(y as i32) as u32),
            IMIN => lanes(&|x, y, _| (x as i32).min(y as i32) as u32),
            UMAX => lanes(&|x, y, _| x.max(y)),
            UMIN => lanes(&|x, y, _| x.min(y)),
            ISHL => lanes(&|x, y, _| x << (y & 31)),
            ISHR => lanes(&|x, y, _| ((x as i32) >> (y & 31)) as u32),
            USHR => lanes(&|x, y, _| x >> (y & 31)),
            _ => return,
        };
        let sat = i.sat && !int;
        self.write(&i.ops[0], v, sat);
    }
}

fn saturate(v: f32) -> f32 {
    if v.is_nan() || v <= 0.0 {
        0.0
    } else if v >= 1.0 {
        1.0
    } else {
        v
    }
}

/// `min` and `max` give the other operand when one is NaN.
fn fmin(a: f32, b: f32) -> f32 {
    if a.is_nan() || b < a { b } else { a }
}

fn fmax(a: f32, b: f32) -> f32 {
    if a.is_nan() || b > a { b } else { a }
}

fn round_even(v: f32) -> f32 {
    let x = v as f64;
    let r = foddi_math::floor(x + 0.5);
    // Halfway cases go to the even neighbour.
    if r - x == 0.5 && foddi_math::fmod(r, 2.0) != 0.0 { (r - 1.0) as f32 } else { r as f32 }
}

/// Runs `p` over `regs`.
pub fn run(p: &Program, regs: &mut Regs, bound: &Bound) {
    Run { p, r: regs, k: bound }.run();
}
