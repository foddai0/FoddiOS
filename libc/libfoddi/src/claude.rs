//! The protocol between programs and `claude-d`, the server that holds
//! the Claude API key and talks to the Claude API, and a client for
//! programs. See `docs/abi/claude.md`.
//!
//! As with filesystems, each client shares one buffer with the server
//! (`ATTACH`). Answers stream: `ASK` starts one, then each `NEXT` waits for
//! the next piece of it.

use crate::fs::BUF_SIZE;
use crate::ipc::{self, Handle, Message};
use crate::syscall::EINVAL;

/// Attach the shared buffer (`cap` = memory object).
pub const CLAUDE_ATTACH: u64 = 1;
/// Status. Reply: `data[0]` = 1 when a key is saved, `data[1]` = 1 when
/// the assistant has full control (fewer confirmations), `data[2]` = 1 when
/// an agent is ready for the storage optimization, `data[3]` = length of
/// the name, in the buffer, of the agent that would answer a question (0:
/// none is ready), `data[4]` = its kind (`foddi_agents::Provider`).
pub const CLAUDE_STATUS: u64 = 2;
/// Check the key in the buffer (`data[0]` bytes) with the API and save it.
/// Fails with `EACCES` when the API refuses it.
pub const CLAUDE_SET_KEY: u64 = 3;
/// Delete the saved key.
pub const CLAUDE_FORGET: u64 = 4;
/// Start an answer to the conversation in the buffer (`data[0]` bytes,
/// turns as: 1 byte role (0 user, 1 Claude), 4 bytes length little
/// endian, UTF-8 text). `data[1]` bit 0: allow web search. The first
/// ready agent of the chat, in the user's order, is asked (`ENOENT`: none
/// is ready). Reply: `data[0]` = length of its name
/// in the buffer, `data[1]` = its kind.
pub const CLAUDE_ASK: u64 = 5;
/// The badge of Mail's capability: its questions carry text from
/// strangers, so they get no tools, no web search and none of the user's
/// files, and it may do nothing but attach, look at the status and ask.
pub const BADGE_MAIL: u64 = 4;
/// Wait for the next piece of the answer. Reply: `data[0]` = kind
/// (`PIECE_*`), `data[1]` = text length in the buffer or stop code.
pub const CLAUDE_NEXT: u64 = 6;
/// Answers the confirmation of the last `PIECE_CONFIRM`: `data[0]` = 1 to
/// allow the action, 0 to refuse it.
pub const CLAUDE_CONFIRM: u64 = 7;
/// Turns full control on (`data[0]` = 1) or off. Only for Settings (the
/// client with badge 2; others get `EPERM`).
pub const CLAUDE_SET_FULL_CONTROL: u64 = 8;

/// Starts an optimization session (ADR-0048): the report is in the
/// buffer (`data[0]` length). Claude gets the disk maintenance tools,
/// whose calls come back as [`PIECE_TOOL`] for the client to run.
/// `EAGAIN` while another client's answer streams. The reply names the
/// agent, as for [`CLAUDE_ASK`].
pub const CLAUDE_OPTIMIZE: u64 = 9;
/// The result of the pending [`PIECE_TOOL`]: text in the buffer
/// (`data[0]` length), `data[1]` = 1 when it is an error.
pub const CLAUDE_TOOL_RESULT: u64 = 10;
/// The usage ledger (ADR-0064): the reply's buffer holds its text
/// (`foddi_agents::usage`, `data[0]` bytes); `data[1]` and `data[2]` are
/// the daily and monthly caps of the system's own AI work in
/// nano-dollars (0: no cap), `data[3]` is 0 while that work may go on, 1
/// when today's cap stopped it, 2 when the month's did, `data[4]` is
/// today and `data[5]` the first day of this month (days since 1970,
/// local time).
pub const CLAUDE_USAGE: u64 = 11;
/// Sets the caps: `data[0]` daily, `data[1]` monthly, in nano-dollars.
/// Only for Settings (`EPERM` for others).
pub const CLAUDE_SET_BUDGET: u64 = 12;
/// The providers and the task routes as text in the buffer (`data[0]`
/// bytes, the form of `FoddiOS/agents.conf`); bit `n` of `data[1]` is set
/// when the agent in slot `n` has a key saved.
pub const CLAUDE_AGENTS: u64 = 13;
/// Replaces the providers and the routes with the text in the buffer
/// (`data[0]` bytes); the caps stay. Slot 0 must stay the Anthropic one
/// and no other slot may be of that kind (`EINVAL`). The key of a slot
/// that is removed or now names another service is forgotten. Only for
/// Settings (`EPERM` for others).
pub const CLAUDE_SET_AGENTS: u64 = 14;
/// Saves the key in the buffer (`data[1]` bytes) for the agent in slot
/// `data[0]` (1 or more), or removes it when `data[1]` is 0. The reply's
/// `data[0]` is 1 when it could not be saved (no disk) and lasts until
/// the next start. Only for Settings (`EPERM` for others).
pub const CLAUDE_SET_AGENT_KEY: u64 = 15;

