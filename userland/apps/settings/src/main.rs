//! Settings: system preferences, laid out like desktop settings apps (a
//! navigation sidebar on the left, pages of setting cards on the right).
//!
//! Capabilities: 0 = display server endpoint (SEND, system client badge,
//! so it may arrange the screens), 1 = claude-d endpoint (SEND, Settings
//! badge, so it may turn on full control), 2 = vfs (SEND, to read the
//! web administration panel's state), 3 = the update service's endpoint
//! (SEND), 4 = `storaged` (SEND), 5 = the health monitor (SEND),
//! 6 = netd endpoint (SEND, administrator badge, so it may change the
//! firewall), 7 = the optimization service `optimd` (SEND), 8 = the
//! time service `timed` (SEND), 9 = the Security Center, 10 = the backup
//! service `backupd`, 11 = the NVIDIA driver (SEND and GRANT; see
//! `graphics`), 12 = the shell's endpoint (see `winapps`), 13 = `authd`
//! (Settings badge, for the password), 14 = the Wi-Fi service `wifid` (SEND;
//! see `wifi`), 15 = the sound server `audiod` (SEND, with the badge that may
//! change its settings; see `sound`; may be missing).
//! Start arguments: as for the welcome app (language and name length in
//! argument 0, the name in arguments 1..3); bits 24-31 of argument 0 the
//! page to open on (1 = Date & time, from the taskbar calendar; 2 = Sound,
//! from the taskbar's volume and microphone).
//!
//! Pages: System (with Displays), Network (connection and
//! firewall), Accounts, Claude, Updates, About, and placeholders for sections
//! still to come. The Displays page shows the screens to scale: drag them
//! to arrange them, pick the main one, and choose how the pointer crosses
//! between them.

#![no_std]
#![no_main]

mod accounts;
mod agents;
mod appearance;
mod backup;
mod datetime;
mod device;
mod devices;
mod events;
mod frd;
mod graphics;
mod health;
mod programs;
mod providers;
mod security;
mod sound;
mod storage;
mod wifi;
mod winapps;

use core::fmt::Write;
use core::mem::MaybeUninit;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::icon::{self, Icon};
use foddi_gfx::icons;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Rect};
use foddi_locale::{Lang, Text, tr, tr_dyn, tr_fmt};
use libfoddi::claude::Claude;
use libfoddi::display::{
    Display, Event, EventKind, FLAG_DECORATED, FLAG_RESIZABLE, LAYER_NORMAL, MAX_OUTPUTS, Output,
    PLACE_AUTO, Surface, key,
};
use libfoddi::net::{
    Blocked, Config, FirewallStatus, IpAddr, Ipv4, Net, Proto, Rule, Scope, Status,
};
use libfoddi::println;
use libfoddi::syscall::{EACCES, EINVAL, ENODEV, ENOMEM};
use libfoddi::update::{self, Updates};

libfoddi::entry!(main);

/// Window size at start. A maximized window keeps this layout at its top
/// left; the rest is background.
const W: i32 = 920;
const H: i32 = 630;
const SIDEBAR_W: i32 = 260;
const CONTENT_X: i32 = SIDEBAR_W + 24;
const CONTENT_W: i32 = W - CONTENT_X - 28;
const NAV_Y: i32 = 108;
const NAV_H: i32 = 36;
const CARD_RADIUS: i32 = 12;
/// The page panel: one rounded sheet inside the window's frame, which the
/// menu shares (ADR-0080).
const PANEL: Rect = Rect::new(SIDEBAR_W, 8, W - SIDEBAR_W - 8, H - 16);
const PANEL_RADIUS: i32 = 16;
/// Arrangement area of the Displays page.
const ARRANGE: Rect = Rect::new(CONTENT_X, 76, CONTENT_W, 220);
/// Screens dropped this close (desktop pixels) to lining up are aligned.
const SNAP: i32 = 64;

/// Sidebar sections: catalog key and icon.
const NAV: [(&str, Icon); 13] = [
    ("settings.nav.home", icons::HOUSE),
    ("settings.nav.system", icons::MONITOR),
    ("settings.nav.appearance", icons::PALETTE),
    ("settings.nav.network", icons::WIFI),
    ("settings.nav.apps", icons::LAYOUT_GRID),
    ("settings.nav.accounts", icons::USER),
    ("settings.nav.time", icons::GLOBE),
    ("settings.nav.agents", icons::SPARKLES),
    ("settings.nav.optimization", icons::SLIDERS_HORIZONTAL),
    ("settings.nav.updates", icons::REFRESH_CW),
    ("settings.nav.about", icons::INFO),
    ("settings.nav.security", icons::LOCK),
    ("settings.nav.backup", icons::FILE_ARCHIVE),
];
/// One line under each section's title saying what the page is for.
const NAV_DESC: [&str; 13] = [
    "settings.desc.home",
    "settings.desc.system",
    "settings.desc.appearance",
    "settings.desc.network",
    "settings.desc.apps",
    "settings.desc.accounts",
    "settings.desc.time",
    "settings.desc.agents",
    "settings.desc.optimization",
    "settings.desc.updates",
    "settings.desc.about",
    "settings.desc.security",
    "settings.desc.backup",
];
const NAV_HOME: usize = 0;
const NAV_APPS: usize = 4;
const NAV_SYSTEM: usize = 1;
const NAV_APPEARANCE: usize = 2;
const NAV_NETWORK: usize = 3;
const NAV_ACCOUNTS: usize = 5;
const NAV_TIME: usize = 6;
const NAV_CLAUDE: usize = 7;
const NAV_OPTIMIZE: usize = 8;
const NAV_UPDATES: usize = 9;
const NAV_ABOUT: usize = 10;
/// The optimization service (`optimd`, ADR-0048).
const OPTIMIZE: libfoddi::ipc::Handle = 7;
/// The display notification's bit for the timer that follows a run.
const OPT_TICK: u64 = 1 << 5;
/// The display notification's bit for the timer that follows an NVIDIA
/// driver download.
const GPU_TICK: u64 = 1 << 6;
/// While a sign-in to a cloud drive waits on the Backup page.
const SIGN_IN_TICK: u64 = 1 << 7;
/// The Optimization page: status card and its button, the switches, the
/// schedule card and its two choices.
const OPT_HEAD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 92);
const OPT_RUN: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - 120, 80 + 29, 120, 34);
/// The switches' rows: the Claude one has two lines of description (it
/// says what is sent).
const OPT_ROW_H: [i32; 4] = [64, 82, 64, 64];
const OPT_SWITCHES: Rect = Rect::new(CONTENT_X, 184, CONTENT_W, 64 * 3 + 82);
const OPT_PLAN: Rect = Rect::new(CONTENT_X, OPT_SWITCHES.y + OPT_SWITCHES.h + 12, CONTENT_W, 92);
const OPT_EVERY: Rect = Rect::new(CONTENT_X + 20, OPT_PLAN.y + 44, 320, 34);
const OPT_MODE: Rect = Rect::new(CONTENT_X + 360, OPT_PLAN.y + 44, CONTENT_W - 380, 34);
/// The choices of "How often", in days.
const OPT_DAYS: [u8; 3] = [1, 3, 7];
const NAV_SECURITY: usize = 11;
const NAV_BACKUP: usize = 12;
/// The Updates page: status card and its button.
const UPDATE_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 108);
/// The Updates page's "restart by itself at night" switch (for servers).
const UPDATE_AUTO: Rect = Rect::new(CONTENT_X, 80 + 108 + 16, CONTENT_W, 72);
const UPDATE_BUTTON: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - 140, 80 + 37, 140, 34);
/// The update service's endpoint.
const UPDATES: libfoddi::ipc::Handle = 3;
/// The time service's endpoint.
const TIME: libfoddi::ipc::Handle = 8;
/// The shortcut tiles of Home: title key, icon and the page they open.
const HOME_ROWS: [(&str, Icon, Page); 4] = [
    ("settings.displays", icons::MONITOR, Page::Displays),
    ("settings.nav.appearance", icons::PALETTE, Page::Section(NAV_APPEARANCE)),
    ("settings.nav.network", icons::WIFI, Page::Section(NAV_NETWORK)),
    ("settings.nav.agents", icons::SPARKLES, Page::Section(NAV_CLAUDE)),
];
/// Home: the "This computer" card with one status line per row, and the
/// shortcut tiles below it.
const HOME_STATUS_ROW_H: i32 = 40;
const HOME_STATUS: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 52 + 3 * HOME_STATUS_ROW_H + 12);
const HOME_TILES_Y: i32 = HOME_STATUS.y + HOME_STATUS.h + 52;
const HOME_TILE_H: i32 = 96;
const HOME_TILE_GAP: i32 = 12;
/// The user at the foot of the sidebar.
const USER_Y: i32 = H - 27;
/// The Claude page: connection card and the key field in it.
const CLAUDE_HEAD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 76);
const KEY_CARD: Rect = Rect::new(CONTENT_X, 172, CONTENT_W, 150);
const KEY_FIELD: Rect = Rect::new(CONTENT_X + 20, 172 + 44, CONTENT_W - 40 - 112, 34);
const KEY_BUTTON: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - 100, 172 + 44, 100, 34);
const KEY_MAX: usize = 256;
/// Where the buffer shared with claude-d is mapped.
const CLAUDE_BUF: u64 = 0x1000_0000;
pub const VFS: libfoddi::ipc::Handle = 2;
/// Disk management (`storaged`).
const STORAGE: libfoddi::ipc::Handle = 4;
pub const DISK_BUF: u64 = 0x2000_0000;
/// The display notification's bit that storaged signals when disks change.
const DISKS_CHANGED: u64 = 1 << 4;
/// The one audiod signals when the sound settings, the inputs and outputs
/// or the recording programs change.
const SOUND_CHANGED: u64 = 1 << 7;

/// How to reach the web administration panel, as `webadmin` publishes it
/// in `FoddiOS/server`.
struct Remote {
    url: Text<40>,
    /// Shown until the administrator password is set.
    code: Text<16>,
}

/// Connects to the disk with the buffer at `DISK_BUF`, unmapping the
/// buffer of an earlier connection first (each page connects anew).
pub fn disk() -> Result<libfoddi::fs::Mount, i64> {
    let _ = libfoddi::ipc::mem_unmap(DISK_BUF);
    libfoddi::fs::Mount::connect(VFS, "disk", DISK_BUF)
}

/// Reads `FoddiOS/server` from the disk.
fn read_remote() -> Option<Remote> {
    let mut m = disk().ok()?;
    let f = m.open("FoddiOS/server").ok()?;
    let mut buf = [0u8; 128];
    let n = m.read(&f, 0, &mut buf).unwrap_or(0);
    m.close(f);
    let text = core::str::from_utf8(&buf[..n]).ok()?;
    let mut r = Remote { url: Text::new(), code: Text::new() };
    for line in text.lines() {
        match line.split_once('=') {
            Some(("url", v)) => {
                let _ = r.url.write_str(v);
            }
            Some(("setup_code", v)) => {
                let _ = r.code.write_str(v);
            }
            _ => {}
        }
    }
    (!r.url.as_str().is_empty()).then_some(r)
}

/// Where the connection to the disk for the sharing switch keeps its
/// buffer: its own range, because a mount's buffer stays mapped for as
/// long as the program runs.
const SHARING_BUF: u64 = 0x2200_0000;

/// The netd endpoint and where the buffer shared with it is mapped.
const NETD: libfoddi::ipc::Handle = 6;
const NET_BUF: u64 = 0x1100_0000;
/// The Network page: connection, firewall, ping switch, allowed ports
/// and blocked senders.
const NET_HEAD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 76);
const FW_HEAD: Rect = Rect::new(CONTENT_X, 168, CONTENT_W, 76);
const PING_ROW: Rect = Rect::new(CONTENT_X, 256, CONTENT_W, 72);
pub const LIST_ROW_H: i32 = 30;
const BLOCKED_SHOWN: usize = 3;
/// The row that opens the Firewall page.
const RULES_ROW: Rect = Rect::new(CONTENT_X, 340, CONTENT_W, ROW_H);
/// The tile that opens the Devices page: the left half of a row.
const DEVICES_ROW: Rect = Rect::new(CONTENT_X, 416, (CONTENT_W - 12) / 2, ROW_H);
/// The tile that opens the Remote desktop page: the right half.
const FRD_ROW: Rect = Rect::new(CONTENT_X + (CONTENT_W + 12) / 2, 416, (CONTENT_W - 12) / 2, ROW_H);
const BLOCKED_CARD: Rect =
    Rect::new(CONTENT_X, 488, CONTENT_W, 44 + BLOCKED_SHOWN as i32 * LIST_ROW_H + 4);
/// The Firewall page: a card to add a rule, then the list of rules.
const ADD_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 132);
const PORT_FIELD: Rect = Rect::new(CONTENT_X + 20, 80 + 48, 110, 34);
const PROTO_SEG: Rect = Rect::new(CONTENT_X + 142, 80 + 48, 140, 34);
const SCOPE_SEG: Rect = Rect::new(CONTENT_X + 294, 80 + 48, 190, 34);
const ADD_BUTTON: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - 100, 80 + 48, 100, 34);
const RULES_SHOWN: usize = 8;
const RULE_ROW_H: i32 = 36;
const RULES_CARD: Rect =
    Rect::new(CONTENT_X, 228, CONTENT_W, 44 + RULES_SHOWN as i32 * RULE_ROW_H + 8);

/// What the Network page shows, read from netd when the page opens.
#[derive(Clone, Copy)]
struct NetState {
    /// `None` while DHCP has not given an address.
    config: Option<Config>,
    firewall: FirewallStatus,
    rules: [Option<Rule>; libfoddi::net::MAX_RULES],
    blocked: [Option<Blocked>; BLOCKED_SHOWN],
    /// Both address families in detail (the Connection page); `None`
    /// from a netd that does not answer `NET_STATUS`.
    status: Option<Status>,
}

/// The Connection page: an IPv4 card, then (manual address) a card with
/// the address fields, then an IPv6 card.
const V4_CARD_Y: i32 = 80;
const V4_ROWS: usize = 5;
/// Automatic (DHCP) or manual, at the right of the IPv4 card's title.
const V4_MODE_SEG: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - 260, V4_CARD_Y + 10, 260, 30);
const V4_CARD_H: i32 = 44 + V4_ROWS as i32 * LIST_ROW_H + 8;
const MANUAL_CARD: Rect = Rect::new(CONTENT_X, V4_CARD_Y + V4_CARD_H + 12, CONTENT_W, 132);
/// Address with prefix, gateway, DNS server, then the save button.
const MANUAL_FIELDS: [Rect; 3] = [
    Rect::new(CONTENT_X + 20, MANUAL_CARD.y + 48, 190, 34),
    Rect::new(CONTENT_X + 222, MANUAL_CARD.y + 48, 150, 34),
    Rect::new(CONTENT_X + 384, MANUAL_CARD.y + 48, 150, 34),
];
const MANUAL_SAVE: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - 100, MANUAL_CARD.y + 48, 100, 34);
const MANUAL_PLACEHOLDERS: [&str; 3] =
    ["settings.net.manual.address", "settings.net.gateway", "settings.net.manual.dns"];
const V6_ROWS_MAX: usize = 8;

