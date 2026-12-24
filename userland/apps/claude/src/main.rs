//! Claude: chat with Claude, and the screen that connects FoddiOS to it.
//!
//! Capabilities: 0 = display server endpoint (SEND, client badge), 1 =
//! claude-d endpoint (SEND). Start arguments: as for the welcome app
//! (language in argument 0).
//!
//! The app never sees the API key once it is saved: it hands the key to
//! claude-d, which checks it with the API and keeps it on disk. Without a
//! saved key the app shows the "Connect Claude" screen: a QR code that
//! opens the API keys page of the Anthropic console on a phone, and a field
//! for the key. Then it shows the chat: answers stream in piece by piece,
//! with a note while Claude searches the web. When the user gave the chat
//! to another agent in Settings, the chat shows its name instead, and works
//! without a Claude key.

#![no_std]
#![no_main]

mod chat;
mod panel;
mod text;

use core::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use foddi_agents::origin;
use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, ButtonKind, State, color, size};
use foddi_gfx::{Canvas, Color, Rect};
use foddi_locale::{Lang, Text, tr};
use foddi_qr::QrCode;
use libfoddi::claude::*;
use libfoddi::display::{
    Display, Event, EventKind, FLAG_DECORATED, FLAG_RESIZABLE, LAYER_NORMAL, PLACE_AUTO, Surface,
    key,
};
use libfoddi::ipc::{self, Handle};
use libfoddi::println;
use libfoddi::syscall::{self, EACCES, EINVAL, ENODEV, ENOENT};

use chat::Chat;
use text::Line;

libfoddi::entry!(main);

const DISPLAY: Handle = 0;
const SERVER: Handle = 1;
/// The voice service (ADR-0109); the shell grants it to the panel.
const VOICED: Handle = 2;
/// Where the buffer shared with claude-d is mapped.
const SHARED_BUF: u64 = 0x1000_0000;
/// Where the buffer shared with voiced is mapped.
const VOICE_BUF: u64 = 0x1100_0000;
/// voiced signals this bit when what it hears changes.
const TIMER_VOICE: u64 = 1 << 5;

/// Window size at start.
const W: i32 = 640;
const H: i32 = 590;

/// The window's size now (the maximize button changes it). The layout
/// functions read it, so every screen follows the window.
static WIDTH: AtomicI32 = AtomicI32::new(W);
static HEIGHT: AtomicI32 = AtomicI32::new(H);

fn win_w() -> i32 {
    WIDTH.load(Ordering::Relaxed)
}

fn win_h() -> i32 {
    HEIGHT.load(Ordering::Relaxed)
}
const PAD: i32 = 28;
const TIMER_CARET: u64 = 1 << 1;
const BLINK_MS: u64 = 530;
/// Redraw a streaming answer at most this often.
const STREAM_REDRAW_MS: u64 = 50;

/// The colour of the assistant mark: FoddiOS's own indigo, deliberately not
/// Anthropic's brand colour, so the app never looks like an Anthropic product.
const CLAUDE: Color = Color::hex(0x6366f1);

/// Where the QR code leads: the page of the Anthropic console where keys
/// are made.
const KEYS_URL: &str = "https://console.anthropic.com/settings/keys";
const KEYS_URL_SHORT: &str = "console.anthropic.com/settings/keys";

/// The longest key and question the fields take.
const KEY_MAX: usize = 256;
const INPUT_MAX: usize = 4000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Field,
    Connect,
    Send,
    WebSearch,
    NewChat,
    Disconnect,
    Allow,
    Deny,
    /// The assistant's panel only: larger or smaller, and closed.
    Grow,
    Hide,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Connect,
    Chat,
}

/// The note under the key field.
#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyStatus {
    None,
    Checking,
    Refused,
    Malformed,
    Unreachable,
    /// No network card the system can drive.
    NoNetwork,
}

/// What the chat is doing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Busy {
    Idle,
    Thinking,
    Searching,
    Writing,
}

/// A line of editable text in a fixed buffer.
struct Field<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Field<N> {
    const fn new() -> Self {
        Field { bytes: [0; N], len: 0 }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    fn clear(&mut self) {
        self.bytes.fill(0);
        self.len = 0;
    }

    /// Applies a key; returns true when the text changed.
    fn key(&mut self, k: u32) -> bool {
        if k == key::BACKSPACE {
            if self.len == 0 {
                return false;
            }
            self.len -= 1;
            while self.len > 0 && self.bytes[self.len] & 0xc0 == 0x80 {
                self.len -= 1;
            }
            return true;
        }
        let Some(ch) = char::from_u32(k).filter(|c| !c.is_control() && k < 0xe000) else {
            return false;
        };
        let mut buf = [0u8; 4];
        let enc = ch.encode_utf8(&mut buf).as_bytes();
        if self.len + enc.len() > N {
            return false;
        }
        self.bytes[self.len..self.len + enc.len()].copy_from_slice(enc);
        self.len += enc.len();
        true
    }
}

struct App<'f> {
    f: &'f Fonts,
    lang: Lang,
    claude: Claude,
    /// The window (taken out while it is drawn).
    win: Option<Surface>,
    screen: Screen,
    /// Who answers: Claude, or another agent the user chose for the chat
    /// (ADR-0064).
    agent: Option<AgentName>,
    hover: Option<Target>,
    pressed: Option<Target>,
    caret: bool,
    key: Field<KEY_MAX>,
    key_status: KeyStatus,
    /// The key works but lasts only until restart (no disk to save it).
    key_unsaved: bool,
    input: Field<INPUT_MAX>,
    web_search: bool,
    busy: Busy,
    chat: &'static mut Chat,
    /// Pixels scrolled up from the end of the conversation.
    scroll: i32,
    qr: Option<QrCode>,
    /// The question of a pending confirmation, and the user's answer.
    confirm: Option<Question>,
    decision: Option<bool>,
    /// The assistant's panel, when this is it and not a window.
    panel: Option<panel::Panel>,
    /// The voice service, once the panel listened (ADR-0109).
    voice: Option<libfoddi::voice::Voice>,
    /// The microphone is open for the panel.
    listening: bool,
}

/// A change that waits for the user.
struct Question {
    /// What the agent wants to do.
    action: Text<600>,
    /// The outside text it read before (ADR-0100); empty: none.
    origin: Text<600>,
}

