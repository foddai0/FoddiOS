//! C++ exceptions of Visual C++ programs: the exception support of
//! `vcruntime140.dll` (`_CxxThrowException`, `__CxxFrameHandler3`) and
//! `vcruntime140_1.dll` (`__CxxFrameHandler4`), written
//! from the publicly documented x64 exception model and the published
//! descriptions of the Visual C++ exception data (`FuncInfo`, try block
//! map, IP-to-state map, `ThrowInfo` and catchable types). Visual C++ 2019
//! and later write the same tables in a compressed form (`FuncInfo4`,
//! handled by `__CxxFrameHandler4`); both are decoded into one
//! [`FuncInfo`], so the rest of the code does not see the difference.
//!
//! How it works: `throw` calls `_CxxThrowException(object, throw_info)`,
//! which raises exception 0xE06D7363 with the object, its `ThrowInfo` and
//! the image base. Every function with `try` or with objects to destroy
//! names `__CxxFrameHandler3` as language handler; its data describes the
//! function's states (which objects are alive), the ranges of instructions
//! in each state, the try blocks (state ranges) and their catch handlers.
//! Catch blocks and destructor calls are compiled as separate functions
//! ("funclets") that address the parent function's frame.
//!
//! When the dispatch finds a matching catch, the handler copies the object
//! into the catch parameter and unwinds with `STATUS_UNWIND_CONSOLIDATE`:
//! the frames in between run their destructors, then the callback
//! ([`call_catch`]) runs the catch funclet *above* the abandoned frames, so
//! the exception object (in the frame of the `throw`) stays alive for
//! `throw;`. The funclet returns where to continue in the parent function.
//!
//! While a catch funclet runs, winrun remembers it ([`Catch`]): its frame
//! is then in the state of the enclosing scope, and `throw;` finds the
//! exception being handled there.

#![allow(non_snake_case)]

use super::msvcrt;
use super::seh::{
    self, CONTINUE_SEARCH, Context, DispatcherContext, EXIT_UNWIND, ExceptionRecord,
    NONCONTINUABLE, STATUS_UNWIND_CONSOLIDATE, TARGET_UNWIND, UNWINDING,
};
use crate::threads::{self, call_out};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// The exception code of C++ exceptions ("msc" with a high bit).
pub const CXX_EXCEPTION: u32 = 0xe06d_7363;
/// The first exception parameter of a C++ exception.
const CXX_MAGIC: u64 = 0x1993_0520;
/// `FuncInfo` versions: 0x19930520 (plain), ...521 (exception
/// specifications), ...522 (also flags).
const FUNC_MAGIC_MIN: u32 = 0x1993_0520;
const FUNC_MAGIC_MAX: u32 = 0x1993_0522;
/// `FuncInfo` flag: compiled with /EHs, so `catch (...)` does not catch
/// structured (non-C++) exceptions.
const FI_EHS: u32 = 1;
/// `FuncInfo` flag: the function is `noexcept`.
const FI_NOEXCEPT: u32 = 4;

// `FuncInfo4` header flags.
const FI4_IS_CATCH: u8 = 0x01;
const FI4_SEPARATED: u8 = 0x02;
const FI4_BBT: u8 = 0x04;
const FI4_UNWIND_MAP: u8 = 0x08;
const FI4_TRY_MAP: u8 = 0x10;
const FI4_EHS: u8 = 0x20;
const FI4_NOEXCEPT: u8 = 0x40;
// `UnwindMapEntry4` types (the low two bits of its first word).
const UW4_NONE: u32 = 0;
const UW4_DTOR_OBJ: u32 = 1;
const UW4_DTOR_PTR: u32 = 2;
// `HandlerType4` header flags.
const HT4_ADJECTIVES: u8 = 0x01;
const HT4_TYPE: u8 = 0x02;
const HT4_CATCH_OBJ: u8 = 0x04;
const HT4_CONT_RVA: u8 = 0x08;
const HT4_CONT_COUNT: u8 = 0x30;

// Catch handler adjectives.
const HT_CONST: u32 = 0x1;
const HT_VOLATILE: u32 = 0x2;
const HT_REFERENCE: u32 = 0x8;
// ThrowInfo attributes.
const TI_CONST: u32 = 0x1;
const TI_VOLATILE: u32 = 0x2;
// Catchable type properties.
const CT_SIMPLE: u32 = 0x1;
const CT_BY_REFERENCE_ONLY: u32 = 0x2;
const CT_VIRTUAL_BASE: u32 = 0x4;

// ---- The exception data of a function --------------------------------------

/// What leaving a state runs.
#[derive(Clone, Copy)]
enum Action {
    None,
    /// A cleanup funclet, called with the parent frame.
    Funclet(u64),
    /// A destructor, called on the object at this offset in the parent
    /// frame (`__CxxFrameHandler4` only).
    Dtor(u64, u32),
    /// A destructor, called on the object a pointer at this offset in the
    /// parent frame points to (`__CxxFrameHandler4` only).
    DtorPtr(u64, u32),
}

/// An entry of the unwind map: the state a state unwinds to (its
/// enclosing scope) and what leaving it runs.
#[derive(Clone, Copy)]
struct Unwind {
    next: i32,
    action: Action,
}

#[derive(Clone, Copy)]
struct TryBlock {
    low: i32,
    high: i32,
    catch_high: i32,
    /// Its catch clauses: `FuncInfo::handlers[first..first + count]`.
    first: usize,
    count: usize,
}