/// Rows of the System page: title and description keys and icon.
const SYSTEM_ROWS: [(&str, &str, Icon); 5] = [
    ("settings.displays", "settings.displays.desc", icons::MONITOR),
    ("settings.sound", "settings.sound.desc", icons::VOLUME_2),
    ("settings.notifications", "settings.notifications.desc", icons::BELL),
    ("settings.health", "settings.health.desc", icons::CPU),
    ("settings.storage", "settings.storage.desc", icons::HARD_DRIVE),
];
/// The Sound row of the System page.
const SYSTEM_SOUND: usize = 1;
/// The Health row of the System page.
const SYSTEM_HEALTH: usize = 3;
/// The Storage row of the System page.
const SYSTEM_STORAGE: usize = 4;
const ROW_H: i32 = 64;
/// Where the System page's rows start (below the device header).
const ROWS_Y: i32 = 168;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    /// A sidebar section.
    Section(usize),
    Displays,
    /// System > Sound: volume, outputs and inputs, and the microphone
    /// permissions (ADR-0090).
    Sound,
    /// Network > Firewall: the allow rules.
    Firewall,
    /// Network > Remote desktop: FoddiOS Remote Desktop's switch and
    /// status (ADR-0063).
    RemoteDesktop,
    /// Network > Connection: IPv4 and IPv6 in detail.
    Connection,
    /// Network > Devices: the home network map (A5).
    Devices,
    /// Network > Devices > a device: its name, group, ports (A5).
    Device,
    /// Network > Wi-Fi (ADR-0097).
    Wifi,
    /// System > Storage: disks and partitions.
    Storage,
    /// System > Health: the health monitor and the repair rules.
    Health,
    /// System > Health > History: what FoddiOS did by itself (ADR-0061).
    History,
    /// System > Health > Events: the journal's events and the daily reports.
    Events,
    /// Date & time > Time zone: the list of zones.
    TimeZones,
    /// About > Graphics card: an NVIDIA card's firmware (ADR-0049).
    Graphics,
    /// Appearance > Background: the wallpapers (ADR-0068).
    Background,
    /// AI agents > Usage: tokens, estimated cost and the budget.
    Usage,
    /// Security > Security log (SEC6).
    SecurityLog,
    /// Appearance > Taskbar: its place, style and icons (ADR-0069).
    Taskbar,
    /// AI agents > Agents and tasks: other AI services and who does what.
    Providers,
    /// AI agents > Other AI programs (ADR-0101).
    Programs,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Nav(usize),
    Row(usize),
    /// The Remote desktop tile of the Network page.
    FrdLink,
    /// A part of the Remote desktop page.
    Frd(frd::Part),
    /// A shortcut tile on Home.
    HomeRow(usize),
    /// The button of the Claude card on Home.
    KeyField,
    Connect,
    Disconnect,
    /// The "System" part of the Displays page title.
    Crumb,
    Monitor(usize),
    Main,
    Ease,
    FullControl,
    /// The "answer pings" switch of the Network page.
    Ping,
    /// The remote administration and sharing switch of the System page.
    Sharing,
    /// The row of the Network page that opens the Firewall page.
    FirewallRules,
    /// The Security page's "Security log" button.
    SecurityLog,
    /// The connection card of the Network page (opens the Connection page).
    Connection,
    /// The Connection page: automatic (0) or manual (1) IPv4 address, a
    /// field of the manual address, its save button.
    V4Mode(usize),
    V4Field(usize),
    V4Save,
    PortField,
    /// TCP (0) or UDP (1) for a new rule.
    RuleProto(usize),
    /// Local network (0) or anyone (1) for a new rule.
    RuleScope(usize),
    AddRule,
    /// The remove button of rule n in the list.
    RemoveRule(usize),
    /// "Check now" or "Restart now" on the Updates page.
    UpdateButton,
    /// The Updates page's switch for restarting by itself at night.
    AutoRestart,
    /// The Optimization page: "Run now", switch n, how often, what to do.
    OptRun,
    OptSwitch(usize),
    OptEvery(usize),
    OptMode(usize),
    /// The Storage page: a disk tab, an item of its layout, a button.
    DiskTab(usize),
    Item(usize),
    Storage(storage::Action),
    /// The Health page: family, mode (0 off, 1 ask, 2 auto).
    HealthRule(usize, usize),
    /// The Health page's switch for Claude's diagnosis of incidents.
    HealthDiagnose,
    /// The graphics card's button on About, and the Graphics page's
    /// buttons.
    AboutGpu,
    GpuShow,
    GpuAccept,
    GpuDecline,
    /// The Health page's History button.
    HealthHistory,
    /// The Health page's Events button.
    HealthEvents,
    /// The Events page: events (0) or reports (1), and the page turned
    /// towards older (0) or newer (1).
    EventsTab(usize),
    EventsTurn(usize),
    /// The Security page's History button.
    SecurityHistory,
    /// The Undo button of the `n`-th history row shown.
    HistoryUndo(usize),
    /// The row of the Network page that opens the Devices page.
    Devices,
    /// The Wi-Fi page, and the row that opens it.
    Wifi(wifi::Action),
    /// The Devices page's switch that allows network discovery.
    Discovery,
    /// The Devices page: list (0) or map (1), the next part, a device.
    DevicesView(usize),
    DevicesPart,
    DeviceRow(usize),
    DeviceRouter,
    /// A device's page: its fields, a group in use, Save.
    DeviceField(usize),
    DeviceGroup(usize),
    DeviceSave,
    /// The Sound page (see `sound`).
    Sound(sound::Part),
    /// Apps: the Open and Uninstall buttons of a Windows program.
    WinAppOpen(usize),
    WinAppRemove(usize),
    /// The Appearance page: light (0) or dark (1), and a theme.
    Mode(usize),
    Theme(usize),
    /// Appearance: the row that opens the Background page.
    BackgroundRow,
    /// Background: a wallpaper.
    Wallpaper(usize),
    /// Appearance: the row that opens the Taskbar page.
    TaskbarRow,
    /// Taskbar: an edge of the screen, docked or floating, coloured or
    /// one-colour icons, square or round icons, and round icons everywhere.
    BarEdge(usize),
    BarStyle(usize),
    IconStyle(usize),
    IconShape(usize),
    ShapeEverywhere,
    /// Date & time: "Sync now", the automatic switch, a server, the
    /// time zone row, and a zone of the list.
    SyncNow,
    AutoTime,
    Server(usize),
    ZoneRow,
    Zone(usize),
    /// The Backup page.
    Backup(backup::Action),
    Accounts(accounts::Action),
    /// The row of the AI agents page that opens the Usage page.
    UsageLink,
    /// The row of the AI agents page that opens Agents and tasks, and
    /// what that page offers.
    ProvidersLink,
    Agent(providers::Action),
    /// The last row of the AI agents page, and what its page offers.
    ProgramsLink,
    Program(programs::Action),
    /// The Usage page: daily cap down (0) and up (1), monthly cap down
    /// (2) and up (3).
    BudgetStep(usize),
}

/// Maps desktop coordinates into the arrangement area.
#[derive(Clone, Copy)]
struct View {
    /// Pixels in the area per 1000 desktop pixels.
    scale: i32,
    /// Window position of desktop point (bx, by).
    ox: i32,
    oy: i32,
    bx: i32,
    by: i32,
}

impl View {
    fn fit(outputs: &[Option<Output>; MAX_OUTPUTS]) -> View {
        let b = outputs
            .iter()
            .flatten()
            .fold(Rect::default(), |acc, o| acc.union(&Rect::new(o.x, o.y, o.width, o.height)));
        let area = Rect::new(ARRANGE.x + 24, ARRANGE.y + 56, ARRANGE.w - 48, ARRANGE.h - 72);
        // Leave room around the screens so one can be dragged beside or
        // below them.
        let scale = (area.w * 1000 / (b.w * 5 / 4).max(1))
            .min(area.h * 1000 / (b.h * 3 / 2).max(1))
            .clamp(10, 250);
        let (w, h) = (b.w * scale / 1000, b.h * scale / 1000);
        View {
            scale,
            ox: area.x + (area.w - w) / 2,
            oy: area.y + (area.h - h) / 2,
            bx: b.x,
            by: b.y,
        }
    }

    fn to_window(self, o: &Output) -> Rect {
        let x = self.ox + (o.x - self.bx) * self.scale / 1000;
        let y = self.oy + (o.y - self.by) * self.scale / 1000;
        Rect::new(x, y, o.width * self.scale / 1000, o.height * self.scale / 1000)
    }

    fn to_desktop(self, x: i32, y: i32) -> (i32, i32) {
        (self.bx + (x - self.ox) * 1000 / self.scale, self.by + (y - self.oy) * 1000 / self.scale)
    }
}

/// A screen being dragged in the arrangement area.
#[derive(Clone, Copy)]
struct Drag {
    index: usize,
    /// Pointer offset from the screen's top-left corner.
    grab: (i32, i32),
    /// Where the screen's top-left corner is drawn now.
    at: (i32, i32),
    moved: bool,
    view: View,
}