/// `template` with its first `{}` replaced by `a` and the second by `b`.
fn fill(template: &str, a: &str, b: &str) -> Text<600> {
    use core::fmt::Write;
    let mut t = Text::new();
    let mut parts = template.splitn(3, "{}");
    let _ = t.write_str(parts.next().unwrap_or(""));
    for (i, part) in parts.enumerate() {
        let _ = t.write_str(if i == 0 { a } else { b });
        let _ = t.write_str(part);
    }
    t
}

/// The catalog key of the line for an action, done or refused.
fn action_key(code: u64, ok: bool) -> &'static str {
    match (code, ok) {
        (_, false) => "claude.action.failed",
        (ACTION_LIST, _) => "claude.action.list",
        (ACTION_READ, _) => "claude.action.read",
        (ACTION_CREATE_FOLDER, _) => "claude.action.create_folder",
        (ACTION_WRITE, _) => "claude.action.write",
        (ACTION_OVERWRITE, _) => "claude.action.overwrite",
        (ACTION_MOVE, _) => "claude.action.move",
        (ACTION_DELETE, _) => "claude.action.delete",
        (ACTION_OPEN_APP, _) => "claude.action.open_app",
        (ACTION_LIST_WINDOWS, _) => "claude.action.list_windows",
        (ACTION_FOCUS, _) => "claude.action.focus",
        (ACTION_SYSTEM_EVENTS, _) => "claude.action.system_events",
        (ACTION_SYSTEM_HEALTH, _) => "claude.action.system_health",
        (ACTION_SECURITY_STATUS, _) => "claude.action.security_status",
        (ACTION_BACKUP_STATUS, _) => "claude.action.backup_status",
        (ACTION_LOCAL_MODEL, _) => "claude.action.local_model",
        (ACTION_NETWORK_DEVICES, _) => "claude.action.network_devices",
        (ACTION_NAME_DEVICE, _) => "claude.action.name_device",
        (ACTION_PLAY_MUSIC, _) => "claude.action.play_music",
        (ACTION_MUSIC_CONTROL, _) => "claude.action.music_control",
        (ACTION_LIST_MUSIC, _) => "claude.action.list_music",
        (ACTION_MISSING_FUNCTIONS, _) => "claude.action.missing_functions",
        _ => "claude.action.other",
    }
}

// ---- layout -------------------------------------------------------------

/// The Connect screen.
mod connect_layout {
    use super::*;

    pub const HEADER_Y: i32 = PAD;
    pub const INTRO_Y: i32 = PAD + 74;
    pub fn qr_panel() -> Rect {
        Rect::new(PAD, 150, win_w() - 2 * PAD, 190)
    }
    pub const QR_BOX: Rect = Rect::new(PAD + 20, 150 + 20, 150, 150);
    pub const LABEL_Y: i32 = 374;
    pub fn field(f: &Fonts, lang: Lang) -> Rect {
        let w = button(f, lang).x - 8 - PAD;
        Rect::new(PAD, 384, w, size::FIELD_HEIGHT)
    }
    pub const STATUS_Y: i32 = 440;
    pub const NOTE_Y: i32 = 478;

    /// Connect, beside the field: the note below keeps its full width.
    pub fn button(f: &Fonts, lang: Lang) -> Rect {
        let w = ui::button_width(&f.medium14, tr(lang, "claude.connect"));
        Rect::new(win_w() - PAD - w, 384, w, size::FIELD_HEIGHT)
    }
}

/// True in the assistant's panel: the input row is one rounded field with
/// its buttons inside, and the text keeps to a column (ADR-0095).
static PANEL: AtomicBool = AtomicBool::new(false);

fn in_panel() -> bool {
    PANEL.load(Ordering::Relaxed)
}

/// The chat screen.
mod chat_layout {
    use super::*;

    pub const TOP_H: i32 = 56;
    pub const BOTTOM_H: i32 = 76;
    pub fn list() -> Rect {
        Rect::new(0, TOP_H, win_w(), win_h() - TOP_H - bottom_h())
    }

    /// The height of the input row, or of the confirmation that takes its
    /// place: that one is as tall as its question, which must be read
    /// whole.
    pub fn bottom_h() -> i32 {
        BOTTOM.load(Ordering::Relaxed)
    }
    static BOTTOM: AtomicI32 = AtomicI32::new(BOTTOM_H);
    const QUESTION_LINE: i32 = 19;

    /// Sets [`bottom_h`] for what is shown now.
    pub fn measure(f: &Fonts, lang: Lang, question: Option<&Question>) {
        let h = question.map_or(BOTTOM_H, |q| {
            let w = question_place(f, lang).w;
            let mut lines = 0;
            f.medium14.wrap(q.action.as_str(), w, |_| lines += 1);
            f.regular14.wrap(q.origin.as_str(), w, |_| lines += 1);
            let buttons = if in_panel() { size::CONTROL_HEIGHT + 12 } else { 0 };
            (lines * QUESTION_LINE + 36 + buttons).max(BOTTOM_H)
        });
        BOTTOM.store(h, Ordering::Relaxed);
    }

    /// Whether the whole question is in sight: one that is not cannot be
    /// allowed.
    pub fn question_fits() -> bool {
        bottom_h() <= win_h() - TOP_H
    }

    /// Where the question goes: above the buttons in the panel, beside
    /// them in the window.
    pub fn question_place(f: &Fonts, lang: Lang) -> Rect {
        let (x, w) = if in_panel() {
            column()
        } else {
            (PAD - 8, confirm_buttons(f, lang).1.x - 16 - (PAD - 8))
        };
        Rect::new(x, win_h() - bottom_h() + 18, w, bottom_h() - 36)
    }

    /// Draws what the agent wants to do, then the outside text it read
    /// before (ADR-0100). Names are shown letter by letter, without the
    /// marks an answer may carry.
    pub fn draw_question(c: &mut Canvas, f: &Fonts, lang: Lang, q: &Question) {
        let r = question_place(f, lang);
        let ink = color::foreground();
        let mut y = r.y + 14;
        for (font, text) in [(&f.medium14, &q.action), (&f.regular14, &q.origin)] {
            font.wrap(text.as_str(), r.w, |line| {
                font.draw(c, r.x, y, line, ink);
                y += QUESTION_LINE;
            });
        }
    }

    /// The widest column of text in the panel.
    const COLUMN_W: i32 = 760;

    /// Where the conversation starts and how wide it is.
    pub fn column() -> (i32, i32) {
        if !in_panel() {
            return (PAD, win_w() - 2 * PAD);
        }
        let w = (win_w() - 32).min(COLUMN_W);
        ((win_w() - w) / 2, w)
    }