/// A catch clause (`HandlerType`).
#[derive(Clone, Copy)]
struct Handler {
    adjectives: u32,
    /// The caught type's `TypeDescriptor`, 0 for `catch (...)`.
    type_desc: u64,
    /// Offset of the catch parameter in the parent frame, 0 if unnamed.
    catch_obj: i32,
    /// The catch funclet.
    funclet: u64,
    /// Where the funclet keeps the parent's frame, from its own frame
    /// (`__CxxFrameHandler3`; version 4 keeps it in the funclet's
    /// `FuncInfo4`).
    frame_offset: u32,
}

/// A function's exception data, decoded from either format (all
/// addresses made absolute).
struct FuncInfo {
    unwind: Vec<Unwind>,
    tries: Vec<TryBlock>,
    handlers: Vec<Handler>,
    /// The IP-to-state map: from each address on, the state.
    ip: Vec<(u64, i32)>,
    /// Compiled with /EHs: `catch (...)` does not catch structured
    /// (non-C++) exceptions.
    ehs: bool,
    /// The function is `noexcept`: an exception leaving it terminates.
    noexcept: bool,
    /// For a catch funclet described by a `FuncInfo4`: where it keeps the
    /// parent's frame.
    catch_frame: Option<u32>,
}

/// More entries than any real table has: a sign of bad data.
const MAX_ENTRIES: u32 = 1 << 16;

/// The image offset at `at`, made absolute (0 stays 0).
fn rva(base: u64, at: u64) -> u64 {
    match seh::read::<u32>(at) {
        0 => 0,
        r => base + r as u64,
    }
}

impl FuncInfo {
    /// The `__CxxFrameHandler3` format: fixed-size records.
    fn read3(base: u64, at: u64) -> Option<FuncInfo> {
        let magic = seh::read::<u32>(at) & 0x1fff_ffff;
        if !(FUNC_MAGIC_MIN..=FUNC_MAGIC_MAX).contains(&magic) {
            return None;
        }
        let max_state = seh::read::<i32>(at + 4).clamp(0, MAX_ENTRIES as i32) as u64;
        let unwind_map = rva(base, at + 8);
        let try_count = seh::read::<u32>(at + 12).min(MAX_ENTRIES) as u64;
        let try_map = rva(base, at + 16);
        let ip_count = seh::read::<u32>(at + 20).min(MAX_ENTRIES) as u64;
        let ip_map = rva(base, at + 24);
        let flags = if magic >= 0x1993_0522 { seh::read(at + 36) } else { 0 };
        let mut fi = FuncInfo {
            unwind: Vec::new(),
            tries: Vec::new(),
            handlers: Vec::new(),
            ip: Vec::new(),
            ehs: flags & FI_EHS != 0,
            noexcept: flags & FI_NOEXCEPT != 0,
            catch_frame: None,
        };
        if unwind_map != 0 {
            for i in 0..max_state {
                let e = unwind_map + i * 8;
                let action = match seh::read::<u32>(e + 4) {
                    0 => Action::None,
                    r => Action::Funclet(base + r as u64),
                };
                fi.unwind.push(Unwind { next: seh::read(e), action });
            }
        }
        if try_map != 0 {
            for i in 0..try_count {
                let t = try_map + i * 20;
                let count = seh::read::<u32>(t + 12).min(MAX_ENTRIES) as u64;
                let array = rva(base, t + 16);
                let first = fi.handlers.len();
                for j in 0..count {
                    let h = array + j * 20;
                    fi.handlers.push(Handler {
                        adjectives: seh::read(h),
                        type_desc: rva(base, h + 4),
                        catch_obj: seh::read(h + 8),
                        funclet: base + seh::read::<u32>(h + 12) as u64,
                        frame_offset: seh::read(h + 16),
                    });
                }
                fi.tries.push(TryBlock {
                    low: seh::read(t),
                    high: seh::read(t + 4),
                    catch_high: seh::read(t + 8),
                    first,
                    count: count as usize,
                });
            }
        }
        if ip_map != 0 {
            for i in 0..ip_count {
                let e = ip_map + i * 8;
                fi.ip.push((base + seh::read::<u32>(e) as u64, seh::read(e + 4)));
            }
        }
        Some(fi)
    }

