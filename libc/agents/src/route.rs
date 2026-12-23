//! Providers and the tasks assigned to them: `FoddiOS/agents.conf`.
//!
//! The user chooses which AI services FoddiOS may use (Claude through the
//! Anthropic API, models that run on this computer, any service with an
//! OpenAI-compatible API such as OpenAI or Moonshot's Kimi), and which of
//! them does which task. A task may name several agents: the first one
//! that is ready does the work, the next ones stand in when it is not.
//!
//! The file is text, one setting per line. It never holds a key: keys are
//! kept by the agents service, apart, and are never shown again.
//!
//! ```text
//! budget daily=250000000 monthly=3000000000
//! provider 0 kind=anthropic name=Claude model=claude-opus-5-5
//! provider 1 kind=custom name=Kimi model=kimi-k3 host=api.moonshot.ai path=/v1
//! route chat 0
//! route security 1 0
//! ```
//!
//! `review weekly` turns the weekly security review on; `price=IN/OUT`
//! on a provider is the user's own price for it.

use core::fmt::Write;

use crate::budget::Caps;
use crate::pricing::Provider;
use crate::{Name, number};

/// Providers the user can configure.
pub const PROVIDERS: usize = 8;
/// Agents one task can name.
pub const PER_TASK: usize = 4;

/// What the system asks an agent to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Task {
    /// The assistant the user talks to.
    Chat = 0,
    /// Analysis of the system: explaining incidents and the health report.
    Analysis = 1,
    Security = 2,
    /// Self-healing: working out a repair.
    Repair = 3,
    /// Storage optimization.
    Optimization = 4,
}

impl Task {
    pub const ALL: [Task; 5] =
        [Task::Chat, Task::Analysis, Task::Security, Task::Repair, Task::Optimization];

    pub const fn word(self) -> &'static str {
        match self {
            Task::Chat => "chat",
            Task::Analysis => "analysis",
            Task::Security => "security",
            Task::Repair => "repair",
            Task::Optimization => "optimization",
        }
    }

    pub fn from_word(w: &str) -> Option<Task> {
        Task::ALL.into_iter().find(|t| t.word() == w)
    }
}

/// One configured provider.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Agent {
    pub kind: Provider,
    /// The name the user gave it.
    pub name: Name<24>,
    /// The model it uses; empty for the provider's default per task.
    pub model: Name<40>,
    /// Host of an OpenAI-compatible API; empty for the provider's own.
    pub host: Name<64>,
    /// Path before `/chat/completions`, such as `/v1`.
    pub path: Name<32>,
    /// What the user says the service costs, for a model that is not in
    /// the price list: input and output, in millionths of a dollar per
    /// million tokens.
    pub price: Option<(u32, u32)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Config {
    pub caps: Caps,
    /// The weekly security review is on (it starts off: it costs money).
    pub review: bool,
    pub agents: [Option<Agent>; PROVIDERS],
    /// For each task, the agents (slots of `agents`) in order of preference.
    routes: [[u8; PER_TASK]; Task::ALL.len()],
}

const NONE: u8 = 0xff;

impl Default for Config {
    fn default() -> Self {
        Self::new()
    }
}

impl Config {
    /// The configuration of a new installation: Claude through the
    /// Anthropic API in slot 0, doing every task, with the default caps.
    pub fn new() -> Config {
        let mut agents = [None; PROVIDERS];
        agents[0] = Some(Agent {
            kind: Provider::Anthropic,
            name: Name::new("Claude").unwrap_or(Name::empty()),
            model: Name::empty(),
            host: Name::empty(),
            path: Name::empty(),
            price: None,
        });
        Config {
            caps: Caps::DEFAULT,
            review: false,
            agents,
            routes: [[0, NONE, NONE, NONE]; Task::ALL.len()],
        }
    }

    /// The agents of a task, in order of preference: (slot, agent).
    pub fn agents_for(&self, task: Task) -> impl Iterator<Item = (usize, &Agent)> {
        self.routes[task as usize]
            .iter()
            .filter(|&&s| s != NONE)
            .filter_map(|&s| Some((s as usize, self.agents.get(s as usize)?.as_ref()?)))
    }