    pub fn field() -> Rect {
        if in_panel() {
            // Where the quick panel draws its own field.
            let (x, w) = column();
            return Rect::new(x - 4, win_h() - 12 - 48, w + 8, 48);
        }
        Rect::new(
            PAD - 8,
            win_h() - BOTTOM_H + 21,
            win_w() - 2 * PAD + 16 - 92 - 110,
            size::FIELD_HEIGHT,
        )
    }
    /// The web search switch and its label.
    pub fn web() -> Rect {
        if in_panel() {
            let s = send();
            return Rect::new(s.x - 6 - s.w, s.y, s.w, s.h);
        }
        Rect::new(win_w() - PAD + 8 - 92 - 102, win_h() - BOTTOM_H + 21, 96, size::FIELD_HEIGHT)
    }
    pub fn send() -> Rect {
        if in_panel() {
            let f = field();
            return Rect::new(f.right() - 7 - 34, f.y + 7, 34, 34);
        }
        Rect::new(win_w() - PAD + 8 - 84, win_h() - BOTTOM_H + 22, 84, size::CONTROL_HEIGHT)
    }
    /// Room for text in the list.
    pub fn text_x() -> i32 {
        column().0 + 36
    }
    pub fn text_w() -> i32 {
        column().1 - 36
    }
    pub fn bubble_max_w() -> i32 {
        if in_panel() { column().1 * 4 / 5 } else { win_w() * 2 / 3 }
    }

    /// The Allow and Don't allow buttons of a confirmation.
    pub fn confirm_buttons(f: &Fonts, lang: Lang) -> (Rect, Rect) {
        let y = win_h() - BOTTOM_H + 22;
        let right = if in_panel() { column().0 + column().1 } else { win_w() - PAD + 8 };
        let aw = ui::button_width(&f.medium14, tr(lang, "claude.confirm.allow"));
        let dw = ui::button_width(&f.medium14, tr(lang, "claude.confirm.deny"));
        let allow = Rect::new(right - aw, y, aw, size::CONTROL_HEIGHT);
        let deny = Rect::new(allow.x - 8 - dw, y, dw, size::CONTROL_HEIGHT);
        (allow, deny)
    }

    /// The panel's size and close buttons, at the right of the top bar.
    pub fn panel_buttons() -> (Rect, Rect) {
        let s = 32;
        let hide = Rect::new(win_w() - 12 - s, (TOP_H - s) / 2, s, s);
        (Rect::new(hide.x - 4 - s, hide.y, s, s), hide)
    }

    pub fn top_buttons(f: &Fonts, lang: Lang, panel: bool) -> (Rect, Rect) {
        let h = 28;
        let y = (TOP_H - h) / 2;
        if panel {
            // The panel has no room for Disconnect: the window and
            // Settings have it.
            let nw = ui::button_width(&f.medium14, tr(lang, "claude.new"));
            let new = Rect::new(panel_buttons().0.x - 8 - nw, y, nw, h);
            return (new, Rect::default());
        }
        let dw = ui::button_width(&f.medium14, tr(lang, "claude.disconnect"));
        let nw = ui::button_width(&f.medium14, tr(lang, "claude.new"));
        let disconnect = Rect::new(win_w() - PAD + 8 - dw, y, dw, h);
        let new = Rect::new(disconnect.x - 8 - nw, y, nw, h);
        (new, disconnect)
    }
}

impl<'f> App<'f> {
    fn is_claude(&self) -> bool {
        self.agent.is_none_or(|a| a.kind == AGENT_CLAUDE)
    }

    /// The name of who answers.
    fn who(&self) -> &str {
        match &self.agent {
            Some(a) => a.as_str(),
            None => "Claude",
        }
    }

    /// Asks claude-d who answers now, and shows the chat or, when nobody
    /// is ready, the screen that connects Claude.
    fn find_agent(&mut self) {
        self.agent = self.claude.chat_agent().ok().flatten();
        self.screen = if self.agent.is_some() { Screen::Chat } else { Screen::Connect };
    }

    fn target_at(&self, x: i32, y: i32) -> Option<Target> {
        let hit = |r: Rect, t: Target| r.contains(x, y).then_some(t);
        if self.panel.is_some() {
            let (grow, hide) = chat_layout::panel_buttons();
            if let Some(t) = hit(hide, Target::Hide).or_else(|| hit(grow, Target::Grow)) {
                return Some(t);
            }
        }
        match self.screen {
            Screen::Connect => hit(connect_layout::field(self.f, self.lang), Target::Field)
                .or_else(|| hit(connect_layout::button(self.f, self.lang), Target::Connect)),
            Screen::Chat if self.confirm.is_some() => {
                let (allow, deny) = chat_layout::confirm_buttons(self.f, self.lang);
                hit(allow, Target::Allow)
                    .filter(|_| chat_layout::question_fits())
                    .or_else(|| hit(deny, Target::Deny))
            }
            Screen::Chat => {
                let (new, disconnect) =
                    chat_layout::top_buttons(self.f, self.lang, self.panel.is_some());
                hit(chat_layout::send(), Target::Send)
                    .or_else(|| hit(chat_layout::web(), Target::WebSearch))
                    .filter(|&t| t != Target::WebSearch || self.is_claude())
                    .or_else(|| hit(chat_layout::field(), Target::Field))
                    .or_else(|| hit(new, Target::NewChat))
                    .or_else(|| hit(disconnect, Target::Disconnect))
                    .filter(|&t| t != Target::Disconnect || self.is_claude())
            }
        }
    }

    fn state(&self, t: Target, enabled: bool) -> State {
        if !enabled {
            State::Disabled
        } else if self.pressed == Some(t) && self.hover == Some(t) {
            State::Pressed
        } else if self.hover == Some(t) {
            State::Hover
        } else {
            State::Normal
        }
    }

    // ---- drawing --------------------------------------------------------

    /// Draws the whole window into its surface.
    fn draw(&mut self) {
        let Some(mut win) = self.win.take() else { return };
        let f = self.f;
        let mut c = Canvas::new(win.pixels(), win_w(), win_h(), win_w() as usize);
        c.fill_rect(Rect::new(0, 0, win_w(), win_h()), color::canvas());
        match self.screen {
            Screen::Connect => draw_connect(&mut c, f, self),
            Screen::Chat => draw_chat(&mut c, f, self),
        }
        self.win = Some(win);
    }