/// Other AI programs (MCP, ADR-0101). For Settings (`EPERM` for others):
/// the switch and the programs as text in the buffer (`data[0]` bytes,
/// the form of `FoddiOS/mcp.conf` without the hashes).
pub const CLAUDE_MCP_CLIENTS: u64 = 32;
/// Settings: serves the allowed programs (`data[0]` = 1) or nobody (0).
pub const CLAUDE_MCP_SWITCH: u64 = 33;
/// Settings: allows the program named in the buffer (`data[0]` bytes) to
/// do `data[1]` (`foddi_mcp::clients::Allow`). Reply: its token in the
/// buffer (`data[0]` bytes), which is not kept and cannot be shown again.
/// `EEXIST` when the name is taken, the list full or the name not valid.
pub const CLAUDE_MCP_ADD: u64 = 34;
/// Settings: program `data[0]` is no longer allowed.
pub const CLAUDE_MCP_REMOVE: u64 = 35;
/// For `mcpd` (badge [`BADGE_MCP`], `EPERM` for others): whether the
/// switch is on (reply `data[0]`).
pub const CLAUDE_MCP_STATE: u64 = 36;
/// `mcpd`: the tools of the program that holds the token in the buffer
/// (`data[0]` bytes), as the JSON array of `tools/list`. `EACCES`: no
/// program holds it.
pub const CLAUDE_MCP_TOOLS: u64 = 37;
/// `mcpd`: calls a tool. The buffer holds the token, the tool's name and
/// its JSON input one after the other (`data[0..3]`: their lengths).
/// Reply: `data[0]` = `MCP_*`; `data[1]` = length of the text in the
/// buffer, or the ticket for [`CLAUDE_MCP_RESULT`]. `EACCES` as above,
/// `EPERM` when the program may not use the tool.
pub const CLAUDE_MCP_CALL: u64 = 38;
/// `mcpd`: what became of the call with ticket `data[0]`; reply as above.
pub const CLAUDE_MCP_RESULT: u64 = 39;
/// `mcpd`: the program went away: call `data[0]` is not to run.
pub const CLAUDE_MCP_CANCEL: u64 = 40;

/// The tool ran.
pub const MCP_DONE: u64 = 0;
/// It failed or was not allowed: the text says why.
pub const MCP_FAILED: u64 = 1;
/// The user is being asked.
pub const MCP_WAITING: u64 = 2;

/// The badge of `mcpd`'s capability to `claude-d`.
pub const BADGE_MCP: u64 = 5;

