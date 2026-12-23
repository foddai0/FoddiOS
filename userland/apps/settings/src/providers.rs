//! AI agents > Agents and tasks (ADR-0064): the AI services FoddiOS may
//! use besides Claude, their keys, which of them does each task, and the
//! weekly security review.
//!
//! Before an agent is saved the page says where the requests will go:
//! who runs the service, under which terms, and what is sent; "Details"
//! on an agent's row shows it again. The facts
//! were read from the providers' own pages on [`CHECKED`]; they are not
//! legal advice and the provider's current terms are what counts.
//!
//! The keys go to `claude-d` and stay there (encrypted on the disk);
//! Settings never gets one back and never logs one.

use crate::{CONTENT_W, CONTENT_X, Settings, Target};
use core::fmt::Write;
use foddi_agents::route::{Agent, Config, PER_TASK, PROVIDERS, Task, dollars, host};
use foddi_agents::{Name, Provider};
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Rect};
use foddi_locale::{Text, tr};
use libfoddi::display::key;
use libfoddi::println;

/// The day the notices below were checked against the providers' pages.
const CHECKED: &str = "2026-12-19";

/// The services the page can add: kind, name on the button, the name
/// proposed for the agent, the notice shown before saving.
const KINDS: [(Provider, &str, &str, &str); 4] = [
    (Provider::OpenAi, "settings.agents.kind.openai", "OpenAI", "settings.agents.notice.openai"),
    (
        Provider::Moonshot,
        "settings.agents.kind.moonshot",
        "Kimi",
        "settings.agents.notice.moonshot",
    ),
    (Provider::Custom, "settings.agents.kind.custom", "", "settings.agents.notice.custom"),
    (Provider::Local, "settings.agents.kind.local", "", "settings.agents.notice.local"),
];
const CUSTOM: usize = 2;
/// A model on this computer (ADR-0055): no host, no key.
const LOCAL: usize = 3;

/// The tasks that can be given to an agent, with their labels and the
/// word for the log. Repairs are not here: they follow FoddiOS's own rules
/// and ask nobody.
const TASKS: [(Task, &str, &str); 4] = [
    (Task::Chat, "settings.agents.task.chat", "chat"),
    (Task::Analysis, "settings.agents.task.analysis", "diagnosis"),
    (Task::Optimization, "settings.agents.task.optimization", "optimization"),
    (Task::Security, "settings.agents.task.security", "security"),
];

/// Whether an agent can do a task: the optimization works through tools,
/// which local models do not get.
fn can_do(agent: &Agent, task: Task) -> bool {
    agent.kind != Provider::Local || task != Task::Optimization
}

/// Agents shown (and that the page lets the user have): Claude and three
/// more.
const SHOWN: usize = 4;
const AGENT_ROW_H: i32 = 34;
const LIST: Rect = Rect::new(CONTENT_X, 76, CONTENT_W, 40 + SHOWN as i32 * AGENT_ROW_H + 6);
const ADD_Y: i32 = LIST.y + LIST.h + 8;
const TASK_ROW_H: i32 = 36;
const TASK_CARD: Rect =
    Rect::new(CONTENT_X, ADD_Y + 42, CONTENT_W, 42 + TASKS.len() as i32 * TASK_ROW_H + 6);
const REVIEW: Rect = Rect::new(CONTENT_X, TASK_CARD.y + TASK_CARD.h + 8, CONTENT_W, 108);

/// The form: name, model, host, path, key and the user's own prices.
const FIELDS: usize = 7;
const F_NAME: usize = 0;
const F_MODEL: usize = 1;
const F_HOST: usize = 2;
const F_PATH: usize = 3;
const F_KEY: usize = 4;
const F_IN: usize = 5;
const F_OUT: usize = 6;
const FIELD_LABELS: [&str; FIELDS] = [
    "settings.agents.field.name",
    "settings.agents.field.model",
    "settings.agents.field.host",
    "settings.agents.field.path",
    "settings.agents.field.key",
    "settings.agents.field.price_in",
    "settings.agents.field.price_out",
];
const FIELD_ROW_H: i32 = 62;
const KEY_MAX: usize = foddi_agents::keys::KEY_MAX;
const BUTTONS_Y: i32 = 582;
/// Model files offered in the form of a local agent.
const FILES: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    /// Opens the form for a kind of service (index into the kinds).
    Add(usize),
    /// Removes the agent in a slot.
    Remove(usize),
    /// Shows where the data of the agent in a slot goes.
    Details(usize),
    /// Adds the agent in a slot to a task (index into the tasks), or
    /// takes it out.
    Route(usize, usize),
    /// Turns the weekly security review on or off.
    Review,
    Field(usize),
    /// Takes a model file of the list.
    File(usize),
    Save,
    Cancel,
}

