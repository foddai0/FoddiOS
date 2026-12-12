//! C++ exceptions of Visual C++ programs: the exception support of
//! `vcruntime140.dll` (`_CxxThrowException`, `__CxxFrameHandler3`), written
//! from the publicly documented x64 exception model and the published
//! descriptions of the Visual C++ exception data (`FuncInfo`, try block
//! map, IP-to-state map, `ThrowInfo` and catchable types).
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

/// A function's `FuncInfo` (all addresses made absolute).
struct FuncInfo {
    max_state: i32,
    unwind_map: u64,
    try_count: u32,
    try_map: u64,
    ip_count: u32,
    ip_map: u64,
    flags: u32,
}

impl FuncInfo {
    fn read(base: u64, at: u64) -> Option<FuncInfo> {
        let magic = seh::read::<u32>(at) & 0x1fff_ffff;
        if !(FUNC_MAGIC_MIN..=FUNC_MAGIC_MAX).contains(&magic) {
            return None;
        }
        let rva = |off: u64| match seh::read::<u32>(at + off) {
            0 => 0,
            r => base + r as u64,
        };
        Some(FuncInfo {
            max_state: seh::read(at + 4),
            unwind_map: rva(8),
            try_count: seh::read(at + 12),
            try_map: rva(16),
            ip_count: seh::read(at + 20),
            ip_map: rva(24),
            flags: if magic >= 0x1993_0522 { seh::read(at + 36) } else { 0 },
        })
    }

    /// The state a state unwinds to (its enclosing scope), and the cleanup
    /// funclet that leaves it (0 if none).
    fn unwind_entry(&self, state: i32) -> (i32, u32) {
        let at = self.unwind_map + state as u64 * 8;
        (seh::read(at), seh::read(at + 4))
    }

    fn try_block(&self, i: u32) -> TryBlock {
        let at = self.try_map + i as u64 * 20;
        TryBlock {
            low: seh::read(at),
            high: seh::read(at + 4),
            catch_high: seh::read(at + 8),
            count: seh::read(at + 12),
            handlers: seh::read::<u32>(at + 16) as u64,
        }
    }

    /// The state at instruction `pc`: the last IP-to-state entry at or
    /// before it.
    fn ip_state(&self, base: u64, pc: u64) -> i32 {
        let rva = pc.wrapping_sub(base);
        let mut state = -1;
        for i in 0..self.ip_count as u64 {
            let ip = seh::read::<u32>(self.ip_map + i * 8) as u64;
            if ip > rva {
                break;
            }
            state = seh::read(self.ip_map + i * 8 + 4);
        }
        state
    }
}

#[derive(Clone, Copy)]
struct TryBlock {
    low: i32,
    high: i32,
    catch_high: i32,
    count: u32,
    /// Image offset of the handler array.
    handlers: u64,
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
    /// Where the funclet keeps the parent's frame, from its own frame.
    frame_offset: u32,
}

