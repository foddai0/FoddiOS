//! C++ exceptions of 32-bit Visual C++ programs (ADR-0081): x86
//! `_CxxThrowException` and `__CxxFrameHandler3`, written from the
//! documented x86 exception model (the `FS:[0]` chain, see [`crate::seh32`])
//! and the published descriptions of the Visual C++ exception data, with
//! the layouts checked against clang's own i686 output (ADR-0081). The
//! data is that of x64 programs (`api::cxx`) with absolute 32-bit
//! pointers instead of image offsets, and without an IP-to-state map:
//!
//! - every function with `try` or with objects to destroy registers a
//!   record `{ next, handler, state }` in the chain, with the stack pointer
//!   after its prologue just below it; the function keeps its current
//!   state in the record. Its handler is a thunk that loads the address of
//!   the function's `FuncInfo` into EAX and jumps to `__CxxFrameHandler3`;
//! - catch blocks and cleanups are funclets called with EBP pointing 12
//!   bytes above the record (where the frame pointer of a Visual C++
//!   function is); a catch funclet stores its own stack pointer below the
//!   record, so that a `try` in the catch block finds it, and returns where
//!   the function continues;
//! - catch parameters are at offsets from that frame pointer.
//!
//! Throwing raises exception 0xE06D7363 with the object and its
//! `ThrowInfo`; the handler of the frame with a matching catch unwinds the
//! newer frames (`RtlUnwind`, which runs their cleanups), runs its own
//! cleanups down to the try block, calls the catch funclet on top of the
//! abandoned frames (so the thrown object stays alive for `throw;`), and
//! then continues the function.

use crate::seh32::{self, EXCEPTION_NONCONTINUABLE, EXCEPTION_UNWINDING, Record32};
use crate::threads;
use crate::win32::{self, Context32, NATIVE_FRAME_CALL, NATIVE_THISCALL, call32, native};
use alloc::vec::Vec;

const CXX_EXCEPTION: u32 = 0xe06d_7363;
const CXX_MAGIC: u32 = 0x1993_0520;
const FUNC_MAGIC_MIN: u32 = 0x1993_0520;
const FUNC_MAGIC_MAX: u32 = 0x1993_0522;
const STATUS_LONGJUMP: u32 = 0x8000_0026;

/// `FuncInfo` flags: compiled with /EHs (`catch (...)` does not catch
/// structured exceptions), `noexcept`.
const FI_EHS: u32 = 1;
const FI_NOEXCEPT: u32 = 4;

const HT_CONST: u32 = 0x1;
const HT_VOLATILE: u32 = 0x2;
const HT_REFERENCE: u32 = 0x8;
const TI_CONST: u32 = 0x1;
const TI_VOLATILE: u32 = 0x2;
const CT_SIMPLE: u32 = 0x1;
const CT_BY_REFERENCE_ONLY: u32 = 0x2;
const CT_VIRTUAL_BASE: u32 = 0x4;

/// More entries than any real table has: a sign of bad data.
const MAX_ENTRIES: u32 = 1 << 16;

fn read(at: u32) -> u32 {
    // SAFETY: callers pass addresses of the program's exception data,
    // frames and objects, which are mapped while they are in use.
    unsafe { (at as usize as *const u32).read_unaligned() }
}

fn write(at: u32, v: u32) {
    // SAFETY: as for `read`, for the frame fields and catch parameters
    // the runtime sets.
    unsafe { (at as usize as *mut u32).write_unaligned(v) }
}

/// Reads argument `i` of a 32-bit call.
fn arg(args: *const u32, i: usize) -> u32 {
    // SAFETY: adapters read only the arguments their signature lists.
    unsafe { args.add(i).read_unaligned() }
}

// ---- The exception data of a function --------------------------------------

#[derive(Clone, Copy)]
struct TryBlock {
    low: i32,
    high: i32,
    catch_high: i32,
    handlers: u32,
    count: u32,
}

/// A catch clause (`HandlerType`, 16 bytes on x86).
#[derive(Clone, Copy)]
struct Handler {
    adjectives: u32,
    /// The caught type's `TypeDescriptor`, 0 for `catch (...)`.
    type_desc: u32,
    /// Offset of the catch parameter from the frame pointer, 0 if unnamed.
    catch_obj: i32,
    funclet: u32,
}