    /// Assigns a task to the given slots, in order. Slots without an
    /// agent and repeats are left out; at most [`PER_TASK`] are kept.
    pub fn set_route(&mut self, task: Task, slots: &[usize]) {
        let mut route = [NONE; PER_TASK];
        let mut n = 0;
        for &s in slots {
            let known = self.agents.get(s).is_some_and(|a| a.is_some());
            if known && n < PER_TASK && !route[..n].contains(&(s as u8)) {
                route[n] = s as u8;
                n += 1;
            }
        }
        self.routes[task as usize] = route;
    }

    /// Removes an agent and every route to it.
    pub fn remove(&mut self, slot: usize) {
        if slot >= PROVIDERS {
            return;
        }
        self.agents[slot] = None;
        for task in Task::ALL {
            let keep: [usize; PER_TASK] = {
                let mut k = [usize::MAX; PER_TASK];
                for (i, (s, _)) in self.agents_for(task).enumerate() {
                    k[i] = s;
                }
                k
            };
            self.set_route(task, &keep);
        }
    }

    /// Claude in slot 0 and only there, whatever the file says: the key
    /// saved for that slot is the Claude key, and Mail's questions go to
    /// it because the user was told that they go to Claude. Returns true
    /// if something had to change.
    pub fn claude_in_slot_0(&mut self) -> bool {
        let mut changed = false;
        for slot in 1..PROVIDERS {
            if self.agents[slot].is_some_and(|a| a.kind == Provider::Anthropic) {
                self.remove(slot);
                changed = true;
            }
        }
        if self.agents[0].is_none_or(|a| a.kind != Provider::Anthropic) {
            self.agents[0] = Config::new().agents[0];
            changed = true;
        }
        changed
    }

    /// The slots whose saved key must be forgotten when `new` replaces
    /// this configuration (bit `n` for slot `n`): the agent is gone, or it
    /// now names another service. A key is for one service only: it must
    /// never follow the slot to a different host.
    pub fn keys_to_forget(&self, new: &Config) -> u8 {
        let mut mask = 0;
        for slot in 0..PROVIDERS {
            let Some(old) = &self.agents[slot] else { continue };
            let same = new.agents[slot]
                .as_ref()
                .is_some_and(|n| n.kind == old.kind && n.host == old.host && n.path == old.path);
            if !same {
                mask |= 1 << slot;
            }
        }
        mask
    }

    pub fn write(&self, out: &mut [u8]) -> Option<usize> {
        let mut w = crate::Out::new(out);
        let _ = writeln!(w, "budget daily={} monthly={}", self.caps.daily, self.caps.monthly);
        if self.review {
            let _ = writeln!(w, "review weekly");
        }
        for (i, a) in self.agents.iter().enumerate() {
            let Some(a) = a else { continue };
            let _ = write!(w, "provider {i} kind={} name={}", a.kind.word(), a.name.as_str());
            for (key, value) in
                [("model", a.model.as_str()), ("host", a.host.as_str()), ("path", a.path.as_str())]
            {
                if !value.is_empty() {
                    let _ = write!(w, " {key}={value}");
                }
            }
            if let Some((input, output)) = a.price {
                let _ = write!(w, " price={input}/{output}");
            }
            let _ = writeln!(w);
        }
        for task in Task::ALL {
            let _ = write!(w, "route {}", task.word());
            for (slot, _) in self.agents_for(task) {
                let _ = write!(w, " {slot}");
            }
            let _ = writeln!(w);
        }
        (!w.overflow).then_some(w.len)
    }

    /// Reads the text form. Lines that do not parse are skipped; what the
    /// file does not say keeps its default.
    pub fn parse(text: &str) -> Config {
        let mut c = Config::new();
        let mut routes: [Option<[usize; PER_TASK]>; Task::ALL.len()] = [None; Task::ALL.len()];
        for line in text.lines() {
            let mut words = line.split_ascii_whitespace();
            match words.next() {
                Some("budget") => {
                    for w in words {
                        match w.split_once('=') {
                            Some(("daily", v)) => {
                                c.caps.daily = number(v).unwrap_or(c.caps.daily).min(Caps::MAX)
                            }
                            Some(("monthly", v)) => {
                                c.caps.monthly = number(v).unwrap_or(c.caps.monthly).min(Caps::MAX)
                            }
                            _ => {}
                        }
                    }
                }
                Some("review") => c.review = words.next() == Some("weekly"),
                Some("provider") => {
                    let slot = words.next().and_then(number).map(|n| n as usize);
                    let Some(slot) = slot.filter(|&s| s < PROVIDERS) else { continue };
                    if let Some(a) = parse_agent(words) {
                        c.agents[slot] = Some(a);
                    }
                }
                Some("route") => {
                    let Some(task) = words.next().and_then(Task::from_word) else { continue };
                    let mut slots = [usize::MAX; PER_TASK];
                    for (i, w) in words.take(PER_TASK).enumerate() {
                        slots[i] = number(w).map_or(usize::MAX, |n| n as usize);
                    }
                    routes[task as usize] = Some(slots);
                }
                _ => {}
            }
        }
        // Routes last: they may name providers that come later in the file.
        for task in Task::ALL {
            if let Some(slots) = routes[task as usize] {
                c.set_route(task, &slots);
            }
        }
        c
    }
}