    /// The `__CxxFrameHandler4` format (Visual C++ 2019 and later):
    /// variable-length records of compressed integers. `begin` is the
    /// image offset of the function (or funclet) the data belongs to,
    /// which the IP-to-state map counts from.
    fn read4(base: u64, at: u64, begin: u32) -> Option<FuncInfo> {
        let mut r = Reader(at);
        let header = r.byte();
        if header & FI4_BBT != 0 {
            // Profile-guided layout data: not needed to handle exceptions.
            r.unsigned();
        }
        let unwind_map = if header & FI4_UNWIND_MAP != 0 { r.rva(base) } else { 0 };
        let try_map = if header & FI4_TRY_MAP != 0 { r.rva(base) } else { 0 };
        let mut ip_map = r.rva(base);
        let catch_frame = (header & FI4_IS_CATCH != 0).then(|| r.unsigned());
        let mut fi = FuncInfo {
            unwind: Vec::new(),
            tries: Vec::new(),
            handlers: Vec::new(),
            ip: Vec::new(),
            ehs: header & FI4_EHS != 0,
            noexcept: header & FI4_NOEXCEPT != 0,
            catch_frame,
        };
        if unwind_map != 0 {
            // Each entry names the one it unwinds to by how many bytes
            // back it starts; collect the offsets to number the states.
            let mut r = Reader(unwind_map);
            let count = r.unsigned().min(MAX_ENTRIES);
            let mut offsets = Vec::new();
            let mut back = Vec::new();
            for _ in 0..count {
                offsets.push(r.0 - unwind_map);
                let word = r.unsigned();
                let action = match word & 3 {
                    UW4_NONE => Action::None,
                    UW4_DTOR_OBJ => {
                        let f = r.rva(base);
                        Action::Dtor(f, r.unsigned())
                    }
                    UW4_DTOR_PTR => {
                        let f = r.rva(base);
                        Action::DtorPtr(f, r.unsigned())
                    }
                    _ => Action::Funclet(r.rva(base)),
                };
                back.push(word >> 2);
                fi.unwind.push(Unwind { next: -1, action });
            }
            for i in 0..fi.unwind.len() {
                let target = offsets[i].wrapping_sub(back[i] as u64);
                fi.unwind[i].next = if back[i] == 0 {
                    -1
                } else {
                    offsets.iter().position(|&o| o == target).map_or(-1, |s| s as i32)
                };
            }
        }
        if try_map != 0 {
            let mut r = Reader(try_map);
            let count = r.unsigned().min(MAX_ENTRIES);
            for _ in 0..count {
                let low = r.unsigned() as i32;
                let high = r.unsigned() as i32;
                let catch_high = r.unsigned() as i32;
                let array = r.rva(base);
                let first = fi.handlers.len();
                let mut h = Reader(array);
                let n = if array == 0 { 0 } else { h.unsigned().min(MAX_ENTRIES) };
                for _ in 0..n {
                    let flags = h.byte();
                    let adjectives = if flags & HT4_ADJECTIVES != 0 { h.unsigned() } else { 0 };
                    let type_desc = if flags & HT4_TYPE != 0 { h.rva(base) } else { 0 };
                    let catch_obj =
                        if flags & HT4_CATCH_OBJ != 0 { h.unsigned() as i32 } else { 0 };
                    let funclet = h.rva(base);
                    // Continuation addresses: winrun takes the one the
                    // funclet returns.
                    for _ in 0..(flags & HT4_CONT_COUNT) >> 4 {
                        if flags & HT4_CONT_RVA != 0 {
                            h.rva(base);
                        } else {
                            h.unsigned();
                        }
                    }
                    fi.handlers.push(Handler {
                        adjectives,
                        type_desc,
                        catch_obj,
                        funclet,
                        frame_offset: 0,
                    });
                }
                fi.tries.push(TryBlock {
                    low,
                    high,
                    catch_high,
                    first,
                    count: fi.handlers.len() - first,
                });
            }
        }
        if header & FI4_SEPARATED != 0 && ip_map != 0 {
            // One map per funclet: pick this one's.
            let mut r = Reader(ip_map);
            let count = r.unsigned().min(MAX_ENTRIES);
            ip_map = 0;
            for _ in 0..count {
                let start = seh::read::<u32>(r.0);
                let map = rva(base, r.0 + 4);
                r.0 += 8;
                if start == begin {
                    ip_map = map;
                    break;
                }
            }
        }
        if ip_map != 0 {
            let mut r = Reader(ip_map);
            let count = r.unsigned().min(MAX_ENTRIES);
            let mut ip = base + begin as u64;
            for _ in 0..count {
                ip += r.unsigned() as u64;
                // States are stored plus one, so that -1 is 0.
                fi.ip.push((ip, r.unsigned() as i32 - 1));
            }
        }
        Some(fi)
    }

    /// The state a state unwinds to (its enclosing scope).
    fn next(&self, state: i32) -> i32 {
        usize::try_from(state).ok().and_then(|s| self.unwind.get(s)).map_or(-1, |u| u.next)
    }

    fn try_handlers(&self, t: &TryBlock) -> &[Handler] {
        self.handlers.get(t.first..t.first + t.count).unwrap_or(&[])
    }

    /// The state at instruction `pc`: the last IP-to-state entry at or
    /// before it.
    fn ip_state(&self, pc: u64) -> i32 {
        let mut state = -1;
        for &(ip, s) in &self.ip {
            if ip > pc {
                break;
            }
            state = s;
        }
        state
    }
}

/// Reads the compressed integers of `FuncInfo4` data.
struct Reader(u64);

impl Reader {
    fn byte(&mut self) -> u8 {
        let b = seh::read::<u8>(self.0);
        self.0 += 1;
        b
    }

    /// A compressed unsigned integer: the low bits of the first byte say
    /// how many bytes it takes (`xxx0` one, `xx01` two, `x011` three,
    /// `0111` four); the value is the little-endian bytes shifted right by
    /// that count. `1111` is followed by the value in four plain bytes.
    fn unsigned(&mut self) -> u32 {
        let first = seh::read::<u8>(self.0);
        let len = match first & 0xf {
            0xf => {
                let v = seh::read::<u32>(self.0 + 1);
                self.0 += 5;
                return v;
            }
            0x7 => 4,
            l if l & 0x3 == 0x3 => 3,
            l if l & 0x1 == 0x1 => 2,
            _ => 1,
        };
        let mut v = 0u32;
        for i in 0..len {
            v |= (seh::read::<u8>(self.0 + i as u64) as u32) << (8 * i);
        }
        self.0 += len as u64;
        v >> len
    }

    /// A plain 32-bit image offset, made absolute (0 stays 0).
    fn rva(&mut self, base: u64) -> u64 {
        let v = rva(base, self.0);
        self.0 += 4;
        v
    }
}

/// Where a frame of a function with C++ exception data stands.
struct Frame {
    /// The frame of the parent function (the frame itself unless this is
    /// a catch funclet), which the state and catch offsets refer to.
    parent: u64,
    state: i32,
    /// For a catch funclet: the try block it belongs to.
    owner: Option<TryBlock>,
    /// The state below which this frame has nothing to destroy.
    limit: i32,
}