    fn present(&mut self, d: &Display) {
        if self.panel.is_some() {
            return self.present_panel(d);
        }
        self.draw();
        if let Some(win) = &self.win {
            let _ = d.present_all(win);
        }
    }

    // ---- actions --------------------------------------------------------

    fn connect(&mut self, d: &Display) {
        if self.key.len == 0 || self.key_status == KeyStatus::Checking {
            return;
        }
        self.key_status = KeyStatus::Checking;
        self.present(d);
        let result = self.claude.set_key(self.key.as_str());
        self.key_status = match result {
            Ok(saved) => {
                println!(
                    "claude: key accepted{}",
                    if saved { "" } else { ", not saved (no disk)" }
                );
                self.key_unsaved = !saved;
                self.key.clear();
                self.find_agent();
                KeyStatus::None
            }
            Err(EACCES) => KeyStatus::Refused,
            Err(EINVAL) => KeyStatus::Malformed,
            Err(ENODEV) => KeyStatus::NoNetwork,
            Err(_) => KeyStatus::Unreachable,
        };
        if self.key_status != KeyStatus::None {
            println!("claude: key not accepted ({})", result.err().unwrap_or(0));
        }
        self.present(d);
    }

    fn disconnect(&mut self, d: &Display) {
        if self.busy != Busy::Idle {
            return;
        }
        let _ = self.claude.forget();
        println!("claude: disconnected");
        self.chat.clear();
        self.input.clear();
        self.find_agent();
        self.present(d);
    }

    /// Starts listening for one sentence, which is then asked like typed
    /// text (ADR-0109).
    fn listen(&mut self, d: &Display) {
        use libfoddi::voice::*;
        if self.listening || self.busy != Busy::Idle || self.screen == Screen::Connect {
            return;
        }
        if self.voice.is_none() {
            match Voice::connect(VOICED, VOICE_BUF) {
                Ok(mut v) => {
                    if let Err(e) = v.watch(d.notification, TIMER_VOICE) {
                        println!("claude: the voice service cannot tell us: error {e}");
                        return;
                    }
                    self.voice = Some(v);
                }
                Err(e) => {
                    println!("claude: no voice service: error {e}");
                    return;
                }
            }
        }
        let lang = if self.lang == Lang::Italian { LANG_ITALIAN } else { LANG_ENGLISH };
        let Some(v) = self.voice.as_mut() else { return };
        match v.listen(lang) {
            Ok(()) => {
                self.listening = true;
                println!("claude: listening");
            }
            Err(e) => println!("claude: cannot listen: error {e}"),
        }
        self.present(d);
    }

    /// voiced signalled: the sentence may be ready.
    fn voice_changed(&mut self, d: &mut Display) {
        use libfoddi::voice::*;
        if !self.listening {
            return;
        }
        let Some(v) = self.voice.as_mut() else { return };
        let Ok((s, text)) = v.state() else { return };
        match s.state {
            STATE_HEARD => {
                self.listening = false;
                // What was said is the user's: the journal only gets its length.
                println!("claude: heard a sentence, {} characters", text.chars().count());
                self.input.clear();
                for ch in text.chars() {
                    self.input.key(ch as u32);
                }
                self.send(d);
            }
            STATE_NOTHING | STATE_FAILED | STATE_IDLE => {
                self.listening = false;
                println!("claude: nothing heard");
                self.present(d);
            }
            _ => {}
        }
    }

    fn send(&mut self, d: &mut Display) {
        let question = self.input.as_str().trim();
        if question.is_empty() || self.busy != Busy::Idle {
            return;
        }
        // The question goes to the agent the window names. When the user
        // chose another one since, its name appears first, and what was
        // said to the old one is not sent on to it.
        let shown = self.agent;
        self.find_agent();
        if self.agent != shown {
            println!("claude: {} answers from now on", self.who());
            self.chat.clear();
            self.scroll = 0;
            self.present(d);
            return;
        }
        let question = self.input.as_str().trim();
        self.chat.push(true, question);
        self.input.clear();
        self.chat.push(false, "");
        self.scroll = 0;
        self.busy = Busy::Thinking;
        self.present(d);

        let mut turns: [(bool, &str); chat::MAX_MESSAGES] = [(true, ""); chat::MAX_MESSAGES];
        let n = self.chat.turns(&mut turns);
        let asked = self.claude.ask(&turns[..n], self.web_search);
        println!("claude: asked ({} turns)", n);
        match asked {
            Ok(agent) => {
                if self.agent != Some(agent) {
                    println!("claude: {} answers", agent.as_str());
                }
                self.agent = Some(agent);
                self.stream(d);
            }
            Err(e) => {
                let note = match e {
                    EACCES => tr(self.lang, "claude.error.key"),
                    ENOENT => tr(self.lang, "claude.error.none"),
                    ENODEV => tr(self.lang, "claude.key.no_network"),
                    _ => tr(self.lang, "claude.error.network"),
                };
                println!("claude: cannot ask: error {e}");
                let note = fill(note, self.who(), "");
                self.chat.fail(note.as_str());
                self.busy = Busy::Idle;
                self.present(d);
            }
        }
    }