struct FuncInfo {
    /// The unwind map: per state, the state it unwinds to and its cleanup.
    unwind: Vec<(i32, u32)>,
    tries: Vec<TryBlock>,
    ehs: bool,
    noexcept: bool,
}

impl FuncInfo {
    fn read(at: u32) -> Option<FuncInfo> {
        let magic = read(at) & 0x1fff_ffff;
        if !(FUNC_MAGIC_MIN..=FUNC_MAGIC_MAX).contains(&magic) {
            return None;
        }
        let states = (read(at + 4) as i32).clamp(0, MAX_ENTRIES as i32) as u32;
        let unwind_map = read(at + 8);
        let try_count = read(at + 12).min(MAX_ENTRIES);
        let try_map = read(at + 16);
        let flags = if magic >= 0x1993_0522 { read(at + 32) } else { 0 };
        let mut fi = FuncInfo {
            unwind: Vec::new(),
            tries: Vec::new(),
            ehs: flags & FI_EHS != 0,
            noexcept: flags & FI_NOEXCEPT != 0,
        };
        if unwind_map != 0 {
            for i in 0..states {
                let e = unwind_map + i * 8;
                fi.unwind.push((read(e) as i32, read(e + 4)));
            }
        }
        if try_map != 0 {
            for i in 0..try_count {
                let t = try_map + i * 20;
                fi.tries.push(TryBlock {
                    low: read(t) as i32,
                    high: read(t + 4) as i32,
                    catch_high: read(t + 8) as i32,
                    count: read(t + 12).min(MAX_ENTRIES),
                    handlers: read(t + 16),
                });
            }
        }
        Some(fi)
    }

    /// The state a state unwinds to (its enclosing scope).
    fn next(&self, state: i32) -> i32 {
        usize::try_from(state).ok().and_then(|s| self.unwind.get(s)).map_or(-1, |u| u.0)
    }
}

fn handler(t: &TryBlock, i: u32) -> Handler {
    let h = t.handlers + i * 16;
    Handler {
        adjectives: read(h),
        type_desc: read(h + 4),
        catch_obj: read(h + 8) as i32,
        funclet: read(h + 12),
    }
}

/// The frame pointer funclets get: 12 bytes above the registration.
fn frame_pointer(reg: u32) -> u32 {
    reg + 0xc
}

/// Runs the cleanups of the frame from state `from` down to state `to`,
/// keeping the frame's state current as it goes.
fn unwind_states(fi: &FuncInfo, reg: u32, from: i32, to: i32) {
    let mut state = from;
    for _ in 0..=fi.unwind.len() {
        if state == to || state < 0 || state as usize >= fi.unwind.len() {
            break;
        }
        let (next, action) = fi.unwind[state as usize];
        state = next;
        write(reg + 8, state as u32);
        if action != 0 {
            call32(native(NATIVE_FRAME_CALL), &[action, frame_pointer(reg)]);
        }
    }
}

// ---- Thrown objects --------------------------------------------------------

/// A thrown object and its `ThrowInfo`.
#[derive(Clone, Copy, PartialEq)]
struct Thrown {
    object: u32,
    info: u32,
}

fn thrown(rec: &Record32) -> Option<Thrown> {
    (rec.code == CXX_EXCEPTION
        && rec.count >= 3
        && rec.info[0] & !3 == CXX_MAGIC
        && rec.info[2] != 0)
        .then_some(Thrown { object: rec.info[1], info: rec.info[2] })
}

/// Calls a `thiscall` member function (`this` in ECX, the rest on the
/// stack, popped by the callee).
fn thiscall(f: u32, this: u32, rest: &[u32]) {
    let mut a = [0u32; 4];
    a[0] = f;
    a[1] = this;
    a[2..2 + rest.len()].copy_from_slice(rest);
    call32(native(NATIVE_THISCALL), &a[..2 + rest.len()]);
}

/// Applies a catchable type's `PMD` (this-pointer displacement) to `ptr`.
fn adjust(ptr: u32, ct: u32) -> u32 {
    let (mdisp, pdisp, vdisp) = (read(ct + 8) as i32, read(ct + 12) as i32, read(ct + 16) as i32);
    let mut r = ptr.wrapping_add(mdisp as u32);
    if pdisp >= 0 {
        let vbtable = read(ptr.wrapping_add(pdisp as u32));
        let off = read(vbtable.wrapping_add(vdisp as u32)) as i32;
        r = r.wrapping_add(off.wrapping_add(pdisp) as u32);
    }
    r
}