fn parse_agent<'a>(words: impl Iterator<Item = &'a str>) -> Option<Agent> {
    let mut a = Agent {
        kind: Provider::Custom,
        name: Name::empty(),
        model: Name::empty(),
        host: Name::empty(),
        path: Name::empty(),
        price: None,
    };
    let mut kind = None;
    for w in words {
        let (key, value) = w.split_once('=')?;
        match key {
            "kind" => kind = Some(Provider::from_word(value)?),
            "name" => a.name = Name::new(value)?,
            "model" => a.model = Name::new(value)?,
            "host" => a.host = host(value)?,
            "price" => {
                let (input, output) = value.split_once('/')?;
                let price = |v| number(v).and_then(|n| u32::try_from(n).ok());
                a.price = Some((price(input)?, price(output)?));
            }
            "path" => a.path = Name::new(value).filter(|_| value.starts_with('/'))?,
            _ => {}
        }
    }
    a.kind = kind?;
    (!a.name.is_empty()).then_some(a)
}

/// Reads a price typed as dollars (`2`, `0.15`, `2,50`) into millionths of
/// a dollar; at most $1,000.
pub fn dollars(text: &str) -> Option<u32> {
    let (whole, part) = text.split_once(['.', ',']).unwrap_or((text, "0"));
    if part.len() > 6 {
        return None;
    }
    let whole = number(whole).filter(|&w| w <= 1000)?;
    let scale = 10u64.pow(6 - part.len() as u32);
    u32::try_from(whole * 1_000_000 + number(part)? * scale).ok()
}