fn handler(base: u64, t: &TryBlock, i: u32) -> Handler {
    let at = base + t.handlers + i as u64 * 20;
    let type_rva = seh::read::<u32>(at + 4);
    Handler {
        adjectives: seh::read(at),
        type_desc: if type_rva == 0 { 0 } else { base + type_rva as u64 },
        catch_obj: seh::read(at + 8),
        funclet: base + seh::read::<u32>(at + 12) as u64,
        frame_offset: seh::read(at + 16),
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
    let state = |own: i32| catch_state(frame).unwrap_or(own);
    for i in 0..fi.try_count {
        let t = fi.try_block(i);
        for j in 0..t.count {
            let h = handler(base, &t, j);
            if h.funclet == begin {
                // A catch funclet: its states are those of the catch body,
                // inside the try block's enclosing scope.
                let limit = fi.unwind_entry(t.low).0;
                return Frame {
                    parent: seh::read(frame + h.frame_offset as u64),
                    state: state(fi.ip_state(base, dc.control_pc)),
                    owner: Some(t),
                    limit,
                };
            }
        }
    }
    Frame { parent: frame, state: state(fi.ip_state(base, dc.control_pc)), owner: None, limit: -1 }
}

/// Runs the cleanup funclets from state `from` down to state `to`.
fn unwind_states(fi: &FuncInfo, base: u64, parent: u64, from: i32, to: i32) {
    let mut state = from;
    for _ in 0..=fi.max_state {
        if state == to || state < 0 || state >= fi.max_state {
            break;
        }
        let (next, action) = fi.unwind_entry(state);
        state = next;
        if action != 0 {
            // SAFETY: a cleanup funclet of the program; it takes the parent
            // frame in RDX.
            let f: extern "win64" fn(u64, u64) =
                unsafe { core::mem::transmute(base + action as u64) };
            call_out(|| f(0, parent));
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
}

impl Catches {
    pub const NEW: Catches = Catches { list: [NO_CATCH; MAX_CATCHES], count: 0 };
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
/// of the catching frame while it runs, [5] the C++ exception record.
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
    // SAFETY: the catch funclet compiled into the program; it takes the
    // parent frame in RDX and returns the continuation address.
    let funclet: extern "win64" fn(u64, u64) -> u64 =
        unsafe { core::mem::transmute(entry.funclet) };
    let next = call_out(|| funclet(0, entry.parent));
    // The catch block ended normally: the exception object goes away,
    // unless `throw;` handed it to another catch that finished with it.
    let c = catches();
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
    info[4] = fi.unwind_entry(t.low).0 as i64 as u64;
    info[5] = record as u64;
    // The try block's own state: what the target frame unwinds to.
    info[6] = t.low as i64 as u64;
    let mut consolidate = ExceptionRecord::new(STATUS_UNWIND_CONSOLIDATE, NONCONTINUABLE, 7, info);
    consolidate.record = record as u64;
    consolidate.address = rec.address;
    seh::unwind(frame, dc.control_pc, &mut consolidate, 0, ctx, ctx)
}

// ---- The language handler --------------------------------------------------

/// The language handler of functions compiled with C++ exception handling
/// (the 2015-and-later data format). Its data is the image offset of the
/// function's `FuncInfo`.
pub extern "win64" fn __CxxFrameHandler3(
    record: *mut ExceptionRecord,
    frame: u64,
    ctx: *mut Context,
    dc: *mut DispatcherContext,
) -> u32 {
    // SAFETY: called by the dispatcher with valid structures.
    let (rec, dc) = unsafe { (&*record, &*dc) };
    let base = dc.image_base;
    let Some(fi) = FuncInfo::read(base, base + seh::read::<u32>(dc.handler_data) as u64) else {
        return CONTINUE_SEARCH;
    };
    let f = frame_state(&fi, base, dc, frame);
    if rec.flags & (UNWINDING | EXIT_UNWIND) != 0 {
        let ours = rec.code == STATUS_UNWIND_CONSOLIDATE
            && rec.count >= 7
            && rec.info[0] == call_catch as *const () as u64
            && rec.info[1] == frame;
        if rec.flags & TARGET_UNWIND != 0 && ours {
            // The catching frame: destroy what the try block built.
            unwind_states(&fi, base, f.parent, f.state, rec.info[6] as i32);
        } else {
            unwind_states(&fi, base, f.parent, f.state, f.limit);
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
    if cxx.is_none() && fi.flags & FI_EHS != 0 {
        return CONTINUE_SEARCH;
    }
    // Try blocks around the current state, innermost (smallest) first; in a
    // catch funclet only those inside its catch block.
    let mut order = [0u32; 64];
    let mut n = 0;
    for i in 0..fi.try_count {
        let t = fi.try_block(i);
        if f.state < t.low || f.state > t.high {
            continue;
        }
        if let Some(o) = f.owner
            && (t.low <= o.high || t.high > o.catch_high)
        {
            continue;
        }
        if n < order.len() {
            order[n] = i;
            n += 1;
        }
    }
    let order = &mut order[..n];
    order.sort_unstable_by_key(|&i| {
        let t = fi.try_block(i);
        t.high - t.low
    });
    for &i in order.iter() {
        let t = fi.try_block(i);
        for j in 0..t.count {
            let h = handler(base, &t, j);
            let ct = match &cxx {
                Some(thrown) => find_match(&h, thrown),
                // A structured exception: only `catch (...)` under /EHa.
                None => (h.type_desc == 0).then_some(0),
            };
            if let Some(ct) = ct {
                catch_it(record, frame, ctx, dc, &fi, &f, &t, &h, ct);
            }
        }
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
        let p = crate::process::get();
        let base = if seh::in_image(info) { p.image_base } else { 0 };
        Thrown { object, info, base }
    };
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
extern "win64" fn _purecall() -> ! {
    terminate_with("pure virtual function call")
}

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
        b"_CxxThrowException" => _CxxThrowException as *const () as usize,
        b"__std_terminate" | b"?terminate@@YAXXZ" => __std_terminate as *const () as usize,
        b"_purecall" => _purecall as *const () as usize,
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
