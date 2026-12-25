//! Terminal: a command line for files, processes and the network.
//!
//! Capabilities: 0 = display server endpoint (SEND, client badge), 1 = vfs
//! endpoint (SEND), 2 = system control (the process list, ending
//! processes), 3 = claude-d (SEND), 4 = netd with a badge of its own
//! (SEND; absent when the shell could not make one), 5 = containersd with
//! a badge of its own (SEND; absent with 4). Start argument 0: the
//! language.
//!
//! Paths start at `/`, whose entries are the mounted file systems
//! (`/disk`, `/boot`, `/vol1`...). Commands: `help`, `ls`, `cd`, `pwd`,
//! `cat`, `echo`, `clear`, `ps`, `kill`, `ping`, `uptime`, `exit`,
//! `containers` (`images`, `pull`, `run [-d] [-p] [-v]`, `ps`, `logs`, `rmi`, `stop`,
//! `volumes`, `rmvol`: ADR-0056; what a
//! container prints is logged only as a count), and
//! `ask <question>`: anything else that reads like a sentence (two words
//! or more) goes to Claude as well, which answers in the terminal and may
//! use its tools (files, apps, system state); a destructive step waits
//! for y or n (s or n in Italian). A sentence that is not a command is sent
//! only after the user said yes once in this session, since it may be a
//! mistyped command. The
//! words a command prints are in the user's language; command names stay
//! English, as on other systems. Commands and what they print go to the
//! system log too ("terminal: $ ..." and "terminal: > ..."), so the boot
//! tests can follow them, except what may be private: the paths given to
//! `cd`, `ls` and `cat` and the names of unknown commands are left out, and
//! what `pwd`, `cd`, `ls`, `cat` and `ps` print (error messages included),
//! `echo`, and questions to Claude and its answers are logged only as
//! counts. (The log
//! ends up in the journal, which Claude may read for a diagnosis.)

#![no_std]
#![no_main]

use core::fmt::Write;

use foddi_agents::origin;
use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::color;
use foddi_gfx::{Canvas, Font, Rect};
use foddi_locale::{Lang, Text, tr};
use libfoddi::claude::{
    AGENT_CLAUDE, AgentName, Claude, Piece, STOP_MAX_TOKENS, STOP_REFUSAL, confirm_key,
};
use libfoddi::containers::{self as ct, Containers};
use libfoddi::display::Surface;
use libfoddi::display::{Display, EventKind, FLAG_DECORATED, LAYER_NORMAL, PLACE_AUTO, key};
use libfoddi::fs::{self, Mount};
use libfoddi::ipc::Handle;
use libfoddi::net::{Ipv4, Net};
use libfoddi::system::{self, Process};
use libfoddi::{println, syscall};

libfoddi::entry!(main);

const VFS: Handle = 1;
const SYSTEM: Handle = 2;
const CLAUDE: Handle = 3;
const NETD: Handle = 4;
const CONTAINERS: Handle = 5;

static MONO: &[u8] = include_bytes!("../../../../assets/fonts/geist-mono-regular-14.ffnt");

const W: i32 = 760;
const H: i32 = 460;
const PAD: i32 = 12;
const LINE_H: i32 = 20;
/// Characters per line.
const COLS: usize = 86;
/// Bytes a line holds (UTF-8).
const LINE_BYTES: usize = 120;
/// Lines kept for scrolling back.
const KEEP: usize = 120;
/// Lines that fit in the window (the last one is the prompt).
const VISIBLE: usize = ((H - 2 * PAD) / LINE_H) as usize;
const HISTORY: usize = 16;
/// Commands whose whole line may go to the log.
const KNOWN: [&str; 15] = [
    "help",
    "clear",
    "cls",
    "pwd",
    "cd",
    "ls",
    "dir",
    "cat",
    "type",
    "ps",
    "kill",
    "ping",
    "uptime",
    "exit",
    "containers",
];
/// Commands whose argument is a path: logged without it.
const PATH_ARGS: [&str; 5] = ["cd", "ls", "dir", "cat", "type"];
/// Commands whose output may name files, folders or programs: logged as a
/// count of lines.
const COUNTED: [&str; 7] = ["pwd", "cd", "ls", "dir", "cat", "type", "ps"];
/// Mounted file systems the terminal connects to, and where their buffers go.
const MOUNTS: usize = 6;
const MOUNT_BUF: u64 = 0x1000_0000;
const NET_BUF: u64 = 0x1800_0000;
const CLAUDE_BUF: u64 = 0x1900_0000;
const CONTAINERS_BUF: u64 = 0x1a00_0000;
/// The most bytes `cat` shows.
const CAT_MAX: usize = 16 * 1024;

#[derive(Clone, Copy)]
struct Line {
    bytes: [u8; LINE_BYTES],
    len: usize,
}

impl Line {
    const EMPTY: Line = Line { bytes: [0; LINE_BYTES], len: 0 };

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    fn chars(&self) -> usize {
        self.as_str().chars().count()
    }

    /// Appends `c` if it fits; returns false otherwise.
    fn push(&mut self, c: char) -> bool {
        let n = c.len_utf8();
        if self.len + n > LINE_BYTES {
            return false;
        }
        c.encode_utf8(&mut self.bytes[self.len..]);
        self.len += n;
        true
    }

    fn pop(&mut self) {
        if let Some(c) = self.as_str().chars().next_back() {
            self.len -= c.len_utf8();
        }
    }

    fn set(&mut self, s: &str) {
        self.len = 0;
        for c in s.chars() {
            if !self.push(c) {
                break;
            }
        }
    }
}

/// A path of at most 160 bytes, always absolute and without `.` or `..`.
type PathText = Text<160>;

struct Term<'a> {
    lang: Lang,
    mono: &'a Font,
    /// The output, a ring of `KEEP` lines; `first` is the oldest.
    lines: [Line; KEEP],
    first: usize,
    count: usize,
    /// Lines scrolled back from the bottom.
    back: usize,
    input: Line,
    history: [Line; HISTORY],
    history_len: usize,
    /// While browsing the history with the arrows: how far back.
    history_at: Option<usize>,
    cwd: PathText,
    mounts: [Option<(Text<16>, Mount)>; MOUNTS],
    net: Option<Net>,
    claude: Option<Claude>,
    /// A question for Claude, asked after the next redraw.
    question: Option<Line>,
    /// The question came from a sentence, not from `ask`.
    implicit: bool,
    /// The agent the user agreed to send sentences to in this session.
    sentences_ok: Option<AgentName>,
    /// While set, printed text stays out of the log; counts the lines.
    private: Option<usize>,
    containers: Option<Containers>,
    /// A `containers` command, done after the next redraw.
    containers_cmd: Option<Line>,
    done: bool,
}