/// A host name: letters, digits, dots and hyphens only, so nothing typed
/// here can smuggle a path, a port or credentials into a request.
pub fn host(value: &str) -> Option<Name<64>> {
    let ok = !value.is_empty()
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && !value.starts_with(['.', '-'])
        && !value.ends_with(['.', '-']);
    if ok { Name::new(value) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "budget daily=100000000 monthly=2000000000\n\
        provider 0 kind=anthropic name=Claude model=claude-opus-5-5\n\
        provider 1 kind=custom name=Kimi model=kimi-k3 host=api.moonshot.ai path=/v1\n\
        provider 3 kind=local name=Qwen model=qwen2-0.5b\n\
        route chat 0\n\
        route analysis 0\n\
        route security 1 0\n\
        route repair 3 1 0\n\
        route optimization 0\n";

    #[test]
    fn slot_0_is_always_claude_and_alone() {
        let text = "provider 0 kind=openai name=X model=m\n\
                    provider 1 kind=anthropic name=Y\n\
                    provider 2 kind=local name=Z model=z\n\
                    route chat 1 2 0\n";
        let mut c = Config::parse(text);
        assert!(c.claude_in_slot_0());
        assert_eq!(c.agents[0], Config::new().agents[0]);
        assert_eq!(c.agents[1], None);
        assert_eq!(slots(&c, Task::Chat), [2, 0]);
        assert!(!c.claude_in_slot_0());
        assert!(!Config::new().claude_in_slot_0());
    }

    #[test]
    fn a_key_never_follows_its_slot_to_another_service() {
        let old = Config::parse(FILE);
        // Only the model changes: the key stays.
        let renamed = Config::parse(&FILE.replace("kimi-k3", "kimi-k4"));
        assert_eq!(old.keys_to_forget(&renamed), 0);
        // Another host, another path, another kind, or no agent: it goes.
        let moved = Config::parse(&FILE.replace("api.moonshot.ai", "example.org"));
        assert_eq!(old.keys_to_forget(&moved), 1 << 1);
        let path = Config::parse(&FILE.replace("path=/v1", "path=/v2"));
        assert_eq!(old.keys_to_forget(&path), 1 << 1);
        let kind = Config::parse(&FILE.replace("kind=local", "kind=custom"));
        assert_eq!(old.keys_to_forget(&kind), 1 << 3);
        let mut gone = old;
        gone.remove(1);
        assert_eq!(old.keys_to_forget(&gone), 1 << 1);
    }

    fn slots(c: &Config, t: Task) -> Vec<usize> {
        c.agents_for(t).map(|(s, _)| s).collect()
    }

    #[test]
    fn a_new_installation_uses_claude_for_everything() {
        let c = Config::new();
        for t in Task::ALL {
            let agents: Vec<_> = c.agents_for(t).collect();
            assert_eq!(agents.len(), 1);
            assert_eq!(agents[0].1.kind, Provider::Anthropic);
        }
        assert_eq!(c.caps, Caps::DEFAULT);
        assert_eq!(Config::parse(""), c);
    }

    #[test]
    fn round_trip() {
        let c = Config::parse(FILE);
        assert_eq!(c.caps, Caps { daily: 100_000_000, monthly: 2_000_000_000 });
        assert_eq!(slots(&c, Task::Security), [1, 0]);
        assert_eq!(slots(&c, Task::Repair), [3, 1, 0]);
        let kimi = c.agents[1].unwrap();
        assert_eq!(kimi.host.as_str(), "api.moonshot.ai");
        assert_eq!(kimi.path.as_str(), "/v1");
        let mut buf = [0u8; 1024];
        let n = c.write(&mut buf).unwrap();
        assert_eq!(core::str::from_utf8(&buf[..n]).unwrap(), FILE);
        assert!(c.write(&mut buf[..64]).is_none());
    }

    #[test]
    fn the_users_own_price_and_the_review() {
        let text = FILE.replace("path=/v1", "path=/v1 price=600000/2500000");
        let text = text.replace("monthly=2000000000\n", "monthly=2000000000\nreview weekly\n");
        let c = Config::parse(&text);
        assert_eq!(c.agents[1].unwrap().price, Some((600_000, 2_500_000)));
        assert!(c.review && !Config::parse(FILE).review);
        let mut buf = [0u8; 1024];
        let n = c.write(&mut buf).unwrap();
        assert_eq!(core::str::from_utf8(&buf[..n]).unwrap(), text);
        // A price does not change the service: the key stays.
        assert_eq!(Config::parse(FILE).keys_to_forget(&c), 0);

        assert_eq!(dollars("2"), Some(2_000_000));
        assert_eq!(dollars("0.15"), Some(150_000));
        assert_eq!(dollars("2,50"), Some(2_500_000));
        for bad in ["", ".", "1.", "-1", "1.2.3", "1e3", "0.1234567", "1001"] {
            assert_eq!(dollars(bad), None, "{bad}");
        }
    }

    #[test]
    fn bad_lines_and_unknown_slots_are_left_out() {
        let c = Config::parse(
            "provider 9 kind=openai name=TooFar\n\
             provider 1 kind=martian name=Nope\n\
             provider 2 kind=custom name=Evil host=evil.test/steal?x= model=m\n\
             provider 4 kind=openai name=OpenAI model=gpt-6-luna\n\
             route security 7 4 4 2 0\n\
             route nonsense 0\n\
             budget daily=abc monthly=5\n",
        );
        assert!(c.agents[1].is_none() && c.agents[2].is_none());
        assert_eq!(slots(&c, Task::Security), [4]);
        assert_eq!(c.caps, Caps { daily: Caps::DEFAULT.daily, monthly: 5 });
        assert!(host("api.openai.com").is_some());
        assert!(host("user:pw@host").is_none());
        assert!(host("-x.test").is_none());
    }

    #[test]
    fn removing_an_agent_removes_its_routes() {
        let mut c = Config::parse(FILE);
        c.remove(1);
        assert_eq!(slots(&c, Task::Security), [0]);
        assert_eq!(slots(&c, Task::Repair), [3, 0]);
        c.remove(0);
        assert!(slots(&c, Task::Chat).is_empty());
    }
}