    /// Shows the answer as it comes, piece by piece.
    fn stream(&mut self, d: &mut Display) {
        let mut last_draw = 0;
        loop {
            // Input waits in the event ring while claude-d works; handle
            // what came in meanwhile (typing, scrolling, closing).
            while let Some(e) = d.next_event() {
                if self.event(d, e) {
                    syscall::exit(0);
                }
            }
            let piece = self.claude.next();
            let done = match piece {
                // A local model still reading the question.
                Ok(Piece::Text("")) => false,
                Ok(Piece::Text(t)) => {
                    self.chat.append(t);
                    self.busy = Busy::Writing;
                    false
                }
                Ok(Piece::Searching) => {
                    println!("claude: searching the web");
                    self.busy = Busy::Searching;
                    false
                }
                Ok(Piece::Done(stop)) => {
                    if stop == STOP_REFUSAL {
                        let note = fill(tr(self.lang, "claude.refused"), self.who(), "");
                        self.chat.fail(note.as_str());
                    } else if stop == STOP_MAX_TOKENS {
                        self.chat.note(tr(self.lang, "claude.cut"));
                    }
                    println!("claude: answer done ({} bytes)", self.chat.last_len());
                    true
                }
                Ok(Piece::Action(code, a, b, ok)) => {
                    let a = if code == ACTION_OPEN_APP { app_title(self.lang, a) } else { a };
                    let key = if a.is_empty() && code == ACTION_LIST && ok {
                        "claude.action.list_root"
                    } else {
                        action_key(code, ok)
                    };
                    let a = if a.is_empty() { tr(self.lang, "claude.disk") } else { a };
                    let line = fill(tr_key(self.lang, key), a, b);
                    println!(
                        "claude: action {code} {} ({})",
                        if private_action(code) { "" } else { a },
                        if ok { "done" } else { "not done" }
                    );
                    self.chat.push_action(line.as_str());
                    self.busy = Busy::Thinking;
                    false
                }
                Ok(Piece::Confirm(code, a, b, origins)) => {
                    let a = if code == ACTION_OPEN_APP { app_title(self.lang, a) } else { a };
                    let mut read = Text::<400>::new();
                    let _ = origin::describe(origins, |key| tr(self.lang, key), &mut read);
                    let origin = if read.as_str().is_empty() {
                        Text::new()
                    } else {
                        fill(tr(self.lang, "claude.confirm.origin"), read.as_str(), "")
                    };
                    let action = fill(tr(self.lang, confirm_key(code)), a, b);
                    self.confirm = Some(Question { action, origin });
                    self.decision = None;
                    self.hover = None;
                    let shown = if private_action(code) { "music" } else { a };
                    println!("claude: asking to confirm {shown}");
                    self.present(d);
                    // Wait for the user's answer.
                    while self.decision.is_none() {
                        let Ok(bits) = d.wait() else { syscall::exit(1) };
                        if bits & panel::TIMER_GROW != 0 {
                            self.panel_tick(d);
                        }
                        while let Some(e) = d.next_event() {
                            if self.event(d, e) {
                                syscall::exit(0);
                            }
                        }
                    }
                    let allow = self.decision.take() == Some(true);
                    self.confirm = None;
                    self.hover = None;
                    println!(
                        "claude: the user {}",
                        if allow { "allowed it" } else { "did not allow it" }
                    );
                    let _ = self.claude.confirm(allow);
                    self.present(d);
                    false
                }
                // Only optimization sessions get tool calls to run.
                Ok(Piece::Tool(..)) => {
                    let note = fill(tr(self.lang, "claude.error.api"), self.who(), "");
                    self.chat.fail(note.as_str());
                    true
                }
                Ok(Piece::Error(t)) => {
                    println!("claude: the API reported an error: {t}");
                    let note = fill(tr(self.lang, "claude.error.api"), self.who(), "");
                    self.chat.fail(note.as_str());
                    true
                }
                Err(e) => {
                    println!("claude: answer broken off: error {e}");
                    let note = fill(tr(self.lang, "claude.error.network"), self.who(), "");
                    self.chat.fail(note.as_str());
                    true
                }
            };
            if done {
                self.busy = Busy::Idle;
                self.present(d);
                return;
            }
            let now = syscall::uptime_ms();
            if now - last_draw >= STREAM_REDRAW_MS {
                last_draw = now;
                self.present(d);
            }
        }
    }

    fn activate(&mut self, d: &mut Display, t: Target) {
        match t {
            Target::Field => {}
            Target::Connect => self.connect(d),
            Target::Send => self.send(d),
            Target::WebSearch => {
                self.web_search = !self.web_search;
                self.present(d);
            }
            Target::NewChat => {
                if self.busy == Busy::Idle {
                    self.chat.clear();
                    self.scroll = 0;
                    self.present(d);
                }
            }
            Target::Disconnect => self.disconnect(d),
            Target::Grow => self.panel_step(d, true),
            Target::Hide => self.panel_hide(d),
            Target::Allow | Target::Deny => {
                if self.confirm.is_some() {
                    self.decision = Some(t == Target::Allow);
                }
            }
        }
    }

    fn key(&mut self, d: &mut Display, k: u32) {
        if k == key::CTRL | 'v' as u32 {
            return self.paste(d);
        }
        if self.panel.is_some() && self.panel_key(d, k) {
            return;
        }
        let changed = match self.screen {
            Screen::Connect => {
                if k == key::ENTER {
                    return self.connect(d);
                }
                let changed = self.key_status != KeyStatus::Checking && self.key.key(k);
                if changed && self.key_status != KeyStatus::None {
                    self.key_status = KeyStatus::None;
                }
                changed
            }
            Screen::Chat => match key::plain(k) {
                key::ENTER if self.busy == Busy::Idle => return self.send(d),
                key::PAGE_UP => {
                    self.scroll += chat_layout::list().h - 40;
                    true
                }
                key::PAGE_DOWN => {
                    self.scroll = (self.scroll - (chat_layout::list().h - 40)).max(0);
                    true
                }
                k => self.input.key(k),
            },
        };
        if changed {
            self.caret = true;
            self.present(d);
        }
    }

    /// Ctrl+V: types the system clipboard's text into the field in use
    /// (line breaks and other control characters are left out).
    fn paste(&mut self, d: &mut Display) {
        let mut buf = [0u8; INPUT_MAX];
        let Ok((len, _)) = d.clipboard(&mut buf) else { return };
        let n = len.min(buf.len());
        // A text cut in the middle of a character keeps its whole part.
        let text = match core::str::from_utf8(&buf[..n]) {
            Ok(t) => t,
            Err(e) => core::str::from_utf8(&buf[..e.valid_up_to()]).unwrap_or(""),
        };
        let mut changed = false;
        let mut count = 0;
        for c in text.chars().filter(|c| !c.is_control()) {
            count += 1;
            let typed = match self.screen {
                Screen::Connect if self.key_status != KeyStatus::Checking => self.key.key(c as u32),
                Screen::Chat => self.input.key(c as u32),
                _ => false,
            };
            changed |= typed;
        }
        if changed {
            if self.screen == Screen::Connect {
                self.key_status = KeyStatus::None;
            }
            println!("claude: pasted {count} characters");
            self.caret = true;
            self.present(d);
        }
    }

    /// Handles an event; returns true when the window was closed.
    /// The window was maximized or restored: draws it `w` x `h` and shows
    /// it at that size.
    fn resize(&mut self, d: &mut Display, w: i32, h: i32) {
        let Some(mut win) = self.win.take() else { return };
        let resized = d.resize(&mut win, w, h);
        self.win = Some(win);
        if resized.is_err() {
            return;
        }
        WIDTH.store(w, Ordering::Relaxed);
        HEIGHT.store(h, Ordering::Relaxed);
        (self.hover, self.pressed) = (None, None);
        self.draw();
        if let Some(win) = self.win.as_mut() {
            let _ = d.resized(win);
        }
        println!("claude: resized to {w}x{h}");
    }