impl<'a> Term<'a> {
    // ---- output ---------------------------------------------------------

    fn new_line(&mut self) -> &mut Line {
        let i = if self.count < KEEP {
            self.count += 1;
            (self.first + self.count - 1) % KEEP
        } else {
            let i = self.first;
            self.first = (self.first + 1) % KEEP;
            i
        };
        self.lines[i] = Line::EMPTY;
        &mut self.lines[i]
    }

    /// Prints `text` (may hold newlines), wrapping long lines.
    fn print(&mut self, text: &str) {
        for part in text.split('\n') {
            self.log(part);
            let mut line = self.new_line();
            let mut n = 0;
            for c in part.chars() {
                if n == COLS || !line.push(c) {
                    line = self.new_line();
                    n = 0;
                    line.push(c);
                }
                n += 1;
            }
        }
        self.back = 0;
    }

    /// Adds `text` to the end of the last line (Claude's answer arrives in
    /// pieces), wrapping and breaking lines as it goes.
    fn append(&mut self, text: &str) {
        if self.count == 0 {
            self.new_line();
        }
        for c in text.chars() {
            let last = (self.first + self.count - 1) % KEEP;
            if c == '\n' {
                self.log_line(last);
                self.new_line();
                continue;
            }
            if self.lines[last].chars() >= COLS || !self.lines[last].push(c) {
                self.log_line(last);
                self.new_line().push(c);
            }
        }
        self.back = 0;
    }

    /// Logs the last line (the end of an answer).
    fn log_last(&mut self) {
        if self.count > 0 {
            self.log_line((self.first + self.count - 1) % KEEP);
        }
    }

    fn log_line(&mut self, i: usize) {
        let line = self.lines[i];
        self.log(line.as_str());
    }

    /// Logs a printed line, or only counts it while the output is private.
    fn log(&mut self, text: &str) {
        match self.private.as_mut() {
            Some(n) => *n += 1,
            None => println!("terminal: > {text}"),
        }
    }

    fn line(&self, i: usize) -> &Line {
        &self.lines[(self.first + i) % KEEP]
    }

    fn prompt(&self) -> PathText {
        let mut p = PathText::new();
        let _ = write!(p, "{} $ ", self.cwd.as_str());
        p
    }

    // ---- input ----------------------------------------------------------

    fn key(&mut self, d: &Display, code: u32) {
        match code {
            key::ENTER => self.enter(),
            key::BACKSPACE => self.input.pop(),
            c if c == key::CTRL | 'l' as u32 => self.clear(),
            c if c == key::CTRL | 'v' as u32 => {
                let mut buf = [0u8; LINE_BYTES];
                if let Ok((len, _)) = d.clipboard(&mut buf) {
                    let text = core::str::from_utf8(&buf[..len.min(LINE_BYTES)]).unwrap_or("");
                    for c in text.chars().filter(|c| !c.is_control()) {
                        if !self.input.push(c) {
                            break;
                        }
                    }
                }
            }
            c if c == key::CTRL | 'c' as u32 => {
                let mut l = self.prompt();
                let _ = write!(l, "{}^C", self.input.as_str());
                self.print(l.as_str());
                self.input.len = 0;
            }
            _ => match key::plain(code) {
                key::UP => self.recall(1),
                key::DOWN => self.recall(-1),
                key::PAGE_UP => self.back = (self.back + VISIBLE - 2).min(self.max_back()),
                key::PAGE_DOWN => self.back = self.back.saturating_sub(VISIBLE - 2),
                c => {
                    if let Some(ch) = char::from_u32(c).filter(|c| !c.is_control())
                        && self.input.chars() < COLS - 8
                    {
                        self.input.push(ch);
                    }
                }
            },
        }
    }

    fn max_back(&self) -> usize {
        self.count.saturating_sub(VISIBLE - 1)
    }

    fn scroll(&mut self, lines: i32) {
        let b = self.back as i32 - lines;
        self.back = b.clamp(0, self.max_back() as i32) as usize;
    }

    /// Up (1) and down (-1) through the commands typed before.
    fn recall(&mut self, step: i32) {
        if self.history_len == 0 {
            return;
        }
        let at = match (self.history_at, step) {
            (None, 1) => Some(0),
            (None, _) => None,
            (Some(i), 1) => Some((i + 1).min(self.history_len - 1)),
            (Some(0), _) => None,
            (Some(i), _) => Some(i - 1),
        };
        self.history_at = at;
        match at {
            Some(i) => self.input = self.history[(self.history_len - 1 - i) % HISTORY],
            None => self.input.len = 0,
        }
    }

    fn enter(&mut self) {
        let input = self.input;
        self.input.len = 0;
        self.history_at = None;
        let mut l = self.prompt();
        let _ = l.write_str(input.as_str());
        let echo = l.as_str();
        // The prompt line goes to the screen, the command to the log.
        let line = self.new_line();
        line.set(echo);
        self.back = 0;
        let command = input.as_str().trim();
        let name = command.split_whitespace().next().unwrap_or("");
        match name {
            "echo" | "ask" | "claude" => {
                println!("terminal: $ {name} ({} characters)", command.chars().count())
            }
            // The image name is logged, the arguments only counted: they
            // may hold anything.
            "containers" => {
                let mut w = command.split_whitespace().skip(1);
                let sub = w.next().unwrap_or("");
                let mut image = Text::<300>::new();
                match w.next() {
                    Some("-d") => {
                        let _ = write!(image, "-d {}", w.next().unwrap_or(""));
                    }
                    i => {
                        let _ = image.write_str(i.unwrap_or(""));
                    }
                }
                let image = image.as_str();
                println!("terminal: $ containers {sub} {image} ({} arguments)", w.count())
            }
            _ if PATH_ARGS.contains(&name) && command.split_whitespace().nth(1).is_some() => {
                println!("terminal: $ {name} (a path)")
            }
            _ if KNOWN.contains(&name) => println!("terminal: $ {command}"),
            "" => {}
            _ if command.split_whitespace().nth(1).is_none() => {
                println!(
                    "terminal: $ (an unknown command of {} characters)",
                    command.chars().count()
                )
            }
            _ => println!("terminal: $ (a sentence of {} characters)", command.chars().count()),
        }
        if command.is_empty() {
            return;
        }
        if self.history_len == 0
            || self.history[(self.history_len - 1) % HISTORY].as_str() != command
        {
            self.history[self.history_len % HISTORY].set(command);
            self.history_len += 1;
        }
        self.run(command);
    }

    // ---- commands -------------------------------------------------------

    fn run(&mut self, command: &str) {
        let name = command.split_whitespace().next().unwrap_or("");
        if COUNTED.contains(&name) {
            self.private = Some(0);
            self.run_command(command);
            let shown = self.private.take().unwrap_or(0);
            println!("terminal: {name} showed {shown} line(s)");
        } else {
            self.run_command(command);
        }
    }