pub const PIECE_TEXT: u64 = 1;
pub const PIECE_SEARCHING: u64 = 2;
pub const PIECE_DONE: u64 = 3;
pub const PIECE_ERROR: u64 = 4;
/// Claude did something: `data[2]` = `ACTION_*`, `data[3]` = 1 if it
/// worked; the buffer holds its paths ("a" or "a\0b", `data[1]` bytes).
pub const PIECE_ACTION: u64 = 5;
/// The agent wants to change something and waits for `CONFIRM`: something
/// destructive, or anything once the conversation has read outside text
/// (ADR-0100). `data[2]` = `ACTION_*`; the buffer holds "a\0b\0origins",
/// the origins as `foddi_agents::origin::listed` reads them (empty: none).
pub const PIECE_CONFIRM: u64 = 6;
/// A tool call for the client to run (optimization sessions): the buffer
/// holds the tool's name, a zero byte, then its input as JSON. The client
/// answers with [`CLAUDE_TOOL_RESULT`] before the next `NEXT`.
pub const PIECE_TOOL: u64 = 7;

/// What a tool call does (paths are relative to the disk root).
pub const ACTION_LIST: u64 = 1;
pub const ACTION_READ: u64 = 2;
pub const ACTION_CREATE_FOLDER: u64 = 3;
/// Writes a new file.
pub const ACTION_WRITE: u64 = 4;
/// Replaces an existing file.
pub const ACTION_OVERWRITE: u64 = 5;
pub const ACTION_MOVE: u64 = 6;
pub const ACTION_DELETE: u64 = 7;
/// Opened an app (first path: its program name).
pub const ACTION_OPEN_APP: u64 = 8;
pub const ACTION_LIST_WINDOWS: u64 = 9;
/// Brought a window to the front (first path: its title).
pub const ACTION_FOCUS: u64 = 10;
/// Read the system's events (first path: the lowest severity asked for).
pub const ACTION_SYSTEM_EVENTS: u64 = 11;
/// Read the health monitor's report.
pub const ACTION_SYSTEM_HEALTH: u64 = 12;
/// Read the Security Center's report (A4).
pub const ACTION_SECURITY_STATUS: u64 = 13;
/// Read the home network map (A5).
pub const ACTION_NETWORK_DEVICES: u64 = 14;
/// Name a device of the home network (A5).
pub const ACTION_NAME_DEVICE: u64 = 15;
/// Read the state of the backups (S7, ADR-0058).
pub const ACTION_BACKUP_STATUS: u64 = 16;
/// Had a model on this computer do a piece of work (first path: the file
/// it worked on, if any).
pub const ACTION_LOCAL_MODEL: u64 = 17;
/// Play music (first text: the name asked for, if any; ADR-0110).
pub const ACTION_PLAY_MUSIC: u64 = 18;
/// Pause, resume, stop or change the song (first text: which).
pub const ACTION_MUSIC_CONTROL: u64 = 19;
/// List playlists, artists or songs.
pub const ACTION_LIST_MUSIC: u64 = 20;
/// Read winrun's missing-function report (first path: the program asked
/// about, or empty; ADR-0127).
pub const ACTION_MISSING_FUNCTIONS: u64 = 21;

/// Actions whose names stay out of the system's journal: what somebody
/// listens to is theirs (ADR-0110).
pub fn private_action(action: u64) -> bool {
    matches!(action, ACTION_PLAY_MUSIC | ACTION_LIST_MUSIC)
}

/// The text in the system's catalog that asks the user about an action:
/// `{}` stands for its first path, a second `{}` for the other one.
pub fn confirm_key(action: u64) -> &'static str {
    match action {
        ACTION_CREATE_FOLDER => "claude.confirm.create_folder",
        ACTION_WRITE => "claude.confirm.write",
        ACTION_OVERWRITE => "claude.confirm.overwrite",
        ACTION_MOVE => "claude.confirm.move",
        ACTION_DELETE => "claude.confirm.delete",
        ACTION_OPEN_APP => "claude.confirm.open_app",
        ACTION_FOCUS => "claude.confirm.focus",
        ACTION_NAME_DEVICE => "claude.confirm.name_device",
        ACTION_PLAY_MUSIC => "claude.confirm.play_music",
        ACTION_MUSIC_CONTROL => "claude.confirm.music_control",
        _ => "claude.confirm.other",
    }
}