fn name_eq(a: u32, b: u32) -> bool {
    // Decorated names start 8 bytes into an x86 TypeDescriptor.
    // SAFETY: TypeDescriptor names are NUL-terminated.
    unsafe {
        crate::api::cstr((a + 8) as usize as *const u8)
            == crate::api::cstr((b + 8) as usize as *const u8)
    }
}

/// The catchable type of `t` that handler `h` accepts, if any; `Some(0)`
/// for `catch (...)`.
fn find_match(h: &Handler, t: &Thrown) -> Option<u32> {
    // SAFETY: a TypeDescriptor's name is at offset 8.
    if h.type_desc == 0 || unsafe { *((h.type_desc + 8) as usize as *const u8) } == 0 {
        return Some(0);
    }
    let attributes = read(t.info);
    if attributes & TI_CONST != 0 && h.adjectives & HT_CONST == 0
        || attributes & TI_VOLATILE != 0 && h.adjectives & HT_VOLATILE == 0
    {
        return None;
    }
    let array = read(t.info + 12);
    let n = (read(array) as i32).clamp(0, MAX_ENTRIES as i32) as u32;
    for i in 0..n {
        let ct = read(array + 4 + i * 4);
        let ty = read(ct + 4);
        if ty != h.type_desc && !name_eq(ty, h.type_desc) {
            continue;
        }
        if read(ct) & CT_BY_REFERENCE_ONLY != 0 && h.adjectives & HT_REFERENCE == 0 {
            continue;
        }
        return Some(ct);
    }
    None
}

/// Initializes the catch parameter at `dst` from the thrown object.
fn init_catch_object(dst: u32, t: &Thrown, ct: u32, h: &Handler) {
    let props = read(ct);
    let size = (read(ct + 20) as i32).max(0) as usize;
    let copy = read(ct + 24);
    if h.adjectives & HT_REFERENCE != 0 {
        write(dst, adjust(t.object, ct));
    } else if props & CT_SIMPLE != 0 {
        // SAFETY: `dst` is the catch parameter, sized for the caught type;
        // the object is the live thrown object.
        unsafe {
            core::ptr::copy_nonoverlapping(
                t.object as usize as *const u8,
                dst as usize as *mut u8,
                size,
            )
        };
        // A pointer to a class: point at the caught base.
        if size == 4 {
            let p = read(t.object);
            if p != 0 {
                write(dst, adjust(p, ct));
            }
        }
    } else if copy == 0 {
        // SAFETY: as above.
        unsafe {
            core::ptr::copy_nonoverlapping(
                adjust(t.object, ct) as usize as *const u8,
                dst as usize as *mut u8,
                size,
            )
        };
    } else if props & CT_VIRTUAL_BASE != 0 {
        thiscall(copy, dst, &[adjust(t.object, ct), 1]);
    } else {
        thiscall(copy, dst, &[adjust(t.object, ct)]);
    }
}

/// Runs the destructor of a thrown object.
fn destroy(t: &Thrown) {
    let dtor = read(t.info + 4);
    if dtor != 0 {
        thiscall(dtor, t.object, &[]);
    }
}

// ---- Catch blocks being run ------------------------------------------------

/// A catch funclet that is running (or was ended by an exception, `done`).
#[derive(Clone, Copy)]
struct Catch {
    id: u32,
    /// The registration record of the function it belongs to.
    reg: u32,
    /// The states of the catch block: those after the try block's.
    low: i32,
    high: i32,
    thrown: Option<Thrown>,
    /// `throw;` passed the object on: the next catch destroys it.
    rethrown: bool,
    done: bool,
    /// The stack pointer of the code the catch continues.
    esp: u32,
}

/// The catch blocks of 32-bit code running on one thread.
pub struct Catches32 {
    list: Vec<Catch>,
    next_id: u32,
    /// Exceptions thrown and not caught yet (`__uncaught_exceptions`).
    uncaught: i32,
}

impl Catches32 {
    pub const NEW: Catches32 = Catches32 { list: Vec::new(), next_id: 0, uncaught: 0 };
}

