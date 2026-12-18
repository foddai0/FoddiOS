//! The optimization service (`optimd`, ADR-0048): its rules and the
//! protocol Settings uses to read and change them.
//!
//! | Label | Request | Reply |
//! |-------|---------|-------|
//! | 1 `OPT_STATUS` | – | `data[0]` the rules ([`Rules::pack`]), `data[1]` last run (Unix ms, 0 never), `data[2]` actions run in the last run, `data[3]` proposals, `data[4]` findings, `data[5]` 1 while a run is going on |
//! | 2 `OPT_SET_RULES` | `data[0]` the rules | – (saved in `FoddiOS/optimization.conf`) |
//! | 3 `OPT_RUN_NOW` | – | – (the run starts after the reply) |
//!
//! The last report, with Claude's summary, the actions and the proposals,
//! is in `FoddiOS/optimization-report.txt`; every action is appended to
//! `FoddiOS/optimization.log`.

use crate::ipc::{self, Handle, Message};

pub const OPT_STATUS: u64 = 1;
pub const OPT_SET_RULES: u64 = 2;
pub const OPT_RUN_NOW: u64 = 3;

pub const REPORT_PATH: &str = "FoddiOS/optimization-report.txt";
pub const LOG_PATH: &str = "FoddiOS/optimization.log";
pub const CONF_PATH: &str = "FoddiOS/optimization.conf";

/// What the user allows the optimization to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rules {
    /// Runs on its schedule.
    pub enabled: bool,
    /// Runs the allowed actions; otherwise only records proposals.
    pub automatic: bool,
    /// TRIM of SSD and NVMe volumes is allowed.
    pub trim: bool,
    /// Defragmentation of hard disk volumes is allowed.
    pub defrag: bool,
    /// Asks Claude (with a key); otherwise the built-in rules decide.
    pub claude: bool,
    /// Local hour of the run (0-23).
    pub hour: u8,
    /// Days between runs (1, 3, 7...).
    pub every_days: u8,
    /// Fragmentation (percent) from which the built-in rules defragment.
    pub threshold: u8,
}

impl Rules {
    /// Out of the box: on, built-in rules, suggestions only. Nothing is
    /// sent to Anthropic and nothing runs until the user chooses so in
    /// Settings > Optimization.
    pub const DEFAULT: Rules = Rules {
        enabled: true,
        automatic: false,
        trim: true,
        defrag: true,
        claude: false,
        hour: 3,
        every_days: 1,
        threshold: 10,
    };

    pub fn pack(&self) -> u64 {
        self.enabled as u64
            | (self.automatic as u64) << 1
            | (self.trim as u64) << 2
            | (self.defrag as u64) << 3
            | (self.claude as u64) << 4
            | (self.hour as u64) << 8
            | (self.every_days as u64) << 16
            | (self.threshold as u64) << 24
    }

    pub fn unpack(v: u64) -> Rules {
        Rules {
            enabled: v & 1 != 0,
            automatic: v & 2 != 0,
            trim: v & 4 != 0,
            defrag: v & 8 != 0,
            claude: v & 16 != 0,
            hour: ((v >> 8) as u8).min(23),
            every_days: ((v >> 16) as u8).max(1),
            threshold: ((v >> 24) as u8).min(100),
        }
    }
}

/// The state [`OPT_STATUS`] reports.
#[derive(Clone, Copy, Debug)]
pub struct Status {
    pub rules: Rules,
    pub last_run: u64,
    pub actions: u64,
    pub proposals: u64,
    pub findings: u64,
    pub running: bool,
}

/// A client of `optimd`.
pub struct Optimizer(pub Handle);

impl Optimizer {
    fn call(&self, mut msg: Message) -> Result<Message, i64> {
        ipc::call(self.0, &mut msg)?;
        crate::fs::check(&msg)?;
        Ok(msg)
    }

    pub fn status(&self) -> Result<Status, i64> {
        let r = self.call(Message::new(OPT_STATUS))?;
        Ok(Status {
            rules: Rules::unpack(r.data[0]),
            last_run: r.data[1],
            actions: r.data[2],
            proposals: r.data[3],
            findings: r.data[4],
            running: r.data[5] != 0,
        })
    }

    pub fn set_rules(&self, rules: Rules) -> Result<(), i64> {
        let mut msg = Message::new(OPT_SET_RULES);
        msg.data[0] = rules.pack();
        self.call(msg).map(|_| ())
    }

    pub fn run_now(&self) -> Result<(), i64> {
        self.call(Message::new(OPT_RUN_NOW)).map(|_| ())
    }
}