/// The text that names an action in a question about another AI program
/// (ADR-0101), with the same places as [`confirm_key`].
pub fn consent_key(action: u64) -> &'static str {
    match action {
        ACTION_CREATE_FOLDER => "consent.create_folder",
        ACTION_WRITE => "consent.write",
        ACTION_OVERWRITE => "consent.overwrite",
        ACTION_MOVE => "consent.move",
        ACTION_DELETE => "consent.delete",
        ACTION_OPEN_APP => "consent.open_app",
        ACTION_FOCUS => "consent.focus",
        _ => "consent.other",
    }
}

/// Stop codes of `PIECE_DONE`.
pub const STOP_END: u64 = 0;
pub const STOP_MAX_TOKENS: u64 = 1;
pub const STOP_REFUSAL: u64 = 2;
pub const STOP_OTHER: u64 = 3;

/// The budget of the system's own AI work, from [`CLAUDE_USAGE`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Budget {
    /// Caps in nano-dollars (0: none).
    pub daily: u64,
    pub monthly: u64,
    /// 0: the work may go on; 1: stopped by the daily cap; 2: by the
    /// monthly one.
    pub stopped: u64,
    /// Days since 1970, local time.
    pub today: u32,
    pub month_start: u32,
}

/// A piece of an answer.
pub enum Piece<'a> {
    Text(&'a str),
    Searching,
    Done(u64),
    Error(&'a str),
    /// An action the agent took: code, first path, second path, success.
    Action(u64, &'a str, &'a str, bool),
    /// An action waiting for the user's answer (`confirm`): code, first
    /// path, second path, and the outside text it may come from
    /// (`foddi_agents::origin::listed`).
    Confirm(u64, &'a str, &'a str, &'a str),
    /// A tool call to run: name and input (JSON).
    Tool(&'a str, &'a str),
}

/// A tool call of another program ([`CLAUDE_MCP_CALL`]).
pub enum Called<'a> {
    /// Its text, and whether it failed.
    Done(&'a str, bool),
    /// The user is being asked: the ticket to come back with.
    Waiting(u64),
}

/// The agent that answers: the name the user gave it and its kind.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AgentName {
    name: [u8; 24],
    len: usize,
    /// `foddi_agents::Provider` as a number; 0 is Claude.
    pub kind: u64,
}

/// Kinds of [`AgentName`] programs tell apart.
pub const AGENT_CLAUDE: u64 = 0;
pub const AGENT_LOCAL: u64 = 3;

impl AgentName {
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.name[..self.len]).unwrap_or("")
    }
}

/// A connection to `claude-d`.
pub struct Claude {
    server: Handle,
    buf: &'static mut [u8],
}

fn call(server: Handle, msg: &mut Message) -> Result<(), i64> {
    ipc::call(server, msg)?;
    crate::fs::check(msg)
}

impl Claude {
    /// Connects through `server`, sharing a buffer mapped at `buf_addr`
    /// (page aligned, `BUF_SIZE` bytes free).
    pub fn connect(server: Handle, buf_addr: u64) -> Result<Claude, i64> {
        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        ipc::mem_map(mem, buf_addr)?;
        let mut msg = Message::new(CLAUDE_ATTACH);
        msg.cap = mem as u64;
        call(server, &mut msg)?;
        // SAFETY: the object was just mapped there, writable, BUF_SIZE bytes.
        let buf = unsafe { core::slice::from_raw_parts_mut(buf_addr as *mut u8, BUF_SIZE) };
        Ok(Claude { server, buf })
    }

    /// Whether a key is saved.
    pub fn connected(&mut self) -> Result<bool, i64> {
        Ok(self.status()?.0)
    }

    /// (key saved, full control).
    pub fn status(&mut self) -> Result<(bool, bool), i64> {
        let mut msg = Message::new(CLAUDE_STATUS);
        call(self.server, &mut msg)?;
        Ok((msg.data[0] == 1, msg.data[1] == 1))
    }