    fn event(&mut self, d: &mut Display, e: Event) -> bool {
        if e.is(EventKind::Close) {
            println!("claude: closed");
            return true;
        }
        if self.panel.is_some() && self.panel_event(d, &e) {
            return false;
        }
        if e.is(EventKind::Resize) {
            self.resize(d, e.x.max(W), e.y.max(360));
            return false;
        }
        if e.is(EventKind::Key) {
            self.key(d, e.code);
            return false;
        }
        if e.is(EventKind::Scroll) && self.screen == Screen::Chat {
            self.scroll = (self.scroll - e.code as i32 * 40).max(0);
            self.present(d);
            return false;
        }
        let e = self.panel_local(e);
        let target = if e.is(EventKind::Leave) { None } else { self.target_at(e.x, e.y) };
        if e.is(EventKind::MouseMove) || e.is(EventKind::Leave) {
            if target != self.hover {
                self.hover = target;
                self.present(d);
            }
        } else if e.is(EventKind::ButtonDown) && e.code == 0 {
            self.hover = target;
            self.pressed = target;
            self.present(d);
        } else if e.is(EventKind::ButtonUp) && e.code == 0 {
            let pressed = self.pressed.take();
            self.present(d);
            if let Some(t) = pressed.filter(|t| Some(*t) == target) {
                self.activate(d, t);
            }
        }
        false
    }
}

// ---- the Connect screen ---------------------------------------------------

/// The assistant's mark: an indigo disc with the first letter of its name.
fn mark(c: &mut Canvas, f: &Fonts, who: &str, x: i32, y: i32, d: i32) {
    c.fill_circle(x + d / 2, y + d / 2, d / 2, CLAUDE);
    let font = if d >= 40 { &f.medium20 } else { &f.medium14 };
    let mut utf8 = [0u8; 4];
    let letter = who.chars().next().unwrap_or('?').to_ascii_uppercase();
    let letter: &str = letter.encode_utf8(&mut utf8);
    let gw = font.width(letter);
    font.draw_centered_v(c, x + (d - gw) / 2, y, d, letter, color::on_tile());
}

fn draw_connect(c: &mut Canvas, f: &Fonts, app: &App) {
    use connect_layout::*;
    let lang = app.lang;
    mark(c, f, "Claude", PAD, HEADER_Y, 48);
    f.medium20.draw(
        c,
        PAD + 64,
        HEADER_Y + 22,
        tr(lang, "claude.connect.title"),
        color::foreground(),
    );
    f.regular14.draw(
        c,
        PAD + 64,
        HEADER_Y + 42,
        tr(lang, "claude.connect.subtitle"),
        color::muted(),
    );
    f.regular14.draw_wrapped(
        c,
        PAD,
        INTRO_Y,
        win_w() - 2 * PAD,
        20,
        tr(lang, "claude.connect.intro"),
        color::foreground(),
    );

    // The QR code and the steps beside it.
    ui::panel(c, qr_panel());
    c.fill_round_rect(QR_BOX, 8, Color::hex(0xffffff));
    if let Some(qr) = &app.qr {
        let module = (QR_BOX.w - 16) / qr.size as i32;
        let side = module * qr.size as i32;
        let (x0, y0) = (QR_BOX.x + (QR_BOX.w - side) / 2, QR_BOX.y + (QR_BOX.h - side) / 2);
        for y in 0..qr.size {
            for x in 0..qr.size {
                if qr.get(x, y) {
                    c.fill_rect(
                        Rect::new(x0 + x as i32 * module, y0 + y as i32 * module, module, module),
                        Color::hex(0x111111),
                    );
                }
            }
        }
    }
    let sx = QR_BOX.right() + 24;
    let sw = qr_panel().right() - 20 - sx;
    let mut y = QR_BOX.y + 16;
    f.semibold16.draw(c, sx, y, tr(lang, "claude.connect.scan"), color::foreground());
    y += 30;
    let steps = ["claude.connect.step1", "claude.connect.step2", "claude.connect.step3"];
    for (i, step) in steps.iter().enumerate() {
        let n = [b'1' + i as u8];
        let digit = core::str::from_utf8(&n).unwrap_or("");
        c.fill_circle(sx + 10, y - 5, 10, color::nav_active());
        let dw = f.medium14.width(digit);
        f.medium14.draw(c, sx + 10 - dw / 2, y, digit, color::nav_active_text());
        let last = f.regular14.draw_wrapped(
            c,
            sx + 30,
            y,
            sw - 30,
            19,
            tr(lang, step),
            color::foreground(),
        );
        if i == 0 {
            f.medium14.draw(c, sx + 30, last + 20, KEYS_URL_SHORT, color::nav_active_text());
            y = last + 20 + 34;
        } else {
            y = last + 34;
        }
    }

    // The key field.
    f.medium14.draw(c, PAD, LABEL_Y, tr(lang, "claude.key.label"), color::foreground());
    let shown = text::tail_that_fits(&f.regular14, app.key.as_str(), field(f, lang).w - 24);
    ui::text_field(
        c,
        &f.regular14,
        field(f, lang),
        shown,
        tr(lang, "claude.key.placeholder"),
        true,
        app.caret,
    );
    let (status, col) = match app.key_status {
        KeyStatus::None => ("", color::muted()),
        KeyStatus::Checking => (tr(lang, "claude.key.checking"), color::muted()),
        KeyStatus::Refused => (tr(lang, "claude.key.refused"), color::danger()),
        KeyStatus::Malformed => (tr(lang, "claude.key.malformed"), color::danger()),
        KeyStatus::Unreachable => (tr(lang, "claude.key.unreachable"), color::danger()),
        KeyStatus::NoNetwork => (tr(lang, "claude.key.no_network"), color::danger()),
    };
    f.regular14.draw(c, PAD, STATUS_Y, status, col);
    f.regular14.draw_wrapped(
        c,
        PAD,
        NOTE_Y,
        win_w() - 2 * PAD,
        19,
        tr(lang, "claude.key.note"),
        color::muted(),
    );

    let b = button(f, lang);
    let enabled = app.key.len > 0 && app.key_status != KeyStatus::Checking;
    let state = app.state(Target::Connect, enabled);
    ui::button(c, &f.medium14, b, tr(lang, "claude.connect"), ButtonKind::Primary, state);
}

// ---- the chat -------------------------------------------------------------