fn frame_state(fi: &FuncInfo, base: u64, dc: &DispatcherContext, frame: u64) -> Frame {
    let begin = base + seh::read::<u32>(dc.function_entry) as u64;
    let state = catch_state(frame).unwrap_or_else(|| fi.ip_state(dc.control_pc));
    for t in &fi.tries {
        for h in fi.try_handlers(t) {
            if h.funclet == begin {
                // A catch funclet: its states are those of the catch body,
                // inside the try block's enclosing scope.
                let at = fi.catch_frame.unwrap_or(h.frame_offset);
                return Frame {
                    parent: seh::read(frame + at as u64),
                    state,
                    owner: Some(*t),
                    limit: fi.next(t.low),
                };
            }
        }
    }
    Frame { parent: frame, state, owner: None, limit: -1 }
}

/// Runs the cleanups from state `from` down to state `to`.
fn unwind_states(fi: &FuncInfo, parent: u64, from: i32, to: i32) {
    let mut state = from;
    for _ in 0..=fi.unwind.len() {
        if state == to || state < 0 || state as usize >= fi.unwind.len() {
            break;
        }
        let u = fi.unwind[state as usize];
        state = u.next;
        match u.action {
            Action::None => {}
            Action::Funclet(f) => {
                // SAFETY: a cleanup funclet of the program, named by its
                // exception data; it takes the parent frame in RDX.
                let f: extern "win64" fn(u64, u64) = unsafe { core::mem::transmute(f) };
                call_out(|| f(0, parent));
            }
            Action::Dtor(f, off) => {
                // SAFETY: a destructor named by the program's exception
                // data; it takes the object in RCX.
                let f: extern "win64" fn(u64) = unsafe { core::mem::transmute(f) };
                call_out(|| f(parent + off as u64));
            }
            Action::DtorPtr(f, off) => {
                // SAFETY: as above.
                let f: extern "win64" fn(u64) = unsafe { core::mem::transmute(f) };
                let object = seh::read::<u64>(parent + off as u64);
                call_out(|| f(object));
            }
        }
    }
}

// ---- Thrown objects --------------------------------------------------------

/// The exception parameters of a C++ exception: object, `ThrowInfo`, the
/// base its offsets are relative to.
#[derive(Clone, Copy, PartialEq)]
struct Thrown {
    object: u64,
    info: u64,
    base: u64,
}

fn thrown(rec: &ExceptionRecord) -> Option<Thrown> {
    (rec.code == CXX_EXCEPTION
        && rec.count >= 3
        && rec.info[0] & !3 == CXX_MAGIC
        && rec.info[2] != 0)
        .then(|| Thrown {
            object: rec.info[1],
            info: rec.info[2],
            base: if rec.count >= 4 { rec.info[3] } else { 0 },
        })
}

/// Applies a catchable type's `PMD` (this-pointer displacement) to `ptr`.
fn adjust(ptr: u64, ct: u64) -> u64 {
    let (mdisp, pdisp, vdisp) =
        (seh::read::<i32>(ct + 8), seh::read::<i32>(ct + 12), seh::read::<i32>(ct + 16));
    let mut r = ptr.wrapping_add(mdisp as i64 as u64);
    if pdisp >= 0 {
        let vbtable = seh::read::<u64>(ptr.wrapping_add(pdisp as i64 as u64));
        let off = seh::read::<i32>(vbtable.wrapping_add(vdisp as i64 as u64));
        r = r.wrapping_add((off as i64 + pdisp as i64) as u64);
    }
    r
}

fn name_eq(a: u64, b: u64) -> bool {
    // Decorated names start 16 bytes into a TypeDescriptor.
    // SAFETY: TypeDescriptor names are NUL-terminated.
    unsafe { super::cstr((a + 16) as *const u8) == super::cstr((b + 16) as *const u8) }
}

/// The catchable type of `t` that handler `h` accepts, if any; `Some(0)`
/// for `catch (...)`.
fn find_match(h: &Handler, t: &Thrown) -> Option<u64> {
    if h.type_desc == 0 || seh::read::<u8>(h.type_desc + 16) == 0 {
        return Some(0);
    }
    let attributes = seh::read::<u32>(t.info);
    if attributes & TI_CONST != 0 && h.adjectives & HT_CONST == 0
        || attributes & TI_VOLATILE != 0 && h.adjectives & HT_VOLATILE == 0
    {
        return None;
    }
    let array = t.base + seh::read::<u32>(t.info + 12) as u64;
    let n = seh::read::<i32>(array);
    for i in 0..n.max(0) as u64 {
        let ct = t.base + seh::read::<u32>(array + 4 + i * 4) as u64;
        let ty = t.base + seh::read::<u32>(ct + 4) as u64;
        if ty != h.type_desc && !name_eq(ty, h.type_desc) {
            continue;
        }
        if seh::read::<u32>(ct) & CT_BY_REFERENCE_ONLY != 0 && h.adjectives & HT_REFERENCE == 0 {
            continue;
        }
        return Some(ct);
    }
    None
}

/// Initializes the catch parameter at `dst` from the thrown object.
fn init_catch_object(dst: u64, t: &Thrown, ct: u64, h: &Handler) {
    let props = seh::read::<u32>(ct);
    let size = seh::read::<i32>(ct + 20).max(0) as usize;
    let copy = seh::read::<u32>(ct + 24);
    // SAFETY: `dst` is the catch parameter in the parent frame, sized for
    // the caught type; the object is the live thrown object.
    unsafe {
        if h.adjectives & HT_REFERENCE != 0 {
            (dst as *mut u64).write_unaligned(adjust(t.object, ct));
        } else if props & CT_SIMPLE != 0 {
            core::ptr::copy_nonoverlapping(t.object as *const u8, dst as *mut u8, size);
            // A pointer to a class: point at the caught base.
            if size == 8 {
                let p = (t.object as *const u64).read_unaligned();
                if p != 0 {
                    (dst as *mut u64).write_unaligned(adjust(p, ct));
                }
            }
        } else if copy == 0 {
            core::ptr::copy_nonoverlapping(adjust(t.object, ct) as *const u8, dst as *mut u8, size);
        } else if props & CT_VIRTUAL_BASE != 0 {
            let f: extern "win64" fn(u64, u64, i32) = core::mem::transmute(t.base + copy as u64);
            call_out(|| f(dst, adjust(t.object, ct), 1));
        } else {
            let f: extern "win64" fn(u64, u64) = core::mem::transmute(t.base + copy as u64);
            call_out(|| f(dst, adjust(t.object, ct)));
        }
    }
}