pub struct Form {
    kind: usize,
    /// Every field but the key, which is kept apart to be wiped.
    text: [Text<64>; FIELDS],
    /// The model files on the disk, for a local agent.
    files: [Option<Name<40>>; FILES],
    key: [u8; KEY_MAX],
    key_len: usize,
    focus: usize,
}

impl Form {
    fn new(kind: usize) -> Form {
        let mut text = [const { Text::new() }; FIELDS];
        let _ = text[F_NAME].write_str(KINDS[kind].2);
        if kind == CUSTOM {
            let _ = text[F_PATH].write_str("/v1");
        }
        Form { kind, text, files: [None; FILES], key: [0; KEY_MAX], key_len: 0, focus: F_NAME }
    }

    /// Whether the form has this field: only a service of the user's own
    /// choice has a host and a path to enter.
    fn has(&self, field: usize) -> bool {
        match field {
            F_HOST | F_PATH => self.kind == CUSTOM,
            F_KEY | F_IN | F_OUT => self.kind != LOCAL,
            _ => true,
        }
    }

    fn rect(&self, field: usize) -> Rect {
        let half = (CONTENT_W - 12) / 2;
        let row = |r: i32| 84 + r * FIELD_ROW_H + 20;
        let key_row = if self.kind == CUSTOM { 2 } else { 1 };
        match field {
            F_NAME => Rect::new(CONTENT_X, row(0), half, 34),
            F_MODEL => Rect::new(CONTENT_X + half + 12, row(0), half, 34),
            F_HOST => Rect::new(CONTENT_X, row(1), half, 34),
            F_PATH => Rect::new(CONTENT_X + half + 12, row(1), half, 34),
            F_KEY => Rect::new(CONTENT_X, row(key_row), half, 34),
            F_IN => Rect::new(CONTENT_X + half + 12, row(key_row), (half - 12) / 2, 34),
            _ => {
                let w = (half - 12) / 2;
                Rect::new(CONTENT_X + CONTENT_W - w, row(key_row), w, 34)
            }
        }
    }

    fn complete(&self) -> bool {
        (self.key_len > 0 || !self.has(F_KEY))
            && (0..4).all(|i| !self.has(i) || !self.text[i].as_str().is_empty())
    }

    /// The button of a model file.
    fn file_rect(&self, i: usize) -> Rect {
        let w = (CONTENT_W - 24) / 3;
        let y = self.rect(F_MODEL).bottom() + 34;
        Rect::new(CONTENT_X + (i % 3) as i32 * (w + 12), y + (i / 3) as i32 * 42, w, 34)
    }

    /// Where the last field of the form ends.
    fn fields_bottom(&self) -> i32 {
        if self.kind != LOCAL {
            return self.rect(F_KEY).bottom();
        }
        match self.files.iter().flatten().count() {
            // One line says that there is none.
            0 => self.rect(F_MODEL).bottom() + 28,
            n => self.file_rect(n - 1).bottom(),
        }
    }

    /// The user's own price: `Ok(None)` when both fields are empty.
    fn price(&self) -> Result<Option<(u32, u32)>, ()> {
        match (self.text[F_IN].as_str(), self.text[F_OUT].as_str()) {
            ("", "") => Ok(None),
            (i, o) => Ok(Some((dollars(i).ok_or(())?, dollars(o).ok_or(())?))),
        }
    }

    fn wipe(&mut self) {
        for b in self.key.iter_mut() {
            // SAFETY: a valid, aligned byte of the form; the volatile
            // write keeps the compiler from dropping the wipe.
            unsafe { core::ptr::write_volatile(b, 0) };
        }
        self.key_len = 0;
    }
}