struct Settings<'a> {
    f: &'a Fonts,
    lang: Lang,
    name: Text<24>,
    page: Page,
    outputs: [Option<Output>; MAX_OUTPUTS],
    selected: usize,
    hover: Option<Target>,
    pressed: Option<Target>,
    drag: Option<Drag>,
    claude: Option<Claude>,
    /// (key saved, full control), or `None` without claude-d.
    claude_status: Option<(bool, bool)>,
    /// The API key being typed on the Claude page.
    key: [u8; KEY_MAX],
    key_len: usize,
    /// What happened to the last key (catalog key, is an error).
    key_note: Option<(&'static str, bool)>,
    net: Option<Net>,
    /// `None` without a network card.
    net_state: Option<NetState>,
    /// The rule being made on the Firewall page.
    port: Text<5>,
    /// The Connection page: the manual address form is shown, its fields
    /// (address/prefix, gateway, DNS), the focused one and a note.
    v4_manual: bool,
    v4_fields: [Text<18>; 3],
    v4_focus: usize,
    v4_note: Option<(&'static str, bool)>,
    rule_proto: Proto,
    rule_scope: Scope,
    /// What happened to the last rule change (catalog key, is an error).
    rule_note: Option<(&'static str, bool)>,
    updates: Updates,
    /// The update service's last answer; `None` when it did not answer.
    update_status: Option<update::Status>,
    /// The bundled apps and their versions (ADR-0052).
    update_apps: [Option<update::AppInfo>; 8],
    /// A check for updates was asked: it runs after the next redraw, so
    /// the page can say so first.
    checking: bool,
    /// The time service, what it said last, the first zone shown in the
    /// zone list, and "Sync now" pressed (asked after the next redraw).
    time: Option<libfoddi::timesvc::TimeService>,
    time_info: Option<datetime::TimeInfo>,
    zone_scroll: usize,
    syncing: bool,
    /// The web administration panel, if it runs.
    remote: Option<Remote>,
    /// The remote administration and sharing switch, and its state when
    /// Settings started (the servers read it at boot: a change needs a
    /// restart).
    sharing: bool,
    sharing_at_start: bool,
    sharing_disk: Option<libfoddi::fs::Mount>,
    storage: storage::Page,
    optimizer: libfoddi::optimize::Optimizer,
    /// optimd's last answer; `None` when it did not answer.
    opt_status: Option<libfoddi::optimize::Status>,
    /// "Run now" was pressed: the last run time it had then, until a
    /// newer run has finished.
    opt_waiting: Option<u64>,
    health: health::Page,
    events: events::Page,
    gpu: graphics::Page,
    usage: agents::Page,
    providers: providers::Page,
    programs: programs::Page,
    wifi: wifi::Wireless,
    devices: devices::Page,
    device: device::Page,
    /// Apps: the installed Windows programs.
    winapps: winapps::Page,
    sound: sound::Page,
    security: security::Page,
    backup: backup::Page,
    /// Network > Remote desktop.
    frd: frd::Page,
    accounts: accounts::Page,
}

/// "TCP 8080", "UDP 53" or "Ping".
fn port_text(proto: Proto, port: u16, out: &mut Text<48>) {
    let _ = match proto {
        Proto::Icmp => write!(out, "Ping"),
        p => write!(out, "{} {}", p.name(), port),
    };
}

fn rect(o: &Output) -> Rect {
    Rect::new(o.x, o.y, o.width, o.height)
}

impl Settings<'_> {
    fn count(&self) -> usize {
        self.outputs.iter().flatten().count()
    }

    fn ease(&self) -> bool {
        self.outputs[0].is_some_and(|o| o.ease)
    }

    fn reload(&mut self, d: &mut Display) {
        self.outputs = d.outputs();
        if self.selected >= self.count() {
            self.selected = 0;
        }
    }

    fn nav_rect(i: usize) -> Rect {
        Rect::new(12, NAV_Y + i as i32 * (NAV_H + 2), SIDEBAR_W - 24, NAV_H)
    }

    fn row_rect(i: usize) -> Rect {
        Rect::new(CONTENT_X, ROWS_Y + i as i32 * (ROW_H + 4), CONTENT_W, ROW_H)
    }

    /// Shortcut tile `i` of Home.
    fn home_row(i: usize) -> Rect {
        let n = HOME_ROWS.len() as i32;
        let w = (CONTENT_W - (n - 1) * HOME_TILE_GAP) / n;
        Rect::new(CONTENT_X + i as i32 * (w + HOME_TILE_GAP), HOME_TILES_Y, w, HOME_TILE_H)
    }

    fn disconnect_button(&self) -> Rect {
        let label = tr(self.lang, "claude.disconnect");
        let w = ui::button_width(&self.f.medium14, label);
        Rect::new(CLAUDE_HEAD.right() - 20 - w, CLAUDE_HEAD.y + 22, w, 32)
    }

    fn connected(&self) -> bool {
        self.claude_status.is_some_and(|s| s.0)
    }

    /// The display card and its rows (resolution, position, main).
    fn display_card(&self) -> Rect {
        Rect::new(CONTENT_X, 342, CONTENT_W, 44 + 44 + 64)
    }

    fn main_row(&self) -> Rect {
        let c = self.display_card();
        Rect::new(c.x, c.y + 88, c.w, 64)
    }

    fn ease_row(&self) -> Rect {
        Rect::new(CONTENT_X, 538, CONTENT_W, 72)
    }

    fn toggle_at(row: Rect) -> (i32, i32) {
        (row.right() - 20 - ui::TOGGLE_W, row.y + (row.h - ui::TOGGLE_H) / 2)
    }

    /// The section a sub-page belongs to (shown before it in the title).
    fn parent(&self) -> usize {
        match self.page {
            Page::Firewall
            | Page::Connection
            | Page::Devices
            | Page::Device
            | Page::RemoteDesktop
            | Page::Wifi => NAV_NETWORK,
            Page::TimeZones => NAV_TIME,
            Page::Graphics => NAV_ABOUT,
            Page::Background | Page::Taskbar => NAV_APPEARANCE,
            Page::Usage | Page::Providers | Page::Programs => NAV_CLAUDE,
            Page::SecurityLog => NAV_SECURITY,
            _ => NAV_SYSTEM,
        }
    }

    /// The page the breadcrumb goes back to.
    fn crumb(&self) -> &'static str {
        let key = if self.page == Page::Device { "settings.devices" } else { NAV[self.parent()].0 };
        tr(self.lang, key)
    }

    /// A sub-page's title with the breadcrumb: "System > `page`".
    fn crumb_title(&self, c: &mut Canvas, page: &str) {
        let f = self.f;
        let crumb = self.crumb_rect();
        let system = self.crumb();
        let crumb_color =
            if self.hover == Some(Target::Crumb) { color::foreground() } else { color::muted() };
        f.medium20.draw(c, crumb.x, 42, system, crumb_color);
        let x = crumb.x + f.medium20.width(system);
        ui::chevron(c, x + 10, 28, color::muted());
        f.medium20.draw(c, x + 28, 42, page, color::foreground());
    }

    fn crumb_rect(&self) -> Rect {
        // A little wider than the word, so it is easy to hit.
        let w = self.f.medium20.width(self.crumb()) + 24;
        Rect::new(CONTENT_X, 20, w, 40)
    }

    fn remove_rect(i: usize) -> Rect {
        let y = RULES_CARD.y + 44 + i as i32 * RULE_ROW_H;
        Rect::new(RULES_CARD.right() - 20 - 30, y + (RULE_ROW_H - 30) / 2, 30, 30)
    }

    fn target_at(&self, x: i32, y: i32) -> Option<Target> {
        if let Some(i) = (0..NAV.len()).find(|&i| Self::nav_rect(i).contains(x, y)) {
            return Some(Target::Nav(i));
        }
        match self.page {
            Page::Section(NAV_HOME) => (0..HOME_ROWS.len())
                .find(|&i| Self::home_row(i).contains(x, y))
                .map(Target::HomeRow),
            Page::Section(NAV_SYSTEM) => {
                if Self::row_rect(SYSTEM_ROWS.len()).contains(x, y) {
                    return Some(Target::Sharing);
                }
                (0..SYSTEM_ROWS.len()).find(|&i| Self::row_rect(i).contains(x, y)).map(Target::Row)
            }
            Page::Displays => {
                if self.crumb_rect().contains(x, y) {
                    return Some(Target::Crumb);
                }
                let view = View::fit(&self.outputs);
                for (i, o) in self.outputs.iter().enumerate() {
                    if o.is_some_and(|o| view.to_window(&o).contains(x, y)) {
                        return Some(Target::Monitor(i));
                    }
                }
                if self.main_row().contains(x, y) {
                    return Some(Target::Main);
                }
                if self.ease_row().contains(x, y) {
                    return Some(Target::Ease);
                }
                None
            }
            Page::Section(NAV_NETWORK) => {
                self.net_state?;
                if self.wifi.present() && wifi::ROW.contains(x, y) {
                    return Some(Target::Wifi(wifi::Action::Open));
                }
                if self.net_rect(PING_ROW).contains(x, y) {
                    return Some(Target::Ping);
                }
                if NET_HEAD.contains(x, y) {
                    return Some(Target::Connection);
                }
                if self.net_rect(DEVICES_ROW).contains(x, y) {
                    return Some(Target::Devices);
                }
                if self.net_rect(FRD_ROW).contains(x, y) {
                    return Some(Target::FrdLink);
                }
                self.net_rect(RULES_ROW).contains(x, y).then_some(Target::FirewallRules)
            }
            Page::Connection => {
                if self.crumb_rect().contains(x, y) {
                    return Some(Target::Crumb);
                }
                self.net_state?.status?;
                if let Some(i) =
                    ui::segments::<2>(V4_MODE_SEG).iter().position(|r| r.contains(x, y))
                {
                    return Some(Target::V4Mode(i));
                }
                if !self.v4_manual {
                    return None;
                }
                if MANUAL_SAVE.contains(x, y) {
                    return Some(Target::V4Save);
                }
                MANUAL_FIELDS.iter().position(|r| r.contains(x, y)).map(Target::V4Field)
            }
            Page::Wifi => self
                .wifi_target(x, y)
                .or_else(|| self.crumb_rect().contains(x, y).then_some(Target::Crumb)),
            Page::Devices => self
                .devices_target(x, y)
                .or_else(|| self.crumb_rect().contains(x, y).then_some(Target::Crumb)),
            Page::Device => self
                .device_target(x, y)
                .or_else(|| self.crumb_rect().contains(x, y).then_some(Target::Crumb)),
            Page::RemoteDesktop => self
                .frd_target(x, y)
                .or_else(|| self.crumb_rect().contains(x, y).then_some(Target::Crumb)),
            Page::Firewall => {
                if self.crumb_rect().contains(x, y) {
                    return Some(Target::Crumb);
                }
                let n = self.net_state?;
                if PORT_FIELD.contains(x, y) {
                    return Some(Target::PortField);
                }
                if ADD_BUTTON.contains(x, y) {
                    return Some(Target::AddRule);
                }
                if let Some(i) = ui::segments::<2>(PROTO_SEG).iter().position(|r| r.contains(x, y))
                {
                    return Some(Target::RuleProto(i));
                }
                if let Some(i) = ui::segments::<2>(SCOPE_SEG).iter().position(|r| r.contains(x, y))
                {
                    return Some(Target::RuleScope(i));
                }
                let shown = n.rules.iter().flatten().count().min(RULES_SHOWN);
                (0..shown).find(|&i| Self::remove_rect(i).contains(x, y)).map(Target::RemoveRule)
            }
            Page::Section(NAV_CLAUDE) => {
                if self.connected() && self.disconnect_button().contains(x, y) {
                    return Some(Target::Disconnect);
                }
                if !self.connected() && self.claude_status.is_some() {
                    if KEY_FIELD.contains(x, y) {
                        return Some(Target::KeyField);
                    }
                    if KEY_BUTTON.contains(x, y) {
                        return Some(Target::Connect);
                    }
                }
                if self.usage_link().contains(x, y) {
                    return Some(Target::UsageLink);
                }
                if self.providers_link().contains(x, y) {
                    return Some(Target::ProvidersLink);
                }
                if self.programs_link().contains(x, y) {
                    return Some(Target::ProgramsLink);
                }
                self.full_control_row().contains(x, y).then_some(Target::FullControl)
            }
            Page::Programs => self
                .programs_target(x, y)
                .or_else(|| self.crumb_rect().contains(x, y).then_some(Target::Crumb)),
            Page::Usage => self
                .usage_target(x, y)
                .or_else(|| self.crumb_rect().contains(x, y).then_some(Target::Crumb)),
            Page::Providers => self
                .providers_target(x, y)
                .or_else(|| self.crumb_rect().contains(x, y).then_some(Target::Crumb)),
            Page::Storage => self.storage_target(x, y),
            Page::Sound => self.sound_target(x, y),
            Page::Section(NAV_OPTIMIZE) => {
                let st = self.opt_status?;
                if OPT_RUN.contains(x, y) && !st.running {
                    return Some(Target::OptRun);
                }
                if let Some(i) = (0..4).find(|&i| Self::opt_switch(i).contains(x, y)) {
                    return Some(Target::OptSwitch(i));
                }
                if OPT_EVERY.contains(x, y) {
                    let i = ((x - OPT_EVERY.x) * 3 / OPT_EVERY.w).clamp(0, 2);
                    return Some(Target::OptEvery(i as usize));
                }
                if OPT_MODE.contains(x, y) {
                    let i = ((x - OPT_MODE.x) * 2 / OPT_MODE.w).clamp(0, 1);
                    return Some(Target::OptMode(i as usize));
                }
                None
            }
            Page::History => self
                .history_target(x, y)
                .or_else(|| self.crumb_rect().contains(x, y).then_some(Target::Crumb)),
            Page::Events => self
                .events_target(x, y)
                .or_else(|| self.crumb_rect().contains(x, y).then_some(Target::Crumb)),
            Page::Section(NAV_SECURITY) => self.security_target(x, y),
            Page::SecurityLog => self.crumb_rect().contains(x, y).then_some(Target::Crumb),
            Page::Health => self
                .health_target(x, y)
                .or_else(|| self.crumb_rect().contains(x, y).then_some(Target::Crumb)),
            Page::Graphics => self
                .graphics_target(x, y)
                .or_else(|| self.crumb_rect().contains(x, y).then_some(Target::Crumb)),
            Page::Section(NAV_ABOUT) => (self.gpu.card().is_some()
                && graphics::about_button(&self.f.medium14, self.lang).contains(x, y))
            .then_some(Target::AboutGpu),
            Page::Section(NAV_APPEARANCE) => self.appearance_target(x, y),
            Page::Section(NAV_TIME) => self.datetime_target(x, y),
            Page::Section(NAV_BACKUP) => self.backup_target(x, y),
            Page::Section(NAV_ACCOUNTS) => self.accounts_target(x, y),
            Page::TimeZones => self.zones_target(x, y),
            Page::Background => self.background_target(x, y),
            Page::Taskbar => self.taskbar_target(x, y),
            Page::Section(NAV_UPDATES) => {
                if self.update_action().is_some() && UPDATE_BUTTON.contains(x, y) {
                    Some(Target::UpdateButton)
                } else {
                    (self.update_status.is_some() && UPDATE_AUTO.contains(x, y))
                        .then_some(Target::AutoRestart)
                }
            }
            Page::Section(NAV_APPS) => self.winapps_target(x, y),
            Page::Section(_) => None,
        }
    }

    /// The label key of the Updates page's button, if it has one.
    fn update_action(&self) -> Option<&'static str> {
        use update::State::*;
        match self.update_status?.state {
            _ if self.checking => None,
            Pending => Some("settings.updates.restart"),
            NotChecked | UpToDate | Failed => Some("settings.updates.check"),
            Live | NoServer => None,
        }
    }

    /// The running version, such as "0.19.0 (build 1765432100)".
    fn version_text(&self) -> Text<48> {
        let mut t = Text::<48>::new();
        match self.update_status {
            Some(s) if s.build != 0 => {
                let _ = write!(t, "{} (build {})", libfoddi::VERSION, s.build);
            }
            _ => {
                let _ = t.write_str(libfoddi::VERSION);
            }
        }
        t
    }

    fn full_control_row(&self) -> Rect {
        // Below the key card while Claude is not connected.
        let y = if self.connected() || self.claude_status.is_none() { 172 } else { 338 };
        Rect::new(CONTENT_X, y, CONTENT_W, 92)
    }

    /// The right half of the last row of the AI agents page: opens the
    /// Usage page.
    fn usage_link(&self) -> Rect {
        let half = (CONTENT_W - 12) / 2;
        Rect::new(CONTENT_X + half + 12, self.full_control_row().bottom() + 66, half, ROW_H)
    }

    /// The left half of that row: opens Agents and tasks.
    fn providers_link(&self) -> Rect {
        let half = (CONTENT_W - 12) / 2;
        Rect::new(CONTENT_X, self.full_control_row().bottom() + 66, half, ROW_H)
    }

    /// The row below them: opens Other AI programs.
    fn programs_link(&self) -> Rect {
        Rect::new(CONTENT_X, self.providers_link().bottom() + 8, CONTENT_W, 40)
    }

    fn state(&self, t: Target) -> State {
        match (self.hover == Some(t), self.pressed == Some(t)) {
            (true, true) => State::Pressed,
            (true, false) => State::Hover,
            _ => State::Normal,
        }
    }

    // ---- drawing --------------------------------------------------------

    fn draw(&self, c: &mut Canvas) {
        // The frame and the menu share one colour; the page is a rounded
        // sheet set into it.
        c.fill_rect(c.bounds(), color::surface());
        c.fill_round_rect(PANEL, PANEL_RADIUS, color::separator());
        c.fill_round_rect(PANEL.inset(1), PANEL_RADIUS - 1, color::canvas());
        self.draw_sidebar(c);
        match self.page {
            Page::Section(NAV_HOME) => self.draw_home(c),
            Page::Section(NAV_SYSTEM) => self.draw_system(c),
            Page::Section(NAV_APPEARANCE) => self.draw_appearance(c),
            Page::Section(NAV_ABOUT) => self.draw_about(c),
            Page::Section(NAV_CLAUDE) => self.draw_claude(c),
            Page::Section(NAV_NETWORK) => self.draw_network(c),
            Page::Firewall => self.draw_firewall(c),
            Page::RemoteDesktop => self.draw_frd(c),
            Page::Connection => self.draw_connection(c),
            Page::Devices => self.draw_devices(c),
            Page::Device => self.draw_device(c),
            Page::Wifi => self.draw_wifi(c),
            Page::Section(NAV_UPDATES) => self.draw_updates(c),
            Page::Section(NAV_OPTIMIZE) => self.draw_optimization(c),
            Page::Section(NAV_TIME) => self.draw_datetime(c),
            Page::TimeZones => self.draw_zones(c),
            Page::Background => self.draw_background(c),
            Page::Taskbar => self.draw_taskbar(c),
            Page::Section(NAV_SECURITY) => self.draw_security(c),
            Page::Section(NAV_BACKUP) => self.draw_backup(c),
            Page::Section(NAV_ACCOUNTS) => self.draw_accounts(c),
            Page::Section(NAV_APPS) => self.draw_winapps(c),
            Page::Section(i) => self.draw_soon(c, i),
            Page::Displays => self.draw_displays(c),
            Page::Storage => self.draw_storage(c),
            Page::Sound => self.draw_sound(c),
            Page::Health => self.draw_health(c),
            Page::Graphics => self.draw_graphics(c),
            Page::Usage => self.draw_usage(c),
            Page::Providers => self.draw_providers(c),
            Page::Programs => self.draw_programs(c),
            Page::History => self.draw_history(c),
            Page::Events => self.draw_events(c),
            Page::SecurityLog => self.draw_security_log(c),
        }
    }

    fn draw_sidebar(&self, c: &mut Canvas) {
        let f = self.f;
        // The system on top: its mark, name, and the version on two
        // lines (number, then build) so it never leaves the column.
        ui::logo(c, &f.medium20, Rect::new(26, 22, 44, 44));
        f.semibold16.draw(c, 84, 36, "FoddiOS", color::foreground());
        let full = self.version_text();
        let (number, build) = full.as_str().split_once(" (").unwrap_or((full.as_str(), ""));
        let mut vbuf = [0u8; 64];
        let version = tr_fmt(self.lang, "settings.device.version", number, &mut vbuf);
        f.regular14.draw(c, 84, 56, version, color::muted());
        f.regular14.draw(c, 84, 76, build.trim_end_matches(')'), color::muted());
        // The user at the foot, on one line: the menu reaches down to
        // here.
        c.fill_circle(26 + 11, USER_Y + 12, 11, color::brand_soft());
        let initial = self.name.as_str().get(..1).unwrap_or("?");
        let iw = f.regular14.width(initial);
        f.regular14.draw_centered_v(c, 37 - iw / 2, USER_Y, 24, initial, color::nav_active_text());
        let name = self.name.as_str();
        f.medium14.draw_centered_v(c, 58, USER_Y, 24, name, color::foreground());
        let x = 58 + f.medium14.width(name) + 10;
        f.regular14.draw_centered_v(
            c,
            x,
            USER_Y,
            24,
            tr(self.lang, "settings.account"),
            color::muted(),
        );

        let current = match self.page {
            Page::Section(i) => i,
            Page::Firewall
            | Page::Connection
            | Page::Devices
            | Page::Device
            | Page::RemoteDesktop
            | Page::Wifi => NAV_NETWORK,
            Page::Displays
            | Page::Sound
            | Page::Storage
            | Page::Health
            | Page::History
            | Page::Events => NAV_SYSTEM,
            Page::TimeZones => NAV_TIME,
            Page::Graphics => NAV_ABOUT,
            Page::Background | Page::Taskbar => NAV_APPEARANCE,
            Page::Usage | Page::Providers | Page::Programs => NAV_CLAUDE,
            Page::SecurityLog => NAV_SECURITY,
        };
        // Pill-shaped rows with a Lucide icon, as in Maestrale's sidebar.
        for (i, (key, glyph)) in NAV.iter().enumerate() {
            let r = Self::nav_rect(i);
            let state = self.state(Target::Nav(i));
            if i == current {
                c.fill_round_rect(r, r.h / 2, color::nav_active());
            } else if state != State::Normal {
                c.fill_round_rect(r, r.h / 2, color::nav_hover());
            }
            let text = if i == current { color::nav_active_text() } else { color::foreground() };
            icon::draw(c, *glyph, r.x + 14, r.y + (r.h - 18) / 2, 18, text);
            let font = if i == current { &f.medium14 } else { &f.regular14 };
            font.draw_centered_v(c, r.x + 44, r.y, r.h, tr(self.lang, key), text);
        }
    }

    /// A section's header: a quiet title and one muted line under it.
    fn title(&self, c: &mut Canvas, text: &str) {
        self.f.medium20.draw(c, CONTENT_X, 42, text, color::foreground());
        if let Page::Section(i) = self.page {
            let desc = tr(self.lang, NAV_DESC[i]);
            self.f.regular14.draw(c, CONTENT_X, 64, desc, color::muted());
        }
    }

    fn card(c: &mut Canvas, r: Rect, state: State) {
        let fill = match state {
            State::Hover => color::card_hover(),
            State::Pressed => color::control_hover(),
            _ => color::surface(),
        };
        c.fill_round_rect(r, CARD_RADIUS, color::separator());
        c.fill_round_rect(r.inset(1), CARD_RADIUS - 1, fill);
    }

    /// A row icon: the Lucide glyph on a soft rounded tile.
    fn icon(&self, c: &mut Canvas, x: i32, y: i32, glyph: Icon, ready: bool) {
        let t = Rect::new(x, y, 32, 32);
        c.fill_round_rect(t, 8, if ready { color::nav_fill() } else { color::canvas() });
        let tint = if ready { color::foreground() } else { color::muted() };
        icon::draw(c, glyph, t.x + 7, t.y + 7, 18, tint);
    }

    /// The header of System: the FoddiOS mark, the system name and
    /// version.
    fn device_header(&self, c: &mut Canvas) {
        let f = self.f;
        let pic = Rect::new(CONTENT_X, 80, 68, 68);
        ui::logo(c, &f.medium28, pic);
        f.semibold16.draw(c, pic.right() + 16, pic.y + 28, "FoddiOS", color::foreground());
        let mut vbuf = [0u8; 64];
        let version =
            tr_fmt(self.lang, "settings.device.version", self.version_text().as_str(), &mut vbuf);
        f.regular14.draw(c, pic.right() + 16, pic.y + 48, version, color::muted());
    }

    /// Home: a greeting, how this computer is doing, and shortcuts.
    fn draw_home(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        let mut hello = [0u8; 96];
        self.title(c, tr_fmt(l, "settings.home.hello", self.name.as_str(), &mut hello));

        // This computer: one line per thing worth knowing, with a dot
        // that says whether it needs attention.
        let r = HOME_STATUS;
        Self::card(c, r, State::Normal);
        f.semibold16.draw(
            c,
            r.x + 20,
            r.y + 34,
            tr(l, "settings.home.computer"),
            color::foreground(),
        );
        let mut n = Text::<4>::new();
        let _ = write!(n, "{}", self.count());
        let mut sbuf = [0u8; 48];
        let screens = tr_fmt(l, "settings.home.screens", n.as_str(), &mut sbuf);
        let (claude_dot, claude) = match self.claude_status {
            Some((true, _)) => (color::success(), tr(l, "settings.home.connected")),
            Some((false, _)) => (color::muted(), tr(l, "settings.home.not_connected")),
            None => (color::warning(), tr(l, "settings.home.unavailable")),
        };
        let (_, update_dot, update_key) = self.update_summary();
        let mut ubuf = [0u8; 96];
        let pending = self.update_status.as_ref().map_or("", |s| s.pending_name());
        let updates = tr_fmt(l, update_key, pending, &mut ubuf);
        let lines = [
            (color::success(), tr(l, "settings.displays"), screens),
            (claude_dot, tr(l, "settings.nav.agents"), claude),
            (update_dot, tr(l, "settings.nav.updates"), updates),
        ];
        for (i, (dot, title, value)) in lines.iter().enumerate() {
            let y = r.y + 52 + i as i32 * HOME_STATUS_ROW_H;
            c.fill_rect(Rect::new(r.x + 20, y, r.w - 40, 1), color::separator());
            c.fill_circle(r.x + 26, y + HOME_STATUS_ROW_H / 2, 4, *dot);
            f.medium14.draw_centered_v(
                c,
                r.x + 44,
                y,
                HOME_STATUS_ROW_H,
                title,
                color::foreground(),
            );
            let w = f.regular14.width(value);
            f.regular14.draw_centered_v(
                c,
                r.right() - 20 - w,
                y,
                HOME_STATUS_ROW_H,
                value,
                color::muted(),
            );
        }

        // Shortcuts.
        f.semibold16.draw(
            c,
            CONTENT_X,
            HOME_TILES_Y - 16,
            tr(l, "settings.home.shortcuts"),
            color::foreground(),
        );
        for (i, (key, glyph, _)) in HOME_ROWS.iter().enumerate() {
            let t = Self::home_row(i);
            Self::card(c, t, self.state(Target::HomeRow(i)));
            self.icon(c, t.x + 16, t.y + 16, *glyph, true);
            f.medium14.draw(c, t.x + 16, t.y + t.h - 18, tr(l, key), color::foreground());
        }
    }

    /// The update service's state in short: icon, colour and catalog key.
    fn update_summary(&self) -> (Icon, foddi_gfx::Color, &'static str) {
        use update::State::*;
        let live = self.update_status.is_some_and(|s| s.applied_live);
        match self.update_status.map(|s| s.state) {
            _ if self.checking => {
                (icons::REFRESH_CW, color::primary(), "settings.updates.checking")
            }
            None => (icons::CIRCLE_ALERT, color::muted(), "settings.updates.unavailable"),
            Some(Live) => (icons::INFO, color::muted(), "settings.updates.live"),
            Some(NoServer) => (icons::INFO, color::muted(), "settings.updates.no_server"),
            Some(NotChecked) => (icons::REFRESH_CW, color::muted(), "settings.updates.not_checked"),
            // Updated while it ran: no restart was needed (ADR-0053).
            Some(UpToDate) if live => {
                (icons::CIRCLE_CHECK, color::success(), "settings.updates.applied_live")
            }
            Some(UpToDate) => {
                (icons::CIRCLE_CHECK, color::success(), "settings.updates.up_to_date")
            }
            Some(Pending) => (icons::DOWNLOAD, color::primary(), "settings.updates.pending"),
            Some(Failed) => (icons::CIRCLE_ALERT, color::warning(), "settings.updates.failed"),
        }
    }

    fn draw_system(&self, c: &mut Canvas) {
        let f = self.f;
        self.title(c, tr(self.lang, "settings.nav.system"));
        self.device_header(c);
        for (i, (title, desc, glyph)) in SYSTEM_ROWS.iter().enumerate() {
            let r = Self::row_rect(i);
            let ready = [0, SYSTEM_SOUND, SYSTEM_STORAGE, SYSTEM_HEALTH].contains(&i);
            let state = if ready { self.state(Target::Row(i)) } else { State::Normal };
            Self::card(c, r, state);
            self.icon(c, r.x + 18, r.y + 16, *glyph, ready);
            f.medium14.draw(c, r.x + 66, r.y + 28, tr(self.lang, title), color::foreground());
            f.regular14.draw(c, r.x + 66, r.y + 48, tr(self.lang, desc), color::muted());
            if ready {
                ui::chevron(c, r.right() - 28, r.y + r.h / 2 - 5, color::muted());
            } else {
                let soon = tr(self.lang, "settings.soon");
                let w = f.regular14.width(soon);
                f.regular14.draw_centered_v(c, r.right() - 20 - w, r.y, r.h, soon, color::muted());
            }
        }
        // Remote administration and sharing (ADR-0051): the switch, and
        // while the web panel runs its address and, until the password is
        // set, the setup code it asks for.
        let r = Self::row_rect(SYSTEM_ROWS.len());
        Self::card(c, r, self.state(Target::Sharing));
        let running = self.sharing && self.sharing == self.sharing_at_start;
        self.icon(c, r.x + 18, r.y + 16, icons::SERVER, self.sharing);
        f.medium14.draw(
            c,
            r.x + 66,
            r.y + 28,
            tr(self.lang, "settings.remote"),
            color::foreground(),
        );
        let (tx, ty) = Self::toggle_at(r);
        ui::toggle(c, tx, ty, self.sharing, self.state(Target::Sharing));
        let right_edge = tx - 20;
        match (&self.remote, running) {
            (Some(remote), true) => {
                let desc = tr(self.lang, "settings.remote.open");
                f.regular14.draw(c, r.x + 66, r.y + 48, desc, color::muted());
                let mut code = [0u8; 64];
                let (right, accent) = if remote.code.as_str().is_empty() {
                    (tr(self.lang, "settings.remote.ready"), false)
                } else {
                    (
                        tr_fmt(self.lang, "settings.remote.code", remote.code.as_str(), &mut code),
                        true,
                    )
                };
                let url = remote.url.as_str();
                let w = f.medium14.width(url);
                f.medium14.draw(c, right_edge - w, r.y + 28, url, color::nav_active_text());
                let w = f.regular14.width(right);
                let tint = if accent { color::foreground() } else { color::muted() };
                f.regular14.draw(c, right_edge - w, r.y + 48, right, tint);
            }
            _ => {
                let key = if self.sharing != self.sharing_at_start {
                    "settings.remote.restart"
                } else if self.sharing {
                    "settings.remote.none"
                } else {
                    "settings.remote.off"
                };
                f.regular14.draw(c, r.x + 66, r.y + 48, tr(self.lang, key), color::muted());
            }
        }
    }

    fn draw_soon(&self, c: &mut Canvas, section: usize) {
        self.title(c, tr(self.lang, NAV[section].0));
        let r = Rect::new(CONTENT_X, 80, CONTENT_W, 104);
        Self::card(c, r, State::Normal);
        self.icon(c, r.x + 20, r.y + 20, NAV[section].1, false);
        let f = self.f;
        f.medium16.draw(c, r.x + 68, r.y + 34, tr(self.lang, "settings.soon"), color::foreground());
        let text = tr(self.lang, "settings.soon.text");
        f.regular14.draw_wrapped(c, r.x + 68, r.y + 58, r.w - 92, 20, text, color::muted());
    }

    /// A card's head: a tinted icon tile, a title and a description.
    fn head(&self, c: &mut Canvas, r: Rect, glyph: Icon, title: &str, desc: &str) {
        self.head_in(c, r, State::Normal, glyph, title, desc);
    }

    /// [`Self::head`] on a card that reacts to the pointer.
    fn head_in(&self, c: &mut Canvas, r: Rect, state: State, glyph: Icon, title: &str, desc: &str) {
        Self::card(c, r, state);
        let t = Rect::new(r.x + 20, r.y + 18, 40, 40);
        c.fill_round_rect(t, ui::icon_radius(t.w, 10), color::brand_soft());
        icon::draw(c, glyph, t.x + 9, t.y + 9, 22, color::nav_active_text());
        self.f.medium14.draw(c, r.x + 76, r.y + 32, title, color::foreground());
        self.f.regular14.draw(c, r.x + 76, r.y + 52, desc, color::muted());
    }

    /// Where a card of the Network page is: lower when there is a Wi-Fi
    /// row.
    fn net_rect(&self, r: Rect) -> Rect {
        let down = if self.wifi.present() { wifi::SHIFT } else { 0 };
        Rect::new(r.x, r.y + down, r.w, r.h)
    }

    fn draw_network(&self, c: &mut Canvas) {
        let f = self.f;
        let lang = self.lang;
        self.title(c, tr(lang, "settings.nav.network"));
        let Some(n) = self.net_state else {
            let (title, desc) = (tr(lang, "settings.net.none"), tr(lang, "settings.net.none.desc"));
            return self.head(c, NET_HEAD, icons::WIFI_OFF, title, desc);
        };
        // Connection: IPv4 first; IPv6 when it is the only way out.
        let mut desc = Text::<96>::new();
        let v6 = n.status.filter(|s| s.online()).and_then(|s| s.ipv6[0]);
        let state = self.state(Target::Connection);
        // With two ways out, say which one is in use.
        let (glyph, title) = match n.status {
            Some(s) if self.wifi.present() && !s.wifi => (icons::NETWORK, "settings.net.by_cable"),
            Some(s) if s.wifi => (icons::WIFI, "settings.net.by_wifi"),
            _ => (icons::WIFI, "settings.net.connected"),
        };
        let title = tr_dyn(lang, title);
        match (n.config, v6) {
            (Some(cfg), _) => {
                let _ = write!(
                    desc,
                    "{} {} \u{2022} {} {} \u{2022} DNS {}",
                    tr(lang, "settings.net.address"),
                    cfg.address,
                    tr(lang, "settings.net.gateway"),
                    cfg.gateway,
                    cfg.dns
                );
                self.head_in(c, NET_HEAD, state, glyph, title, desc.as_str());
            }
            (None, Some(a)) => {
                let _ = write!(desc, "IPv6 {}", a.address);
                self.head_in(c, NET_HEAD, state, glyph, title, desc.as_str());
            }
            (None, None) => {
                let (title, text) =
                    (tr(lang, "settings.net.waiting"), tr(lang, "settings.net.waiting.desc"));
                self.head_in(c, NET_HEAD, state, icons::WIFI_OFF, title, text);
            }
        }
        ui::chevron(c, NET_HEAD.right() - 28, NET_HEAD.y + NET_HEAD.h / 2 - 5, color::muted());
        if self.wifi.present() {
            self.draw_wifi_row(c);
        }
        let fw_head = self.net_rect(FW_HEAD);
        // Firewall: always on; the number of packets it dropped.
        let (title, text) = (tr(lang, "settings.fw.on"), tr(lang, "settings.fw.on.desc"));
        self.head(c, fw_head, icons::SHIELD_CHECK, title, text);
        let mut count = Text::<24>::new();
        let _ = write!(count, "{}", n.firewall.dropped);
        let mut buf = [0u8; 64];
        let blocked = tr_fmt(lang, "settings.fw.blocked", count.as_str(), &mut buf);
        let w = f.medium14.width(blocked);
        f.medium14.draw_centered_v(
            c,
            fw_head.right() - 20 - w,
            fw_head.y,
            fw_head.h,
            blocked,
            color::foreground(),
        );
        // Ping.
        let ping_row = self.net_rect(PING_ROW);
        Self::card(c, ping_row, State::Normal);
        self.toggle_row(
            c,
            ping_row,
            "settings.fw.ping",
            "settings.fw.ping.desc",
            n.firewall.ping != Scope::Nobody,
            Target::Ping,
            true,
        );
        // Allowed ports.
        let list_row = |card: Rect, i: usize| {
            Rect::new(card.x + 20, card.y + 40 + i as i32 * LIST_ROW_H, card.w - 40, LIST_ROW_H)
        };
        let port = port_text;
        let r = self.net_rect(RULES_ROW);
        Self::card(c, r, self.state(Target::FirewallRules));
        self.icon(c, r.x + 18, r.y + 16, icons::SHIELD, true);
        f.medium14.draw(
            c,
            r.x + 66,
            r.y + 28,
            tr(lang, "settings.fw.allowed"),
            color::foreground(),
        );
        let mut count = Text::<8>::new();
        let _ = write!(count, "{}", n.firewall.rules);
        let mut buf = [0u8; 96];
        let desc = match n.firewall.rules {
            0 => tr(lang, "settings.fw.allowed.none"),
            _ => tr_fmt(lang, "settings.fw.allowed.count", count.as_str(), &mut buf),
        };
        f.regular14.draw(c, r.x + 66, r.y + 48, desc, color::muted());
        ui::chevron(c, r.right() - 28, r.y + r.h / 2 - 5, color::muted());
        // The home network map.
        let r = self.net_rect(DEVICES_ROW);
        Self::card(c, r, self.state(Target::Devices));
        self.icon(c, r.x + 18, r.y + 16, icons::NETWORK, true);
        f.medium14.draw(c, r.x + 66, r.y + 28, tr(lang, "settings.devices"), color::foreground());
        f.regular14.draw(c, r.x + 66, r.y + 48, tr(lang, "settings.devices.tile"), color::muted());
        ui::chevron(c, r.right() - 28, r.y + r.h / 2 - 5, color::muted());
        // FoddiOS Remote Desktop.
        let r = self.net_rect(FRD_ROW);
        Self::card(c, r, self.state(Target::FrdLink));
        self.icon(c, r.x + 18, r.y + 16, icons::MONITOR, true);
        f.medium14.draw(c, r.x + 66, r.y + 28, tr(lang, "settings.frd"), color::foreground());
        f.regular14.draw(c, r.x + 66, r.y + 48, tr(lang, "settings.frd.desc"), color::muted());
        ui::chevron(c, r.right() - 28, r.y + r.h / 2 - 5, color::muted());
        // Blocked senders. With a Wi-Fi card there is no room for them: the
        // security log lists them too.
        if self.wifi.present() {
            return;
        }
        Self::card(c, BLOCKED_CARD, State::Normal);
        let r = BLOCKED_CARD;
        f.medium14.draw(c, r.x + 20, r.y + 30, tr(lang, "settings.fw.recent"), color::foreground());
        if n.blocked[0].is_none() {
            let none = tr(lang, "settings.fw.recent.none");
            f.regular14.draw(c, r.x + 20, r.y + 56, none, color::muted());
        }
        for (i, b) in n.blocked.iter().flatten().enumerate() {
            let mut from = Text::<24>::new();
            let _ = write!(from, "{}", Ipv4(b.src));
            let mut value = Text::<48>::new();
            port(b.proto, b.dst_port, &mut value);
            let _ = write!(value, " \u{2022} {}\u{d7}", b.count);
            let row = list_row(r, i);
            ui::property_row(c, &f.regular14, &f.medium14, row, from.as_str(), value.as_str());
        }
    }

    /// Network > Connection: what each address family got
    /// from the network.
    fn draw_connection(&self, c: &mut Canvas) {
        let f = self.f;
        let lang = self.lang;
        let crumb = self.crumb_rect();
        let crumb_color =
            if self.hover == Some(Target::Crumb) { color::foreground() } else { color::muted() };
        f.medium28.draw(c, crumb.x, 52, tr(lang, NAV[NAV_NETWORK].0), crumb_color);
        ui::chevron(c, crumb.right() + 12, 36, color::muted());
        let page = tr(lang, "settings.net.details");
        f.medium28.draw(c, crumb.right() + 32, 52, page, color::foreground());
        let Some(st) = self.net_state.and_then(|n| n.status) else {
            let (title, desc) = (tr(lang, "settings.net.none"), tr(lang, "settings.net.none.desc"));
            return self.head(c, NET_HEAD, icons::WIFI_OFF, title, desc);
        };
        let none = tr(lang, "settings.net.value.none");
        let row = |card: Rect, i: usize| {
            Rect::new(card.x + 20, card.y + 40 + i as i32 * LIST_ROW_H, card.w - 40, LIST_ROW_H)
        };
        let prop = |c: &mut Canvas, r: Rect, label: &str, value: &str| {
            ui::property_row(c, &f.regular14, &f.medium14, r, label, value);
        };
        // IPv4.
        let v4 = Rect::new(CONTENT_X, V4_CARD_Y, CONTENT_W, V4_CARD_H);
        Self::card(c, v4, State::Normal);
        f.medium14.draw(c, v4.x + 20, v4.y + 30, "IPv4", color::foreground());
        let modes = [tr(lang, "settings.net.auto"), tr(lang, "settings.net.manual")];
        let hover = (0..2).find(|&i| self.hover == Some(Target::V4Mode(i)));
        ui::segmented(c, &f.medium14, V4_MODE_SEG, modes, usize::from(self.v4_manual), hover);
        let mut v = Text::<64>::new();
        let m = st.mac;
        let _ = write!(
            v,
            "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            m[0], m[1], m[2], m[3], m[4], m[5]
        );
        prop(c, row(v4, 0), tr(lang, "settings.net.mac"), v.as_str());
        let mut addr = Text::<64>::new();
        let mut gw = Text::<64>::new();
        let mut lease = Text::<64>::new();
        match st.ipv4 {
            Some(cfg) => {
                let _ = write!(addr, "{}/{}", cfg.address, cfg.netmask.0.count_ones());
                let _ = write!(gw, "{}", cfg.gateway);
                let (h, min) = (st.lease_left / 3600, st.lease_left / 60 % 60);
                if st.lease_left == u32::MAX {
                    let _ = write!(lease, "{}", tr(lang, "settings.net.lease.infinite"));
                } else {
                    let _ = write!(lease, "{h} h {min} min");
                }
            }
            None => {
                let _ = write!(addr, "{}", tr(lang, "settings.net.waiting.desc"));
                let _ = write!(gw, "{none}");
                let _ = write!(lease, "{none}");
            }
        }
        prop(c, row(v4, 1), tr(lang, "settings.net.address"), addr.as_str());
        prop(c, row(v4, 2), tr(lang, "settings.net.gateway"), gw.as_str());
        prop(c, row(v4, 4), tr(lang, "settings.net.lease"), lease.as_str());
        let mut dns = Text::<96>::new();
        for d in st.dns.iter().flatten().filter(|d| matches!(d, IpAddr::V4(_))) {
            let sep = if dns.as_str().is_empty() { "" } else { ", " };
            let _ = write!(dns, "{sep}{d}");
        }
        if dns.as_str().is_empty() {
            let _ = write!(dns, "{none}");
        }
        prop(c, row(v4, 3), "DNS", dns.as_str());
        let mut y = v4.bottom() + 12;
        if self.v4_manual {
            self.draw_manual(c);
            y = MANUAL_CARD.bottom() + 12;
        }
        // IPv6: link-local, the addresses, router, DNS.
        let globals = st.ipv6.iter().flatten().count();
        let rows = 3 + globals.max(1);
        let v6 =
            Rect::new(CONTENT_X, y, CONTENT_W, 44 + rows.min(V6_ROWS_MAX) as i32 * LIST_ROW_H + 8);
        Self::card(c, v6, State::Normal);
        f.medium14.draw(c, v6.x + 20, v6.y + 30, "IPv6", color::foreground());
        let mut v = Text::<64>::new();
        match st.link_local {
            Some(a) => {
                let _ = write!(v, "{a}");
            }
            None => {
                let _ = write!(v, "{}", tr(lang, "settings.net.checking"));
            }
        }
        prop(c, row(v6, 0), tr(lang, "settings.net.link_local"), v.as_str());
        let mut i = 1;
        for a in st.ipv6.iter().flatten() {
            let mut v = Text::<64>::new();
            let how = if a.slaac { "SLAAC" } else { "DHCPv6" };
            let _ = write!(v, "{}/{} ({how})", a.address, a.prefix_len);
            prop(c, row(v6, i), tr(lang, "settings.net.address"), v.as_str());
            i += 1;
        }
        if globals == 0 {
            prop(c, row(v6, i), tr(lang, "settings.net.address"), none);
            i += 1;
        }
        let mut v = Text::<64>::new();
        match st.router6 {
            Some(r) => {
                let _ = write!(v, "{r}");
            }
            None => {
                let _ = write!(v, "{none}");
            }
        }
        prop(c, row(v6, i), tr(lang, "settings.net.router"), v.as_str());
        let mut dns = Text::<128>::new();
        for d in st.dns.iter().flatten().filter(|d| matches!(d, IpAddr::V6(_))).take(2) {
            let sep = if dns.as_str().is_empty() { "" } else { ", " };
            let _ = write!(dns, "{sep}{d}");
        }
        if dns.as_str().is_empty() {
            let _ = write!(dns, "{none}");
        }
        prop(c, row(v6, i + 1), "DNS", dns.as_str());
    }

    /// The manual IPv4 address card of the Connection page.
    fn draw_manual(&self, c: &mut Canvas) {
        let (f, lang) = (self.f, self.lang);
        let r = MANUAL_CARD;
        Self::card(c, r, State::Normal);
        let title = tr(lang, "settings.net.manual.title");
        f.medium14.draw(c, r.x + 20, r.y + 30, title, color::foreground());
        for (i, field) in MANUAL_FIELDS.iter().enumerate() {
            let focused = self.v4_focus == i;
            let text = self.v4_fields[i].as_str();
            let placeholder = tr(lang, MANUAL_PLACEHOLDERS[i]);
            ui::text_field(c, &f.regular14, *field, text, placeholder, focused, focused);
        }
        let label = tr(lang, "settings.net.manual.save");
        let state = self.state(Target::V4Save);
        ui::button(c, &f.medium14, MANUAL_SAVE, label, ButtonKind::Primary, state);
        let (note, col) = match self.v4_note {
            Some((k, true)) => (tr(lang, k), color::danger()),
            Some((k, false)) => (tr(lang, k), color::muted()),
            None => (tr(lang, "settings.net.manual.hint"), color::muted()),
        };
        f.regular14.draw_wrapped(c, r.x + 20, r.y + 106, r.w - 40, 18, note, col);
    }

    /// Fills the manual address fields from the address in use.
    fn fill_manual(&mut self) {
        let Some(cfg) = self.net_state.and_then(|n| n.status).and_then(|s| s.ipv4) else { return };
        let mut t = [Text::<18>::new(), Text::new(), Text::new()];
        let _ = write!(t[0], "{}/{}", cfg.address, cfg.netmask.0.count_ones());
        let _ = write!(t[1], "{}", cfg.gateway);
        let _ = write!(t[2], "{}", cfg.dns);
        self.v4_fields = t;
    }

    /// Automatic (DHCP) or manual IPv4 address on the Connection page.
    fn set_v4_mode(&mut self, manual: bool) {
        if manual {
            if !self.v4_manual {
                self.v4_manual = true;
                self.v4_focus = 0;
                self.v4_note = None;
                if self.v4_fields[0].as_str().is_empty() {
                    self.fill_manual();
                }
            }
            return;
        }
        self.v4_manual = false;
        let was_manual = self.net_state.and_then(|n| n.status).map(|s| s.dhcp_state)
            == Some(libfoddi::net::DHCP_MANUAL);
        if let (true, Some(net)) = (was_manual, self.net.as_mut()) {
            match net.set_ipv4(None) {
                Ok(()) => println!("settings: IPv4 address from DHCP"),
                Err(e) => println!("settings: cannot switch to DHCP: error {e}"),
            }
            self.load_network();
        }
    }

    /// Checks the manual address fields and hands them to netd, then
    /// pings the gateway to tell whether the network answers.
    fn save_manual(&mut self) {
        let parsed = (|| {
            let (a, p) = self.v4_fields[0].as_str().split_once('/')?;
            let prefix: u32 = p.parse().ok().filter(|p| (1..=32).contains(p))?;
            let field = |i: usize| {
                let t = self.v4_fields[i].as_str();
                if t.is_empty() { Some(Ipv4(0)) } else { Ipv4::parse(t) }
            };
            Some(Config {
                address: Ipv4::parse(a)?,
                netmask: Ipv4::mask(prefix),
                gateway: field(1)?,
                dns: field(2)?,
            })
        })();
        let Some(cfg) = parsed else {
            self.v4_note = Some(("settings.net.manual.invalid", true));
            return;
        };
        let Some(net) = self.net.as_mut() else { return };
        if let Err(e) = net.set_ipv4(Some(cfg)) {
            println!("settings: manual IPv4 address refused: error {e}");
            self.v4_note = Some(("settings.net.manual.invalid", true));
            return;
        }
        println!(
            "settings: manual IPv4 address {}/{}, gateway {}, DNS {}",
            cfg.address,
            cfg.netmask.0.count_ones(),
            cfg.gateway,
            cfg.dns
        );
        self.v4_note = if cfg.gateway.0 == 0 {
            Some(("settings.net.manual.saved", false))
        } else {
            match net.ping(cfg.gateway) {
                Ok(ms) => {
                    println!("settings: gateway {} answered in {ms} ms", cfg.gateway);
                    Some(("settings.net.manual.answers", false))
                }
                Err(e) => {
                    println!("settings: gateway {} does not answer: error {e}", cfg.gateway);
                    Some(("settings.net.manual.silent", true))
                }
            }
        };
        self.load_network();
    }

    /// A key typed on the Connection page goes into the focused field of
    /// the manual address.
    fn manual_key(&mut self, k: u32) -> bool {
        if self.page != Page::Connection || !self.v4_manual {
            return false;
        }
        let field = &mut self.v4_fields[self.v4_focus];
        if k == key::ENTER {
            self.save_manual();
        } else if k == key::TAB {
            self.v4_focus = (self.v4_focus + 1) % MANUAL_FIELDS.len();
        } else if k == key::TAB | key::SHIFT {
            self.v4_focus = (self.v4_focus + MANUAL_FIELDS.len() - 1) % MANUAL_FIELDS.len();
        } else if k == key::BACKSPACE {
            let len = field.as_str().len();
            if len == 0 {
                return false;
            }
            let mut shorter = Text::<18>::new();
            let _ = shorter.write_str(&field.as_str()[..len - 1]);
            *field = shorter;
        } else if let Some(ch) =
            char::from_u32(k).filter(|c| c.is_ascii_digit() || *c == '.' || *c == '/')
        {
            if field.as_str().len() >= 18 {
                return false;
            }
            let _ = field.write_char(ch);
        } else {
            return false;
        }
        if k != key::ENTER {
            self.v4_note = None;
        }
        true
    }

    fn draw_firewall(&self, c: &mut Canvas) {
        let f = self.f;
        let lang = self.lang;
        // Title with breadcrumb: "Network > Firewall".
        let crumb = self.crumb_rect();
        let crumb_color =
            if self.hover == Some(Target::Crumb) { color::foreground() } else { color::muted() };
        f.medium28.draw(c, crumb.x, 52, tr(lang, NAV[NAV_NETWORK].0), crumb_color);
        ui::chevron(c, crumb.right() + 12, 36, color::muted());
        f.medium28.draw(c, crumb.right() + 32, 52, "Firewall", color::foreground());
        let Some(n) = self.net_state else { return };

        // A new rule: port, protocol, who may connect.
        let r = ADD_CARD;
        Self::card(c, r, State::Normal);
        f.medium14.draw(c, r.x + 20, r.y + 30, tr(lang, "settings.fw.add"), color::foreground());
        let placeholder = tr(lang, "settings.fw.port");
        ui::text_field(c, &f.regular14, PORT_FIELD, self.port.as_str(), placeholder, true, true);
        let hover = |t: fn(usize) -> Target| (0..2).find(|&i| self.hover == Some(t(i)));
        let proto = usize::from(self.rule_proto == Proto::Udp);
        ui::segmented(c, &f.medium14, PROTO_SEG, ["TCP", "UDP"], proto, hover(Target::RuleProto));
        let scopes = [tr(lang, "settings.fw.scope.local"), tr(lang, "settings.fw.scope.anyone")];
        let scope = usize::from(self.rule_scope == Scope::Anyone);
        ui::segmented(c, &f.medium14, SCOPE_SEG, scopes, scope, hover(Target::RuleScope));
        let state = if self.port.as_str().is_empty() {
            State::Disabled
        } else {
            self.state(Target::AddRule)
        };
        let label = tr(lang, "settings.fw.allow");
        ui::button(c, &f.medium14, ADD_BUTTON, label, ButtonKind::Primary, state);
        let (note, col) = match self.rule_note {
            Some((k, true)) => (tr(lang, k), color::danger()),
            Some((k, false)) => (tr(lang, k), color::muted()),
            None => (tr(lang, "settings.fw.add.hint"), color::muted()),
        };
        f.regular14.draw_wrapped(c, r.x + 20, r.y + 106, r.w - 40, 18, note, col);

        // The rules.
        let r = RULES_CARD;
        Self::card(c, r, State::Normal);
        f.medium14.draw(
            c,
            r.x + 20,
            r.y + 30,
            tr(lang, "settings.fw.allowed"),
            color::foreground(),
        );
        if n.firewall.rules == 0 {
            let none = tr(lang, "settings.fw.allowed.none");
            f.regular14.draw(c, r.x + 20, r.y + 60, none, color::muted());
        }
        for (i, rule) in n.rules.iter().flatten().take(RULES_SHOWN).enumerate() {
            let y = r.y + 44 + i as i32 * RULE_ROW_H;
            if i > 0 {
                c.fill_rect(Rect::new(r.x + 20, y, r.w - 40, 1), color::separator());
            }
            let mut key = Text::<48>::new();
            let name = match rule.name().strip_prefix('@') {
                // A name from the system: a catalog key.
                Some(id) => {
                    let _ = write!(key, "settings.fw.rule.{id}");
                    foddi_locale::tr_dyn(lang, key.as_str())
                }
                None if rule.name().is_empty() => "\u{2014}",
                None => rule.name(),
            };
            f.regular14.draw_centered_v(c, r.x + 20, y, RULE_ROW_H, name, color::foreground());
            let mut value = Text::<48>::new();
            port_text(rule.proto, rule.port, &mut value);
            let scope = if rule.scope == Scope::Local {
                "settings.fw.scope.local"
            } else {
                "settings.fw.scope.anyone"
            };
            let _ = write!(value, " \u{2022} {}", tr(lang, scope));
            f.medium14.draw_centered_v(
                c,
                r.x + 320,
                y,
                RULE_ROW_H,
                value.as_str(),
                color::foreground(),
            );
            let b = Self::remove_rect(i);
            if self.hover == Some(Target::RemoveRule(i)) {
                c.fill_round_rect(b, 6, color::nav_hover());
            }
            icon::draw(c, icons::TRASH_2, b.x + 6, b.y + 6, 18, color::muted());
        }
    }

    /// Adds the rule typed on the Firewall page.
    fn add_rule(&mut self) {
        let Some(net) = self.net.as_mut() else { return };
        let port = match self.port.as_str().parse::<u16>() {
            Ok(p) if p > 0 => p,
            _ => {
                self.rule_note = Some(("settings.fw.port.invalid", true));
                return;
            }
        };
        let rule = Rule::new(self.rule_proto, port, self.rule_scope, "@custom");
        self.rule_note = match net.firewall_allow(&rule) {
            Ok(()) => {
                println!(
                    "settings: allowed {} port {port} for {:?}",
                    rule.proto.name(),
                    rule.scope
                );
                self.port = Text::new();
                None
            }
            Err(ENOMEM) => Some(("settings.fw.full", true)),
            Err(e) => {
                println!("settings: cannot add the rule: error {e}");
                Some(("settings.fw.failed", true))
            }
        };
        self.load_network();
    }

    /// A key typed on the Firewall page goes into the port field.
    fn port_key(&mut self, k: u32) -> bool {
        if self.page != Page::Firewall || self.net_state.is_none() {
            return false;
        }
        if k == key::ENTER {
            self.add_rule();
        } else if k == key::BACKSPACE {
            let len = self.port.as_str().len();
            if len == 0 {
                return false;
            }
            let mut shorter = Text::<5>::new();
            let _ = shorter.write_str(&self.port.as_str()[..len - 1]);
            self.port = shorter;
        } else if (u32::from(b'0')..=u32::from(b'9')).contains(&k) && self.port.as_str().len() < 5 {
            let _ = self.port.write_char(k as u8 as char);
        } else {
            return false;
        }
        self.rule_note = None;
        true
    }

    /// Reads the connection and the firewall from netd.
    fn connect_net(&mut self) {
        if self.net.is_none() {
            // Fails with "no device" when there is no network card.
            self.net = Net::connect(NETD, NET_BUF).ok();
        }
    }

    fn load_network(&mut self) {
        self.connect_net();
        self.net_state = self.net.as_mut().and_then(|net| {
            let mut state = NetState {
                config: net.config().ok()?,
                firewall: net.firewall().ok()?,
                rules: [None; libfoddi::net::MAX_RULES],
                blocked: [None; BLOCKED_SHOWN],
                status: None,
            };
            net.firewall_rules(&mut state.rules).ok()?;
            net.firewall_log(&mut state.blocked).ok()?;
            state.status = net.status().ok();
            Some(state)
        });
    }

    fn draw_updates(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        self.title(c, tr(l, "settings.nav.updates"));
        let r = UPDATE_CARD;
        Self::card(c, r, State::Normal);
        let live = self.update_status.is_some_and(|s| s.applied_live);
        let (glyph, tint, title) = self.update_summary();
        let t = Rect::new(r.x + 20, r.y + 34, 40, 40);
        c.fill_round_rect(t, 10, color::nav_fill());
        icon::draw(c, glyph, t.x + 9, t.y + 9, 22, tint);
        let mut buf = [0u8; 96];
        // The version the title names: the waiting one, or the one just
        // applied without a restart.
        let pending = self.update_status.as_ref().map_or("", |s| {
            if live && s.state == update::State::UpToDate { s.name() } else { s.pending_name() }
        });
        let title = tr_fmt(l, title, pending, &mut buf);
        f.semibold16.draw(c, r.x + 76, r.y + 42, title, color::foreground());
        // "FoddiOS 0.19.0 (build ...)", then "Last checked at 14:05".
        let mut vbuf = [0u8; 80];
        let version = self.version_text();
        let running = tr_fmt(l, "settings.updates.running", version.as_str(), &mut vbuf);
        f.regular14.draw(c, r.x + 76, r.y + 64, running, color::muted());
        if let Some(s) = self.update_status.filter(|s| s.checked_ms != 0) {
            let at = foddi_locale::time::local(libfoddi::syscall::time_zone(), s.checked_ms);
            let mut hm = Text::<8>::new();
            let _ = write!(hm, "{:02}:{:02}", at.hour, at.minute);
            let mut cbuf = [0u8; 48];
            let checked = tr_fmt(l, "settings.updates.checked", hm.as_str(), &mut cbuf);
            f.regular14.draw(c, r.x + 76, r.y + 84, checked, color::muted());
        }
        if let Some(label) = self.update_action() {
            let kind = if label == "settings.updates.restart" {
                ButtonKind::Primary
            } else {
                ButtonKind::Secondary
            };
            ui::button(
                c,
                &f.medium14,
                UPDATE_BUTTON,
                tr(l, label),
                kind,
                self.state(Target::UpdateButton),
            );
        }
        // Restarting by itself at night: off unless turned on (servers).
        if let Some(s) = self.update_status {
            Self::card(c, UPDATE_AUTO, State::Normal);
            self.toggle_row(
                c,
                UPDATE_AUTO,
                "settings.updates.auto",
                "settings.updates.auto.desc",
                s.auto_restart,
                Target::AutoRestart,
                false,
            );
        }
        // How updates work.
        let info = Rect::new(CONTENT_X, UPDATE_AUTO.bottom() + 16, CONTENT_W, 228);
        Self::card(c, info, State::Normal);
        f.semibold16.draw(
            c,
            info.x + 20,
            info.y + 34,
            tr(l, "settings.updates.how"),
            color::foreground(),
        );
        f.regular14.draw_wrapped(
            c,
            info.x + 20,
            info.y + 58,
            info.w - 40,
            20,
            tr(l, "settings.updates.how.text"),
            color::muted(),
        );
        // The bundled apps, which also update on their own (ADR-0052).
        let count = self.update_apps.iter().flatten().count() as i32;
        if count == 0 {
            return;
        }
        let apps = Rect::new(CONTENT_X, info.bottom() + 16, CONTENT_W, 50 + count * 26);
        Self::card(c, apps, State::Normal);
        f.semibold16.draw(
            c,
            apps.x + 20,
            apps.y + 34,
            tr(l, "settings.updates.apps"),
            color::foreground(),
        );
        for (i, a) in self.update_apps.iter().flatten().enumerate() {
            let y = apps.y + 60 + i as i32 * 26;
            let mut key = Text::<32>::new();
            let _ = write!(key, "app.{}", a.id());
            f.regular14.draw(c, apps.x + 20, y, tr_dyn(l, key.as_str()), color::foreground());
            let how = if a.updated {
                "settings.updates.app_updated"
            } else {
                "settings.updates.app_system"
            };
            let mut buf = [0u8; 64];
            let text = tr_fmt(l, how, a.name(), &mut buf);
            f.regular14.draw(c, apps.x + 200, y, text, color::muted());
        }
    }

    /// Switch `i` of the Optimization page.
    fn opt_switch(i: usize) -> Rect {
        let y = OPT_SWITCHES.y + OPT_ROW_H[..i].iter().sum::<i32>();
        Rect::new(OPT_SWITCHES.x, y, OPT_SWITCHES.w, OPT_ROW_H[i])
    }

    fn draw_optimization(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        self.title(c, tr(l, "settings.nav.optimization"));
        let r = OPT_HEAD;
        Self::card(c, r, State::Normal);
        let t = Rect::new(r.x + 20, r.y + 26, 40, 40);
        c.fill_round_rect(t, ui::icon_radius(t.w, 10), color::brand_soft());
        icon::draw(c, icons::SLIDERS_HORIZONTAL, t.x + 9, t.y + 9, 22, color::nav_active_text());
        let Some(st) = self.opt_status else {
            let title = tr(l, "settings.opt.unavailable");
            f.medium14.draw(c, r.x + 76, r.y + 32, title, color::foreground());
            let desc = tr(l, "settings.opt.unavailable.desc");
            f.regular14.draw(c, r.x + 76, r.y + 52, desc, color::muted());
            return;
        };
        let rules = st.rules;
        let title = match (rules.enabled, rules.automatic) {
            (false, _) => "settings.opt.off",
            (true, true) => "settings.opt.on",
            (true, false) => "settings.opt.suggest",
        };
        f.medium14.draw(c, r.x + 76, r.y + 34, tr(l, title), color::foreground());
        // "Running...", "Not run yet" or "Last run 2026-12-17 03:00", then
        // what that run did.
        let mut line = Text::<128>::new();
        let mut counts = Text::<128>::new();
        if st.running {
            let _ = line.write_str(tr(l, "settings.opt.running"));
        } else if st.last_run == 0 {
            let _ = line.write_str(tr(l, "settings.opt.never"));
        } else {
            let at = foddi_locale::time::local(libfoddi::syscall::time_zone(), st.last_run);
            let mut arg = Text::<64>::new();
            let _ = write!(
                arg,
                "{:04}-{:02}-{:02} {:02}:{:02}",
                at.year, at.month, at.day, at.hour, at.minute
            );
            let mut buf = [0u8; 96];
            let _ = line.write_str(tr_fmt(l, "settings.opt.last", arg.as_str(), &mut buf));
            let mut n = Text::<16>::new();
            let _ = write!(n, "{}", st.actions);
            let _ = counts.write_str(tr_fmt(l, "settings.opt.actions", n.as_str(), &mut buf));
            let mut n = Text::<16>::new();
            let _ = write!(n, "{}", st.proposals);
            let _ = counts.write_str(" \u{2022} ");
            let _ = counts.write_str(tr_fmt(l, "settings.opt.proposals", n.as_str(), &mut buf));
        }
        f.regular14.draw(c, r.x + 76, r.y + 54, line.as_str(), color::muted());
        f.regular14.draw(c, r.x + 76, r.y + 74, counts.as_str(), color::muted());
        let state = if st.running { State::Disabled } else { self.state(Target::OptRun) };
        let label = tr(l, "settings.opt.run");
        ui::button(c, &f.medium14, OPT_RUN, label, ButtonKind::Secondary, state);

        // The switches.
        Self::card(c, OPT_SWITCHES, State::Normal);
        let switches = [
            ("settings.opt.enabled", "settings.opt.enabled.desc", rules.enabled),
            ("settings.opt.claude", "settings.opt.claude.desc", rules.claude),
            ("settings.opt.trim", "settings.opt.trim.desc", rules.trim),
            ("settings.opt.defrag", "settings.opt.defrag.desc", rules.defrag),
        ];
        for (i, (title, desc, on)) in switches.into_iter().enumerate() {
            let row = Self::opt_switch(i);
            if i > 0 {
                c.fill_rect(Rect::new(row.x + 20, row.y, row.w - 40, 1), color::separator());
            }
            self.toggle_row(c, row, title, desc, on, Target::OptSwitch(i), i == 1);
        }

        // How often, and whether to act or only suggest.
        let r = OPT_PLAN;
        Self::card(c, r, State::Normal);
        let every = tr(l, "settings.opt.every");
        f.medium14.draw(c, OPT_EVERY.x, r.y + 30, every, color::foreground());
        let mode = tr(l, "settings.opt.mode");
        f.medium14.draw(c, OPT_MODE.x, r.y + 30, mode, color::foreground());
        let days = OPT_DAYS.iter().position(|&d| d == rules.every_days).unwrap_or(0);
        let hover = |t: fn(usize) -> Target, n: usize| (0..n).find(|&i| self.hover == Some(t(i)));
        let labels = [
            tr(l, "settings.opt.every.1"),
            tr(l, "settings.opt.every.3"),
            tr(l, "settings.opt.every.7"),
        ];
        ui::segmented(c, &f.medium14, OPT_EVERY, labels, days, hover(Target::OptEvery, 3));
        let labels = [tr(l, "settings.opt.mode.auto"), tr(l, "settings.opt.mode.suggest")];
        let mode = usize::from(!rules.automatic);
        ui::segmented(c, &f.medium14, OPT_MODE, labels, mode, hover(Target::OptMode, 2));
        let mut hour = Text::<8>::new();
        let _ = write!(hour, "{:02}:00", rules.hour);
        let mut buf = [0u8; 512];
        let note = tr_fmt(l, "settings.opt.note", hour.as_str(), &mut buf);
        f.regular14.draw_wrapped(
            c,
            CONTENT_X + 4,
            r.bottom() + 28,
            CONTENT_W - 8,
            20,
            note,
            color::muted(),
        );
    }

    /// Asks optimd for its status; while a run goes on, looks again soon.
    fn refresh_optimization(&mut self, d: &Display) {
        self.opt_status = self.optimizer.status().ok();
        let Some(st) = self.opt_status else {
            self.opt_waiting = None;
            return;
        };
        if self.opt_waiting.is_some_and(|b| !st.running && st.last_run != b) {
            self.opt_waiting = None;
            println!(
                "settings: optimization finished: {} action(s), {} proposal(s)",
                st.actions, st.proposals
            );
        }
        if st.running || self.opt_waiting.is_some() {
            let _ = libfoddi::ipc::notify_after(d.notification, OPT_TICK, 1000);
        }
    }

    /// A click on the Optimization page.
    fn optimization_click(&mut self, d: &Display, t: Target) {
        let Some(st) = self.opt_status else { return };
        let mut rules = st.rules;
        match t {
            Target::OptRun => {
                match self.optimizer.run_now() {
                    Ok(()) => {
                        println!("settings: optimization started");
                        self.opt_waiting = Some(st.last_run);
                    }
                    Err(e) => println!("settings: optimization not started: error {e}"),
                }
                self.refresh_optimization(d);
                return;
            }
            Target::OptSwitch(0) => rules.enabled = !rules.enabled,
            Target::OptSwitch(1) => rules.claude = !rules.claude,
            Target::OptSwitch(2) => rules.trim = !rules.trim,
            Target::OptSwitch(_) => rules.defrag = !rules.defrag,
            Target::OptEvery(i) => rules.every_days = OPT_DAYS[i.min(2)],
            Target::OptMode(i) => rules.automatic = i == 0,
            _ => return,
        }
        match self.optimizer.set_rules(rules) {
            Ok(()) => println!(
                "settings: optimization {}, {}, every {} day(s)",
                if rules.enabled { "on" } else { "off" },
                if rules.automatic { "automatic" } else { "suggestions only" },
                rules.every_days
            ),
            Err(e) => println!("settings: cannot change the optimization rules: error {e}"),
        }
        self.refresh_optimization(d);
    }

    /// Asks the update service for its status (or to check now).
    fn refresh_updates(&mut self, check: bool) {
        let result = if check { self.updates.check() } else { self.updates.status() };
        self.update_status = result.ok();
        match self.update_status {
            Some(s) => println!(
                "settings: updates: {:?}, {} build {}{}",
                s.state,
                s.name(),
                s.build,
                if s.applied_live { " (applied without a restart)" } else { "" }
            ),
            None => println!("settings: the update service did not answer"),
        }
        self.update_apps = [None; 8];
        for i in 0..self.update_apps.len() {
            match self.updates.app_info(i as u64) {
                Ok(Some(a)) => {
                    println!(
                        "settings: updates: app {} {} build {} ({})",
                        a.id(),
                        a.name(),
                        a.build,
                        if a.updated { "updated on its own" } else { "with the system" }
                    );
                    self.update_apps[i] = Some(a);
                }
                _ => break,
            }
        }
    }

    fn draw_claude(&self, c: &mut Canvas) {
        let f = self.f;
        self.title(c, tr(self.lang, "settings.nav.agents"));
        // Connection.
        let head = CLAUDE_HEAD;
        Self::card(c, head, State::Normal);
        let t = Rect::new(head.x + 20, head.y + 18, 40, 40);
        c.fill_round_rect(t, ui::icon_radius(t.w, 10), color::brand_soft());
        icon::draw(c, icons::SPARKLES, t.x + 9, t.y + 9, 22, color::nav_active_text());
        let (title, desc) = match self.claude_status {
            Some((true, _)) => ("settings.claude.connected", "settings.claude.connected.desc"),
            Some((false, _)) => {
                ("settings.claude.disconnected", "settings.claude.disconnected.desc")
            }
            None => ("settings.claude.unavailable", "settings.claude.unavailable.desc"),
        };
        f.medium14.draw(c, head.x + 76, head.y + 32, tr(self.lang, title), color::foreground());
        f.regular14.draw(c, head.x + 76, head.y + 52, tr(self.lang, desc), color::muted());
        if self.connected() {
            let label = tr(self.lang, "claude.disconnect");
            let state = self.state(Target::Disconnect);
            ui::button(
                c,
                &f.medium14,
                self.disconnect_button(),
                label,
                ButtonKind::Secondary,
                state,
            );
        } else if self.claude_status.is_some() {
            // The key can be entered here as well as in the Claude app.
            let r = KEY_CARD;
            Self::card(c, r, State::Normal);
            f.medium14.draw(
                c,
                r.x + 20,
                r.y + 30,
                tr(self.lang, "claude.key.label"),
                color::foreground(),
            );
            let mut shown = [0u8; KEY_MAX];
            let n = self.key_len.min(48);
            // Show the start of the key, then dots: it is a secret.
            shown[..n].copy_from_slice(&self.key[..n]);
            let shown = core::str::from_utf8(&shown[..n]).unwrap_or("");
            ui::text_field(
                c,
                &f.regular14,
                KEY_FIELD,
                shown,
                tr(self.lang, "claude.key.placeholder"),
                true,
                true,
            );
            let enabled = self.key_len > 0;
            let state = if enabled { self.state(Target::Connect) } else { State::Disabled };
            ui::button(
                c,
                &f.medium14,
                KEY_BUTTON,
                tr(self.lang, "claude.connect"),
                ButtonKind::Primary,
                state,
            );
            let (note, col) = match self.key_note {
                Some((k, true)) => (tr(self.lang, k), color::danger()),
                Some((k, false)) => (tr(self.lang, k), color::muted()),
                None => (tr(self.lang, "settings.claude.key.where"), color::muted()),
            };
            f.regular14.draw_wrapped(c, r.x + 20, r.y + 104, r.w - 40, 19, note, col);
        }
        // Full control.
        let row = self.full_control_row();
        Self::card(c, row, State::Normal);
        let on = self.claude_status.is_some_and(|s| s.1);
        self.toggle_row(
            c,
            row,
            "settings.claude.full",
            "settings.claude.full.desc",
            on,
            Target::FullControl,
            true,
        );
        let note = tr(self.lang, "settings.claude.log");
        f.regular14.draw_wrapped(
            c,
            CONTENT_X + 4,
            row.bottom() + 28,
            CONTENT_W - 8,
            20,
            note,
            color::muted(),
        );
        // Agents and tasks, usage and budget.
        for (r, target, glyph, title) in [
            (self.providers_link(), Target::ProvidersLink, icons::SPARKLES, "settings.agents"),
            (self.usage_link(), Target::UsageLink, icons::SLIDERS_HORIZONTAL, "settings.usage"),
            (self.programs_link(), Target::ProgramsLink, icons::CPU, "settings.programs"),
        ] {
            Self::card(c, r, self.state(target));
            self.icon(c, r.x + 18, r.y + (r.h - 32) / 2, glyph, true);
            f.medium14.draw_centered_v(
                c,
                r.x + 66,
                r.y,
                r.h,
                tr(self.lang, title),
                color::foreground(),
            );
            ui::chevron(c, r.right() - 28, r.y + r.h / 2 - 5, color::muted());
        }
    }

    fn draw_about(&self, c: &mut Canvas) {
        let f = self.f;
        self.title(c, tr(self.lang, "settings.nav.about"));
        let head = Rect::new(CONTENT_X, 80, CONTENT_W, 88);
        Self::card(c, head, State::Normal);
        ui::logo(c, &f.medium28, Rect::new(head.x + 20, head.y + 20, 48, 48));
        f.medium20.draw(c, head.x + 84, head.y + 42, "FoddiOS", color::foreground());
        let version = self.version_text();
        f.regular14.draw(c, head.x + 84, head.y + 64, version.as_str(), color::muted());

        let mut screens = Text::<64>::new();
        for (n, o) in self.outputs.iter().flatten().enumerate() {
            let sep = if n == 0 { "" } else { ", " };
            let _ = write!(screens, "{sep}{} \u{d7} {}", o.width, o.height);
        }
        let rows = [
            (tr(self.lang, "about.version"), version.as_str()),
            (tr(self.lang, "about.kernel"), tr(self.lang, "about.kernel.value")),
            (tr(self.lang, "settings.displays.count"), screens.as_str()),
            (tr(self.lang, "about.language"), self.lang.native_name()),
        ];
        self.draw_about_gpu(c);
        let card = Rect::new(CONTENT_X, 184, CONTENT_W, rows.len() as i32 * 44 + 8);
        Self::card(c, card, State::Normal);
        for (i, (label, value)) in rows.iter().enumerate() {
            let r = Rect::new(card.x + 20, card.y + 4 + i as i32 * 44, card.w - 40, 44);
            ui::property_row(c, &f.regular14, &f.medium14, r, label, value);
        }
    }

    fn draw_displays(&self, c: &mut Canvas) {
        let f = self.f;
        // Title with breadcrumb: "System > Displays".
        self.crumb_title(c, tr(self.lang, "settings.displays"));

        // Arrangement.
        Self::card(c, ARRANGE, State::Normal);
        let hint =
            if self.count() > 1 { "settings.arrange.hint" } else { "settings.arrange.single" };
        f.regular14.draw_wrapped(
            c,
            ARRANGE.x + 20,
            ARRANGE.y + 26,
            ARRANGE.w - 40,
            20,
            tr(self.lang, hint),
            color::muted(),
        );
        let view = self.drag.map_or(View::fit(&self.outputs), |d| d.view);
        let old = c.set_clip(ARRANGE.inset(1));
        for (i, o) in self.outputs.iter().enumerate() {
            let Some(o) = o else { continue };
            if self.drag.is_some_and(|d| d.index == i && d.moved) {
                continue;
            }
            self.monitor(c, view.to_window(o), i, o.primary);
        }
        if let Some(d) = self.drag.filter(|d| d.moved)
            && let Some(o) = self.outputs[d.index]
        {
            let r = view.to_window(&o);
            self.monitor(c, Rect::new(d.at.0, d.at.1, r.w, r.h), d.index, o.primary);
        }
        c.set_clip(old);

        // The selected display.
        let Some(o) = self.outputs[self.selected] else { return };
        let mut n = [0u8; 8];
        let mut num = Text::<4>::new();
        let _ = write!(num, "{}", self.selected + 1);
        let heading = tr_fmt(self.lang, "settings.display.n", num.as_str(), &mut n);
        let mut heading_buf = Text::<40>::new();
        let _ = heading_buf.write_str(heading);
        f.medium16.draw(c, CONTENT_X, 328, heading_buf.as_str(), color::foreground());
        let card = self.display_card();
        Self::card(c, card, State::Normal);
        let mut res = Text::<24>::new();
        let _ = write!(res, "{} \u{d7} {}", o.width, o.height);
        let mut pos = Text::<24>::new();
        let _ = write!(pos, "{}, {}", o.x, o.y);
        let rows = [("settings.resolution", res.as_str()), ("settings.position", pos.as_str())];
        for (i, (label, value)) in rows.iter().enumerate() {
            let r = Rect::new(card.x + 20, card.y + i as i32 * 44, card.w - 40, 44);
            f.regular14.draw_centered_v(
                c,
                r.x,
                r.y,
                r.h,
                tr(self.lang, label),
                color::foreground(),
            );
            let w = f.medium14.width(value);
            f.medium14.draw_centered_v(c, r.right() - w, r.y, r.h, value, color::muted());
            c.fill_rect(Rect::new(card.x + 1, r.bottom() - 1, card.w - 2, 1), color::separator());
        }
        let main = self.main_row();
        self.toggle_row(
            c,
            main,
            "settings.main",
            "settings.main.desc",
            o.primary,
            Target::Main,
            false,
        );

        f.medium16.draw(c, CONTENT_X, 524, tr(self.lang, "settings.pointer"), color::foreground());
        let ease = self.ease_row();
        Self::card(c, ease, State::Normal);
        self.toggle_row(
            c,
            ease,
            "settings.ease",
            "settings.ease.desc",
            self.ease(),
            Target::Ease,
            true,
        );
    }

    /// A row with a title, a description and a switch on the right.
    #[allow(clippy::too_many_arguments)]
    fn toggle_row(
        &self,
        c: &mut Canvas,
        r: Rect,
        title: &str,
        desc: &str,
        on: bool,
        t: Target,
        wrap: bool,
    ) {
        let f = self.f;
        let (tx, ty) = Self::toggle_at(r);
        f.regular14.draw(
            c,
            r.x + 20,
            r.y + 26,
            foddi_locale::tr_dyn(self.lang, title),
            color::foreground(),
        );
        let desc = foddi_locale::tr_dyn(self.lang, desc);
        if wrap {
            f.regular14.draw_wrapped(
                c,
                r.x + 20,
                r.y + 46,
                tx - r.x - 40,
                18,
                desc,
                color::muted(),
            );
        } else {
            f.regular14.draw(c, r.x + 20, r.y + 46, desc, color::muted());
        }
        ui::toggle(c, tx, ty, on, self.state(t));
    }

    /// One screen of the arrangement, numbered like the screens list.
    fn monitor(&self, c: &mut Canvas, r: Rect, i: usize, primary: bool) {
        let r = r.inset(2);
        let selected = i == self.selected;
        let (fill, text) = if selected {
            (color::primary(), color::on_primary())
        } else if self.hover == Some(Target::Monitor(i)) {
            (color::nav_active(), color::nav_active_text())
        } else {
            (color::nav_fill(), color::foreground())
        };
        c.fill_round_rect(
            r,
            6,
            if selected { color::primary_pressed() } else { color::control_border() },
        );
        c.fill_round_rect(r.inset(1), 5, fill);
        let mut n = Text::<4>::new();
        let _ = write!(n, "{}", i + 1);
        let font = if r.h >= 48 { &self.f.medium28 } else { &self.f.medium16 };
        let w = font.width(n.as_str());
        if primary {
            // A taskbar mark along the bottom of the main screen.
            let bar = Rect::new(r.x + r.w / 2 - 12, r.bottom() - 8, 24, 3);
            c.fill_round_rect(bar, 1, text);
        }
        font.draw_centered_v(c, r.x + (r.w - w) / 2, r.y, r.h - 6, n.as_str(), text);
    }

    // ---- actions --------------------------------------------------------

    fn open(&mut self, page: Page) {
        // Nothing typed about a password stays behind on another page.
        self.accounts.clear();
        self.wifi.close();
        self.page = page;
        let name = match page {
            Page::Displays => "displays",
            Page::Sound => {
                self.sound.open();
                "sound"
            }
            Page::Storage => {
                self.storage.item = None;
                self.storage.confirm = None;
                self.storage.note = None;
                self.storage.reload();
                "storage"
            }
            Page::Health => {
                self.health.reload();
                "health"
            }
            Page::Usage => {
                self.load_usage();
                "usage"
            }
            Page::Programs => {
                self.load_programs();
                "programs"
            }
            Page::Providers => {
                self.load_providers();
                "providers"
            }
            Page::History => {
                self.load_history();
                println!("settings: history: {} action(s)", self.health.history_count());
                "history"
            }
            Page::Events => {
                self.load_events();
                "events"
            }
            Page::Section(NAV_HOME) => "home",
            Page::Section(NAV_SYSTEM) => "system",
            Page::Section(NAV_APPEARANCE) => "appearance",
            Page::Background => "background",
            Page::Taskbar => "taskbar",
            Page::Section(NAV_TIME) => {
                self.load_time();
                "time"
            }
            Page::TimeZones => {
                self.show_zone();
                "time zones"
            }
            Page::Section(NAV_ABOUT) => {
                self.gpu.reload();
                "about"
            }
            Page::Graphics => {
                self.graphics_refresh();
                "graphics"
            }
            Page::Section(NAV_UPDATES) => {
                self.refresh_updates(false);
                "updates"
            }
            Page::Section(NAV_OPTIMIZE) => {
                self.opt_status = self.optimizer.status().ok();
                match self.opt_status {
                    Some(s) => println!(
                        "settings: optimization {}, last run {}, {} action(s), {} proposal(s)",
                        if s.rules.enabled { "on" } else { "off" },
                        s.last_run,
                        s.actions,
                        s.proposals
                    ),
                    None => println!("settings: the optimization service did not answer"),
                }
                "optimization"
            }
            Page::Section(NAV_CLAUDE) => {
                // Reach claude-d only when needed: it waits for the disk,
                // which a machine may not have.
                if self.claude.is_none() {
                    self.claude = Claude::connect(1, CLAUDE_BUF).ok();
                }
                self.claude_status = self.claude.as_mut().and_then(|c| c.status().ok());
                "agents"
            }
            Page::Section(NAV_NETWORK) => {
                self.load_network();
                self.wifi.refresh();
                match self.net_state {
                    Some(n) => println!(
                        "settings: firewall on, {} blocked, {} rule(s), ping {:?}",
                        n.firewall.dropped, n.firewall.rules, n.firewall.ping
                    ),
                    None => println!("settings: no network card"),
                }
                "network"
            }
            Page::Firewall => {
                self.load_network();
                "firewall"
            }
            Page::RemoteDesktop => {
                self.frd.reload(self.sharing_disk.as_mut());
                self.frd.report();
                "remote desktop"
            }
            Page::Device => {
                self.load_device();
                "device"
            }
            Page::Wifi => {
                self.wifi.refresh();
                "wifi"
            }
            Page::Devices => {
                if self.net_state.is_none() {
                    self.load_network();
                }
                self.reload_devices();
                self.load_device_files();
                let d = &self.devices;
                println!(
                    "settings: devices: discovery {}, {} device(s)",
                    if d.allowed == Some(true) { "on" } else { "off" },
                    d.total
                );
                "devices"
            }
            Page::Connection => {
                self.load_network();
                let status = self.net_state.and_then(|n| n.status);
                self.v4_manual = status.is_some_and(|s| s.dhcp_state == libfoddi::net::DHCP_MANUAL);
                self.v4_note = None;
                self.v4_focus = 0;
                self.v4_fields = [Text::new(), Text::new(), Text::new()];
                if self.v4_manual {
                    self.fill_manual();
                }
                if let Some(st) = status {
                    let mut v4 = Text::<24>::new();
                    match st.ipv4 {
                        Some(cfg) => {
                            let _ = write!(v4, "{}", cfg.address);
                        }
                        None => {
                            let _ = write!(v4, "none");
                        }
                    }
                    let n6 = st.ipv6.iter().flatten().count();
                    match st.ipv6[0] {
                        Some(a) => println!(
                            "settings: connection: IPv4 {}, IPv6 {} ({n6} global)",
                            v4.as_str(),
                            a.address
                        ),
                        None => {
                            println!("settings: connection: IPv4 {}, no global IPv6", v4.as_str())
                        }
                    }
                }
                "connection"
            }
            Page::Section(NAV_APPS) => {
                self.reload_winapps();
                "apps"
            }
            Page::Section(NAV_ACCOUNTS) => {
                self.accounts.reload();
                "accounts"
            }
            Page::Section(NAV_BACKUP) => {
                self.backup.note = None;
                self.backup.reload();
                "backup"
            }
            Page::Section(NAV_SECURITY) => {
                self.security.reload();
                self.load_history();
                match self.last_security_fix() {
                    // The file's name stays out of the log.
                    Some(e) => println!("settings: security: last fix {} {}", e.when, e.action),
                    None => println!("settings: security: no fix yet"),
                }
                match self.security.summary {
                    Some(s) => println!(
                        "settings: security: score {}, {} finding(s), {} port(s) listening, {} reachable",
                        foddi_scan::score::score(&s),
                        s.findings(),
                        s.listening,
                        s.exposed
                    ),
                    None => println!("settings: security: securityd not reachable"),
                }
                "security"
            }
            Page::SecurityLog => {
                self.security.reload_log();
                self.security.report_log();
                "security log"
            }
            Page::Section(_) => "soon",
        };
        println!("settings: page {name}");
    }

    /// Checks and saves the typed key through claude-d.
    fn connect(&mut self) {
        let Some(cl) = self.claude.as_mut() else { return };
        if self.key_len == 0 {
            return;
        }
        // Copy the key out: `cl` borrows self.
        let mut key = [0u8; KEY_MAX];
        key[..self.key_len].copy_from_slice(&self.key[..self.key_len]);
        let text = core::str::from_utf8(&key[..self.key_len]).unwrap_or("");
        self.key_note = match cl.set_key(text) {
            Ok(saved) => {
                println!("settings: Claude key accepted");
                self.key.fill(0);
                self.key_len = 0;
                (!saved).then_some(("claude.key.unsaved", false))
            }
            Err(EACCES) => Some(("claude.key.refused", true)),
            Err(EINVAL) => Some(("claude.key.malformed", true)),
            Err(ENODEV) => Some(("claude.key.no_network", true)),
            Err(_) => Some(("claude.key.unreachable", true)),
        };
        if let Some((k, true)) = self.key_note {
            println!("settings: Claude key not accepted ({k})");
        }
        self.claude_status = cl.status().ok();
    }

    /// A key typed on the Claude page goes into the key field.
    fn key_event(&mut self, k: u32) -> bool {
        if self.page != Page::Section(NAV_CLAUDE)
            || self.connected()
            || self.claude_status.is_none()
        {
            return false;
        }
        if k == key::ENTER {
            self.connect();
            return true;
        }
        if k == key::BACKSPACE {
            if self.key_len == 0 {
                return false;
            }
            self.key_len -= 1;
            self.key[self.key_len] = 0;
        } else if (0x21..0x7f).contains(&k) && self.key_len < KEY_MAX {
            // API keys are printable ASCII without spaces.
            self.key[self.key_len] = k as u8;
            self.key_len += 1;
        } else {
            return false;
        }
        self.key_note = None;
        true
    }

    fn activate(&mut self, d: &mut Display, t: Target) {
        match t {
            Target::Nav(i) => self.open(Page::Section(i)),
            Target::HomeRow(i) => self.open(HOME_ROWS[i].2),
            Target::KeyField => {}
            Target::Backup(a) => self.backup_activate(a),
            Target::Accounts(a) => self.accounts_activate(a),
            Target::Connect => self.connect(),
            Target::Disconnect => {
                if let Some(cl) = self.claude.as_mut() {
                    let _ = cl.forget();
                    println!("settings: Claude disconnected");
                    self.claude_status = cl.status().ok();
                }
            }
            Target::SyncNow | Target::AutoTime | Target::Server(_) | Target::Zone(_) => {
                self.time_activate(t)
            }
            Target::ZoneRow => self.open(Page::TimeZones),
            Target::BackgroundRow => self.open(Page::Background),
            Target::TaskbarRow => self.open(Page::Taskbar),
            Target::Mode(_)
            | Target::Theme(_)
            | Target::Wallpaper(_)
            | Target::BarEdge(_)
            | Target::BarStyle(_)
            | Target::IconStyle(_)
            | Target::IconShape(_)
            | Target::ShapeEverywhere => {
                if let Some(a) = appearance::chosen(t) {
                    self.set_appearance(d, a);
                }
            }
            Target::Row(0) => self.open(Page::Displays),
            Target::Row(SYSTEM_SOUND) => self.open(Page::Sound),
            Target::Sound(part) => self.sound.click(part),
            Target::Row(SYSTEM_STORAGE) => self.open(Page::Storage),
            Target::Row(SYSTEM_HEALTH) => self.open(Page::Health),
            Target::HealthRule(i, k) => self.health_click(i, k),
            Target::HealthDiagnose => self.health_diagnose_click(),
            Target::AboutGpu => self.open(Page::Graphics),
            Target::GpuShow | Target::GpuAccept | Target::GpuDecline => self.graphics_click(t),
            Target::HealthHistory | Target::SecurityHistory => self.open(Page::History),
            Target::HealthEvents => self.open(Page::Events),
            Target::EventsTab(_) | Target::EventsTurn(_) => self.events_click(t),
            Target::HistoryUndo(i) => self.history_undo(i),
            Target::DiskTab(_) | Target::Item(_) | Target::Storage(_) => self.storage_click(t),
            Target::OptRun | Target::OptSwitch(_) | Target::OptEvery(_) | Target::OptMode(_) => {
                self.optimization_click(d, t)
            }
            Target::Row(_) => {}
            Target::Crumb if self.page == Page::Device => self.open(Page::Devices),
            Target::Crumb => self.open(Page::Section(self.parent())),
            Target::UsageLink => self.open(Page::Usage),
            Target::ProvidersLink => self.open(Page::Providers),
            Target::Agent(a) => self.providers_click(a),
            Target::ProgramsLink => self.open(Page::Programs),
            Target::Program(a) => self.programs_click(d, a),
            Target::BudgetStep(i) => self.step_budget(i),
            Target::FirewallRules => self.open(Page::Firewall),
            Target::FrdLink => self.open(Page::RemoteDesktop),
            Target::Frd(part) => self.frd_click(part),
            Target::SecurityLog => self.open(Page::SecurityLog),
            Target::Connection => self.open(Page::Connection),
            Target::Devices => self.open(Page::Devices),
            Target::Wifi(a) => self.wifi_activate(a),
            Target::Discovery => self.discovery_click(),
            Target::DevicesView(_)
            | Target::DevicesPart
            | Target::DeviceRow(_)
            | Target::DeviceRouter => self.devices_click(t),
            Target::DeviceField(_) | Target::DeviceGroup(_) | Target::DeviceSave => {
                self.device_click(t)
            }
            Target::WinAppOpen(i) => self.winapp_click(i, false),
            Target::WinAppRemove(i) => self.winapp_click(i, true),
            Target::V4Mode(i) => self.set_v4_mode(i == 1),
            Target::V4Field(i) => self.v4_focus = i,
            Target::V4Save => self.save_manual(),
            Target::PortField => {}
            Target::RuleProto(i) => {
                self.rule_proto = if i == 0 { Proto::Tcp } else { Proto::Udp };
                println!("settings: new rule protocol {}", if i == 0 { "TCP" } else { "UDP" });
            }
            Target::RuleScope(i) => {
                self.rule_scope = if i == 0 { Scope::Local } else { Scope::Anyone };
                println!("settings: new rule scope {}", if i == 0 { "local" } else { "anyone" });
            }
            Target::AddRule => self.add_rule(),
            Target::RemoveRule(i) => {
                let rule = self.net_state.and_then(|n| n.rules.iter().flatten().nth(i).copied());
                if let (Some(net), Some(rule)) = (self.net.as_mut(), rule) {
                    match net.firewall_remove(rule.proto, rule.port) {
                        Ok(()) => {
                            println!("settings: removed {} port {}", rule.proto.name(), rule.port)
                        }
                        Err(e) => println!("settings: cannot remove the rule: error {e}"),
                    }
                    self.rule_note = None;
                    self.load_network();
                }
            }
            Target::Monitor(i) => self.selected = i,
            Target::Main => {
                if let Some(o) = self.outputs[self.selected].filter(|o| !o.primary) {
                    match d.configure_output(self.selected, o.x, o.y, true) {
                        Ok(()) => println!("settings: main display {}", self.selected + 1),
                        Err(e) => println!("settings: cannot change the main display: error {e}"),
                    }
                    self.reload(d);
                    self.save_screens();
                }
            }
            Target::FullControl => {
                if let (Some(cl), Some((_, on))) = (self.claude.as_mut(), self.claude_status) {
                    match cl.set_full_control(!on) {
                        Ok(()) => println!(
                            "settings: Claude full control {}",
                            if on { "off" } else { "on" }
                        ),
                        Err(e) => println!("settings: cannot change full control: error {e}"),
                    }
                    self.claude_status = cl.status().ok();
                }
            }
            Target::Sharing => {
                let on = !self.sharing;
                let result = match self.sharing_disk.as_mut() {
                    Some(m) => libfoddi::sharing::set(m, on),
                    None => Err(libfoddi::syscall::ENODEV),
                };
                match result {
                    Ok(()) => {
                        self.sharing = on;
                        println!(
                            "settings: remote administration and sharing {}",
                            if on { "on" } else { "off" }
                        );
                    }
                    Err(e) => println!("settings: cannot change sharing: error {e}"),
                }
            }
            Target::Ping => {
                if let (Some(net), Some(n)) = (self.net.as_mut(), self.net_state) {
                    let scope =
                        if n.firewall.ping == Scope::Nobody { Scope::Local } else { Scope::Nobody };
                    match net.firewall_set_ping(scope) {
                        Ok(()) => println!("settings: ping answered for {scope:?}"),
                        Err(e) => println!("settings: cannot change the ping policy: error {e}"),
                    }
                    self.load_network();
                }
            }
            Target::AutoRestart => {
                let on = !self.update_status.is_some_and(|s| s.auto_restart);
                match self.updates.set_auto_restart(on) {
                    Ok(s) => {
                        println!(
                            "settings: updates: restart at night {}",
                            if on { "on" } else { "off" }
                        );
                        self.update_status = Some(s);
                    }
                    Err(e) => println!("settings: cannot change the restart setting: error {e}"),
                }
            }
            Target::UpdateButton => match self.update_status.map(|s| s.state) {
                Some(update::State::Pending) => {
                    println!("settings: restarting into the update");
                    if let Err(e) = self.updates.restart() {
                        println!("settings: cannot restart: error {e}");
                        self.refresh_updates(false);
                    }
                }
                _ => self.checking = true,
            },
            Target::Ease => {
                let on = !self.ease();
                if d.set_pointer_ease(on).is_ok() {
                    println!("settings: ease {}", if on { "on" } else { "off" });
                }
                self.reload(d);
                self.save_screens();
            }
        }
    }

    /// Keeps the arrangement for the next start (without a disk there is
    /// nowhere to).
    fn save_screens(&self) {
        let Ok(mut m) = disk() else { return };
        match libfoddi::screens::save(&mut m, &self.outputs) {
            Ok(()) => println!("settings: screen arrangement saved"),
            Err(e) => println!("settings: screen arrangement not saved: error {e}"),
        }
    }

    /// Where screen `index` goes when dropped at desktop (x, y): touching
    /// the nearest other screen, lined up with it when close.
    fn snap(&self, index: usize, x: i32, y: i32) -> (i32, i32) {
        let Some(me) = self.outputs[index] else { return (x, y) };
        let (w, h) = (me.width, me.height);
        let others =
            || self.outputs.iter().enumerate().filter(|(j, _)| *j != index).filter_map(|(_, o)| *o);
        let align = |v: i32, start: i32, end: i32, size: i32| {
            if (v - start).abs() < SNAP {
                start
            } else if (v + size - end).abs() < SNAP {
                end - size
            } else {
                v
            }
        };
        let mut best: Option<((i32, i32), i64)> = None;
        for o in others() {
            let ys = align(y.clamp(o.y - h + 1, o.y + o.height - 1), o.y, o.y + o.height, h);
            let xs = align(x.clamp(o.x - w + 1, o.x + o.width - 1), o.x, o.x + o.width, w);
            let candidates =
                [(o.x + o.width, ys), (o.x - w, ys), (xs, o.y + o.height), (xs, o.y - h)];
            for (cx, cy) in candidates {
                let r = Rect::new(cx, cy, w, h);
                if others().any(|p| !rect(&p).intersect(&r).is_empty()) {
                    continue;
                }
                let dist = ((cx - x) as i64).pow(2) + ((cy - y) as i64).pow(2);
                if best.is_none_or(|(_, b)| dist < b) {
                    best = Some(((cx, cy), dist));
                }
            }
        }
        best.map_or((me.x, me.y), |(p, _)| p)
    }

    /// Returns true if the window needs redrawing.
    fn event(&mut self, d: &mut Display, e: Event) -> bool {
        // After an uninstall, the Apps page follows the registry.
        if self.winapps.pending && self.page == Page::Section(NAV_APPS) {
            let before = self.winapps.total;
            self.reload_winapps();
            if self.winapps.total != before {
                return true;
            }
        }
        if e.is(EventKind::OutputsChanged) {
            self.reload(d);
            return true;
        }
        if e.is(EventKind::Key) {
            return self.key_event(e.code)
                || self.device_key(e.code)
                || self.providers_key(e.code)
                || self.programs_key(e.code)
                || self.port_key(e.code)
                || self.manual_key(e.code)
                || self.wifi_key(e.code)
                || self.backup_key(e.code)
                || self.accounts_key(e.code);
        }
        if e.is(EventKind::Scroll) {
            return match self.page {
                Page::TimeZones => self.scroll_zones(e.code as i32),
                Page::Graphics => self.gpu.scroll_by(e.code as i32),
                Page::Sound => self.sound.wheel(e.x, e.y, e.code as i32),
                Page::Wifi => self.wifi_scroll(e.code as i32),
                _ => false,
            };
        }
        let target = if e.is(EventKind::Leave) { None } else { self.target_at(e.x, e.y) };
        if e.is(EventKind::MouseMove) || e.is(EventKind::Leave) {
            if let Some(mut drag) = self.drag
                && e.is(EventKind::MouseMove)
            {
                let at = (e.x - drag.grab.0, e.y - drag.grab.1);
                drag.moved |= (at.0 - drag.at.0).abs() + (at.1 - drag.at.1).abs() > 2 || drag.moved;
                if drag.moved {
                    drag.at = at;
                }
                self.drag = Some(drag);
                return drag.moved;
            }
            if self.sound.dragging && e.is(EventKind::MouseMove) {
                return self.sound.drag_to(e.x);
            }
            if target != self.hover {
                self.hover = target;
                return true;
            }
        } else if e.is(EventKind::ButtonDown) && e.code == 0 {
            println!("settings: click at {},{} on {:?}", e.x, e.y, target);
            self.pressed = target;
            if let Some(Target::Monitor(i)) = target
                && let Some(o) = self.outputs[i]
            {
                let view = View::fit(&self.outputs);
                let r = view.to_window(&o);
                self.drag = Some(Drag {
                    index: i,
                    grab: (e.x - r.x, e.y - r.y),
                    at: (r.x, r.y),
                    moved: false,
                    view,
                });
            }
            if target == Some(Target::Sound(sound::Part::Volume)) {
                self.sound.dragging = true;
                self.sound.drag_to(e.x);
            }
            return true;
        } else if e.is(EventKind::ButtonUp) && e.code == 0 {
            let pressed = self.pressed.take();
            if self.sound.end_drag() {
                return true;
            }
            if let Some(drag) = self.drag.take()
                && drag.moved
            {
                let (x, y) = drag.view.to_desktop(drag.at.0, drag.at.1);
                let (x, y) = self.snap(drag.index, x, y);
                self.selected = drag.index;
                let primary = self.outputs[drag.index].is_some_and(|o| o.primary);
                match d.configure_output(drag.index, x, y, primary) {
                    Ok(()) => println!("settings: display {} moved to {x},{y}", drag.index + 1),
                    Err(e) => println!(
                        "settings: display {} cannot go to {x},{y}: error {e}",
                        drag.index + 1
                    ),
                }
                self.reload(d);
                self.save_screens();
                return true;
            }
            if let Some(t) = pressed.filter(|t| Some(*t) == target) {
                self.activate(d, t);
            }
            return true;
        }
        false
    }
}

