//! What the AI work costs (ADR-0064): the usage ledger, the budget of the
//! system's own work, and the agents configuration.
//!
//! Every request claude-d sends is recorded here with the tokens the API
//! reported, under the feature that asked for it. The ledger is saved in
//! `FoddiOS/ai-usage.txt` after each request; the caps live in
//! `FoddiOS/agents.conf`. Before the system starts work of its own (a
//! diagnosis, an optimization), `allowed` says whether the budget still
//! has room. Neither file ever holds a key, and no key is logged.

use core::fmt::Write;
use foddi_agents::budget::{self, Caps, Verdict};
use foddi_agents::pricing::{self, Rates};
use foddi_agents::route::{Agent, Config, PER_TASK, Task};
use foddi_agents::usage::{Feature, Ledger, Usage};

use foddi_agents::{Out, Provider, write_money};
use foddi_locale::time;
use libfoddi::fs::Mount;
use libfoddi::println;
use libfoddi::syscall::{self, ENODEV, ENOENT};

use crate::{BODY, ensure_dir};

pub const LEDGER_PATH: &str = "FoddiOS/ai-usage.txt";
/// Which cap stopped the system's AI work last, and since which day.
pub const STOP_PATH: &str = "FoddiOS/ai-budget-stop";
pub const CONFIG_PATH: &str = "FoddiOS/agents.conf";

static mut LEDGER: Ledger = Ledger::new();
static mut CONFIG: Option<Config> = None;

fn ledger() -> &'static mut Ledger {
    // SAFETY: one thread; each caller uses the reference for one call.
    unsafe { &mut *core::ptr::addr_of_mut!(LEDGER) }
}

fn config() -> &'static mut Config {
    // SAFETY: one thread; each caller uses the reference for one call.
    let slot = unsafe { &mut *core::ptr::addr_of_mut!(CONFIG) };
    slot.get_or_insert_with(Config::new)
}

/// Today and the first day of this month, as days since 1970 in local time.
pub fn today() -> (u32, u32) {
    let t = time::local(syscall::time_zone(), syscall::time_now_ms());
    let day = foddi_events::day_number(t.year as u32, t.month, t.day);
    let first = foddi_events::day_number(t.year as u32, t.month, 1);
    (day.max(0) as u32, first.max(0) as u32)
}