/// Runs the destructor of a thrown object.
fn destroy(t: &Thrown) {
    let dtor = seh::read::<u32>(t.info + 4);
    if dtor != 0 {
        // SAFETY: the destructor named by the program's ThrowInfo.
        let f: extern "win64" fn(u64) = unsafe { core::mem::transmute(t.base + dtor as u64) };
        call_out(|| f(t.object));
    }
}

// ---- Catch blocks being run ------------------------------------------------

/// A catch funclet that is running (or ended by an exception, `done`).
#[derive(Clone, Copy)]
pub struct Catch {
    /// The frame where the dispatch found the catch: the parent function's,
    /// or that of the catch funclet holding the try.
    frame: u64,
    /// The parent function's frame and the funclet.
    parent: u64,
    funclet: u64,
    /// The state of `frame` while the catch runs: the try block's
    /// enclosing scope.
    state: i32,
    thrown: Option<Thrown>,
    /// `throw;` passed the object on: the next catch destroys it.
    rethrown: bool,
    done: bool,
}

const MAX_CATCHES: usize = 32;

/// The catch blocks running on one thread.
pub struct Catches {
    list: [Catch; MAX_CATCHES],
    count: usize,
    /// The exception record and context of the innermost running catch
    /// (`__current_exception`, `__current_exception_context`).
    current: [u64; 2],
    /// Exceptions thrown and not caught yet (`std::uncaught_exceptions`).
    uncaught: i32,
    /// The function `_set_se_translator` installed, 0 if none.
    translator: u64,
}

impl Catches {
    pub const NEW: Catches = Catches {
        list: [NO_CATCH; MAX_CATCHES],
        count: 0,
        current: [0; 2],
        uncaught: 0,
        translator: 0,
    };
}

const NO_CATCH: Catch = Catch {
    frame: 0,
    parent: 0,
    funclet: 0,
    state: -1,
    thrown: None,
    rethrown: false,
    done: false,
};

fn catches() -> &'static mut Catches {
    // Per thread; no caller keeps the reference across a call into the
    // program.
    &mut threads::current().catches
}

/// Whether `address` is winrun's own consolidation callback.
pub fn is_catch_callback(address: u64) -> bool {
    address == call_catch as *const () as u64
}

/// The state of a frame in which a catch is running (the innermost one).
fn catch_state(frame: u64) -> Option<i32> {
    let c = catches();
    c.list[..c.count].iter().rev().find(|e| e.frame == frame).map(|e| e.state)
}

/// Execution resumes in the frame whose stack pointer is `rsp`: catches of
/// deeper frames are over.
pub fn resume_at(rsp: u64) {
    let c = catches();
    let mut n = 0;
    for i in 0..c.count {
        if c.list[i].frame >= rsp {
            c.list[n] = c.list[i];
            n += 1;
        }
    }
    c.count = n;
}

/// The consolidation callback: runs the catch funclet, then returns where
/// execution continues. The exception parameters: [0] this function, [1]
/// the catching frame, [2] the funclet, [3] the parent frame, [4] the state
/// of the catching frame while it runs, [5] the C++ exception record, [6]
/// the try block's state, [7] the context of the catching frame.
extern "win64" fn call_catch(rec: *mut ExceptionRecord) -> u64 {
    // SAFETY: the record built by `catch_it`, which lives in the frame of
    // the handler that is waiting for this unwind.
    let rec = unsafe { &*rec };
    // SAFETY: as above: the original exception record, still live.
    let original = unsafe { &*(rec.info[5] as *const ExceptionRecord) };
    let entry = Catch {
        frame: rec.info[1],
        parent: rec.info[3],
        funclet: rec.info[2],
        state: rec.info[4] as i32,
        thrown: thrown(original),
        rethrown: false,
        done: false,
    };
    let c = catches();
    if c.count == MAX_CATCHES {
        terminate_with("too many nested catch blocks");
    }
    let me = c.count;
    c.list[me] = entry;
    c.count += 1;
    let outer = c.current;
    c.current = [rec.info[5], rec.info[7]];
    if entry.thrown.is_some() && c.uncaught > 0 {
        c.uncaught -= 1;
    }
    // SAFETY: the catch funclet compiled into the program; it takes the
    // parent frame in RDX and returns the continuation address.
    let funclet: extern "win64" fn(u64, u64) -> u64 =
        unsafe { core::mem::transmute(entry.funclet) };
    let next = call_out(|| funclet(0, entry.parent));
    // The catch block ended normally: the exception object goes away,
    // unless `throw;` handed it to another catch that finished with it.
    let c = catches();
    c.current = outer;
    let e = c.list[me];
    if let Some(t) = e.thrown
        && !e.rethrown
    {
        destroy(&t);
    }
    // This catch and those of the frames up to the catching one are over.
    let mut n = 0;
    for i in 0..me {
        if c.list[i].frame > entry.frame {
            c.list[n] = c.list[i];
            n += 1;
        }
    }
    c.count = n;
    next
}