    fn run_command(&mut self, command: &str) {
        let mut words = command.split_whitespace();
        let name = words.next().unwrap_or("");
        let arg = words.next();
        match name {
            "help" => self.print(tr(self.lang, "term.help")),
            "clear" | "cls" => self.clear(),
            "echo" => {
                let rest = command[name.len()..].trim_start();
                self.private = Some(0);
                self.print(rest);
                self.private = None;
            }
            "pwd" => {
                let mut cwd = PathText::new();
                let _ = cwd.write_str(self.cwd.as_str());
                self.print(cwd.as_str());
            }
            "cd" => self.cd(arg.unwrap_or("/")),
            "ls" | "dir" => self.ls(arg.unwrap_or(".")),
            "cat" | "type" => match arg {
                Some(a) => self.cat(a),
                None => self.say_usage("cat"),
            },
            "ps" => self.ps(),
            "kill" => match arg.and_then(|a| a.parse::<u64>().ok()) {
                Some(pid) => self.kill(pid),
                None => self.say_usage("kill"),
            },
            "ping" => match arg {
                Some(a) => self.ping(a),
                None => self.say_usage("ping"),
            },
            "uptime" => self.uptime(),
            "exit" => self.done = true,
            "containers" => {
                let mut c = Line::EMPTY;
                c.set(command[name.len()..].trim_start());
                self.containers_cmd = Some(c);
            }
            "ask" | "claude" => {
                let rest = command[name.len()..].trim_start();
                if rest.is_empty() {
                    self.print(tr(self.lang, "term.claude.usage"));
                } else {
                    let mut q = Line::EMPTY;
                    q.set(rest);
                    self.question = Some(q);
                    self.implicit = false;
                }
            }
            _ if arg.is_some() && !name.contains('/') => {
                let mut q = Line::EMPTY;
                q.set(command);
                self.question = Some(q);
                self.implicit = true;
            }
            _ => {
                // The name may be a file or a path: shown, not logged.
                let mut t = Text::<200>::new();
                let _ = write!(t, "{}: {name}", tr(self.lang, "term.not_found"));
                self.private = Some(0);
                self.print(t.as_str());
                self.private = None;
                println!("terminal: command not found");
            }
        }
    }

    fn say_usage(&mut self, command: &str) {
        let mut t = Text::<120>::new();
        let usage = match command {
            "cat" => "cat <file>",
            "kill" => "kill <pid>",
            _ => "ping <address or name>",
        };
        let _ = write!(t, "{}: {usage}", tr(self.lang, "term.usage"));
        self.print(t.as_str());
    }

    fn error(&mut self, what: &str, e: i64) {
        let key = match e {
            syscall::ENOENT => "term.error.missing",
            syscall::EPERM => "term.error.denied",
            _ => "term.error.other",
        };
        let mut t = Text::<220>::new();
        let _ = write!(t, "{what}: {}", tr(self.lang, key));
        if key == "term.error.other" {
            let _ = write!(t, " ({e})");
        }
        self.print(t.as_str());
    }

    fn clear(&mut self) {
        self.first = 0;
        self.count = 0;
        self.back = 0;
    }

    /// `arg` as an absolute path, from the current folder.
    fn resolve(&self, arg: &str) -> PathText {
        let mut parts: [&str; 24] = [""; 24];
        let mut n: usize = 0;
        let start = if arg.starts_with('/') { "" } else { self.cwd.as_str() };
        for part in start.split('/').chain(arg.split('/')) {
            match part {
                "" | "." => {}
                ".." => n = n.saturating_sub(1),
                p if n < parts.len() => {
                    parts[n] = p;
                    n += 1;
                }
                _ => {}
            }
        }
        let mut out = PathText::new();
        if n == 0 {
            let _ = out.write_str("/");
        }
        for p in &parts[..n] {
            let _ = write!(out, "/{p}");
        }
        out
    }

