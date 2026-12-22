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
const LD: u16 = 45;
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
const RESINFO: u16 = 61;
const RET: u16 = 62;
const RETC: u16 = 63;
const ROUND_NE: u16 = 64;
const ROUND_NI: u16 = 65;
const ROUND_PI: u16 = 66;
const ROUND_Z: u16 = 67;
const RSQ: u16 = 68;
const SAMPLE: u16 = 69;
const SAMPLE_C: u16 = 70;
const SAMPLE_C_LZ: u16 = 71;
const SAMPLE_L: u16 = 72;
const SAMPLE_D: u16 = 73;
const SAMPLE_B: u16 = 74;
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
const DCL_RESOURCE: u16 = 88;
const DCL_CONSTANT_BUFFER: u16 = 89;
const DCL_SAMPLER: u16 = 90;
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
    /// The instruction-specific control bits of the opcode token (bits 11
    /// to 23), such as `resinfo`'s return type.
    ctrl: u32,
    /// Texel offsets of sampling and load instructions (`aoffimmi`).
    offset: [i32; 3],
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
    /// The dimension declared for each resource register (0 for none; 3
    /// for `texture2d`, 5 for `texture2darray`).
    pub resources: [u8; 128],
    /// Whether the program takes derivatives (`sample`, `deriv_rt*`), so
    /// that it needs to run in quads of pixels.
    pub derivatives: bool,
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
            resources: [0; 128],
            derivatives: false,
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
            let mut offset = [0i32; 3];
            while ext {
                let e = self.next()?;
                if e & 0x3f == 1 {
                    // Sample controls: three signed 4-bit offsets.
                    let field = |at: u32| (((e >> at) & 0xf) as i32) << 28 >> 28;
                    offset = [field(9), field(13), field(17)];
                }
                ext = e & 0x8000_0000 != 0;
            }
            match op {
                DCL_RESOURCE => {
                    let o = self.operand()?;
                    let reg = Self::reg(&o) as usize;
                    if let Some(d) = p.resources.get_mut(reg) {
                        *d = ((t >> 11) & 0x1f) as u8;
                    }
                }
                DCL_SAMPLER => {}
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
                91..=106 => {}
                _ => {
                    let count = operand_count(op).ok_or("an instruction is not supported yet")?;
                    let mut ops = Vec::new();
                    for _ in 0..count {
                        ops.push(self.operand()?);
                    }
                    if op == DISCARD {
                        p.may_discard = true;
                    }
                    if matches!(op, SAMPLE | SAMPLE_B | SAMPLE_C | DERIV_RTX | DERIV_RTY) {
                        p.derivatives = true;
                    }
                    p.code.push(Inst {
                        op,
                        sat: t & (1 << 13) != 0,
                        nz: t & (1 << 18) != 0,
                        ops,
                        ctrl: (t >> 11) & 0x1fff,
                        offset,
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
        LD | RESINFO => 3,
        SAMPLE => 4,
        SAMPLE_B | SAMPLE_C | SAMPLE_C_LZ | SAMPLE_L => 5,
        SAMPLE_D => 6,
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

/// How a sampling instruction picks its mip level.
#[derive(Clone, Copy)]
pub enum Lod {
    /// From the derivatives of the address, plus a bias.
    Gradient { dx: [f32; 4], dy: [f32; 4], bias: f32 },
    /// The given level.
    Level(f32),
}

/// The textures and samplers a program reads, provided by the device.
pub trait Resources {
    /// `sample*`: the filtered texel at `address` (normalized), as four
    /// lanes. `compare` is the reference of `sample_c`.
    fn sample(
        &self,
        texture: u32,
        sampler: u32,
        address: [f32; 4],
        lod: Lod,
        offset: [i32; 3],
        compare: Option<f32>,
    ) -> [u32; 4];
    /// `ld`: the texel at integer coordinates (`w` is the mip level).
    fn load(&self, texture: u32, address: [i32; 4], offset: [i32; 3]) -> [u32; 4];
    /// `resinfo`: width, height, depth or array size, and level count of a
    /// mip level, as integers.
    fn info(&self, texture: u32, level: u32) -> [u32; 4];
}

/// Inputs to a run besides the registers.
pub struct Bound<'a> {
    /// The bytes of each bound constant buffer.
    pub constants: &'a [&'a [u8]],
    pub resources: &'a dyn Resources,
}

/// A structured control-flow frame of the lanes running together.
enum Frame {
    /// The lanes active before the `if`, and those that take the `else`.
    If { saved: u8, other: u8 },
    /// The lanes active before the loop, those that left it with `break`
    /// and those waiting at `continue` for the next iteration.
    Loop { saved: u8, broken: u8, continued: u8, start: usize },
}

struct Run<'a, 'b> {
    p: &'a Program,
    lanes: &'a mut [Regs],
    k: &'a Bound<'b>,
    /// The lane an operand is read or written for.
    lane: usize,
    /// The lanes executing the current instruction.
    active: u8,
    /// Lanes that returned or discarded.
    dead: u8,
    frames: Vec<Frame>,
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

const INT_OPS: [u16; 27] = [
    AND, OR, XOR, NOT, IADD, IEQ, IGE, ILT, IMAD, IMAX, IMIN, IMUL, INE, INEG, ISHL, ISHR, ITOF,
    UDIV, ULT, UGE, UMUL, UMAD, UMAX, UMIN, USHR, UTOF, MOVC,
];

impl Run<'_, '_> {
    fn regs(&self) -> &Regs {
        &self.lanes[self.lane]
    }

    fn index(&self, i: &Index) -> u32 {
        match &i.rel {
            None => i.imm,
            Some(o) => i.imm.wrapping_add(self.read(o, true)[0]),
        }
    }

    fn register(&self, o: &Operand) -> [u32; 4] {
        let ix = |n: usize| o.index.get(n).map_or(0, |i| self.index(i));
        let r = self.regs();
        match o.ty {
            TEMP => r.r.get(ix(0) as usize).copied().unwrap_or_default(),
            INPUT => r.v.get(ix(0) as usize).copied().unwrap_or_default(),
            OUTPUT => r.o.get(ix(0) as usize).copied().unwrap_or_default(),
            INDEXABLE_TEMP => {
                r.x.get(ix(0) as usize)
                    .and_then(|x| x.get(ix(1) as usize))
                    .copied()
                    .unwrap_or_default()
            }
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

    /// A source operand's four components, swizzled and modified.
    fn read(&self, o: &Operand, int: bool) -> [u32; 4] {
        let reg = self.register(o);
        core::array::from_fn(|i| modify(o, reg[o.swizzle[i] as usize], int))
    }

    /// The operand as every lane of the quad sees it, for derivatives.
    fn read_all(&mut self, o: &Operand) -> [[u32; 4]; 4] {
        let keep = self.lane;
        let n = self.lanes.len();
        let mut out = [[0u32; 4]; 4];
        for (l, v) in out.iter_mut().enumerate() {
            self.lane = if l < n { l } else { keep };
            *v = self.read(o, false);
        }
        self.lane = keep;
        out
    }

    /// The fine derivatives of an operand in x and y for the current lane.
    fn derivatives(&mut self, o: &Operand) -> ([f32; 4], [f32; 4]) {
        if self.lanes.len() < 4 {
            return ([0.0; 4], [0.0; 4]);
        }
        let all = self.read_all(o);
        let l = self.lane;
        let (x0, x1) = if l < 2 { (0, 1) } else { (2, 3) };
        let (y0, y1) = if l.is_multiple_of(2) { (0, 2) } else { (1, 3) };
        let dx = core::array::from_fn(|c| f(all[x1][c]) - f(all[x0][c]));
        let dy = core::array::from_fn(|c| f(all[y1][c]) - f(all[y0][c]));
        (dx, dy)
    }

    fn write(&mut self, o: &Operand, v: [u32; 4], sat: bool) {
        let v = if sat { v.map(|x| b(saturate(f(x)))) } else { v };
        let i0 = o.index.first().map_or(0, |i| self.index(i)) as usize;
        let i1 = o.index.get(1).map_or(0, |i| self.index(i)) as usize;
        let r = &mut self.lanes[self.lane];
        let target: &mut [u32; 4] = match o.ty {
            TEMP => match r.r.get_mut(i0) {
                Some(t) => t,
                None => return,
            },
            OUTPUT => match r.o.get_mut(i0) {
                Some(t) => t,
                None => return,
            },
            INDEXABLE_TEMP => match r.x.get_mut(i0).and_then(|x| x.get_mut(i1)) {
                Some(t) => t,
                None => return,
            },
            OUTPUT_DEPTH => {
                r.depth = v[0];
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

    /// The active lanes whose test of a conditional instruction passes.
    fn passing(&mut self, i: &Inst) -> u8 {
        let mut m = 0;
        for l in 0..self.lanes.len() {
            if self.active & (1 << l) != 0 {
                self.lane = l;
                if (self.read(&i.ops[0], true)[0] != 0) == i.nz {
                    m |= 1 << l;
                }
            }
        }
        m
    }

    /// Lanes taken out of the innermost loop's current iteration.
    fn out_of_iteration(&self) -> u8 {
        for fr in self.frames.iter().rev() {
            if let Frame::Loop { broken, continued, .. } = fr {
                return broken | continued;
            }
        }
        0
    }

    fn innermost_loop(&mut self) -> Option<&mut Frame> {
        self.frames.iter_mut().rev().find(|f| matches!(f, Frame::Loop { .. }))
    }

    fn run(&mut self) {
        let code = &self.p.code;
        let all = ((1u32 << self.lanes.len()) - 1) as u8;
        let mut pc = 0;
        while pc < code.len() {
            if self.dead & all == all {
                return;
            }
            let i = &code[pc];
            pc += 1;
            match i.op {
                IF => {
                    let yes = self.passing(i);
                    let saved = self.active;
                    self.frames.push(Frame::If { saved, other: saved & !yes });
                    self.active = yes;
                    if yes == 0 {
                        pc = i.jump;
                    }
                }
                ELSE => {
                    let other = match self.frames.last() {
                        Some(Frame::If { other, .. }) => *other,
                        _ => 0,
                    };
                    self.active = other & !self.dead & !self.out_of_iteration();
                    if self.active == 0 {
                        pc = i.jump;
                    }
                }
                ENDIF => {
                    if let Some(Frame::If { saved, .. }) = self.frames.pop() {
                        self.active = saved & !self.dead & !self.out_of_iteration();
                    }
                }
                LOOP => {
                    let saved = self.active;
                    self.frames.push(Frame::Loop { saved, broken: 0, continued: 0, start: pc - 1 });
                    if saved == 0 {
                        pc = i.jump;
                    }
                }
                ENDLOOP => {
                    let dead = self.dead;
                    let active = self.active;
                    if let Some(Frame::Loop { saved, broken, continued, start }) =
                        self.frames.last_mut()
                    {
                        let next = (active | *continued) & !*broken & !dead;
                        if next != 0 {
                            *continued = 0;
                            self.active = next;
                            pc = *start + 1;
                        } else {
                            self.active = *saved & !dead;
                            self.frames.pop();
                        }
                    }
                }
                BREAK | CONTINUE => {
                    let m = self.active;
                    let op = i.op;
                    if let Some(Frame::Loop { broken, continued, .. }) = self.innermost_loop() {
                        if op == BREAK {
                            *broken |= m;
                        } else {
                            *continued |= m;
                        }
                    }
                    self.active = 0;
                }
                BREAKC | CONTINUEC => {
                    let m = self.passing(i);
                    let op = i.op;
                    if let Some(Frame::Loop { broken, continued, .. }) = self.innermost_loop() {
                        if op == BREAKC {
                            *broken |= m;
                        } else {
                            *continued |= m;
                        }
                    }
                    self.active &= !m;
                }
                RET => {
                    self.dead |= self.active;
                    self.active = 0;
                }
                RETC => {
                    let m = self.passing(i);
                    self.dead |= m;
                    self.active &= !m;
                }
                DISCARD => {
                    let m = self.passing(i);
                    for l in 0..self.lanes.len() {
                        if m & (1 << l) != 0 {
                            self.lanes[l].discarded = true;
                        }
                    }
                    self.dead |= m;
                    self.active &= !m;
                }
                _ => {
                    if self.active == 0 {
                        continue;
                    }
                    for l in 0..self.lanes.len() {
                        if self.active & (1 << l) != 0 {
                            self.lane = l;
                            self.alu(i);
                        }
                    }
                }
            }
        }
    }

    fn texture_op(&mut self, i: &Inst) -> [u32; 4] {
        let res = &i.ops[2];
        let t = res.index.first().map_or(0, |x| x.imm);
        let swz =
            |v: [u32; 4]| -> [u32; 4] { core::array::from_fn(|c| v[res.swizzle[c] as usize]) };
        let s = || i.ops.get(3).and_then(|o| o.index.first()).map_or(0, |x| x.imm);
        let addr_bits = self.read(&i.ops[1], i.op == LD || i.op == RESINFO);
        let addr = addr_bits.map(f);
        let scalar = |run: &Self, n: usize| i.ops.get(n).map_or(0.0, |o| f(run.read(o, false)[0]));
        let v = match i.op {
            LD => {
                let a = addr_bits.map(|x| x as i32);
                self.k.resources.load(t, a, i.offset)
            }
            RESINFO => {
                let level = addr_bits[0];
                let n = self.k.resources.info(t, level);
                match i.ctrl & 3 {
                    2 => n,
                    1 => {
                        [b(1.0 / n[0] as f32), b(1.0 / n[1] as f32), b(n[2] as f32), b(n[3] as f32)]
                    }
                    _ => n.map(|x| b(x as f32)),
                }
            }
            SAMPLE | SAMPLE_B => {
                let (dx, dy) = self.derivatives(&i.ops[1]);
                let bias = if i.op == SAMPLE_B { scalar(self, 4) } else { 0.0 };
                self.k.resources.sample(
                    t,
                    s(),
                    addr,
                    Lod::Gradient { dx, dy, bias },
                    i.offset,
                    None,
                )
            }
            SAMPLE_L => {
                let lod = scalar(self, 4);
                self.k.resources.sample(t, s(), addr, Lod::Level(lod), i.offset, None)
            }
            SAMPLE_D => {
                let dx = self.read(&i.ops[4], false).map(f);
                let dy = self.read(&i.ops[5], false).map(f);
                let lod = Lod::Gradient { dx, dy, bias: 0.0 };
                self.k.resources.sample(t, s(), addr, lod, i.offset, None)
            }
            SAMPLE_C | SAMPLE_C_LZ => {
                let reference = scalar(self, 4);
                let lod = if i.op == SAMPLE_C {
                    let (dx, dy) = self.derivatives(&i.ops[1]);
                    Lod::Gradient { dx, dy, bias: 0.0 }
                } else {
                    Lod::Level(0.0)
                };
                self.k.resources.sample(t, s(), addr, lod, i.offset, Some(reference))
            }
            _ => [0; 4],
        };
        swz(v)
    }

    fn alu(&mut self, i: &Inst) {
        if matches!(
            i.op,
            LD | RESINFO | SAMPLE | SAMPLE_B | SAMPLE_C | SAMPLE_C_LZ | SAMPLE_D | SAMPLE_L
        ) {
            let v = self.texture_op(i);
            self.write(&i.ops[0], v, i.sat);
            return;
        }
        if matches!(i.op, DERIV_RTX | DERIV_RTY) {
            let (dx, dy) = self.derivatives(&i.ops[1]);
            let d = if i.op == DERIV_RTX { dx } else { dy };
            self.write(&i.ops[0], d.map(b), i.sat);
            return;
        }
        let int = INT_OPS.contains(&i.op);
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

/// Runs `p` over one invocation's registers.
pub fn run(p: &Program, regs: &mut Regs, bound: &Bound) {
    run_lanes(p, core::slice::from_mut(regs), 1, bound);
}

/// Runs `p` over a quad of pixel invocations together (lanes in the
/// order top left, top right, bottom left, bottom right), so that
/// derivatives can be taken. `live` says which lanes are real pixels;
/// the others are helpers, run for their values only.
pub fn run_quad(p: &Program, quad: &mut [Regs; 4], bound: &Bound) {
    run_lanes(p, quad, 0xf, bound);
}

fn run_lanes(p: &Program, lanes: &mut [Regs], active: u8, bound: &Bound) {
    Run { p, lanes, k: bound, lane: 0, active, dead: 0, frames: Vec::new() }.run();
}