/// A catch funclet's frame is being unwound: its catch ended by another
/// exception. Destroys the object it was handling, unless rethrown.
fn catch_left(parent: u64, funclet: u64, now: Option<Thrown>) {
    let c = catches();
    if let Some(e) = c.list[..c.count]
        .iter_mut()
        .rev()
        .find(|e| !e.done && e.parent == parent && e.funclet == funclet)
    {
        e.done = true;
        if let Some(t) = e.thrown
            && !e.rethrown
            && Some(t) != now
        {
            destroy(&t);
        }
    }
}

/// Found a catch: initialize its parameter and unwind to `frame`, running
/// the catch block on the way (never returns).
#[allow(clippy::too_many_arguments)]
fn catch_it(
    record: *mut ExceptionRecord,
    frame: u64,
    ctx: *mut Context,
    dc: &DispatcherContext,
    fi: &FuncInfo,
    f: &Frame,
    t: &TryBlock,
    h: &Handler,
    ct: u64,
) -> ! {
    // SAFETY: the record being dispatched.
    let rec = unsafe { &*record };
    if let Some(thrown) = thrown(rec)
        && ct != 0
        && h.catch_obj != 0
    {
        init_catch_object(f.parent.wrapping_add(h.catch_obj as i64 as u64), &thrown, ct, h);
    }
    let mut info = [0u64; 15];
    info[0] = call_catch as *const () as u64;
    info[1] = frame;
    info[2] = h.funclet;
    info[3] = f.parent;
    info[4] = fi.next(t.low) as i64 as u64;
    info[5] = record as u64;
    // The try block's own state: what the target frame unwinds to.
    info[6] = t.low as i64 as u64;
    info[7] = ctx as u64;
    let mut consolidate = ExceptionRecord::new(STATUS_UNWIND_CONSOLIDATE, NONCONTINUABLE, 8, info);
    consolidate.record = record as u64;
    consolidate.address = rec.address;
    seh::unwind(frame, dc.control_pc, &mut consolidate, 0, ctx, ctx)
}

// ---- The language handlers -------------------------------------------------

/// The language handler of functions compiled with C++ exception handling
/// (the 2015-and-later data format). Its data is the image offset of the
/// function's `FuncInfo`.
pub extern "win64" fn __CxxFrameHandler3(
    record: *mut ExceptionRecord,
    frame: u64,
    ctx: *mut Context,
    dc: *mut DispatcherContext,
) -> u32 {
    // SAFETY: called by the dispatcher with a valid context.
    let d = unsafe { &*dc };
    let base = d.image_base;
    match FuncInfo::read3(base, base + seh::read::<u32>(d.handler_data) as u64) {
        Some(fi) => frame_handler(&fi, record, frame, ctx, d),
        None => CONTINUE_SEARCH,
    }
}

/// The language handler of Visual C++ 2019 and later
/// (`vcruntime140_1.dll`): the same model as [`__CxxFrameHandler3`] with
/// the data compressed. Its data is the image offset of the function's
/// `FuncInfo4`.
pub extern "win64" fn __CxxFrameHandler4(
    record: *mut ExceptionRecord,
    frame: u64,
    ctx: *mut Context,
    dc: *mut DispatcherContext,
) -> u32 {
    // SAFETY: called by the dispatcher with a valid context.
    let d = unsafe { &*dc };
    let base = d.image_base;
    let begin = seh::read::<u32>(d.function_entry);
    match FuncInfo::read4(base, base + seh::read::<u32>(d.handler_data) as u64, begin) {
        Some(fi) => frame_handler(&fi, record, frame, ctx, d),
        None => CONTINUE_SEARCH,
    }
}

/// What both language handlers do once the data is decoded.
fn frame_handler(
    fi: &FuncInfo,
    record: *mut ExceptionRecord,
    frame: u64,
    ctx: *mut Context,
    dc: &DispatcherContext,
) -> u32 {
    // SAFETY: called by the dispatcher with a valid record.
    let rec = unsafe { &*record };
    let base = dc.image_base;
    let f = frame_state(fi, base, dc, frame);
    if rec.flags & (UNWINDING | EXIT_UNWIND) != 0 {
        let ours = rec.code == STATUS_UNWIND_CONSOLIDATE
            && rec.count >= 7
            && rec.info[0] == call_catch as *const () as u64
            && rec.info[1] == frame;
        if rec.flags & TARGET_UNWIND != 0 && ours {
            // The catching frame: destroy what the try block built.
            unwind_states(fi, f.parent, f.state, rec.info[6] as i32);
        } else if rec.flags & TARGET_UNWIND != 0 {
            // Another unwind into this frame (`longjmp`): what is alive at
            // the target address stays alive.
            unwind_states(fi, f.parent, f.state, fi.ip_state(dc.target_ip));
        } else {
            unwind_states(fi, f.parent, f.state, f.limit);
            if f.owner.is_some() {
                let begin = base + seh::read::<u32>(dc.function_entry) as u64;
                let now = if rec.code == STATUS_UNWIND_CONSOLIDATE && rec.record != 0 {
                    // SAFETY: the exception the consolidation handles.
                    thrown(unsafe { &*(rec.record as *const ExceptionRecord) })
                } else {
                    thrown(rec)
                };
                catch_left(f.parent, begin, now);
            }
        }
        return CONTINUE_SEARCH;
    }
    let cxx = thrown(rec);
    if cxx.is_none() && fi.ehs {
        return CONTINUE_SEARCH;
    }
    let translator = catches().translator;
    if cxx.is_none()
        && translator != 0
        && fi.tries.iter().any(|t| f.state >= t.low && f.state <= t.high)
    {
        // A structured exception reaches a try block: the translator of
        // `_set_se_translator` may turn it into a C++ exception by throwing
        // one (that dispatch then starts from inside it).
        let pointers = [record as u64, ctx as u64];
        // SAFETY: the program's translator, `void (unsigned, EXCEPTION_POINTERS *)`.
        let f: extern "win64" fn(u32, *const u64) = unsafe { core::mem::transmute(translator) };
        call_out(|| f(rec.code, pointers.as_ptr()));
    }
    // Try blocks around the current state, innermost (smallest) first; in a
    // catch funclet only those inside its catch block.
    let mut order: Vec<&TryBlock> = fi
        .tries
        .iter()
        .filter(|t| f.state >= t.low && f.state <= t.high)
        .filter(|t| f.owner.is_none_or(|o| t.low > o.high && t.high <= o.catch_high))
        .collect();
    order.sort_by_key(|t| t.high - t.low);
    for t in order {
        for h in fi.try_handlers(t) {
            let ct = match &cxx {
                Some(thrown) => find_match(h, thrown),
                // A structured exception: only `catch (...)` under /EHa.
                None => (h.type_desc == 0).then_some(0),
            };
            if let Some(ct) = ct {
                catch_it(record, frame, ctx, dc, fi, &f, t, h, ct);
            }
        }
    }
    if fi.noexcept && cxx.is_some() && f.owner.is_none() {
        terminate_with("an exception left a noexcept function");
    }
    CONTINUE_SEARCH
}