    /// The mount and the path inside it of an absolute path (`None` for `/`).
    fn mount_of<'p>(&mut self, path: &'p str) -> Result<Option<(usize, &'p str)>, i64> {
        let rest = path.trim_start_matches('/');
        if rest.is_empty() {
            return Ok(None);
        }
        let (name, inside) = rest.split_once('/').unwrap_or((rest, ""));
        if let Some(i) =
            self.mounts.iter().position(|m| m.as_ref().is_some_and(|(n, _)| n.as_str() == name))
        {
            return Ok(Some((i, inside)));
        }
        let free = self.mounts.iter().position(|m| m.is_none()).ok_or(syscall::ENOMEM)?;
        let m = Mount::connect(VFS, name, MOUNT_BUF + free as u64 * 0x100_0000)
            .map_err(|_| syscall::ENOENT)?;
        let mut n = Text::new();
        let _ = n.write_str(name);
        self.mounts[free] = Some((n, m));
        Ok(Some((free, inside)))
    }

    fn mount(&mut self, i: usize) -> &mut Mount {
        &mut self.mounts[i].as_mut().unwrap().1
    }

    fn cd(&mut self, arg: &str) {
        let path = self.resolve(arg);
        let ok = match self.mount_of(path.as_str()) {
            Ok(None) => Ok(()),
            Ok(Some((m, inside))) => match self.mount(m).open(inside) {
                Ok(f) => {
                    let is_dir = f.is_dir;
                    self.mount(m).close(f);
                    if is_dir { Ok(()) } else { Err(1) }
                }
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        };
        match ok {
            Ok(()) => self.cwd = path,
            Err(1) => {
                let mut t = Text::<220>::new();
                let _ = write!(t, "{arg}: {}", tr(self.lang, "term.error.not_dir"));
                self.print(t.as_str());
            }
            Err(e) => self.error(arg, e),
        }
    }

    fn ls(&mut self, arg: &str) {
        let path = self.resolve(arg);
        let (m, inside) = match self.mount_of(path.as_str()) {
            Ok(Some(x)) => x,
            Ok(None) => {
                let mut names: [Text<20>; 12] = Default::default();
                let mut n = 0;
                let _ = fs::list_mounts(VFS, |name| {
                    if n < names.len() {
                        let _ = write!(names[n], "{name}/");
                        n += 1;
                    }
                });
                for name in &names[..n] {
                    self.print(name.as_str());
                }
                return;
            }
            Err(e) => return self.error(arg, e),
        };
        let dir = match self.mount(m).open(inside) {
            Ok(f) => f,
            Err(e) => return self.error(arg, e),
        };
        if !dir.is_dir {
            self.mount(m).close(dir);
            let name = path.as_str().rsplit('/').next().unwrap_or("");
            let mut t = Text::<200>::new();
            let _ = write!(t, "{name}  {}", Size(dir.size));
            return self.print(t.as_str());
        }
        let mut index = 0;
        let mut shown = 0;
        loop {
            match self.mount(m).read_dir(&dir, index) {
                Ok(Some(e)) => {
                    index += 1;
                    if e.name() == "." || e.name() == ".." {
                        continue;
                    }
                    let mut t = Text::<200>::new();
                    if e.is_dir {
                        let _ = write!(t, "{}/", e.name());
                    } else {
                        let _ = write!(t, "{:<40} {:>10}", e.name(), Size(e.size));
                    }
                    self.print(t.as_str());
                    shown += 1;
                }
                Ok(None) => break,
                Err(e) => {
                    self.error(arg, e);
                    break;
                }
            }
        }
        self.mount(m).close(dir);
        if shown == 0 {
            self.print(tr(self.lang, "term.empty"));
        }
    }

    fn cat(&mut self, arg: &str) {
        let path = self.resolve(arg);
        let (m, inside) = match self.mount_of(path.as_str()) {
            Ok(Some(x)) => x,
            Ok(None) => return self.cat_dir(arg),
            Err(e) => return self.error(arg, e),
        };
        let file = match self.mount(m).open(inside) {
            Ok(f) => f,
            Err(e) => return self.error(arg, e),
        };
        if file.is_dir {
            self.mount(m).close(file);
            return self.cat_dir(arg);
        }
        let mut buf = [0u8; CAT_MAX];
        let mut got = 0;
        while got < buf.len() && (got as u64) < file.size {
            match self.mount(m).read(&file, got as u64, &mut buf[got..]) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) => {
                    self.mount(m).close(file);
                    return self.error(arg, e);
                }
            }
        }
        self.mount(m).close(file);
        let text = match core::str::from_utf8(&buf[..got]) {
            Ok(t) => t,
            // Cut in the middle of a character at the end of the buffer.
            Err(e) if e.error_len().is_none() => {
                core::str::from_utf8(&buf[..e.valid_up_to()]).unwrap_or("")
            }
            Err(_) => return self.print(tr(self.lang, "term.binary")),
        };
        if text.bytes().any(|b| b == 0) {
            return self.print(tr(self.lang, "term.binary"));
        }
        let text = text.strip_suffix('\n').unwrap_or(text);
        for line in text.split('\n') {
            self.print(line.trim_end_matches('\r'));
        }
        if (got as u64) < file.size {
            self.print(tr(self.lang, "term.cut"));
        }
    }

    fn cat_dir(&mut self, arg: &str) {
        let mut t = Text::<220>::new();
        let _ = write!(t, "{arg}: {}", tr(self.lang, "term.error.is_dir"));
        self.print(t.as_str());
    }

    fn ps(&mut self) {
        let mut list = [Process::EMPTY; 64];
        let n = match system::processes(SYSTEM, &mut list) {
            Ok(n) => n.min(list.len()),
            Err(e) => return self.error("ps", e),
        };
        let mut t = Text::<120>::new();
        let _ = write!(
            t,
            "{:>5}  {:<20} {:>10}",
            "PID",
            tr(self.lang, "term.ps.name"),
            tr(self.lang, "term.ps.memory")
        );
        self.print(t.as_str());
        for p in &list[..n] {
            let mut t = Text::<120>::new();
            let _ = write!(t, "{:>5}  {:<20} {:>10}", p.pid, p.name(), Size(p.memory));
            self.print(t.as_str());
        }
    }

    fn kill(&mut self, pid: u64) {
        match system::kill(SYSTEM, pid) {
            Ok(()) => {
                let mut t = Text::<120>::new();
                let _ = write!(t, "{} {pid}", tr(self.lang, "term.killed"));
                self.print(t.as_str());
            }
            Err(e) => {
                let mut t = Text::<16>::new();
                let _ = write!(t, "{pid}");
                self.error(t.as_str(), e);
            }
        }
    }

    fn ping(&mut self, host: &str) {
        if self.net.is_none() {
            self.net = Net::connect(NETD, NET_BUF).ok();
        }
        let lang = self.lang;
        let Some(net) = self.net.as_mut() else {
            return self.print(tr(lang, "term.ping.no_network"));
        };
        let to = match parse_ipv4(host) {
            Some(a) => a,
            None => match net.resolve(host, None) {
                Ok(a) => a,
                Err(_) => {
                    let mut t = Text::<200>::new();
                    let _ = write!(t, "{host}: {}", tr(lang, "term.ping.unknown"));
                    return self.print(t.as_str());
                }
            },
        };
        let mut answers = [None; 3];
        for a in answers.iter_mut() {
            *a = self.net.as_mut().and_then(|n| n.ping(to).ok());
        }
        for a in answers {
            let mut t = Text::<200>::new();
            match a {
                Some(ms) => {
                    let _ = write!(t, "{} {to}: {ms} ms", tr(lang, "term.ping.reply"));
                }
                None => {
                    let _ = write!(t, "{to}: {}", tr(lang, "term.ping.silent"));
                }
            }
            self.print(t.as_str());
        }
    }

    fn uptime(&mut self) {
        let s = syscall::uptime_ms() / 1000;
        let mut t = Text::<80>::new();
        let _ = write!(
            t,
            "{} {}:{:02}:{:02}",
            tr(self.lang, "term.uptime"),
            s / 3600,
            s % 3600 / 60,
            s % 60
        );
        self.print(t.as_str());
    }

    /// Sends the pending question to Claude and prints the answer as it
    /// streams in, redrawing after each piece.
    fn ask(&mut self, d: &mut Display, win: &mut Surface) {
        let Some(q) = self.question.take() else { return };
        let lang = self.lang;
        if self.claude.is_none() {
            self.claude = Claude::connect(CLAUDE, CLAUDE_BUF).ok();
        }
        let agent = self.claude.as_mut().and_then(|c| c.chat_agent().ok().flatten());
        let Some(agent) = agent else {
            return self.print(tr(lang, "term.claude.no_key"));
        };
        // The user agrees for one agent: another one asks again.
        if self.implicit && self.sentences_ok != Some(agent) {
            let mut t = Text::<160>::new();
            let (before, after) =
                tr(lang, "term.claude.send_sentence").split_once("{}").unwrap_or(("", ""));
            let maker = if agent.kind == AGENT_CLAUDE { " (Anthropic)" } else { "" };
            let _ = write!(t, "{before}{}{maker}{after}", agent.as_str());
            self.print(t.as_str());
            self.present(d, win);
            if !wait_yes_no(d, lang) {
                println!("terminal: sentence not sent");
                return self.print(tr(lang, "term.claude.not_sent"));
            }
            println!("terminal: sentences go to {} in this session", agent.as_str());
            self.sentences_ok = Some(agent);
        }
        // A fixed instruction goes in front of the question, so the answer
        // suits a terminal; nothing else is added.
        let mut text = Text::<200>::new();
        let _ = write!(
            text,
            "(Typed in the FoddiOS Terminal; answer briefly, in plain text.) {}",
            q.as_str()
        );
        let asked = match self.claude.as_mut() {
            Some(c) => c.ask(&[(true, text.as_str())], false),
            None => return,
        };
        let mut t = Text::<120>::new();
        match asked {
            Ok(agent) => {
                println!("terminal: asking {}", agent.as_str());
                let _ = write!(t, "{}:", agent.as_str());
                self.print(t.as_str());
            }
            Err(e) => {
                let _ = write!(t, "{} ({e})", tr(lang, "term.claude.failed"));
                return self.print(t.as_str());
            }
        }
        self.new_line();
        self.private = Some(0);
        let mut confirm: Option<bool> = None;
        loop {
            self.present(d, win);
            if let Some(allow) = confirm.take() {
                println!("terminal: the user {}", if allow { "allowed it" } else { "refused it" });
                let _ = self.claude.as_mut().map(|c| c.confirm(allow));
            }
            let mut line = Text::<512>::new();
            let piece = self.claude.as_mut().map(|c| c.next());
            let finished = match piece {
                Some(Ok(Piece::Text(t))) => {
                    let _ = line.write_str(t);
                    self.append(line.as_str());
                    false
                }
                Some(Ok(Piece::Searching)) => false,
                // Tool calls handed back to the program come only in
                // optimization sessions, never in a chat.
                Some(Ok(Piece::Tool(..))) => false,
                Some(Ok(Piece::Action(_, a, _, ok))) => {
                    let key = if ok { "term.claude.action" } else { "term.claude.action_failed" };
                    let a = if a.is_empty() { "/disk" } else { a };
                    let _ = write!(line, "  [{}: {a}]", tr(lang, key));
                    self.log_last();
                    self.print(line.as_str());
                    self.new_line();
                    false
                }
                Some(Ok(Piece::Confirm(code, a, b, origins))) => {
                    let mut read = Text::<400>::new();
                    let _ = origin::describe(origins, |key| tr(lang, key), &mut read);
                    let mut ask = Text::<800>::new();
                    let _ = fill(&mut ask, tr(lang, confirm_key(code)), a, b);
                    let _ = write!(ask, " {}", tr(lang, "term.yes_no"));
                    println!("terminal: asking to confirm");
                    self.log_last();
                    // The outside text the agent read comes first (ADR-0100).
                    if !read.as_str().is_empty() {
                        let mut from = Text::<640>::new();
                        let text = tr(lang, "claude.confirm.origin");
                        let _ = fill(&mut from, text, read.as_str(), "");
                        self.print(from.as_str());
                    }
                    self.print(ask.as_str());
                    // What was typed before the question is not its answer.
                    while let Some(e) = d.next_event() {
                        if e.is(EventKind::Close) {
                            syscall::exit(0);
                        }
                    }
                    self.present(d, win);
                    confirm = Some(wait_yes_no(d, lang));
                    self.new_line();
                    false
                }
                Some(Ok(Piece::Done(stop))) => {
                    self.log_last();
                    if stop == STOP_REFUSAL {
                        self.print(tr(lang, "term.claude.refused"));
                    } else if stop == STOP_MAX_TOKENS {
                        self.print(tr(lang, "term.claude.cut"));
                    }
                    true
                }
                Some(Ok(Piece::Error(_))) | Some(Err(_)) | None => {
                    self.log_last();
                    self.print(tr(lang, "term.claude.failed"));
                    true
                }
            };
            if finished {
                let lines = self.private.take().unwrap_or(0);
                println!("terminal: answer done ({lines} line(s))");
                return;
            }
        }
    }

    /// `containers ...`: the container service (ADR-0056).
    fn containers(&mut self, d: &mut Display, win: &mut Surface, args: &str) {
        let lang = self.lang;
        if self.containers.is_none() {
            self.containers = Containers::connect(CONTAINERS, CONTAINERS_BUF).ok();
        }
        if self.containers.is_none() {
            return self.print(tr(lang, "term.ct.unavailable"));
        }
        let mut words = args.split_whitespace();
        let sub = words.next().unwrap_or("");
        let name = words.next();
        let mut rest = [""; 32];
        let mut n_rest = 0;
        for w in words.take(32) {
            rest[n_rest] = w;
            n_rest += 1;
        }
        match (sub, name) {
            ("images" | "ls", _) => self.ct_images(),
            ("pull", Some(image)) => self.ct_pull(d, win, image),
            ("run", Some(first)) => {
                // run [-d] [-p outer:inner]... [-v name:/path]... <image> [args]
                let mut all = [""; 33];
                all[0] = first;
                all[1..=n_rest].copy_from_slice(&rest[..n_rest]);
                let all = &all[..=n_rest];
                let mut i = 0;
                let mut background = false;
                let mut ports = [""; 8];
                let mut n_ports = 0;
                let mut vols = [""; 4];
                let mut n_vols = 0;
                while i < all.len() {
                    match all[i] {
                        "-d" => background = true,
                        "-p" if i + 1 < all.len() && n_ports < 8 => {
                            i += 1;
                            ports[n_ports] = all[i];
                            n_ports += 1;
                        }
                        "-v" if i + 1 < all.len() && n_vols < 4 => {
                            i += 1;
                            vols[n_vols] = all[i];
                            n_vols += 1;
                        }
                        _ => break,
                    }
                    i += 1;
                }
                match all[i..].split_first() {
                    Some((image, args)) => {
                        let (ports, vols) = (&ports[..n_ports], &vols[..n_vols]);
                        self.ct_run(d, win, image, args, ports, vols, background)
                    }
                    None => self.print(tr(lang, "term.ct.usage")),
                }
            }
            ("ps", _) => self.ct_ps(),
            ("logs", _) => self.ct_logs(),
            ("volumes", _) => self.ct_volumes(),
            ("rmvol", Some(name)) => self.ct_rmvol(d, win, name),
            ("rmi", Some(image)) => {
                let r = self.containers.as_mut().map(|c| c.remove(image));
                let mut t = Text::<240>::new();
                let _ = match r {
                    Some(Ok(blobs)) => write!(
                        t,
                        "{} {image} ({blobs} {})",
                        tr(lang, "term.ct.removed"),
                        tr(lang, "term.ct.blobs")
                    ),
                    Some(Err(e)) => write!(t, "{image}: {}", ct_error(lang, e)),
                    None => Ok(()),
                };
                self.print(t.as_str());
            }
            ("stop", _) => {
                let r = self.containers.as_mut().map(|c| c.stop());
                let key = if matches!(r, Some(Ok(()))) {
                    "term.ct.stopped"
                } else {
                    "term.ct.none_running"
                };
                self.print(tr(lang, key));
            }
            _ => self.print(tr(lang, "term.ct.usage")),
        }
    }

    fn ct_images(&mut self) {
        let lang = self.lang;
        let Some(c) = self.containers.as_mut() else { return };
        match c.images() {
            Ok((0, _)) => self.print(tr(lang, "term.ct.no_images")),
            Ok((_, list)) => {
                // Copied out: printing needs `self`.
                let mut text = Text::<4096>::new();
                for l in list.lines() {
                    let (name, digest) = l.split_once('\t').unwrap_or((l, ""));
                    let short = digest.get(..19).unwrap_or(digest);
                    let _ = writeln!(text, "{name}  {short}");
                }
                let shown = text.as_str().trim_end_matches('\n');
                let mut copy = Text::<4096>::new();
                let _ = copy.write_str(shown);
                self.print(copy.as_str());
            }
            Err(e) => self.print(ct_error(lang, e)),
        }
    }

    /// `containers rmvol`: asks, then deletes a volume and its files.
    fn ct_rmvol(&mut self, d: &mut Display, win: &mut Surface, name: &str) {
        let lang = self.lang;
        let mut q = Text::<240>::new();
        let ask = tr(lang, "term.ct.rmvol_ask");
        let (before, after) = ask.split_once("{}").unwrap_or((ask, ""));
        let _ = write!(q, "{before}{name}{after} {}", tr(lang, "term.yes_no"));
        self.print(q.as_str());
        self.present(d, win);
        let yes = wait_yes_no(d, lang);
        println!(
            "terminal: the user {} the deletion of a volume",
            if yes { "confirmed" } else { "declined" }
        );
        if !yes {
            return self.print(tr(lang, "term.ct.rmvol_kept"));
        }
        let r = self.containers.as_mut().map(|c| c.remove_volume(name));
        let mut t = Text::<240>::new();
        let _ = match r {
            Some(Ok(())) => write!(t, "{} {name}", tr(lang, "term.ct.volume_removed")),
            Some(Err(syscall::ENOENT)) => {
                write!(t, "{name}: {}", tr(lang, "term.ct.no_such_volume"))
            }
            Some(Err(e)) => write!(t, "{name}: {}", ct_error(lang, e)),
            None => Ok(()),
        };
        self.print(t.as_str());
    }

    /// `containers volumes`: the named volumes and their size.
    fn ct_volumes(&mut self) {
        let lang = self.lang;
        let Some(c) = self.containers.as_mut() else { return };
        match c.volumes() {
            Ok((0, _)) => self.print(tr(lang, "term.ct.no_volumes")),
            Ok((_, list)) => {
                let mut text = Text::<4096>::new();
                for l in list.lines() {
                    let (name, bytes) = l.split_once('\t').unwrap_or((l, "0"));
                    let _ = writeln!(text, "{name}  {bytes} {}", tr(lang, "term.ct.bytes"));
                }
                let shown = text.as_str().trim_end_matches('\n');
                let mut copy = Text::<4096>::new();
                let _ = copy.write_str(shown);
                self.print(copy.as_str());
            }
            Err(e) => self.print(ct_error(lang, e)),
        }
    }

    /// Waits for the job to finish, keeping the window drawn; Escape stops
    /// a running container.
    fn ct_wait(&mut self, d: &mut Display, win: &mut Surface) -> Option<ct::Job> {
        loop {
            self.present(d, win);
            self.ct_events(d);
            let job = self.containers.as_mut()?.job().ok()?;
            if job.state != ct::JOB_RUNNING {
                return Some(job);
            }
            syscall::sleep_ms(200);
        }
    }

    fn ct_pull(&mut self, d: &mut Display, win: &mut Surface, image: &str) {
        let lang = self.lang;
        let Some(c) = self.containers.as_mut() else { return };
        let mut host = Text::<128>::new();
        match c.pull(image, false) {
            Ok(None) => {}
            Ok(Some(h)) => {
                let _ = host.write_str(h);
            }
            Err(e) => return self.print(ct_error(lang, e)),
        }
        if !host.as_str().is_empty() {
            let mut t = Text::<1400>::new();
            let _ = write!(t, "{}", tr(lang, "term.ct.notice").replace_host(host.as_str()));
            self.print(t.as_str());
            let mut q = Text::<120>::new();
            let _ = write!(q, "{} {}", tr(lang, "term.ct.notice_ask"), tr(lang, "term.yes_no"));
            self.print(q.as_str());
            self.present(d, win);
            let yes = wait_yes_no(d, lang);
            println!(
                "terminal: the user {} the registry notice",
                if yes { "accepted" } else { "declined" }
            );
            if !yes {
                return self.print(tr(lang, "term.ct.not_pulled"));
            }
            let r = self.containers.as_mut().map(|c| c.pull(image, true));
            if let Some(Err(e)) = r {
                return self.print(ct_error(lang, e));
            }
        }
        let mut t = Text::<240>::new();
        let _ = write!(t, "{} {image}", tr(lang, "term.ct.pulling"));
        self.print(t.as_str());
        let Some(job) = self.ct_wait(d, win) else { return };
        let mut t = Text::<400>::new();
        let msg = self.containers.as_ref().map(|c| c.message(&job)).unwrap_or("");
        let key = if job.state == ct::JOB_DONE { "term.ct.pulled" } else { "term.ct.pull_failed" };
        let _ = write!(t, "{}: {msg}", tr(lang, key));
        self.print(t.as_str());
    }

    #[allow(clippy::too_many_arguments)]
    fn ct_run(
        &mut self,
        d: &mut Display,
        win: &mut Surface,
        image: &str,
        args: &[&str],
        ports: &[&str],
        volumes: &[&str],
        background: bool,
    ) {
        let lang = self.lang;
        // The same rule as containersd's and netd's, said before anything
        // starts.
        for p in ports {
            let ok = p.split_once(':').is_some_and(|(o, i)| {
                o.parse::<u16>().is_ok_and(|o| (1024..49152).contains(&o))
                    && i.parse::<u16>().is_ok_and(|i| i != 0)
            });
            if !ok {
                let mut t = Text::<240>::new();
                let _ = write!(t, "{p}: {}", tr(lang, "term.ct.bad_port"));
                return self.print(t.as_str());
            }
        }
        for v in volumes {
            let ok = v.split_once(':').is_some_and(|(name, path)| {
                let b = name.as_bytes();
                !b.is_empty()
                    && b.len() <= 64
                    && b[0].is_ascii_alphanumeric()
                    && b.iter()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(c))
                    && path.len() > 1
                    && path.starts_with('/')
                    && !path.split('/').any(|p| p == "..")
            });
            if !ok {
                let mut t = Text::<240>::new();
                let _ = write!(t, "{v}: {}", tr(lang, "term.ct.bad_volume"));
                return self.print(t.as_str());
            }
        }
        let Some(c) = self.containers.as_mut() else { return };
        if let Err(e) = c.run_with(image, args, ports, volumes) {
            let mut t = Text::<240>::new();
            let _ = write!(t, "{image}: {}", ct_error(lang, e));
            return self.print(t.as_str());
        }
        if !ports.is_empty() {
            let mut t = Text::<400>::new();
            let _ = write!(t, "{}", tr(lang, "term.ct.published"));
            for p in ports {
                let _ = write!(t, " {p}");
            }
            self.print(t.as_str());
        }
        if !volumes.is_empty() {
            let mut t = Text::<400>::new();
            let _ = write!(t, "{}", tr(lang, "term.ct.volumes_used"));
            for v in volumes {
                let _ = write!(t, " {v}");
            }
            self.print(t.as_str());
        }
        let mut t = Text::<700>::new();
        if background {
            println!("terminal: the container runs in the background");
            let _ = write!(
                t,
                "{} {image}. {}",
                tr(lang, "term.ct.background"),
                tr(lang, "term.ct.background_how")
            );
            return self.print(t.as_str());
        }
        let _ =
            write!(t, "{} {image} {}", tr(lang, "term.ct.starting"), tr(lang, "term.ct.escape"));
        self.print(t.as_str());
        // The output as it comes: shown, logged only as a count.
        self.private = Some(0);
        self.new_line();
        let mut at = 0;
        let job = loop {
            self.present(d, win);
            self.ct_events(d);
            let Some(job) = self.containers.as_mut().and_then(|c| c.job().ok()) else { break None };
            self.ct_output(&mut at);
            if job.state != ct::JOB_RUNNING {
                break Some(job);
            }
            syscall::sleep_ms(200);
        };
        // What came after the last look, from the finished job.
        self.ct_output(&mut at);
        self.ct_output_end();
        let Some(job) = job else { return };
        if job.state == ct::JOB_FAILED {
            let mut t = Text::<400>::new();
            let msg = self.containers.as_ref().map(|c| c.message(&job)).unwrap_or("");
            let _ = write!(t, "{}: {msg}", tr(lang, "term.ct.run_failed"));
            return self.print(t.as_str());
        }
        self.ct_ending(&job);
    }

    /// Escape stops the running container; closing the window ends the
    /// Terminal (a container keeps running).
    fn ct_events(&mut self, d: &mut Display) {
        while let Some(e) = d.next_event() {
            if e.is(EventKind::Close) {
                syscall::exit(0);
            }
            if e.is(EventKind::Key) && e.code == key::ESCAPE {
                let _ = self.containers.as_mut().map(|c| c.stop());
            }
        }
    }

    /// Appends the container's output from byte `at` on.
    fn ct_output(&mut self, at: &mut usize) {
        let mut chunk = [0u8; 4096];
        loop {
            let n = match self.containers.as_mut().map(|c| c.log(*at)) {
                Some(Ok(b)) if !b.is_empty() => {
                    let n = b.len().min(chunk.len());
                    chunk[..n].copy_from_slice(&b[..n]);
                    n
                }
                _ => return,
            };
            // Whole UTF-8 characters only; the rest comes with the next piece.
            let text = match core::str::from_utf8(&chunk[..n]) {
                Ok(t) => t,
                Err(e) if e.valid_up_to() > 0 => {
                    core::str::from_utf8(&chunk[..e.valid_up_to()]).unwrap_or("")
                }
                Err(_) => "?",
            };
            let used = text.len().max(1);
            self.append(text);
            *at += used;
        }
    }

    /// Ends a stretch of container output: the line after its last newline
    /// stays out, and the log gets the number of lines.
    fn ct_output_end(&mut self) {
        let last = (self.first + self.count - 1) % KEEP;
        if self.lines[last].as_str().is_empty() {
            self.count -= 1;
        } else {
            self.log_last();
        }
        let lines = self.private.take().unwrap_or(0);
        println!("terminal: the container printed {lines} line(s)");
    }

    /// How a finished run ended.
    fn ct_ending(&mut self, job: &ct::Job) {
        let lang = self.lang;
        let mut t = Text::<200>::new();
        let _ = match job.ran & ct::RAN_MASK {
            ct::RAN_EXITED => write!(t, "{} {}", tr(lang, "term.ct.exited"), job.code),
            ct::RAN_NOT_STARTED => write!(t, "{} ({})", tr(lang, "term.ct.not_started"), job.code),
            ct::RAN_NOT_PREPARED => write!(t, "{}", tr(lang, "term.ct.not_prepared")),
            _ => write!(t, "{}", tr(lang, "term.ct.stopped")),
        };
        self.print(t.as_str());
        if job.ran & ct::RAN_VOLUMES_UNSAVED != 0 {
            self.print(tr(lang, "term.ct.volumes_unsaved"));
        }
    }

    /// `containers ps`: what runs now, or how the last job ended.
    fn ct_ps(&mut self) {
        let lang = self.lang;
        let Some(c) = self.containers.as_mut() else { return };
        let job = match c.job() {
            Ok(j) => j,
            Err(e) => return self.print(ct_error(lang, e)),
        };
        let mut name = Text::<240>::new();
        let _ = name.write_str(c.message(&job));
        let mut t = Text::<400>::new();
        let _ = match (job.state, job.kind) {
            (ct::JOB_RUNNING, ct::KIND_RUN) => {
                write!(
                    t,
                    "{} {} ({} {})",
                    tr(lang, "term.ct.running"),
                    name.as_str(),
                    job.log_len,
                    tr(lang, "term.ct.bytes")
                )
            }
            (ct::JOB_RUNNING, _) => write!(t, "{} {}", tr(lang, "term.ct.pulling"), name.as_str()),
            _ => write!(t, "{}", tr(lang, "term.ct.none_running")),
        };
        self.print(t.as_str());
    }

    /// `containers logs`: the output of the running container, or of the
    /// last one.
    fn ct_logs(&mut self) {
        let lang = self.lang;
        let job = self.containers.as_mut().and_then(|c| c.job().ok());
        if !job.is_some_and(|j| j.kind == ct::KIND_RUN) {
            return self.print(tr(lang, "term.ct.no_logs"));
        }
        self.private = Some(0);
        self.new_line();
        let mut at = 0;
        self.ct_output(&mut at);
        self.ct_output_end();
        if at == 0 {
            self.print(tr(lang, "term.ct.no_output"));
        }
    }

    fn present(&self, d: &Display, win: &mut Surface) {
        let mut c = Canvas::new(win.pixels(), W, H, W as usize);
        self.draw(&mut c);
        let _ = d.present_all(win);
    }

    // ---- drawing --------------------------------------------------------

    fn draw(&self, c: &mut Canvas) {
        c.fill_rect(Rect::new(0, 0, W, H), color::surface());
        // The rows: the last lines of the output, then the prompt.
        let rows = VISIBLE;
        let total = self.count + 1;
        let last = total.saturating_sub(self.back);
        let top = last.saturating_sub(rows);
        let base = PAD + self.mono.baseline();
        let prompt = self.prompt();
        for (row, i) in (top..last).enumerate() {
            let y = base + row as i32 * LINE_H;
            if i < self.count {
                self.mono.draw(c, PAD, y, self.line(i).as_str(), color::foreground());
            } else {
                let x = self.mono.draw(c, PAD, y, prompt.as_str(), color::primary());
                let x = self.mono.draw(c, x, y, self.input.as_str(), color::foreground());
                let cursor = Rect::new(x + 1, y - self.mono.baseline() + 2, 8, LINE_H - 4);
                c.fill_rect(cursor, color::muted());
            }
        }
    }
}