/// The fonts and the state of every page, too large for the stack: the
/// first pages' drawing (a wallpaper's preview) needs most of it.
static mut FONTS: MaybeUninit<Fonts> = MaybeUninit::uninit();
static mut STATE: MaybeUninit<Settings<'static>> = MaybeUninit::uninit();

/// Builds the state in a call of its own, so the stack it takes is free
/// again afterwards.
#[inline(never)]
fn place(
    slot: &'static mut MaybeUninit<Settings<'static>>,
    make: impl FnOnce() -> Settings<'static>,
) -> &'static mut Settings<'static> {
    slot.write(make())
}

fn main() -> i32 {
    let args = libfoddi::start_args();
    let lang = Lang::from_index(args[0] & 0xff);
    let mut name_bytes = [0u8; 24];
    for (k, w) in args[1..4].iter().enumerate() {
        name_bytes[k * 8..k * 8 + 8].copy_from_slice(&w.to_le_bytes());
    }
    let len = ((args[0] >> 8) as usize & 0xff).min(24);
    let mut name = Text::<24>::new();
    let _ = name.write_str(core::str::from_utf8(&name_bytes[..len]).unwrap_or(""));

    let Ok(mut d) = Display::connect(0) else { return 1 };
    foddi_gfx::theme::apply(d.appearance);
    // SAFETY: `main` runs once, in the program's only thread, and nothing
    // else names these two statics.
    let (fonts, state) =
        unsafe { (&mut *core::ptr::addr_of_mut!(FONTS), &mut *core::ptr::addr_of_mut!(STATE)) };
    let f: &'static Fonts = fonts.write(Fonts::load());
    let Ok(mut win) = d.create(
        W,
        H,
        PLACE_AUTO,
        PLACE_AUTO,
        LAYER_NORMAL | FLAG_DECORATED | FLAG_RESIZABLE,
        tr(lang, "app.settings"),
    ) else {
        return 1;
    };
    let mut sharing_disk = libfoddi::fs::Mount::connect(VFS, "disk", SHARING_BUF).ok();
    let sharing = sharing_disk.as_mut().is_some_and(libfoddi::sharing::enabled);
    let s = place(state, || Settings {
        f,
        lang,
        name,
        page: Page::Section(NAV_HOME),
        outputs: [None; MAX_OUTPUTS],
        selected: 0,
        hover: None,
        pressed: None,
        drag: None,
        claude: None,
        claude_status: None,
        key: [0; KEY_MAX],
        key_len: 0,
        key_note: None,
        net: None,
        net_state: None,
        port: Text::new(),
        v4_manual: false,
        v4_fields: [Text::new(), Text::new(), Text::new()],
        v4_focus: 0,
        v4_note: None,
        rule_proto: Proto::Tcp,
        rule_scope: Scope::Local,
        rule_note: None,
        updates: Updates::new(UPDATES),
        storage: storage::Page::new(libfoddi::storage::Storage(STORAGE)),
        optimizer: libfoddi::optimize::Optimizer(OPTIMIZE),
        opt_status: None,
        opt_waiting: None,
        health: health::Page::new(),
        events: events::Page::new(),
        gpu: graphics::Page::new(),
        usage: agents::Page::new(),
        providers: providers::Page::new(),
        programs: programs::Page::new(),
        devices: devices::Page::new(),
        device: device::Page::new(),
        wifi: wifi::Wireless::new(),
        winapps: winapps::Page::new(),
        sound: sound::Page::new(),
        security: security::Page::new(),
        frd: frd::Page::new(),
        backup: backup::Page::new(),
        accounts: accounts::Page::new(),
        update_status: None,
        update_apps: [None; 8],
        checking: false,
        remote: read_remote(),
        sharing,
        sharing_at_start: sharing,
        sharing_disk,
        time: Some(libfoddi::timesvc::TimeService::new(TIME)),
        time_info: None,
        zone_scroll: 0,
        syncing: false,
    });
    if let Some(r) = &s.remote {
        println!("settings: remote administration at {}", r.url.as_str());
    }
    // Home shows whether Claude is connected.
    s.claude = Claude::connect(1, CLAUDE_BUF).ok();
    s.claude_status = s.claude.as_mut().and_then(|c| c.status().ok());
    // Home and About show the running version.
    s.refresh_updates(false);
    s.reload(&mut d);
    // Opened from the taskbar or a notice: straight to the page of what was clicked.
    match (args[0] >> 24) & 0xff {
        1 => s.open(Page::Section(NAV_TIME)),
        // Opened from the notice of a fix FoddiOS made: its History.
        2 => s.open(Page::History),
        3 => s.open(Page::Sound),
        _ => {}
    }
    let redraw = |s: &Settings, win: &mut Surface, d: &Display| {
        let (w, h) = (win.width, win.height);
        let mut c = Canvas::new(win.pixels(), w, h, w as usize);
        s.draw(&mut c);
        let _ = d.present_all(win);
    };
    redraw(s, &mut win, &d);
    let _ = d.show(&win, true);
    println!("settings: ready, {} display(s)", s.count());
    // storaged signals when a disk comes or goes, so the Storage page
    // stays current.
    s.sound.follow(d.notification);
    let _ =
        s.storage.storage.watch(d.notification, DISKS_CHANGED, libfoddi::storage::WATCH_SETTINGS);

    let mut wifi_followed = false;
    let mut files_followed = false;
    loop {
        let Ok(bits) = d.wait() else { return 1 };
        let mut dirty = false;
        if bits & DISKS_CHANGED != 0 && s.page == Page::Storage {
            s.storage.reload();
            println!("settings: storage: disks changed, {} disk(s)", s.storage.count());
            dirty = true;
        }
        if bits & SOUND_CHANGED != 0 && s.page == Page::Sound {
            s.sound.reload();
            dirty = true;
        }
        if bits & GPU_TICK != 0 && s.page == Page::Graphics {
            s.graphics_refresh();
            dirty = true;
        }
        if bits & SIGN_IN_TICK != 0 {
            // Without the page, the next question waits until it is back.
            dirty |= s.backup_poll();
        }
        if bits & frd::TICK != 0 {
            s.frd.armed = false;
            if s.page == Page::RemoteDesktop && s.frd.reload(s.sharing_disk.as_mut()) {
                s.frd.report();
                dirty = true;
            }
        }
        if bits & wifi::WIFI_TICK != 0 {
            wifi_followed = false;
        }
        if bits & accounts::FILES_TICK != 0 {
            files_followed = false;
            dirty |= s.accounts_files_tick();
        }
        if bits & OPT_TICK != 0 && s.page == Page::Section(NAV_OPTIMIZE) {
            s.refresh_optimization(&d);
            dirty = true;
        }
        while let Some(e) = d.next_event() {
            if e.is(EventKind::Close) {
                println!("settings: closed");
                return 0;
            }
            if e.is(EventKind::AppearanceChanged) {
                foddi_gfx::theme::apply(e.code);
                dirty = true;
                continue;
            }
            if e.is(EventKind::Resize) {
                // Maximized or restored: draw at the new size, then show it.
                let (w, h) = (e.x.max(W), e.y.max(H));
                if d.resize(&mut win, w, h).is_ok() {
                    let mut c = Canvas::new(win.pixels(), w, h, w as usize);
                    s.draw(&mut c);
                    let _ = d.resized(&mut win);
                    println!("settings: resized to {w}x{h}");
                }
                continue;
            }
            dirty |= s.event(&mut d, e);
        }
        if s.page == Page::Sound {
            s.sound.follow(d.notification);
        }
        // While the NVIDIA driver downloads, look again twice a second.
        if s.page == Page::Graphics && s.gpu.busy() && (dirty || bits & GPU_TICK != 0) {
            let _ = libfoddi::ipc::notify_after(d.notification, GPU_TICK, 500);
        }
        // The server's status is read again once a second while its page
        // is open.
        if s.page == Page::RemoteDesktop && !s.frd.armed {
            s.frd.armed =
                libfoddi::ipc::notify_after(d.notification, frd::TICK, frd::TICK_MS).is_ok();
        }
        // The Wi-Fi page follows the networks as they come and go.
        if s.page == Page::Wifi && !wifi_followed {
            wifi_followed = true;
            dirty |= s.wifi_tick(&d);
        }
        if !files_followed {
            files_followed = s.accounts_follow(d.notification);
        }
        if dirty {
            redraw(s, &mut win, &d);
        }
        if s.syncing {
            s.sync_now();
            redraw(s, &mut win, &d);
        }
        if s.accounts.working.is_some() {
            s.accounts_work();
            redraw(s, &mut win, &d);
        }
        if s.backup.signing_in {
            s.backup_sign_in();
            redraw(s, &mut win, &d);
        }
        if let Some(w) = s.backup.sign_in.as_mut()
            && s.page == Page::Section(NAV_BACKUP)
            && w.polls()
            && !w.armed
        {
            let wait = u64::from(w.interval) * 1000;
            w.armed = libfoddi::ipc::notify_after(d.notification, SIGN_IN_TICK, wait).is_ok();
        }
        if s.backup.setting_up {
            s.backup_setup();
            redraw(s, &mut win, &d);
        }
        if s.backup.running {
            s.backup_run();
            redraw(s, &mut win, &d);
        }
        if s.page == Page::Devices {
            // netd keeps sweeping: show what it found since.
            let before = (s.devices.allowed, s.devices.total);
            s.reload_devices();
            if (s.devices.allowed, s.devices.total) != before {
                redraw(s, &mut win, &d);
            }
        }
        if s.checking {
            // The page says "Checking..." while the service checks.
            s.refresh_updates(true);
            s.checking = false;
            redraw(s, &mut win, &d);
        }
    }
}