pub struct Page {
    /// `None` until claude-d answered.
    config: Option<Config>,
    /// Bit `n`: the agent in slot `n` has a key saved.
    with_key: u64,
    form: Option<Form>,
    /// The agent whose details show.
    details: Option<usize>,
    /// Why the last save did not work.
    note: Option<&'static str>,
}

impl Page {
    pub const fn new() -> Page {
        Page { config: None, with_key: 0, form: None, details: None, note: None }
    }

    /// The slots shown, in order.
    fn shown(&self) -> [Option<usize>; SHOWN] {
        let mut out = [None; SHOWN];
        let Some(c) = &self.config else { return out };
        let slots = (0..PROVIDERS).filter(|&s| c.agents[s].is_some());
        for (i, s) in slots.take(SHOWN).enumerate() {
            out[i] = Some(s);
        }
        out
    }

    fn full(&self) -> bool {
        self.shown()[SHOWN - 1].is_some()
    }

    /// A task's slots in order of preference.
    fn route(&self, task: Task) -> ([usize; PER_TASK], usize) {
        let mut slots = [usize::MAX; PER_TASK];
        let mut n = 0;
        if let Some(c) = &self.config {
            for (slot, _) in c.agents_for(task).take(PER_TASK) {
                slots[n] = slot;
                n += 1;
            }
        }
        (slots, n)
    }
}

fn remove_rect(row: usize) -> Rect {
    let y = LIST.y + 40 + row as i32 * AGENT_ROW_H;
    Rect::new(LIST.right() - 20 - 88, y + 2, 88, 30)
}

fn details_rect(row: usize) -> Rect {
    let r = remove_rect(row);
    Rect::new(r.x - 8 - 88, r.y, 88, r.h)
}

fn add_rect(kind: usize) -> Rect {
    let (x, w) = [(108, 76), (190, 148), (344, 132), (482, CONTENT_W - 482)][kind];
    Rect::new(CONTENT_X + x, ADD_Y, w, 34)
}

fn chip_rect(task: usize, row: usize) -> Rect {
    let w = (CONTENT_W - 40 - 160 - 3 * 6) / 4;
    let y = TASK_CARD.y + 40 + task as i32 * TASK_ROW_H;
    Rect::new(TASK_CARD.x + 20 + 160 + row as i32 * (w + 6), y + 2, w, 32)
}

fn review_rect() -> Rect {
    Rect::new(REVIEW.right() - 20 - ui::TOGGLE_W, REVIEW.y + 14, ui::TOGGLE_W, ui::TOGGLE_H)
}

fn save_rect() -> Rect {
    Rect::new(CONTENT_X + CONTENT_W - 220, BUTTONS_Y, 220, 34)
}

fn cancel_rect() -> Rect {
    Rect::new(save_rect().x - 12 - 100, BUTTONS_Y, 100, 34)
}