// ---- Throwing --------------------------------------------------------------

// `winrun_CxxThrowException(object, info)`: captures the caller like
// `RaiseException` and calls `cxx_throw` with the context.
core::arch::global_asm!(
    ".global winrun_CxxThrowException",
    "winrun_CxxThrowException:",
    "sub rsp, 0x518",
    "lea rax, [rsp + 0x40]",
    "lea r11, [rsp + 0x520]",
    "mov r10, [rsp + 0x518]",
    "call winrun_seh_capture",
    "lea r8, [rsp + 0x40]",
    "call {throw}",
    "ud2",
    throw = sym cxx_throw,
);

unsafe extern "win64" {
    #[link_name = "winrun_CxxThrowException"]
    fn _CxxThrowException();
}

extern "win64" fn cxx_throw(object: u64, info: u64, ctx: *mut Context) -> ! {
    threads::ensure_locked();
    let t = if info == 0 {
        // `throw;`: the exception of the innermost running catch.
        let c = catches();
        let Some(e) = c.list[..c.count].iter_mut().rev().find(|e| !e.done && e.thrown.is_some())
        else {
            terminate_with("throw; outside a catch block");
        };
        e.rethrown = true;
        e.thrown.unwrap_or(Thrown { object, info, base: 0 })
    } else {
        let base = crate::modules::image_at(info).map_or(0, |i| i.base);
        Thrown { object, info, base }
    };
    catches().uncaught += 1;
    let args = [CXX_MAGIC, t.object, t.info, t.base];
    seh::raise_exception(CXX_EXCEPTION, NONCONTINUABLE, 4, args.as_ptr(), ctx)
}

// ---- The rest of the C++ support of vcruntime140 ---------------------------

fn terminate_with(why: &str) -> ! {
    libfoddi::println!("winrun: {}: terminate called: {why}", crate::process::get().name);
    msvcrt::abort()
}

/// `std::terminate` and `__std_terminate`: an exception could not be
/// handled (or a `noexcept` function threw).
extern "win64" fn __std_terminate() -> ! {
    terminate_with("unhandled C++ exception")
}

/// `_purecall`: a pure virtual function was called.
/// The handler `_set_purecall_handler` installed, 0 if none.
static PURECALL_HANDLER: AtomicU64 = AtomicU64::new(0);

extern "win64" fn _purecall() -> ! {
    let handler = PURECALL_HANDLER.load(Ordering::Relaxed);
    if handler != 0 {
        // SAFETY: the program's handler, `void (void)`.
        let f: extern "win64" fn() = unsafe { core::mem::transmute(handler) };
        call_out(|| f());
    }
    terminate_with("pure virtual function call")
}

extern "win64" fn _set_purecall_handler(handler: u64) -> u64 {
    PURECALL_HANDLER.swap(handler, Ordering::Relaxed)
}

extern "win64" fn _get_purecall_handler() -> u64 {
    PURECALL_HANDLER.load(Ordering::Relaxed)
}

/// Installs the thread's translator of structured exceptions into C++
/// ones; returns the previous one.
extern "win64" fn _set_se_translator(translator: u64) -> u64 {
    core::mem::replace(&mut catches().translator, translator)
}

/// Where the exception record of the running catch block is kept.
extern "win64" fn __current_exception() -> *mut u64 {
    &mut catches().current[0]
}

/// Where the context of the running catch block is kept.
extern "win64" fn __current_exception_context() -> *mut u64 {
    &mut catches().current[1]
}

extern "win64" fn __uncaught_exceptions() -> i32 {
    catches().uncaught
}

extern "win64" fn __uncaught_exception() -> bool {
    catches().uncaught > 0
}

/// The count of exceptions in flight, as the C++ library reads it.
extern "win64" fn __processing_throw() -> *mut i32 {
    &mut catches().uncaught
}

/// Destroys the object of a C++ exception record (for
/// `std::exception_ptr`).
extern "win64" fn __DestructExceptionObject(record: *const ExceptionRecord, _throw_seh: i32) {
    if record.is_null() {
        return;
    }
    // SAFETY: the program passed an EXCEPTION_RECORD.
    if let Some(t) = thrown(unsafe { &*record }) {
        destroy(&t);
    }
}

/// Visual C++ 2015 Update 2 programs report their start and end to these;
/// FoddiOS collects nothing.
extern "win64" fn __telemetry_main_invoke_trigger(_module: u64) {}
extern "win64" fn __telemetry_main_return_trigger(_module: u64) {}

