//! The Security page (sidebar > Security, A4 step 5, ADR-0044): the
//! Security Center's score and what it found, one row per kind of
//! finding with what the user can do about it. The counts come from
//! `securityd` (`libfoddi::security::summary`); the score and the bands
//! from `foddi_scan::score`. Claude reads the full report when asked.

use crate::{CONTENT_W, CONTENT_X, Settings};
use core::fmt::Write;
use foddi_gfx::ui::{State, color};
use foddi_gfx::{Canvas, Rect, icons};
use foddi_locale::{Text, tr, tr_fmt};
use foddi_scan::score::{self, Band, Kind, Summary};
use libfoddi::ipc::Handle;

/// securityd's endpoint (Settings' badge).
pub const SECURITY: Handle = 9;

const SCORE_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 136);
const LIST_CARD: Rect = Rect::new(CONTENT_X, 232, CONTENT_W, 44 + SHOWN as i32 * ROW_H + 8);
const ROW_H: i32 = 44;
/// Rows of findings the window has room for.
const SHOWN: usize = 6;

pub struct Page {
    /// `None` when securityd cannot be reached.
    pub summary: Option<Summary>,
}

impl Page {
    pub const fn new() -> Page {
        Page { summary: None }
    }

    pub fn reload(&mut self) {
        self.summary = libfoddi::security::summary(SECURITY).ok().map(Summary::unpack);
    }
}

/// The catalog keys of a kind's title and advice.
fn keys(k: Kind) -> (&'static str, &'static str) {
    match k {
        Kind::Known => ("settings.security.known", "settings.security.known_do"),
        Kind::Disguised => ("settings.security.disguised", "settings.security.disguised_do"),
        Kind::Script => ("settings.security.script", "settings.security.script_do"),
        Kind::Intrusion => ("settings.security.intrusion", "settings.security.intrusion_do"),
        Kind::LanHigh => ("settings.security.lan_high", "settings.security.lan_high_do"),
        Kind::LanMedium => ("settings.security.lan_medium", "settings.security.lan_medium_do"),
        Kind::Kev => ("settings.security.kev", "settings.security.kev_do"),
        Kind::NvdCritical => ("settings.security.nvd", "settings.security.nvd_do"),
        Kind::OpenAnyone => ("settings.security.open", "settings.security.open_do"),
    }
}

impl Settings<'_> {
    pub fn draw_security(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        self.title(c, tr(l, "settings.nav.security"));
        let r = SCORE_CARD;
        Self::card(c, r, State::Normal);
        let Some(s) = self.security.summary else {
            let none = tr(l, "settings.security.none");
            f.regular14.draw_centered_v(c, r.x + 20, r.y, r.h, none, color::muted());
            return;
        };
        let points = score::score(&s);
        let band = score::band(points);
        let (tint, key) = match band {
            Band::Good => (color::success(), "settings.security.good"),
            Band::Fair => (color::warning(), "settings.security.fair"),
            Band::AtRisk => (color::danger(), "settings.security.at_risk"),
        };
        let mut n = Text::<8>::new();
        let _ = write!(n, "{points}");
        let w = f.medium44.width(n.as_str());
        f.medium44.draw(c, r.x + 24, r.y + 80, n.as_str(), tint);
        f.regular14.draw(
            c,
            r.x + 30 + w,
            r.y + 80,
            tr(l, "settings.security.out_of"),
            color::muted(),
        );
        let x = r.x + 160;
        f.semibold16.draw(c, x, r.y + 44, tr(l, key), tint);
        let mut count = Text::<8>::new();
        let _ = write!(count, "{}", s.findings());
        let mut buf = [0u8; 96];
        let found = tr_fmt(l, "settings.security.findings", count.as_str(), &mut buf);
        f.regular14.draw(c, x, r.y + 68, found, color::foreground());
        let state = match (s.scanned, s.probed) {
            (false, _) => "settings.security.not_scanned",
            (true, false) => "settings.security.no_network",
            (true, true) => "settings.security.ask_claude",
        };
        f.regular14.draw_wrapped(
            c,
            x,
            r.y + 92,
            r.right() - 20 - x,
            18,
            tr(l, state),
            color::muted(),
        );

        let r = LIST_CARD;
        Self::card(c, r, State::Normal);
        // The score is a rough guide, and the page says so.
        let note = tr(l, "settings.security.disclaimer");
        f.regular14.draw_wrapped(c, r.x + 4, r.bottom() + 24, r.w - 8, 18, note, color::muted());
        f.medium14.draw(
            c,
            r.x + 20,
            r.y + 30,
            tr(l, "settings.security.list"),
            color::foreground(),
        );
        // What this computer offers to the network: a fact, not a finding.
        let mut n = Text::<8>::new();
        let _ = write!(n, "{}", s.listening);
        let mut b1 = [0u8; 64];
        let listening = tr_fmt(l, "settings.security.listening", n.as_str(), &mut b1);
        let mut n = Text::<8>::new();
        let _ = write!(n, "{}", s.exposed);
        let mut b2 = [0u8; 64];
        let reachable = tr_fmt(l, "settings.security.reachable", n.as_str(), &mut b2);
        let mut line = Text::<160>::new();
        let _ = write!(line, "{listening} \u{2022} {reachable}");
        let w = f.regular14.width(line.as_str());
        f.regular14.draw(c, r.right() - 20 - w, r.y + 30, line.as_str(), color::muted());
        if s.findings() == 0 {
            let clean = tr(l, "settings.security.clean");
            f.regular14.draw(c, r.x + 20, r.y + 58, clean, color::muted());
            self.icon(c, r.right() - 52, r.y + 12, icons::CHECK, true);
        }
        let rows = Kind::ALL.iter().filter(|&&k| s.count(k) > 0).take(SHOWN);
        for (i, &k) in rows.enumerate() {
            let y = r.y + 44 + i as i32 * ROW_H;
            let (title, advice) = keys(k);
            let mut head = Text::<96>::new();
            let _ = write!(head, "{} ({})", tr(l, title), s.count(k));
            c.fill_circle(r.x + 26, y + 12, 4, tint_of(k));
            f.medium14.draw(c, r.x + 40, y + 16, head.as_str(), color::foreground());
            f.regular14.draw(c, r.x + 40, y + 36, tr(l, advice), color::muted());
        }
    }
}

/// The dot before a finding: red for the urgent kinds.
fn tint_of(k: Kind) -> foddi_gfx::Color {
    match k {
        Kind::Kev | Kind::Known | Kind::LanHigh | Kind::Disguised | Kind::NvdCritical => {
            color::danger()
        }
        _ => color::warning(),
    }
}