/// Writes `template` with its first `{}` replaced by `a` and the second by
/// `b`.
fn fill(out: &mut impl Write, template: &str, a: &str, b: &str) -> core::fmt::Result {
    let mut parts = template.splitn(3, "{}");
    out.write_str(parts.next().unwrap_or(""))?;
    for (part, with) in parts.zip([a, b]) {
        write!(out, "{with}{part}")?;
    }
    Ok(())
}

/// Waits for y and n (s and n in Italian); Escape counts as no.
fn wait_yes_no(d: &mut Display, lang: Lang) -> bool {
    let yes = if lang == Lang::Italian { 's' } else { 'y' };
    loop {
        if d.wait().is_err() {
            return false;
        }
        while let Some(e) = d.next_event() {
            if e.is(EventKind::Close) {
                syscall::exit(0);
            }
            if e.is(EventKind::Key) {
                match e.code {
                    c if c == yes as u32 || c == yes.to_ascii_uppercase() as u32 => return true,
                    c if c == 'n' as u32 || c == 'N' as u32 || c == key::ESCAPE => return false,
                    _ => {}
                }
            }
        }
    }
}

/// What an error from containersd means, in the user's language.
fn ct_error(lang: Lang, e: i64) -> &'static str {
    tr(
        lang,
        match e {
            syscall::ENOENT => "term.ct.not_pulled_yet",
            syscall::EBUSY => "term.ct.busy",
            syscall::EINVAL => "term.ct.bad_name",
            _ => "term.ct.error",
        },
    )
}