fn draw_chat(c: &mut Canvas, f: &Fonts, app: &App) {
    use chat_layout::*;
    let lang = app.lang;
    measure(f, lang, app.confirm.as_ref());

    // Messages, bottom-aligned, scrolled.
    let old = c.set_clip(list());
    if app.chat.is_empty() {
        let cy = list().y + list().h / 2 - 50;
        mark(c, f, app.who(), (win_w() - 56) / 2, cy - 56, 56);
        let title = fill(tr(lang, "claude.empty.title"), app.who(), "");
        let title = title.as_str();
        f.medium20.draw(
            c,
            (win_w() - f.medium20.width(title)) / 2,
            cy + 30,
            title,
            color::foreground(),
        );
        let hint = tr(lang, if in_panel() { "claude.panel.empty" } else { "claude.empty.hint" });
        f.regular14.draw(c, (win_w() - f.regular14.width(hint)) / 2, cy + 56, hint, color::muted());
        if app.key_unsaved {
            let note = tr(lang, "claude.key.unsaved");
            f.regular14.draw(
                c,
                (win_w() - f.regular14.width(note)) / 2,
                cy + 80,
                note,
                color::muted(),
            );
        }
    } else {
        let total = layout(f, app, None, 0);
        let start = list().bottom() - 16 - total + app.scroll.min((total - list().h + 32).max(0));
        layout(f, app, Some(c), start);
    }
    c.set_clip(old);

    // Top bar.
    if app.panel.is_none() {
        c.fill_rect(Rect::new(0, 0, win_w(), TOP_H), color::canvas());
    }
    mark(c, f, app.who(), PAD - 8, (TOP_H - 28) / 2, 28);
    f.semibold16.draw_centered_v(c, PAD + 30, 0, TOP_H, app.who(), color::foreground());
    if app.agent.is_some_and(|a| a.kind == AGENT_LOCAL) {
        let x = PAD + 30 + f.semibold16.width(app.who()) + 10;
        let text = tr(lang, "claude.local");
        f.regular14.draw_centered_v(c, x, 0, TOP_H, text, color::muted());
    }
    let (new, disconnect) = top_buttons(f, lang, app.panel.is_some());
    let idle = app.busy == Busy::Idle;
    let s = app.state(Target::NewChat, idle && !app.chat.is_empty());
    ui::button(c, &f.medium14, new, tr(lang, "claude.new"), ButtonKind::Secondary, s);
    // The key behind this button is Claude's; the others are in Settings.
    if app.is_claude() && app.panel.is_none() {
        let s = app.state(Target::Disconnect, idle);
        let label = tr(lang, "claude.disconnect");
        ui::button(c, &f.medium14, disconnect, label, ButtonKind::Secondary, s);
    }
    c.fill_rect(Rect::new(0, TOP_H - 1, win_w(), 1), color::separator());

    if app.panel.is_some() {
        panel::draw_buttons(c, app);
    }

    // Input row, or the confirmation question.
    if app.panel.is_none() {
        c.fill_rect(Rect::new(0, win_h() - bottom_h(), win_w(), bottom_h()), color::canvas());
    }
    if app.panel.is_none() || app.confirm.is_some() {
        c.fill_rect(Rect::new(0, win_h() - bottom_h(), win_w(), 1), color::separator());
    }
    if let Some(q) = &app.confirm {
        if app.panel.is_none() {
            let r = Rect::new(0, win_h() - bottom_h() + 1, win_w(), bottom_h() - 1);
            c.fill_rect(r, color::surface());
        }
        let (allow, deny) = confirm_buttons(f, lang);
        let fits = question_fits();
        if fits {
            draw_question(c, f, lang, q);
        } else {
            let r = question_place(f, lang);
            let (y, text) = (win_h() - 100, tr(lang, "consent.too_long"));
            f.medium14.draw_wrapped(c, r.x, y, r.w, 19, text, color::foreground());
        }
        // After outside text the careful answer is the highlighted one.
        let (no, yes) = if !q.origin.as_str().is_empty() {
            (ButtonKind::Primary, ButtonKind::Secondary)
        } else {
            (ButtonKind::Secondary, ButtonKind::Primary)
        };
        let s = app.state(Target::Deny, true);
        ui::button(c, &f.medium14, deny, tr(lang, "claude.confirm.deny"), no, s);
        let s = app.state(Target::Allow, fits);
        ui::button(c, &f.medium14, allow, tr(lang, "claude.confirm.allow"), yes, s);
        return;
    }
    if app.panel.is_some() {
        return panel::draw_field(c, f, app);
    }
    let shown = text::tail_that_fits(&f.regular14, app.input.as_str(), field().w - 24);
    let placeholder = fill(tr(lang, "claude.input.placeholder"), app.who(), "");
    ui::text_field(c, &f.regular14, field(), shown, placeholder.as_str(), true, app.caret);
    // Only Claude can search the web.
    if app.is_claude() {
        let ty = web().y + (web().h - ui::TOGGLE_H) / 2;
        ui::toggle(c, web().x, ty, app.web_search, app.state(Target::WebSearch, true));
        f.regular14.draw_centered_v(
            c,
            web().x + ui::TOGGLE_W + 8,
            web().y,
            web().h,
            tr(lang, "claude.web"),
            color::foreground(),
        );
    }
    let s = app.state(Target::Send, idle && app.input.len > 0);
    ui::button(c, &f.medium14, send(), tr(lang, "claude.send"), ButtonKind::Primary, s);
}