impl Settings<'_> {
    /// Reads the agents and the routes from claude-d.
    pub fn load_providers(&mut self) {
        if self.claude.is_none() {
            self.claude = libfoddi::claude::Claude::connect(1, crate::CLAUDE_BUF).ok();
        }
        self.providers.config = None;
        let Some(cl) = self.claude.as_mut() else { return };
        match cl.agents() {
            Ok((text, with_key)) => {
                let config = Config::parse(text);
                self.providers.config = Some(config);
                self.providers.with_key = with_key;
                println!(
                    "settings: agents: {} agent(s), {} with a key, security review {}",
                    config.agents.iter().flatten().count(),
                    with_key.count_ones(),
                    if config.review { "on" } else { "off" }
                );
                for (task, _, word) in TASKS {
                    let mut order = Text::<32>::new();
                    for (slot, _) in config.agents_for(task) {
                        let _ = write!(order, " {slot}");
                    }
                    println!("settings: agents: {word} asks{}", order.as_str());
                }
            }
            Err(e) => println!("settings: the agents are not available (error {e})"),
        }
    }

    pub fn providers_target(&self, x: i32, y: i32) -> Option<Target> {
        let p = &self.providers;
        if let Some(form) = &p.form {
            if save_rect().contains(x, y) {
                return form.complete().then_some(Target::Agent(Action::Save));
            }
            if cancel_rect().contains(x, y) {
                return Some(Target::Agent(Action::Cancel));
            }
            if let Some(i) =
                (0..FILES).find(|&i| form.files[i].is_some() && form.file_rect(i).contains(x, y))
            {
                return Some(Target::Agent(Action::File(i)));
            }
            return (0..FIELDS)
                .find(|&i| form.has(i) && form.rect(i).contains(x, y))
                .map(|i| Target::Agent(Action::Field(i)));
        }
        if p.details.is_some() {
            return save_rect().contains(x, y).then_some(Target::Agent(Action::Cancel));
        }
        let config = p.config.as_ref()?;
        if review_rect().contains(x, y) {
            return Some(Target::Agent(Action::Review));
        }
        for (row, slot) in p.shown().iter().enumerate() {
            let Some(slot) = *slot else { continue };
            if slot > 0 && remove_rect(row).contains(x, y) {
                return Some(Target::Agent(Action::Remove(slot)));
            }
            if details_rect(row).contains(x, y) {
                return Some(Target::Agent(Action::Details(slot)));
            }
            let Some(agent) = &config.agents[slot] else { continue };
            if let Some(t) = (0..TASKS.len())
                .find(|&t| can_do(agent, TASKS[t].0) && chip_rect(t, row).contains(x, y))
            {
                return Some(Target::Agent(Action::Route(t, slot)));
            }
        }
        if !p.full() {
            return (0..KINDS.len())
                .find(|&k| add_rect(k).contains(x, y))
                .map(|k| Target::Agent(Action::Add(k)));
        }
        None
    }

    pub fn providers_click(&mut self, a: Action) {
        match a {
            Action::Add(kind) => {
                self.providers.note = None;
                let mut form = Form::new(kind);
                if kind == LOCAL {
                    form.files = model_files();
                }
                self.providers.form = Some(form);
                println!("settings: agents: form for a new agent ({})", KINDS[kind].0.word());
            }
            Action::Field(i) => {
                if let Some(form) = self.providers.form.as_mut() {
                    form.focus = i;
                }
            }
            Action::Cancel => self.close_form(),
            Action::Save => self.save_agent(),
            Action::Remove(slot) => {
                let Some(mut config) = self.providers.config else { return };
                config.remove(slot);
                if self.send_agents(&config) {
                    println!("settings: agents: agent {slot} removed");
                }
                self.load_providers();
            }
            Action::Details(slot) => {
                self.providers.details = Some(slot);
                println!("settings: agents: details of agent {slot}");
            }
            Action::File(i) => {
                let Some(form) = self.providers.form.as_mut() else { return };
                let Some(file) = form.files[i] else { return };
                form.text[F_MODEL] = Text::new();
                let _ = form.text[F_MODEL].write_str(file.as_str());
                // A name is needed too: the file's, until the user types one.
                if form.text[F_NAME].as_str().is_empty() {
                    let stem = file.as_str().rsplit_once('.').map_or(file.as_str(), |(s, _)| s);
                    let stem = &stem[..stem.len().min(24)];
                    let _ = form.text[F_NAME].write_str(stem);
                }
                self.providers.note = None;
                println!("settings: agents: model file {} chosen", i + 1);
            }
            Action::Review => {
                let Some(mut config) = self.providers.config else { return };
                config.review = !config.review;
                self.send_agents(&config);
                self.load_providers();
            }
            Action::Route(task, slot) => {
                let Some(mut config) = self.providers.config else { return };
                let task = TASKS[task].0;
                let (mut slots, mut n) = self.providers.route(task);
                if let Some(at) = slots[..n].iter().position(|&s| s == slot) {
                    // A task keeps at least one agent.
                    if n == 1 {
                        return;
                    }
                    slots.copy_within(at + 1..n, at);
                    n -= 1;
                } else if n < PER_TASK {
                    slots[n] = slot;
                    n += 1;
                } else {
                    return;
                }
                config.set_route(task, &slots[..n]);
                self.send_agents(&config);
                self.load_providers();
            }
        }
    }

    fn close_form(&mut self) {
        if let Some(form) = self.providers.form.as_mut() {
            form.wipe();
        }
        self.providers.form = None;
        self.providers.details = None;
        self.providers.note = None;
    }

    fn send_agents(&mut self, config: &Config) -> bool {
        let mut text = [0u8; 2048];
        let Some(n) = config.write(&mut text) else { return false };
        let text = core::str::from_utf8(&text[..n]).unwrap_or("");
        let Some(cl) = self.claude.as_mut() else { return false };
        match cl.set_agents(text) {
            Ok(()) => true,
            Err(e) => {
                println!("settings: the agents were not saved (error {e})");
                false
            }
        }
    }

    /// Saves the agent of the form, then its key.
    fn save_agent(&mut self) {
        let Some(form) = self.providers.form.as_ref() else { return };
        let Some(mut config) = self.providers.config else { return };
        let kind = KINDS[form.kind].0;
        let custom = form.kind == CUSTOM;
        let name = Name::<24>::new(form.text[F_NAME].as_str());
        let model = Name::<40>::new(form.text[F_MODEL].as_str());
        let host_name = if custom { host(form.text[F_HOST].as_str()) } else { Some(Name::empty()) };
        let path = form.text[F_PATH].as_str();
        let path = if custom {
            Name::<32>::new(path).filter(|_| path.starts_with('/'))
        } else {
            Some(Name::empty())
        };
        let (Some(name), Some(model)) = (name, model) else {
            self.providers.note = Some("settings.agents.err.name");
            return;
        };
        let (Some(host), Some(path)) = (host_name, path) else {
            self.providers.note = Some("settings.agents.err.host");
            return;
        };
        let Ok(price) = form.price() else {
            self.providers.note = Some("settings.agents.err.price");
            return;
        };
        let Some(slot) = (1..PROVIDERS).find(|&s| config.agents[s].is_none()) else { return };
        config.agents[slot] = Some(Agent { kind, name, model, host, path, price });
        if !self.send_agents(&config) {
            self.providers.note = Some("settings.agents.err.save");
            return;
        }
        let saved = match (self.providers.form.as_ref(), self.claude.as_mut()) {
            // A model on this computer has no key.
            (Some(form), _) if !form.has(F_KEY) => Ok(true),
            (Some(form), Some(cl)) => {
                let key = core::str::from_utf8(&form.key[..form.key_len]).unwrap_or("");
                cl.set_agent_key(slot, key)
            }
            _ => Err(libfoddi::syscall::EINVAL),
        };
        match saved {
            Ok(_) => {
                let with = if kind == Provider::Local { "" } else { " with its key" };
                println!("settings: agents: agent {slot} ({}) added{with}", kind.word())
            }
            Err(e) => {
                println!("settings: agents: the key of agent {slot} was not saved (error {e})")
            }
        }
        self.close_form();
        self.load_providers();
    }

    /// A key typed while the form is open goes into its field.
    pub fn providers_key(&mut self, k: u32) -> bool {
        if self.page != crate::Page::Providers {
            return false;
        }
        if self.providers.details.is_some() && k == key::ENTER {
            self.close_form();
            return true;
        }
        let Some(form) = self.providers.form.as_mut() else { return false };
        let step = |from: usize, forward: bool, form: &Form| {
            let mut i = from;
            loop {
                i = if forward { (i + 1) % FIELDS } else { (i + FIELDS - 1) % FIELDS };
                if form.has(i) {
                    return i;
                }
            }
        };
        if k == key::ENTER {
            if form.complete() {
                self.save_agent();
            }
            return true;
        }
        if k == key::TAB {
            form.focus = step(form.focus, true, form);
        } else if k == key::TAB | key::SHIFT {
            form.focus = step(form.focus, false, form);
        } else if form.focus == F_KEY {
            if k == key::BACKSPACE {
                if form.key_len == 0 {
                    return false;
                }
                form.key_len -= 1;
                form.key[form.key_len] = 0;
            } else if (0x21..0x7f).contains(&k) && form.key_len < KEY_MAX {
                form.key[form.key_len] = k as u8;
                form.key_len += 1;
            } else {
                return false;
            }
        } else {
            let field = &mut form.text[form.focus];
            let len = field.as_str().len();
            if k == key::BACKSPACE {
                if len == 0 {
                    return false;
                }
                let mut shorter = Text::<64>::new();
                let _ = shorter.write_str(&field.as_str()[..len - 1]);
                *field = shorter;
            } else if let Some(ch) = char::from_u32(k).filter(|c| c.is_ascii_graphic() && len < 63)
            {
                // No spaces: the names are words of a one-line format.
                let _ = field.write_char(ch);
            } else {
                return false;
            }
        }
        self.providers.note = None;
        true
    }

    fn agent_state(&self, a: Action) -> State {
        self.state(Target::Agent(a))
    }

    pub fn draw_providers(&self, c: &mut Canvas) {
        let l = self.lang;
        let f = self.f;
        if let Some(form) = &self.providers.form {
            self.draw_agent_form(c, form);
            return;
        }
        if let Some(slot) = self.providers.details {
            self.draw_agent_details(c, slot);
            return;
        }
        self.crumb_title(c, tr(l, "settings.agents"));
        let p = &self.providers;
        Self::card(c, LIST, State::Normal);
        let Some(config) = &p.config else {
            let text = tr(l, "settings.usage.unavailable");
            f.regular14.draw(c, LIST.x + 20, LIST.y + 52, text, color::muted());
            return;
        };
        f.medium14.draw(
            c,
            LIST.x + 20,
            LIST.y + 26,
            tr(l, "settings.agents.list"),
            color::foreground(),
        );
        // Who does each task.
        Self::card(c, TASK_CARD, State::Normal);
        let tasks = tr(l, "settings.agents.tasks");
        f.medium14.draw(c, TASK_CARD.x + 20, TASK_CARD.y + 26, tasks, color::foreground());
        f.regular14.draw(
            c,
            TASK_CARD.x + 20 + f.medium14.width(tasks) + 14,
            TASK_CARD.y + 26,
            tr(l, "settings.agents.task.order"),
            color::muted(),
        );
        for (t, (_, label, _)) in TASKS.iter().enumerate() {
            let y = TASK_CARD.y + 40 + t as i32 * TASK_ROW_H;
            let label = tr(l, label);
            let font = &f.regular14;
            font.draw_centered_v(c, TASK_CARD.x + 20, y, TASK_ROW_H, label, color::foreground());
        }
        for (row, slot) in p.shown().iter().enumerate() {
            let Some(slot) = *slot else { continue };
            let Some(a) = &config.agents[slot] else { continue };
            let y = LIST.y + 40 + row as i32 * AGENT_ROW_H;
            f.medium14.draw_centered_v(
                c,
                LIST.x + 20,
                y,
                AGENT_ROW_H,
                a.name.as_str(),
                color::foreground(),
            );
            let detail = self.agent_line(a);
            let has_key = p.with_key & (1 << slot) != 0;
            let (status, col) = if a.kind == Provider::Local {
                ("", color::muted())
            } else if has_key {
                (tr(l, "settings.agents.key.saved"), color::muted())
            } else {
                (tr(l, "settings.agents.key.none"), color::danger())
            };
            let x = details_rect(row).x - 12 - f.regular14.width(status);
            f.regular14.draw_centered_v(c, x, y, AGENT_ROW_H, status, col);
            let room = Rect::new(LIST.x + 140, y, x - 8 - LIST.x - 150, AGENT_ROW_H);
            let old = c.set_clip(room.intersect(&c.clip()));
            f.regular14.draw_centered_v(c, room.x, y, AGENT_ROW_H, detail.as_str(), color::muted());
            c.set_clip(old);
            ui::button(
                c,
                &f.medium14,
                details_rect(row),
                tr(l, "settings.agents.details"),
                ButtonKind::Secondary,
                self.agent_state(Action::Details(slot)),
            );
            if slot > 0 {
                ui::button(
                    c,
                    &f.medium14,
                    remove_rect(row),
                    tr(l, "settings.agents.remove"),
                    ButtonKind::Secondary,
                    self.agent_state(Action::Remove(slot)),
                );
            }
            // The chips of this agent, with its place in each task's order.
            for (t, (task, ..)) in TASKS.iter().enumerate() {
                if !can_do(a, *task) {
                    continue;
                }
                let (route, routed) = p.route(*task);
                let place = route[..routed].iter().position(|&s| s == slot);
                let mut label = Text::<40>::new();
                if let Some(n) = place {
                    let _ = write!(label, "{}. ", n + 1);
                }
                let _ = write!(label, "{}", a.name.as_str());
                let kind =
                    if place.is_some() { ButtonKind::Primary } else { ButtonKind::Secondary };
                let chip = chip_rect(t, row);
                let state = self.agent_state(Action::Route(t, slot));
                let old = c.set_clip(chip.intersect(&c.clip()));
                ui::button(c, &f.medium14, chip, label.as_str(), kind, state);
                c.set_clip(old);
            }
        }

        // Add an agent.
        f.regular14.draw_centered_v(
            c,
            CONTENT_X + 4,
            ADD_Y,
            34,
            tr(l, "settings.agents.add"),
            color::foreground(),
        );
        for (k, kind) in KINDS.iter().enumerate() {
            let state = if p.full() { State::Disabled } else { self.agent_state(Action::Add(k)) };
            ui::button(c, &f.medium14, add_rect(k), tr(l, kind.1), ButtonKind::Secondary, state);
        }

        // The weekly security review.
        Self::card(c, REVIEW, State::Normal);
        let title = tr(l, "settings.agents.review");
        f.medium14.draw(c, REVIEW.x + 20, REVIEW.y + 26, title, color::foreground());
        let r = review_rect();
        ui::toggle(c, r.x, r.y, config.review, self.agent_state(Action::Review));
        f.regular14.draw_wrapped(
            c,
            REVIEW.x + 20,
            REVIEW.y + 46,
            REVIEW.w - 40,
            17,
            tr(l, "settings.agents.review.desc"),
            color::muted(),
        );
    }

    /// Who runs an agent and its model, on one line.
    fn agent_line(&self, a: &Agent) -> Text<128> {
        let mut line = Text::new();
        let kind = match a.kind {
            Provider::Anthropic => "settings.usage.provider.anthropic",
            Provider::OpenAi => "settings.usage.provider.openai",
            Provider::Moonshot => "settings.usage.provider.moonshot",
            Provider::Local => "settings.agents.key.local",
            Provider::Custom => "settings.usage.provider.custom",
        };
        let who = if a.kind == Provider::Custom { a.host.as_str() } else { tr(self.lang, kind) };
        let _ = line.write_str(who);
        if !a.model.is_empty() {
            let _ = write!(line, ", {}", a.model.as_str());
        }
        line
    }

    /// Where the requests to a kind of agent go, and what is in them.
    fn draw_notice(&self, c: &mut Canvas, kind: Provider, card: Rect) {
        let l = self.lang;
        let f = self.f;
        Self::card(c, card, State::Normal);
        let title = tr(l, "settings.agents.notice");
        f.medium14.draw(c, card.x + 20, card.y + 28, title, color::foreground());
        let mut text = Text::<2400>::new();
        let _ = match KINDS.iter().find(|k| k.0 == kind) {
            Some(k) => write!(text, "{}", tr(l, k.3)),
            None => write!(text, "{}", tr(l, "settings.agents.notice.claude")),
        };
        if kind != Provider::Local {
            let _ = write!(text, " {}", tr(l, "settings.agents.notice.sent"));
        }
        if matches!(kind, Provider::OpenAi | Provider::Moonshot) {
            // What FoddiOS says about a known service was read on a day.
            let _ = write!(
                text,
                " {} {CHECKED}. {}",
                tr(l, "settings.agents.notice.checked"),
                tr(l, "settings.agents.notice.current")
            );
        }
        let old = c.set_clip(card.intersect(&c.clip()));
        f.regular14.draw_wrapped(
            c,
            card.x + 20,
            card.y + 50,
            card.w - 40,
            // The longest notice (Moonshot) is 17 lines, all of them shown.
            17,
            text.as_str(),
            color::foreground(),
        );
        c.set_clip(old);
    }

    /// An agent the user already has: its service, model and price, and
    /// where its data goes.
    fn draw_agent_details(&self, c: &mut Canvas, slot: usize) {
        let l = self.lang;
        let f = self.f;
        let agent = self.providers.config.as_ref().and_then(|c| c.agents[slot]);
        let Some(a) = agent else { return };
        self.crumb_title(c, a.name.as_str());
        let line = self.agent_line(&a);
        f.regular14.draw(c, CONTENT_X + 4, 88, line.as_str(), color::foreground());
        if let Some((input, output)) = a.price {
            let mut t = Text::<128>::new();
            let _ = write!(
                t,
                "{}: ${}.{:02} / ${}.{:02}",
                tr(l, "settings.agents.price"),
                input / 1_000_000,
                input % 1_000_000 / 10_000,
                output / 1_000_000,
                output % 1_000_000 / 10_000
            );
            f.regular14.draw(c, CONTENT_X + 4, 108, t.as_str(), color::muted());
        }
        self.draw_notice(c, a.kind, Rect::new(CONTENT_X, 122, CONTENT_W, BUTTONS_Y - 16 - 122));
        ui::button(
            c,
            &f.medium14,
            save_rect(),
            tr(l, "settings.agents.close"),
            ButtonKind::Primary,
            self.agent_state(Action::Cancel),
        );
    }

    fn draw_agent_form(&self, c: &mut Canvas, form: &Form) {
        let l = self.lang;
        let f = self.f;
        self.crumb_title(c, tr(l, KINDS[form.kind].1));
        for (i, label) in FIELD_LABELS.iter().enumerate() {
            if !form.has(i) {
                continue;
            }
            let r = form.rect(i);
            // A local model is named by its file, as the Models app lists it.
            let label = if i == F_MODEL && form.kind == LOCAL {
                "settings.agents.field.file"
            } else {
                label
            };
            f.regular14.draw(c, r.x + 2, r.y - 8, tr(l, label), color::muted());
            let focused = form.focus == i;
            if i == F_KEY {
                // A key is a secret: only how much was typed is shown.
                let stars = [b'*'; 48];
                let n = form.key_len.min(stars.len());
                let shown = core::str::from_utf8(&stars[..n]).unwrap_or("");
                ui::text_field(c, &f.regular14, r, shown, "", focused, true);
            } else {
                let hint = match i {
                    F_HOST => "api.example.com",
                    _ => "",
                };
                ui::text_field(c, &f.regular14, r, form.text[i].as_str(), hint, focused, true);
            }
        }
        if form.kind == LOCAL {
            let first = form.file_rect(0);
            let found = form.files[0].is_some();
            let text = if found { "settings.agents.files" } else { "settings.agents.files.none" };
            f.regular14.draw(c, CONTENT_X + 2, first.y - 10, tr(l, text), color::muted());
            for (i, file) in form.files.iter().enumerate() {
                let Some(file) = file else { continue };
                let chosen = form.text[F_MODEL].as_str() == file.as_str();
                let kind = if chosen { ButtonKind::Primary } else { ButtonKind::Secondary };
                let r = form.file_rect(i);
                let old = c.set_clip(r.intersect(&c.clip()));
                let state = self.agent_state(Action::File(i));
                ui::button(c, &f.medium14, r, file.as_str(), kind, state);
                c.set_clip(old);
            }
        }
        // Where the requests go, before anything is saved.
        let top = form.fields_bottom() + 14;
        let card = Rect::new(CONTENT_X, top, CONTENT_W, BUTTONS_Y - 34 - top);
        self.draw_notice(c, KINDS[form.kind].0, card);
        if let Some(note) = self.providers.note {
            f.regular14.draw(c, CONTENT_X + 4, BUTTONS_Y - 10, tr(l, note), color::danger());
        }
        ui::button(
            c,
            &f.medium14,
            cancel_rect(),
            tr(l, "settings.storage.cancel"),
            ButtonKind::Secondary,
            self.agent_state(Action::Cancel),
        );
        let state = if form.complete() { self.agent_state(Action::Save) } else { State::Disabled };
        ui::button(
            c,
            &f.medium14,
            save_rect(),
            tr(l, "settings.agents.save"),
            ButtonKind::Primary,
            state,
        );
    }
}

/// The model files in `FoddiOS/models` with a name an agent can hold.
fn model_files() -> [Option<Name<40>>; FILES] {
    let mut out = [None; FILES];
    let Ok(mut disk) = crate::disk() else { return out };
    let Ok(dir) = disk.open("FoddiOS/models") else { return out };
    let (mut i, mut n) = (0, 0);
    while let Ok(Some(e)) = disk.read_dir(&dir, i) {
        i += 1;
        let name = e.name();
        let model = name.len() > 5
            && name.as_bytes()[name.len() - 5..].eq_ignore_ascii_case(b".gguf")
            && !e.is_dir;
        if let Some(name) = Name::new(name).filter(|_| model) {
            out[n] = Some(name);
            n += 1;
            if n == FILES {
                break;
            }
        }
    }
    disk.close(dir);
    println!("settings: agents: {n} model file(s) found");
    out
}