/// `{host}` in a catalog text replaced by a registry host.
trait ReplaceHost {
    fn replace_host<'a>(&'a self, host: &'a str) -> HostText<'a>;
}

impl ReplaceHost for str {
    fn replace_host<'a>(&'a self, host: &'a str) -> HostText<'a> {
        HostText(self, host)
    }
}

struct HostText<'a>(&'a str, &'a str);

impl core::fmt::Display for HostText<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let mut parts = self.0.split("{host}");
        if let Some(p) = parts.next() {
            f.write_str(p)?;
        }
        for p in parts {
            f.write_str(self.1)?;
            f.write_str(p)?;
        }
        Ok(())
    }
}

/// A dotted IPv4 address (`10.0.2.2`).
fn parse_ipv4(text: &str) -> Option<Ipv4> {
    let mut b = [0u8; 4];
    let mut parts = text.split('.');
    for x in b.iter_mut() {
        *x = parts.next()?.parse().ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(Ipv4::new(b[0], b[1], b[2], b[3]))
}

/// A size in bytes, short (B, KB, MB, GB).
struct Size(u64);

impl core::fmt::Display for Size {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let mut t = Text::<16>::new();
        let n = self.0;
        let _ = match n {
            0..1024 => write!(t, "{n} B"),
            1024..1_048_576 => write!(t, "{} KB", n.div_ceil(1024)),
            1_048_576..1_073_741_824 => {
                write!(t, "{}.{} MB", n >> 20, ((n % (1 << 20)) * 10) >> 20)
            }
            _ => write!(t, "{}.{} GB", n >> 30, ((n % (1 << 30)) * 10) >> 30),
        };
        f.pad(t.as_str())
    }
}