fn catches() -> &'static mut Catches32 {
    // Per thread; no caller keeps the reference across a call into the
    // program.
    &mut threads::current().catches32
}

/// Ends a catch that will not return: its object is destroyed, unless it
/// was passed on by `throw;` or is the exception now being handled.
fn end(e: &mut Catch, now: Option<Thrown>) {
    e.done = true;
    if let Some(t) = e.thrown
        && !e.rethrown
        && Some(t) != now
    {
        destroy(&t);
    }
}

// ---- The language handler --------------------------------------------------

/// `__CxxFrameHandler3(record, registration, context, dispatcher)` with
/// the `FuncInfo` in EAX, which a native shim passes as a first argument.
pub fn frame_handler(a: *const u32) -> u64 {
    let (info, record_at, reg, context_at) = (arg(a, 0), arg(a, 1), arg(a, 2), arg(a, 3));
    let Some(fi) = FuncInfo::read(info) else {
        return 1;
    };
    // SAFETY: called by the dispatcher with a live record.
    let record = unsafe { &mut *(record_at as usize as *mut Record32) };
    let state = read(reg + 8) as i32;
    if record.flags & (EXCEPTION_UNWINDING | seh32::EXCEPTION_EXIT_UNWIND) != 0 {
        // The frame is abandoned: everything in it is destroyed, and the
        // catches running in it are over.
        unwind_states(&fi, reg, state, -1);
        let now = thrown(record);
        let c = catches();
        for i in 0..c.list.len() {
            let mut e = c.list[i];
            if e.reg == reg && !e.done {
                end(&mut e, now);
                catches().list[i] = e;
            }
        }
        return 1;
    }
    let cxx = thrown(record);
    if cxx.is_none() && fi.ehs {
        return 1;
    }
    // Try blocks around the current state, innermost (smallest) first.
    let mut order: Vec<&TryBlock> =
        fi.tries.iter().filter(|t| state >= t.low && state <= t.high).collect();
    order.sort_by_key(|t| t.high - t.low);
    for t in order {
        for i in 0..t.count {
            let h = handler(t, i);
            let ct = match &cxx {
                Some(thrown) => find_match(&h, thrown),
                // A structured exception: only `catch (...)` under /EHa.
                None => (h.type_desc == 0).then_some(0),
            };
            if let Some(ct) = ct {
                // SAFETY: the context the dispatcher passed.
                let context = unsafe { &mut *(context_at as usize as *mut Context32) };
                catch_it(record, context, reg, &fi, state, t, &h, ct);
            }
        }
    }
    if fi.noexcept && cxx.is_some() {
        terminate_with("an exception left a noexcept function");
    }
    1
}

/// Found a catch in the frame of `reg`: unwind to it, run the catch
/// funclet, continue the function (never returns).
#[allow(clippy::too_many_arguments)]
fn catch_it(
    record: &mut Record32,
    context: &mut Context32,
    reg: u32,
    fi: &FuncInfo,
    state: i32,
    t: &TryBlock,
    h: &Handler,
    ct: u32,
) -> ! {
    let now = thrown(record);
    if let Some(thrown) = now
        && ct != 0
        && h.catch_obj != 0
    {
        init_catch_object(frame_pointer(reg).wrapping_add(h.catch_obj as u32), &thrown, ct, h);
    }
    // The newer frames go, with their cleanups.
    seh32::unwind_to(reg, record, context);
    record.flags &= !EXCEPTION_UNWINDING;
    // Catches of this frame inside the try block are over (an exception
    // left them); the code the catch continues runs with the stack
    // pointer the oldest of them was continuing with.
    let mut esp = read(reg - 4);
    let mut first = true;
    for i in 0..catches().list.len() {
        let mut e = catches().list[i];
        if e.reg == reg && !e.done && e.low >= t.low && e.high <= t.high {
            if first {
                esp = e.esp;
                first = false;
            }
            end(&mut e, now);
            catches().list[i] = e;
        }
    }
    unwind_states(fi, reg, state, t.low);
    write(reg + 8, fi.next(t.low) as u32);
    write(reg - 4, esp);
    let c = catches();
    c.list.retain(|e| !e.done);
    let id = c.next_id;
    c.next_id = c.next_id.wrapping_add(1);
    c.list.push(Catch {
        id,
        reg,
        low: t.high + 1,
        high: t.catch_high,
        thrown: now,
        rethrown: false,
        done: false,
        esp,
    });
    if now.is_some() && c.uncaught > 0 {
        c.uncaught -= 1;
    }
    let outer = win32::current_exception();
    win32::set_current_exception(record as *mut Record32 as u32, context as *mut Context32 as u32);
    let next = call32(native(NATIVE_FRAME_CALL), &[h.funclet, frame_pointer(reg)]) as u32;
    // The catch block ended normally: the exception object goes away,
    // unless `throw;` handed it to another catch that finished with it.
    win32::set_current_exception(outer.0, outer.1);
    let c = catches();
    if let Some(at) = c.list.iter().position(|e| e.id == id) {
        let e = c.list[at];
        if let Some(t) = e.thrown
            && !e.rethrown
        {
            destroy(&t);
        }
        // Catches started inside it are over too.
        catches().list.truncate(at);
    }
    catches().list.retain(|e| !e.done);
    win32::set_exception_list(reg);
    write(reg - 4, esp);
    let mut resume = Context32::new();
    resume.0[Context32::EBP] = frame_pointer(reg);
    resume.0[Context32::ESP] = esp;
    resume.0[Context32::EIP] = next;
    win32::resume32(&resume)
}