/// Lays out the conversation from `top`, drawing it when `c` is given.
/// Returns its height.
fn layout(f: &Fonts, app: &App, mut c: Option<&mut Canvas>, top: i32) -> i32 {
    use chat_layout::*;
    let lh = 21;
    let body = &f.regular14;
    let mut y = top;
    let mut after_action = false;
    for m in app.chat.messages() {
        let continued =
            core::mem::replace(&mut after_action, m.action) && !m.from_user && !m.action;
        if m.from_user {
            // A bubble on the right, as wide as its longest line.
            let max = bubble_max_w() - 28;
            let mut widest = 0;
            let mut lines = 0;
            text::wrap(body, m.text, max, |l: Line| {
                widest = widest.max(text::width(body, l.text));
                lines += 1;
            });
            let bw = widest + 28;
            let bh = lines * lh + 18;
            if let Some(c) = c.as_deref_mut() {
                let r = Rect::new(column().0 + column().1 - bw, y, bw, bh);
                // On glass the bubble needs the accent colour to stand out.
                let (fill, ink) = if in_panel() {
                    (color::primary(), color::on_primary())
                } else {
                    (color::nav_active(), color::foreground())
                };
                c.fill_round_rect(r, 14, fill);
                let mut by = y + 9 + 15;
                text::wrap(body, m.text, max, |l: Line| {
                    text::draw(body, c, r.x + 14, by, l.text, ink);
                    by += lh;
                });
            }
            y += bh + 18;
        } else if m.action {
            // A line about an action: small, muted, after a dot.
            let mut ly = y + 10;
            text::wrap(&f.regular14, m.text, text_w() - 16, |l: Line| {
                if let Some(c) = c.as_deref_mut() {
                    if ly == y + 10 {
                        c.fill_circle(
                            text_x() + 4,
                            ly - 5,
                            3,
                            if m.failed { color::danger() } else { CLAUDE },
                        );
                    }
                    text::draw(&f.regular14, c, text_x() + 16, ly, l.text, color::muted());
                }
                ly += lh;
            });
            y = ly - 10 + 10;
        } else {
            // Claude: its mark, then the text.
            let mut ly = y + 15;
            let col = if m.failed { color::danger() } else { color::foreground() };
            // An answer that goes on after an action keeps the mark above.
            if let Some(c) = c.as_deref_mut().filter(|_| !continued) {
                mark(c, f, app.who(), column().0, y - 3, 24);
            }
            let text = if m.text.is_empty() { "" } else { m.text };
            text::wrap(body, text, text_w(), |l: Line| {
                if let Some(c) = c.as_deref_mut() {
                    let font = if l.heading { &f.medium14 } else { body };
                    if l.bullet {
                        text::draw(body, c, text_x() + 4, ly, "\u{2022}", col);
                    }
                    text::draw(font, c, text_x() + l.indent, ly, l.text, col);
                }
                ly += if l.text.is_empty() { lh / 2 } else { lh };
            });
            if m.last && app.busy != Busy::Idle {
                let note = match app.busy {
                    Busy::Searching => tr(app.lang, "claude.searching"),
                    Busy::Thinking => tr(app.lang, "claude.thinking"),
                    _ => "",
                };
                let note = fill(note, app.who(), "");
                let note = note.as_str();
                if !note.is_empty() {
                    if let Some(c) = c.as_deref_mut() {
                        text::draw(body, c, text_x(), ly, note, color::muted());
                    }
                    ly += lh;
                } else if let Some(c) = c.as_deref_mut() {
                    // A small block where the text is growing.
                    c.fill_rect(Rect::new(text_x(), ly - 12, 8, 14), CLAUDE);
                    ly += lh;
                }
            }
            y = ly - 15 + 6 + 18;
        }
    }
    y - top
}

/// The name the user knows an app by.
fn app_title(lang: Lang, program: &str) -> &'static str {
    match program {
        "files" => tr(lang, "app.files"),
        "settings" => tr(lang, "app.settings"),
        "about" => tr(lang, "app.about"),
        "welcome" => tr(lang, "app.welcome"),
        _ => "",
    }
}

/// A catalog string for a key chosen at run time.
fn tr_key(lang: Lang, key: &'static str) -> &'static str {
    tr(lang, key)
}

static mut CHAT: Chat = Chat::new();

fn main() -> i32 {
    let lang = Lang::from_index(libfoddi::start_args()[0] & 0xff);
    let Ok(mut d) = Display::connect(DISPLAY) else { return 1 };
    foddi_gfx::theme::apply(d.appearance);
    let claude = match Claude::connect(SERVER, SHARED_BUF) {
        Ok(c) => c,
        Err(e) => {
            println!("claude: cannot reach claude-d: error {e}");
            return 1;
        }
    };
    let f = Fonts::load();
    let args = libfoddi::start_args();
    let mut panel = None;
    let win = if args[0] & panel::START_BIT != 0 {
        // The assistant's panel (ADR-0095).
        let Ok((p, s)) = panel::Panel::new(&mut d, args) else { return 1 };
        PANEL.store(true, Ordering::Relaxed);
        panel = Some(p);
        s
    } else {
        let flags = LAYER_NORMAL | FLAG_DECORATED | FLAG_RESIZABLE;
        let title = tr(lang, "app.claude");
        let Ok(win) = d.create(W, H, PLACE_AUTO, PLACE_AUTO, flags, title) else { return 1 };
        win
    };
    let typed = panel.as_ref().map_or(0, |p| p.typed);
    let mut app = App {
        f: &f,
        lang,
        claude,
        win: Some(win),
        screen: Screen::Connect,
        agent: None,
        hover: None,
        pressed: None,
        caret: true,
        key: Field::new(),
        key_status: KeyStatus::None,
        key_unsaved: false,
        input: Field::new(),
        web_search: true,
        busy: Busy::Idle,
        // SAFETY: the only reference to CHAT, taken once here.
        chat: unsafe { &mut *core::ptr::addr_of_mut!(CHAT) },
        scroll: 0,
        qr: QrCode::encode(KEYS_URL.as_bytes()),
        confirm: None,
        decision: None,
        panel,
        voice: None,
        listening: false,
    };
    app.find_agent();
    if app.panel.is_some() {
        app.panel_open(&d, typed);
    } else {
        app.present(&d);
    }
    if let Some(win) = &app.win {
        let _ = d.show(win, true);
    }
    let _ = ipc::notify_after(d.notification, TIMER_CARET, BLINK_MS);
    let ready = match &app.agent {
        Some(a) if a.kind != AGENT_CLAUDE => a.as_str(),
        Some(_) => "connected",
        None => "not connected yet",
    };
    println!("claude: ready, {ready}");

    loop {
        let Ok(bits) = d.wait() else { return 1 };
        while let Some(e) = d.next_event() {
            if e.is(EventKind::AppearanceChanged) {
                foddi_gfx::theme::apply(e.code);
                app.panel_moved(&mut d);
                app.present(&d);
                continue;
            }
            if app.event(&mut d, e) {
                return 0;
            }
        }
        if bits & TIMER_VOICE != 0 {
            app.voice_changed(&mut d);
        }
        if bits & panel::TIMER_GROW != 0 {
            app.panel_tick(&d);
        }
        if bits & TIMER_CARET != 0 {
            app.caret = !app.caret;
            if app.panel.as_ref().is_none_or(|p| p.shown()) {
                app.present(&d);
            }
            let _ = ipc::notify_after(d.notification, TIMER_CARET, BLINK_MS);
        }
    }
}