fn main() -> i32 {
    let lang = Lang::from_index(libfoddi::start_args()[0] & 0xff);
    let Ok(mut d) = Display::connect(0) else { return 1 };
    foddi_gfx::theme::apply(d.appearance);
    let _fonts = Fonts::load();
    let mono = Font::parse(MONO);
    let Ok(mut win) = d.create(
        W,
        H,
        PLACE_AUTO,
        PLACE_AUTO,
        LAYER_NORMAL | FLAG_DECORATED,
        tr(lang, "app.terminal"),
    ) else {
        return 1;
    };
    let mut cwd = PathText::new();
    let _ = cwd.write_str("/disk");
    let mut term = Term {
        lang,
        mono: &mono,
        lines: [Line::EMPTY; KEEP],
        first: 0,
        count: 0,
        back: 0,
        input: Line::EMPTY,
        history: [Line::EMPTY; HISTORY],
        history_len: 0,
        history_at: None,
        cwd,
        mounts: [const { None }; MOUNTS],
        net: None,
        claude: None,
        question: None,
        implicit: false,
        sentences_ok: None,
        private: None,
        containers: None,
        containers_cmd: None,
        done: false,
    };
    if term.mount_of("/disk").is_err() {
        term.cwd = PathText::new();
        let _ = term.cwd.write_str("/");
    }
    term.print(tr(lang, "term.welcome"));
    term.present(&d, &mut win);
    let _ = d.show(&win, true);
    println!("terminal: ready in {}", term.cwd.as_str());
    loop {
        if d.wait().is_err() {
            return 1;
        }
        let mut dirty = false;
        while let Some(e) = d.next_event() {
            if e.is(EventKind::Close) {
                println!("terminal: closed");
                return 0;
            }
            if e.is(EventKind::AppearanceChanged) {
                foddi_gfx::theme::apply(e.code);
                dirty = true;
            } else if e.is(EventKind::Key) {
                term.key(&d, e.code);
                dirty = true;
            } else if e.is(EventKind::Scroll) {
                term.scroll(e.code as i32 * 3);
                dirty = true;
            }
        }
        if term.done {
            println!("terminal: closed");
            return 0;
        }
        if dirty {
            term.present(&d, &mut win);
        }
        if term.question.is_some() {
            term.ask(&mut d, &mut win);
            term.present(&d, &mut win);
        }
        if let Some(c) = term.containers_cmd.take() {
            term.containers(&mut d, &mut win, c.as_str());
            term.present(&d, &mut win);
        }
    }
}