/// Reads a whole file into `out`; the length read (0 when it is missing).
pub fn read_file(disk: &mut Mount, path: &str, out: &mut [u8]) -> usize {
    let Ok(f) = disk.open(path) else { return 0 };
    let mut n = 0;
    while n < out.len() {
        match disk.read(&f, n as u64, &mut out[n..]) {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
    }
    disk.close(f);
    n
}

/// Loads the ledger and the configuration at start.
pub fn load(disk: &mut Mount) {
    // SAFETY: one thread; no request is being built yet, BODY is free.
    let scratch = unsafe { &mut *core::ptr::addr_of_mut!(BODY) };
    let n = read_file(disk, CONFIG_PATH, &mut scratch[..4096]);
    *config() = Config::parse(core::str::from_utf8(&scratch[..n]).unwrap_or(""));
    if config().claude_in_slot_0() {
        println!("claude-d: agents.conf put another service in Claude's place: Claude is back");
    }
    let (day, _) = today();
    let n = read_file(disk, LEDGER_PATH, &mut scratch[..]);
    // A file cut in the middle of a line still gives its whole lines.
    let text = match core::str::from_utf8(&scratch[..n]) {
        Ok(t) => t,
        Err(e) => core::str::from_utf8(&scratch[..e.valid_up_to()]).unwrap_or(""),
    };
    ledger().load(text, day);
    let caps = caps();
    let mut line = [0u8; 96];
    let mut out = Out::new(&mut line);
    for (cap, unit) in [(caps.daily, " a day, "), (caps.monthly, " a month")] {
        let _ = if cap == 0 { out.write_str("no limit") } else { write_money(&mut out, cap) };
        let _ = out.write_str(unit);
    }
    let n = out.len;
    println!(
        "claude-d: budget of the system's AI work: {}, {} row(s) of usage loaded",
        core::str::from_utf8(&line[..n]).unwrap_or("?"),
        ledger().rows().count()
    );
}

pub fn caps() -> Caps {
    config().caps
}

/// Changes the caps and saves the configuration.
pub fn set_caps(disk: &mut Mount, caps: Caps) -> Result<(), i64> {
    config().caps = Caps { daily: caps.daily.min(Caps::MAX), monthly: caps.monthly.min(Caps::MAX) };
    let mut text = [0u8; 2048];
    let n = config().write(&mut text).ok_or(syscall::EINVAL)?;
    match ensure_dir(disk).and_then(|()| disk.save(CONFIG_PATH, &text[..n])) {
        // Without a disk the caps hold until the next start.
        Ok(()) | Err(ENODEV) => Ok(()),
        Err(e) => Err(e),
    }
}

/// The providers and the routes as text, in the form of
/// `FoddiOS/agents.conf`, for Settings.
pub fn write_agents(out: &mut [u8]) -> usize {
    config().write(out).unwrap_or(0)
}

/// Takes the providers and the routes Settings sent and saves them; the
/// caps stay as they are. Slot 0 stays Claude through the Anthropic API,
/// and only that slot may be of that kind (its key is the Claude key).
/// Returns the slots whose key must be forgotten (bit `n` for slot `n`).
pub fn set_agents(disk: &mut Mount, text: &str) -> Result<u8, i64> {
    let mut new = Config::parse(text);
    new.caps = config().caps;
    for (slot, agent) in new.agents.iter().enumerate() {
        let anthropic = agent.is_some_and(|a| a.kind == Provider::Anthropic);
        if anthropic != (slot == 0) {
            return Err(syscall::EINVAL);
        }
    }
    let forget = config().keys_to_forget(&new);
    let mut out = [0u8; 2048];
    let n = new.write(&mut out).ok_or(syscall::EINVAL)?;
    match ensure_dir(disk).and_then(|()| disk.save(CONFIG_PATH, &out[..n])) {
        // Without a disk the agents hold until the next start.
        Ok(()) | Err(ENODEV) => {}
        Err(e) => return Err(e),
    }
    *config() = new;
    Ok(forget)
}

/// The agent in a slot.
pub fn agent(slot: usize) -> Option<Agent> {
    config().agents.get(slot).copied().flatten()
}

/// Whether the system may start AI work of its own now.
pub fn verdict() -> Verdict {
    let (day, first) = today();
    budget::check(ledger(), day, first, &caps())
}

/// Like `verdict`, logging why not when the budget is used up, and
/// leaving word for the shell, which tells the user once (its
/// notification centre reads [`STOP_PATH`] every minute).
pub fn allowed(disk: &mut Mount, what: &str) -> bool {
    let v = verdict();
    let (day, first) = today();
    let (word, since) = match v {
        Verdict::Allowed => return true,
        Verdict::DailyCap => ("today", day),
        Verdict::MonthlyCap => ("this month", first),
    };
    println!("claude-d: the AI budget for {word} is used up: {what} is not sent");
    let mut line = [0u8; 48];
    let mut out = Out::new(&mut line);
    let kind = if v == Verdict::DailyCap { "daily" } else { "monthly" };
    let _ = writeln!(out, "stopped={kind} since={since}");
    let n = out.len;
    let mut old = [0u8; 48];
    let len = read_file(disk, STOP_PATH, &mut old);
    if old[..len] != line[..n] {
        let _ = ensure_dir(disk).and_then(|()| disk.save(STOP_PATH, &line[..n]));
    }
    false
}

/// Whether the weekly security review is on.
pub fn review_on() -> bool {
    config().review
}

/// The agents of a task, in the user's order of preference: the slot of
/// each in the configuration and the agent.
pub fn agents_for(task: Task) -> [Option<(usize, Agent)>; PER_TASK] {
    let mut out = [None; PER_TASK];
    for (i, (slot, agent)) in config().agents_for(task).take(PER_TASK).enumerate() {
        out[i] = Some((slot, *agent));
    }
    out
}

/// Records the tokens of one request to Claude and saves the ledger.
pub fn record(disk: &mut Mount, feature: Feature, model: &str, u: foddi_claude::Usage) {
    let usage = from_claude(u);
    let (cost, known) = pricing::cost(Provider::Anthropic, model, &usage);
    save_usage(disk, feature, Provider::Anthropic, model, &usage, cost, known);
}

/// Records the tokens of one request to one of the user's other agents,
/// at the price the user gave for it if there is one, and saves the
/// ledger.
pub fn record_for(disk: &mut Mount, feature: Feature, agent: &Agent, usage: &Usage) {
    let model = agent.model.as_str();
    let (cost, known) = match agent.price {
        Some((input, output)) if agent.kind != Provider::Local => {
            (pricing::cost_at(&Rates::own(input, output), usage), true)
        }
        _ => pricing::cost(agent.kind, model, usage),
    };
    save_usage(disk, feature, agent.kind, model, usage, cost, known);
}

/// Records a request sent to Claude as a batch, at half the price.
pub fn record_batch(disk: &mut Mount, feature: Feature, model: &str, u: foddi_claude::Usage) {
    let usage = from_claude(u);
    let (cost, known) = pricing::cost(Provider::Anthropic, model, &usage);
    save_usage(disk, feature, Provider::Anthropic, model, &usage, cost.div_ceil(2), known);
}

fn from_claude(u: foddi_claude::Usage) -> Usage {
    Usage { input: u.input, cache_write: u.cache_write, cache_read: u.cache_read, output: u.output }
}

/// Adds a request to the ledger and saves it.
fn save_usage(
    disk: &mut Mount,
    feature: Feature,
    provider: Provider,
    model: &str,
    usage: &Usage,
    cost: u64,
    known: bool,
) {
    if usage.total() == 0 {
        return;
    }
    let (day, _) = today();
    ledger().add(day, feature, provider, model, usage, cost, known);
    let mut money = [0u8; 24];
    let mut out = Out::new(&mut money);
    let _ = write_money(&mut out, cost);
    let n = out.len;
    println!(
        "claude-d: usage {} {model}: {} input ({} cached, {} written to the cache), {} output, about {}",
        feature.word(),
        usage.prompt(),
        usage.cache_read,
        usage.cache_write,
        usage.output,
        core::str::from_utf8(&money[..n]).unwrap_or("?")
    );
    // SAFETY: one thread; the request was sent and its answer read, so
    // BODY is free until the next request is built.
    let scratch = unsafe { &mut *core::ptr::addr_of_mut!(BODY) };
    let Some(n) = ledger().write(scratch) else { return };
    match ensure_dir(disk).and_then(|()| disk.save(LEDGER_PATH, &scratch[..n])) {
        Ok(()) | Err(ENODEV) => {}
        Err(ENOENT) => {}
        Err(e) => println!("claude-d: cannot save the usage ledger: error {e}"),
    }
}

/// Writes the ledger as text into a client's buffer; its length.
pub fn write_ledger(out: &mut [u8]) -> usize {
    ledger().write(out).unwrap_or(0)
}
