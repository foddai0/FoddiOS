//! AI agents > Agents and tasks (ADR-0064): the AI services FoddiOS may
//! use besides Claude, their keys, and which of them does a task.
//!
//! Before an agent is saved the page says where the requests will go:
//! who runs the service, under which terms, and what is sent. The facts
//! were read from the providers' own pages on [`CHECKED`]; they are not
//! legal advice and the provider's current terms are what counts.
//!
//! The keys go to `claude-d` and stay there (encrypted on the disk);
//! Settings never gets one back and never logs one.

use crate::{CONTENT_W, CONTENT_X, Settings, Target};
use core::fmt::Write;
use foddi_agents::route::{Agent, Config, PER_TASK, PROVIDERS, Task, host};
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

/// The tasks whose agents the system really follows today. The others
/// still go to Claude and are not offered, so the page promises nothing
/// the system does not do.
const TASK: Task = Task::Analysis;

/// Agents shown (and that the page lets the user have): Claude and three
/// more.
const SHOWN: usize = 4;
const AGENT_ROW_H: i32 = 36;
const LIST: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 44 + SHOWN as i32 * AGENT_ROW_H + 8);
const ADD_Y: i32 = LIST.y + LIST.h + 10;
const TASKS: Rect = Rect::new(CONTENT_X, ADD_Y + 46, CONTENT_W, 110);

/// The form: name, model, host, path, key.
const FIELDS: usize = 5;
const F_NAME: usize = 0;
const F_MODEL: usize = 1;
const F_HOST: usize = 2;
const F_PATH: usize = 3;
const F_KEY: usize = 4;
const FIELD_LABELS: [&str; FIELDS] = [
    "settings.agents.field.name",
    "settings.agents.field.model",
    "settings.agents.field.host",
    "settings.agents.field.path",
    "settings.agents.field.key",
];
const FIELD_ROW_H: i32 = 62;
const KEY_MAX: usize = foddi_agents::keys::KEY_MAX;
const BUTTONS_Y: i32 = 582;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    /// Opens the form for a kind of service (index into the kinds).
    Add(usize),
    /// Removes the agent in a slot.
    Remove(usize),
    /// Adds the agent in a slot to the task, or takes it out.
    Route(usize),
    Field(usize),
    Save,
    Cancel,
}

pub struct Form {
    kind: usize,
    /// Name, model, host and path; the key is kept apart to be wiped.
    text: [Text<64>; 4],
    key: [u8; KEY_MAX],
    key_len: usize,
    focus: usize,
}

impl Form {
    fn new(kind: usize) -> Form {
        let mut text = [Text::new(), Text::new(), Text::new(), Text::new()];
        let _ = text[F_NAME].write_str(KINDS[kind].2);
        if kind == CUSTOM {
            let _ = text[F_PATH].write_str("/v1");
        }
        Form { kind, text, key: [0; KEY_MAX], key_len: 0, focus: F_NAME }
    }

    /// Whether the form has this field: only a service of the user's own
    /// choice has a host and a path to enter.
    fn has(&self, field: usize) -> bool {
        match field {
            F_HOST | F_PATH => self.kind == CUSTOM,
            F_KEY => self.kind != LOCAL,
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
            _ => Rect::new(CONTENT_X, row(key_row), CONTENT_W, 34),
        }
    }

    fn complete(&self) -> bool {
        (self.key_len > 0 || !self.has(F_KEY))
            && (0..4).all(|i| !self.has(i) || !self.text[i].as_str().is_empty())
    }