// ---- Throwing --------------------------------------------------------------

/// `_CxxThrowException(object, throw_info)` (`stdcall`); both 0 for
/// `throw;`.
pub fn cxx_throw(a: *const u32) -> u64 {
    let (object, info) = (arg(a, 0), arg(a, 1));
    let t = if info == 0 {
        // `throw;`: the exception of the innermost running catch.
        let c = catches();
        let Some(e) = c.list.iter_mut().rev().find(|e| !e.done && e.thrown.is_some()) else {
            terminate_with("throw; outside a catch block");
        };
        e.rethrown = true;
        e.thrown.unwrap_or(Thrown { object, info })
    } else {
        Thrown { object, info }
    };
    catches().uncaught += 1;
    let mut context = seh32::caller_context(a, 8);
    let mut record =
        Record32::new(CXX_EXCEPTION, EXCEPTION_NONCONTINUABLE, context.0[Context32::EIP]);
    record.count = 3;
    record.info[..3].copy_from_slice(&[CXX_MAGIC, t.object, t.info]);
    seh32::dispatch(&mut record, &mut context)
}

/// `longjmp(buffer, value)` of Visual C++: unwinds the frames newer than
/// the one that called `setjmp`, running their cleanups, then continues
/// after the `setjmp` with `value` (1 for 0). The buffer is the one the
/// native `setjmp` filled: EBP, EBX, EDI, ESI, ESP, EIP, the chain head.
pub fn longjmp(a: *const u32) -> u64 {
    let (buf, value) = (arg(a, 0), arg(a, 1));
    let mut context = seh32::caller_context(a, 0);
    let mut record = Record32::new(STATUS_LONGJUMP, 0, context.0[Context32::EIP]);
    record.count = 1;
    record.info[0] = buf;
    seh32::unwind_to(read(buf + 24), &mut record, &mut context);
    let mut resume = Context32::new();
    let r = &mut resume.0;
    r[Context32::EBP] = read(buf);
    r[Context32::EBX] = read(buf + 4);
    r[Context32::EDI] = read(buf + 8);
    r[Context32::ESI] = read(buf + 12);
    r[Context32::ESP] = read(buf + 16);
    r[Context32::EIP] = read(buf + 20);
    r[Context32::EAX] = if value == 0 { 1 } else { value };
    win32::resume32(&resume)
}

/// `__uncaught_exceptions()`.
pub fn uncaught_exceptions(_a: *const u32) -> u64 {
    catches().uncaught.max(0) as u64
}

/// `__current_exception()`: where the record of the exception being
/// handled is (per thread, in the TEB).
pub fn current_exception(_a: *const u32) -> u64 {
    win32::current_exception_slot() as u64
}

fn terminate_with(why: &str) -> ! {
    let p = crate::process::get();
    p.console.finish();
    libfoddi::println!("winrun: {}: terminate called: {why}", p.name);
    crate::api::msvcrt::abort()
}
