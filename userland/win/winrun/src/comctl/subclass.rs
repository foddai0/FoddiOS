//! Window subclassing the COMCTL32 way: `SetWindowSubclass`,
//! `GetWindowSubclass`, `RemoveWindowSubclass` and `DefSubclassProc`.
//!
//! A subclassed window's procedure becomes `subclassed`, which calls the
//! newest subclass procedure; each one passes a message on with
//! `DefSubclassProc`, which calls the next older one and, at the end,
//! the window's own procedure. Which level a `DefSubclassProc` call
//! belongs to is kept on a stack of the calls in progress. The
//! subclasses go away by themselves when the window gets
//! `WM_NCDESTROY`.

use super::Global;
use crate::threads;
use crate::user::{self, wm};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

type SubclassProc = extern "win64" fn(u64, u32, u64, u64, u64, u64) -> i64;

#[derive(Clone, Copy, PartialEq)]
struct Entry {
    proc_: u64,
    id: u64,
    data: u64,
}

struct Chain {
    /// The window procedure before the first subclass.
    original: u64,
    /// Oldest first; removed entries have `proc_ == 0` while calls are in
    /// progress.
    entries: Vec<Entry>,
}

struct State {
    chains: BTreeMap<u64, Chain>,
    /// The calls in progress: window and the level being called.
    calls: Vec<(u64, usize)>,
}

static STATE: Global<State> = Global::new(State { chains: BTreeMap::new(), calls: Vec::new() });

fn entry_thunk() -> Option<u64> {
    threads::thunk(subclassed as *const () as u64)
}

/// `SetWindowSubclass`.
pub fn set(h: u64, proc_: u64, id: u64, data: u64) -> bool {
    if proc_ == 0 {
        return false;
    }
    let Some(w) = user::window(h) else { return false };
    let Some(entry) = entry_thunk() else { return false };
    let s = STATE.get();
    let chain = s.chains.entry(h).or_insert_with(|| {
        let original = core::mem::replace(&mut w.wndproc, entry);
        Chain { original, entries: Vec::new() }
    });
    if let Some(e) = chain.entries.iter_mut().find(|e| e.proc_ == proc_ && e.id == id) {
        e.data = data;
    } else {
        chain.entries.push(Entry { proc_, id, data });
    }
    true
}

/// `GetWindowSubclass`: the reference data of a subclass.
pub fn get(h: u64, proc_: u64, id: u64) -> Option<u64> {
    let chain = STATE.get().chains.get(&h)?;
    chain.entries.iter().find(|e| e.proc_ == proc_ && e.proc_ != 0 && e.id == id).map(|e| e.data)
}

/// `RemoveWindowSubclass`.
pub fn remove(h: u64, proc_: u64, id: u64) -> bool {
    let s = STATE.get();
    let busy = s.calls.iter().any(|c| c.0 == h);
    let Some(chain) = s.chains.get_mut(&h) else { return false };
    let Some(i) = chain.entries.iter().position(|e| e.proc_ == proc_ && e.proc_ != 0 && e.id == id)
    else {
        return false;
    };
    if busy {
        chain.entries[i].proc_ = 0;
    } else {
        chain.entries.remove(i);
    }
    tidy(h);
    true
}

/// Restores the window's own procedure once no subclass is left.
fn tidy(h: u64) {
    let s = STATE.get();
    if s.calls.iter().any(|c| c.0 == h) {
        return;
    }
    let Some(chain) = s.chains.get_mut(&h) else { return };
    chain.entries.retain(|e| e.proc_ != 0);
    if chain.entries.is_empty() {
        let original = chain.original;
        s.chains.remove(&h);
        if let Some(w) = user::window(h)
            && Some(w.wndproc) == entry_thunk()
        {
            w.wndproc = original;
        }
    }
}

/// Calls the newest live subclass below `level` (exclusive), or the
/// window's own procedure.
fn call_below(h: u64, level: usize, msg: u32, wparam: u64, lparam: u64) -> i64 {
    let s = STATE.get();
    let Some(chain) = s.chains.get(&h) else {
        let proc_ = user::window(h).map_or(0, |w| w.wndproc);
        if Some(proc_) == entry_thunk() {
            return 0;
        }
        return user::call_proc(proc_, h, msg, wparam, lparam);
    };
    let found = chain.entries[..level.min(chain.entries.len())]
        .iter()
        .enumerate()
        .rev()
        .find(|(_, e)| e.proc_ != 0)
        .map(|(i, e)| (i, *e));
    let original = chain.original;
    match found {
        Some((i, e)) => {
            s.calls.push((h, i));
            // SAFETY: a SUBCLASSPROC the program (or winrun, through a
            // thunk) registered with SetWindowSubclass.
            let f: SubclassProc = unsafe { core::mem::transmute(e.proc_) };
            let r = threads::call_out(|| f(h, msg, wparam, lparam, e.id, e.data));
            let s = STATE.get();
            if let Some(at) = s.calls.iter().rposition(|c| *c == (h, i)) {
                s.calls.remove(at);
            }
            r
        }
        None => user::call_proc(original, h, msg, wparam, lparam),
    }
}

/// The window procedure of every subclassed window.
extern "win64" fn subclassed(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    let r = call_below(h, usize::MAX, msg, wparam, lparam);
    if msg == wm::NCDESTROY {
        let s = STATE.get();
        if let Some(chain) = s.chains.get_mut(&h) {
            for e in &mut chain.entries {
                e.proc_ = 0;
            }
        }
        tidy(h);
    }
    r
}

/// `DefSubclassProc`: the next older subclass, or the window's own
/// procedure.
pub fn def(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    let level = STATE.get().calls.iter().rev().find(|c| c.0 == h).map_or(usize::MAX, |c| c.1);
    if level == usize::MAX {
        // Not called from a subclass procedure: the window's own one.
        let original = STATE.get().chains.get(&h).map(|c| c.original);
        return match original {
            Some(p) => user::call_proc(p, h, msg, wparam, lparam),
            None => {
                user::call_proc(user::window(h).map_or(0, |w| w.wndproc), h, msg, wparam, lparam)
            }
        };
    }
    call_below(h, level, msg, wparam, lparam)
}