/// `std::exception`'s message storage (`__std_exception_data`).
#[repr(C)]
struct ExceptionData {
    what: *const u8,
    do_free: u8,
}

/// `__std_exception_copy`: copies the message, duplicating it when the
/// source owns its copy.
extern "win64" fn __std_exception_copy(from: *const ExceptionData, to: *mut ExceptionData) {
    // SAFETY: both point at std::exception message storage.
    unsafe {
        let from = &*from;
        let to = &mut *to;
        if from.do_free == 0 || from.what.is_null() {
            to.what = from.what;
            to.do_free = 0;
            return;
        }
        let s = super::cstr(from.what);
        let p = msvcrt::malloc(s.len() + 1);
        if p.is_null() {
            to.what = core::ptr::null();
            to.do_free = 0;
            return;
        }
        core::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len());
        p.add(s.len()).write(0);
        to.what = p;
        to.do_free = 1;
    }
}

/// `__std_exception_destroy`: frees an owned message.
extern "win64" fn __std_exception_destroy(data: *mut ExceptionData) {
    // SAFETY: std::exception message storage.
    unsafe {
        let d = &mut *data;
        if d.do_free != 0 {
            msvcrt::free(d.what as *mut u8);
        }
        d.what = core::ptr::null();
        d.do_free = 0;
    }
}

/// `type_info` data after the vtable pointer: the undecorated name (made
/// on demand) and the decorated name.
#[repr(C)]
struct TypeInfoData {
    undecorated: *const u8,
    decorated: [u8; 1],
}

/// `__std_type_info_compare`: 0 when both name the same type.
extern "win64" fn __std_type_info_compare(a: *const TypeInfoData, b: *const TypeInfoData) -> i32 {
    if a == b {
        return 0;
    }
    // SAFETY: type_info data with NUL-terminated decorated names.
    let (x, y) =
        unsafe { (super::cstr((*a).decorated.as_ptr()), super::cstr((*b).decorated.as_ptr())) };
    match x.get(1..).cmp(&y.get(1..)) {
        core::cmp::Ordering::Less => -1,
        core::cmp::Ordering::Equal => 0,
        core::cmp::Ordering::Greater => 1,
    }
}

/// `__std_type_info_hash`: FNV-1a of the decorated name.
extern "win64" fn __std_type_info_hash(a: *const TypeInfoData) -> u64 {
    // SAFETY: type_info data with a NUL-terminated decorated name.
    let name = unsafe { super::cstr((*a).decorated.as_ptr()) };
    name.iter()
        .skip(1)
        .fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

/// `__std_type_info_name`: the type's name. Without an undecorator this
/// is the decorated name.
extern "win64" fn __std_type_info_name(a: *mut TypeInfoData, _list: u64) -> *const u8 {
    // SAFETY: type_info data.
    unsafe { (*a).decorated.as_ptr() }
}

extern "win64" fn __std_type_info_destroy_list(_list: u64) {}

/// The virtual function table of `type_info` (`??_7type_info@@6B@`): only
/// its virtual destructor, which has nothing to free.
static TYPE_INFO_VFTABLE: [extern "win64" fn(u64, u32) -> u64; 1] = [type_info_destructor];

extern "win64" fn type_info_destructor(this: u64, _flags: u32) -> u64 {
    this
}

/// The address of a function or variable vcruntime140 exports (the C
/// parts come from msvcrt).
pub fn lookup(name: &[u8]) -> Option<usize> {
    let f: usize = match name {
        b"__CxxFrameHandler3" => __CxxFrameHandler3 as *const () as usize,
        b"__CxxFrameHandler4" => __CxxFrameHandler4 as *const () as usize,
        b"_CxxThrowException" => _CxxThrowException as *const () as usize,
        b"__std_terminate" | b"?terminate@@YAXXZ" => __std_terminate as *const () as usize,
        b"_purecall" => _purecall as *const () as usize,
        b"_set_purecall_handler" => _set_purecall_handler as *const () as usize,
        b"_get_purecall_handler" => _get_purecall_handler as *const () as usize,
        b"_set_se_translator" => _set_se_translator as *const () as usize,
        b"__current_exception" => __current_exception as *const () as usize,
        b"__current_exception_context" => __current_exception_context as *const () as usize,
        b"__uncaught_exceptions" => __uncaught_exceptions as *const () as usize,
        b"__uncaught_exception" => __uncaught_exception as *const () as usize,
        b"__processing_throw" => __processing_throw as *const () as usize,
        b"__DestructExceptionObject" => __DestructExceptionObject as *const () as usize,
        b"__telemetry_main_invoke_trigger" => __telemetry_main_invoke_trigger as *const () as usize,
        b"__telemetry_main_return_trigger" => __telemetry_main_return_trigger as *const () as usize,
        b"__intrinsic_setjmp" | b"__intrinsic_setjmpex" | b"_setjmp" | b"_setjmpex" => {
            seh::_setjmp as *const () as usize
        }
        b"longjmp" => seh::longjmp as *const () as usize,
        b"_local_unwind" => seh::_local_unwind as *const () as usize,
        b"__std_exception_copy" => __std_exception_copy as *const () as usize,
        b"__std_exception_destroy" => __std_exception_destroy as *const () as usize,
        b"__std_type_info_compare" => __std_type_info_compare as *const () as usize,
        b"__std_type_info_hash" => __std_type_info_hash as *const () as usize,
        b"__std_type_info_name" => __std_type_info_name as *const () as usize,
        b"__std_type_info_destroy_list" => __std_type_info_destroy_list as *const () as usize,
        b"??_7type_info@@6B@" => TYPE_INFO_VFTABLE.as_ptr() as usize,
        _ => return msvcrt::lookup(name),
    };
    Some(f)
}