    /// Where the last field of the form ends.
    fn fields_bottom(&self) -> i32 {
        let last = if self.has(F_KEY) { F_KEY } else { F_MODEL };
        self.rect(last).bottom()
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
    /// Why the last save did not work.
    note: Option<&'static str>,
}

impl Page {
    pub const fn new() -> Page {
        Page { config: None, with_key: 0, form: None, note: None }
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

    /// The task's slots in order of preference.
    fn route(&self) -> ([usize; PER_TASK], usize) {
        let mut slots = [usize::MAX; PER_TASK];
        let mut n = 0;
        if let Some(c) = &self.config {
            for (slot, _) in c.agents_for(TASK).take(PER_TASK) {
                slots[n] = slot;
                n += 1;
            }
        }
        (slots, n)
    }
}

fn remove_rect(row: usize) -> Rect {
    let y = LIST.y + 40 + row as i32 * AGENT_ROW_H;
    Rect::new(LIST.right() - 20 - 96, y + 3, 96, 30)
}

fn add_rect(kind: usize) -> Rect {
    let (x, w) = [(108, 76), (190, 148), (344, 132), (482, CONTENT_W - 482)][kind];
    Rect::new(CONTENT_X + x, ADD_Y, w, 34)
}

fn chip_rect(row: usize) -> Rect {
    Rect::new(TASKS.x + 20 + row as i32 * 142, TASKS.y + 62, 136, 34)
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
                let mut order = Text::<32>::new();
                for (slot, _) in config.agents_for(TASK) {
                    let _ = write!(order, " {slot}");
                }
                println!(
                    "settings: agents: {} agent(s), {} with a key, diagnosis asks{}",
                    config.agents.iter().flatten().count(),
                    with_key.count_ones(),
                    order.as_str()
                );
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
            return (0..FIELDS)
                .find(|&i| form.has(i) && form.rect(i).contains(x, y))
                .map(|i| Target::Agent(Action::Field(i)));
        }
        p.config.as_ref()?;
        for (row, slot) in p.shown().iter().enumerate() {
            let Some(slot) = *slot else { continue };
            if slot > 0 && remove_rect(row).contains(x, y) {
                return Some(Target::Agent(Action::Remove(slot)));
            }
            if chip_rect(row).contains(x, y) {
                return Some(Target::Agent(Action::Route(slot)));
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
                self.providers.form = Some(Form::new(kind));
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
            Action::Route(slot) => {
                let Some(mut config) = self.providers.config else { return };
                let (mut slots, mut n) = self.providers.route();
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
                config.set_route(TASK, &slots[..n]);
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
        let Some(slot) = (1..PROVIDERS).find(|&s| config.agents[s].is_none()) else { return };
        config.agents[slot] = Some(Agent { kind, name, model, host, path });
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
            LIST.y + 28,
            tr(l, "settings.agents.list"),
            color::foreground(),
        );
        // Who does the task.
        Self::card(c, TASKS, State::Normal);
        f.medium14.draw(
            c,
            TASKS.x + 20,
            TASKS.y + 28,
            tr(l, "settings.agents.task.analysis"),
            color::foreground(),
        );
        f.regular14.draw(
            c,
            TASKS.x + 20,
            TASKS.y + 48,
            tr(l, "settings.agents.task.order"),
            color::muted(),
        );
        let (route, routed) = p.route();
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
            let mut detail = Text::<96>::new();
            let kind = match a.kind {
                Provider::Anthropic => "settings.usage.provider.anthropic",
                Provider::OpenAi => "settings.usage.provider.openai",
                Provider::Moonshot => "settings.usage.provider.moonshot",
                Provider::Local => "settings.usage.provider.local",
                Provider::Custom => "settings.usage.provider.custom",
            };
            if a.kind == Provider::Custom {
                let _ = write!(detail, "{}", a.host.as_str());
            } else {
                let _ = write!(detail, "{}", tr(l, kind));
            }
            if !a.model.is_empty() {
                let _ = write!(detail, ", {}", a.model.as_str());
            }
            f.regular14.draw_centered_v(
                c,
                LIST.x + 150,
                y,
                AGENT_ROW_H,
                detail.as_str(),
                color::muted(),
            );
            let has_key = p.with_key & (1 << slot) != 0;
            let (status, col) = if a.kind == Provider::Local {
                ("settings.agents.key.local", color::muted())
            } else if has_key {
                ("settings.agents.key.saved", color::muted())
            } else {
                ("settings.agents.key.none", color::danger())
            };
            let status = tr(l, status);
            let right = if slot > 0 { remove_rect(row).x - 12 } else { LIST.right() - 20 };
            let x = right - f.regular14.width(status);
            f.regular14.draw_centered_v(c, x, y, AGENT_ROW_H, status, col);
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
            // The task's chip of this agent, with its place in the order.
            let place = route[..routed].iter().position(|&s| s == slot);
            let mut label = Text::<40>::new();
            match place {
                Some(n) => {
                    let _ = write!(label, "{}. {}", n + 1, a.name.as_str());
                }
                None => {
                    let _ = write!(label, "{}", a.name.as_str());
                }
            }
            let kind = if place.is_some() { ButtonKind::Primary } else { ButtonKind::Secondary };
            let chip = chip_rect(row);
            let old = c.set_clip(chip.intersect(&c.clip()));
            ui::button(
                c,
                &f.medium14,
                chip,
                label.as_str(),
                kind,
                self.agent_state(Action::Route(slot)),
            );
            c.set_clip(old);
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

        f.regular14.draw_wrapped(
            c,
            CONTENT_X + 4,
            TASKS.bottom() + 24,
            CONTENT_W - 8,
            19,
            tr(l, "settings.agents.note"),
            color::muted(),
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
        // Where the requests go, before anything is saved.
        let top = form.fields_bottom() + 14;
        let card = Rect::new(CONTENT_X, top, CONTENT_W, BUTTONS_Y - 34 - top);
        Self::card(c, card, State::Normal);
        f.medium14.draw(
            c,
            card.x + 20,
            card.y + 28,
            tr(l, "settings.agents.notice"),
            color::foreground(),
        );
        let mut text = Text::<1600>::new();
        let _ = write!(text, "{}", tr(l, KINDS[form.kind].3));
        if form.kind != LOCAL {
            let _ = write!(text, " {}", tr(l, "settings.agents.notice.sent"));
        }
        if form.kind != CUSTOM && form.kind != LOCAL {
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
            18,
            text.as_str(),
            color::foreground(),
        );
        c.set_clip(old);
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