    /// Whether an agent is ready for the storage optimization.
    pub fn can_optimize(&mut self) -> Result<bool, i64> {
        let mut msg = Message::new(CLAUDE_STATUS);
        call(self.server, &mut msg)?;
        Ok(msg.data[2] == 1)
    }

    /// The agent that would answer a question now, if one is ready.
    pub fn chat_agent(&mut self) -> Result<Option<AgentName>, i64> {
        let mut msg = Message::new(CLAUDE_STATUS);
        call(self.server, &mut msg)?;
        Ok((msg.data[3] > 0).then(|| self.agent_name(msg.data[3], msg.data[4])))
    }

    fn agent_name(&self, len: u64, kind: u64) -> AgentName {
        let mut a = AgentName { name: [0; 24], len: 0, kind };
        a.len = (len as usize).min(a.name.len());
        a.name[..a.len].copy_from_slice(&self.buf[..a.len]);
        a
    }

    /// The usage ledger as text, and the budget of the system's own AI
    /// work.
    pub fn usage(&mut self) -> Result<(&str, Budget), i64> {
        let mut msg = Message::new(CLAUDE_USAGE);
        call(self.server, &mut msg)?;
        let len = (msg.data[0] as usize).min(self.buf.len());
        let budget = Budget {
            daily: msg.data[1],
            monthly: msg.data[2],
            stopped: msg.data[3],
            today: msg.data[4] as u32,
            month_start: msg.data[5] as u32,
        };
        Ok((core::str::from_utf8(&self.buf[..len]).unwrap_or(""), budget))
    }

    /// Sets the daily and monthly caps (nano-dollars, 0 for none).
    pub fn set_budget(&mut self, daily: u64, monthly: u64) -> Result<(), i64> {
        let mut msg = Message::new(CLAUDE_SET_BUDGET);
        msg.data[0] = daily;
        msg.data[1] = monthly;
        call(self.server, &mut msg)
    }

    /// The providers and the routes as text, and the slots with a key
    /// (bit `n` for slot `n`).
    pub fn agents(&mut self) -> Result<(&str, u64), i64> {
        let mut msg = Message::new(CLAUDE_AGENTS);
        call(self.server, &mut msg)?;
        let len = (msg.data[0] as usize).min(self.buf.len());
        Ok((core::str::from_utf8(&self.buf[..len]).unwrap_or(""), msg.data[1]))
    }

    /// Replaces the providers and the routes (the form of
    /// `FoddiOS/agents.conf`).
    pub fn set_agents(&mut self, text: &str) -> Result<(), i64> {
        let t = text.as_bytes();
        self.buf.get_mut(..t.len()).ok_or(EINVAL)?.copy_from_slice(t);
        let mut msg = Message::new(CLAUDE_SET_AGENTS);
        msg.data[0] = t.len() as u64;
        call(self.server, &mut msg)
    }

    /// Saves the key of the agent in `slot` (empty: removes it). Returns
    /// false when it could not be saved (no disk) and lasts until the
    /// next start.
    pub fn set_agent_key(&mut self, slot: usize, key: &str) -> Result<bool, i64> {
        let k = key.trim().as_bytes();
        self.buf.get_mut(..k.len()).ok_or(EINVAL)?.copy_from_slice(k);
        let mut msg = Message::new(CLAUDE_SET_AGENT_KEY);
        msg.data[0] = slot as u64;
        msg.data[1] = k.len() as u64;
        call(self.server, &mut msg)?;
        Ok(msg.data[0] == 0)
    }

    /// The switch of the MCP server and the allowed programs, as text.
    pub fn mcp_clients(&mut self) -> Result<&str, i64> {
        let mut msg = Message::new(CLAUDE_MCP_CLIENTS);
        call(self.server, &mut msg)?;
        Ok(self.text(msg.data[0]))
    }

    pub fn mcp_switch(&mut self, on: bool) -> Result<(), i64> {
        let mut msg = Message::new(CLAUDE_MCP_SWITCH);
        msg.data[0] = on as u64;
        call(self.server, &mut msg)
    }

    /// Allows a program, its files in `folders` (one per line); hands its
    /// token to `f` and wipes it from the shared buffer.
    pub fn mcp_add(
        &mut self,
        name: &str,
        allow: u8,
        folders: &str,
        f: impl FnOnce(&str),
    ) -> Result<(), i64> {
        let end = name.len() + folders.len();
        let to = self.buf.get_mut(..end).ok_or(EINVAL)?;
        to[..name.len()].copy_from_slice(name.as_bytes());
        to[name.len()..].copy_from_slice(folders.as_bytes());
        let mut msg = Message::new(CLAUDE_MCP_ADD);
        msg.data[0] = name.len() as u64;
        msg.data[1] = allow as u64;
        msg.data[2] = folders.len() as u64;
        call(self.server, &mut msg)?;
        f(self.text(msg.data[0]));
        let len = (msg.data[0] as usize).min(self.buf.len());
        self.buf[..len].fill(0);
        Ok(())
    }

    pub fn mcp_remove(&mut self, id: u8) -> Result<(), i64> {
        let mut msg = Message::new(CLAUDE_MCP_REMOVE);
        msg.data[0] = id as u64;
        call(self.server, &mut msg)
    }

    /// Whether other AI programs are served.
    pub fn mcp_on(&mut self) -> Result<bool, i64> {
        let mut msg = Message::new(CLAUDE_MCP_STATE);
        call(self.server, &mut msg)?;
        Ok(msg.data[0] == 1)
    }

    /// The tools of the program that holds `token` (JSON).
    pub fn mcp_tools(&mut self, token: &str) -> Result<&str, i64> {
        self.buf.get_mut(..token.len()).ok_or(EINVAL)?.copy_from_slice(token.as_bytes());
        let mut msg = Message::new(CLAUDE_MCP_TOOLS);
        msg.data[0] = token.len() as u64;
        call(self.server, &mut msg)?;
        Ok(self.text(msg.data[0]))
    }

    /// Calls a tool for the program that holds `token`.
    pub fn mcp_call(&mut self, token: &str, name: &[u8], input: &[u8]) -> Result<Called<'_>, i64> {
        let mut msg = Message::new(CLAUDE_MCP_CALL);
        let mut at = 0;
        for (i, part) in [token.as_bytes(), name, input].into_iter().enumerate() {
            self.buf.get_mut(at..at + part.len()).ok_or(EINVAL)?.copy_from_slice(part);
            at += part.len();
            msg.data[i] = part.len() as u64;
        }
        self.called(msg)
    }

    /// What became of a call that waited for the user.
    pub fn mcp_result(&mut self, ticket: u64) -> Result<Called<'_>, i64> {
        let mut msg = Message::new(CLAUDE_MCP_RESULT);
        msg.data[0] = ticket;
        self.called(msg)
    }

    pub fn mcp_cancel(&mut self, ticket: u64) {
        let mut msg = Message::new(CLAUDE_MCP_CANCEL);
        msg.data[0] = ticket;
        let _ = call(self.server, &mut msg);
    }

    fn called(&mut self, mut msg: Message) -> Result<Called<'_>, i64> {
        call(self.server, &mut msg)?;
        Ok(match msg.data[0] {
            MCP_WAITING => Called::Waiting(msg.data[1]),
            kind => Called::Done(self.text(msg.data[1]), kind != MCP_DONE),
        })
    }

    fn text(&self, len: u64) -> &str {
        core::str::from_utf8(&self.buf[..(len as usize).min(self.buf.len())]).unwrap_or("")
    }

    /// Answers the pending confirmation.
    pub fn confirm(&mut self, allow: bool) -> Result<(), i64> {
        let mut msg = Message::new(CLAUDE_CONFIRM);
        msg.data[0] = allow as u64;
        call(self.server, &mut msg)
    }

    pub fn set_full_control(&mut self, on: bool) -> Result<(), i64> {
        let mut msg = Message::new(CLAUDE_SET_FULL_CONTROL);
        msg.data[0] = on as u64;
        call(self.server, &mut msg)
    }

    /// Checks and saves a key. Returns false when the key works but could
    /// not be saved (no disk): it then lasts until the next start.
    pub fn set_key(&mut self, key: &str) -> Result<bool, i64> {
        let k = key.trim().as_bytes();
        if k.is_empty() || k.len() > 512 {
            return Err(EINVAL);
        }
        self.buf[..k.len()].copy_from_slice(k);
        let mut msg = Message::new(CLAUDE_SET_KEY);
        msg.data[0] = k.len() as u64;
        call(self.server, &mut msg)?;
        Ok(msg.data[0] == 0)
    }

    pub fn forget(&mut self) -> Result<(), i64> {
        call(self.server, &mut Message::new(CLAUDE_FORGET))
    }

    /// Starts an answer to `turns` (true = from the user); returns who
    /// answers.
    pub fn ask(&mut self, turns: &[(bool, &str)], web_search: bool) -> Result<AgentName, i64> {
        let mut n = 0;
        for (user, text) in turns {
            let t = text.as_bytes();
            if n + 5 + t.len() > self.buf.len() {
                return Err(EINVAL);
            }
            self.buf[n] = if *user { 0 } else { 1 };
            self.buf[n + 1..n + 5].copy_from_slice(&(t.len() as u32).to_le_bytes());
            self.buf[n + 5..n + 5 + t.len()].copy_from_slice(t);
            n += 5 + t.len();
        }
        let mut msg = Message::new(CLAUDE_ASK);
        msg.data[0] = n as u64;
        msg.data[1] = web_search as u64;
        call(self.server, &mut msg)?;
        Ok(self.agent_name(msg.data[0], msg.data[1]))
    }

    /// Starts an optimization session with `report` (ADR-0048); returns
    /// the agent at work.
    pub fn optimize(&mut self, report: &str) -> Result<AgentName, i64> {
        let r = report.as_bytes();
        if r.is_empty() || r.len() > self.buf.len() {
            return Err(EINVAL);
        }
        self.buf[..r.len()].copy_from_slice(r);
        let mut msg = Message::new(CLAUDE_OPTIMIZE);
        msg.data[0] = r.len() as u64;
        call(self.server, &mut msg)?;
        Ok(self.agent_name(msg.data[0], msg.data[1]))
    }

    /// Answers the pending tool call.
    pub fn tool_result(&mut self, text: &str, error: bool) -> Result<(), i64> {
        let t = text.as_bytes();
        let n = t.len().min(self.buf.len());
        self.buf[..n].copy_from_slice(&t[..n]);
        let mut msg = Message::new(CLAUDE_TOOL_RESULT);
        msg.data[0] = n as u64;
        msg.data[1] = error as u64;
        call(self.server, &mut msg)
    }

    /// Waits for the next piece of the answer.
    pub fn next(&mut self) -> Result<Piece<'_>, i64> {
        let mut msg = Message::new(CLAUDE_NEXT);
        call(self.server, &mut msg)?;
        let len = (msg.data[1] as usize).min(self.buf.len());
        let text = || core::str::from_utf8(&self.buf[..len]).unwrap_or("");
        let paths = || {
            let t = text();
            t.split_once('\0').unwrap_or((t, ""))
        };
        Ok(match msg.data[0] {
            PIECE_ACTION => {
                let (a, b) = paths();
                Piece::Action(msg.data[2], a, b, msg.data[3] == 1)
            }
            PIECE_CONFIRM => {
                let mut p = text().splitn(3, '\0');
                let mut next = || p.next().unwrap_or("");
                Piece::Confirm(msg.data[2], next(), next(), next())
            }
            PIECE_TOOL => {
                let (a, b) = paths();
                Piece::Tool(a, b)
            }
            PIECE_TEXT => Piece::Text(text()),
            PIECE_SEARCHING => Piece::Searching,
            PIECE_ERROR => Piece::Error(text()),
            _ => Piece::Done(msg.data[1]),
        })
    }
}
