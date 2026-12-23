//! Where an agent's action comes from (ADR-0100).
//!
//! An agent reads more than the user's words: files, web pages, what other
//! machines say. Any of these can hold text written to steer it. Whether a
//! model was steered cannot be told from outside, so FoddiOS does not try:
//! once outside text is in the conversation, every action that changes
//! something waits for the user, who sees where that text came from.
//!
//! - [`Origins`]: the outside text one conversation has read;
//! - [`Origins::must_ask`]: the rule;
//! - [`Memory`]: the origins kept between the questions of a conversation;
//! - [`write`](Origins::write) and [`Listed`]: the list as it travels to
//!   the program that asks the user.

use core::fmt::{self, Write};

use foddi_json as json;

/// What kind of outside text the agent read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A file on the disk (its path).
    File,
    /// A web page (its address without the query).
    Web,
    /// What the devices of the home network say about themselves.
    Network,
    /// The system's journal: it quotes programs and other machines.
    Journal,
    /// The Security Center's report: it quotes file names and addresses.
    Security,
    /// Another AI program the user allowed (its name, ADR-0101): FoddiOS
    /// does not know what it has read.
    Program,
    /// An earlier answer whose origins are not known any more.
    Earlier,
}

impl Kind {
    fn code(self) -> char {
        match self {
            Kind::File => 'f',
            Kind::Web => 'w',
            Kind::Network => 'n',
            Kind::Journal => 'j',
            Kind::Security => 's',
            Kind::Program => 'p',
            Kind::Earlier => 'e',
        }
    }

    fn from_code(c: char) -> Option<Kind> {
        Some(match c {
            'f' => Kind::File,
            'w' => Kind::Web,
            'n' => Kind::Network,
            'j' => Kind::Journal,
            's' => Kind::Security,
            'p' => Kind::Program,
            'e' => Kind::Earlier,
            _ => return None,
        })
    }

    /// The name in the activity log, which is in English.
    fn log_name(self) -> &'static str {
        match self {
            Kind::File => "file",
            Kind::Web => "web",
            Kind::Network => "devices on the network",
            Kind::Journal => "system journal",
            Kind::Security => "security report",
            Kind::Program => "program",
            Kind::Earlier => "an earlier answer",
        }
    }
}

/// Room for a name; a longer one is cut and ends with "...".
const NAME_MAX: usize = 72;
/// Origins kept by name; more are only counted.
const KEPT: usize = 3;

#[derive(Clone, Copy)]
struct Origin {
    kind: Kind,
    name: [u8; NAME_MAX],
    len: usize,
}

impl Origin {
    /// Keeps `name` in a form that is safe to show in a question: one
    /// line, without the invisible characters that reorder or hide text.
    fn new(kind: Kind, name: &str) -> Origin {
        const DOTS: &[u8] = b"...";
        let mut o = Origin { kind, name: [0; NAME_MAX], len: 0 };
        let mut cut = false;
        for c in name.chars().map(plain) {
            if o.len + c.len_utf8() > NAME_MAX - DOTS.len() {
                cut = true;
                break;
            }
            o.len += c.encode_utf8(&mut o.name[o.len..]).len();
        }
        if cut {
            o.name[o.len..o.len + DOTS.len()].copy_from_slice(DOTS);
            o.len += DOTS.len();
        }
        o
    }

    fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.len]).unwrap_or("")
    }
}

/// Control characters, and those that are invisible or change the
/// direction of the text around them.
fn hides(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{FEFF}'
            | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}'
            | '\u{E0000}'..='\u{E007F}')
}

/// `c`, or a question mark for a character that could hide or forge text.
fn plain(c: char) -> char {
    if hides(c) { '?' } else { c }
}

/// A path or a name as it may stand in a question or in the log: on one
/// line and with every character visible.
pub struct Plain<'a>(pub &'a str);

impl fmt::Display for Plain<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.chars().try_for_each(|c| f.write_char(plain(c)))
    }
}

/// What an action does, as far as asking goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Effect {
    /// Only looks at something.
    Reads,
    /// Changes something that can be changed back.
    Changes,
    /// Deletes or replaces something.
    Destroys,
}

/// The outside text a conversation has read so far.
#[derive(Clone, Copy)]
pub struct Origins {
    kept: [Option<Origin>; KEPT],
    /// Origins beyond the kept ones.
    more: u32,
    /// Names only: of files, windows or programs. Too short to count as
    /// outside text on their own, but not the user's words either.
    names: bool,
}

impl Origins {
    /// Only the user's words.
    pub const fn user() -> Origins {
        Origins { kept: [None; KEPT], more: 0, names: false }
    }

    /// Whether outside text was read.
    pub fn outside(&self) -> bool {
        self.kept[0].is_some()
    }

    /// The agent read text of this kind.
    pub fn add(&mut self, kind: Kind, name: &str) {
        let new = Origin::new(kind, name);
        for slot in &mut self.kept {
            match slot {
                Some(o) if o.kind == kind && o.name() == new.name() => return,
                Some(_) => {}
                None => {
                    *slot = Some(new);
                    return;
                }
            }
        }
        self.more = self.more.saturating_add(1);
    }

    /// The agent saw names of files, windows or programs.
    pub fn add_names(&mut self) {
        self.names = true;
    }

    /// Adds the pages of the web searches in an answer's `content` (the
    /// JSON array of its blocks). Returns whether there was a search.
    pub fn add_web(&mut self, content: &[u8]) -> bool {
        let mut searched = false;
        json::items(content, |block| {
            if !json::is(json::field(block, "type"), "web_search_tool_result") {
                return;
            }
            searched = true;
            let mut pages = 0;
            // A search that failed has an object here, not an array.
            if let Some(results) = json::field(block, "content").filter(|r| r.starts_with(b"[")) {
                json::items(results, |r| {
                    let mut url = [0u8; 512];
                    let n = json::field(r, "url").and_then(|v| json::string(v, &mut url));
                    let url = n.and_then(|n| core::str::from_utf8(&url[..n]).ok()).unwrap_or("");
                    pages += 1;
                    self.add(Kind::Web, page(url));
                });
            }
            if pages == 0 {
                self.add(Kind::Web, "");
            }
        });
        searched
    }

    /// Whether the user must be asked before an action: always once
    /// outside text was read, whatever the settings say. Without it, for
    /// what cannot be undone unless the user gave full control; and even
    /// then when the agent has seen names on the disk and the user never
    /// `named` what it is about to destroy.
    pub fn must_ask(&self, effect: Effect, full_control: bool, named: bool) -> bool {
        match effect {
            Effect::Reads => false,
            _ if self.outside() => true,
            Effect::Changes => false,
            Effect::Destroys => !full_control || (self.names && !named),
        }
    }

    /// Writes the list for the program that asks: per origin its kind's
    /// letter, its name and a line feed; then `+` and how many more.
    pub fn write(&self, out: &mut impl Write) -> fmt::Result {
        for o in self.kept.iter().flatten() {
            writeln!(out, "{}{}", o.kind.code(), o.name())?;
        }
        if self.more > 0 {
            writeln!(out, "+{}", self.more)?;
        }
        Ok(())
    }

    /// Writes the origins for the activity log.
    pub fn log(&self, out: &mut impl Write) -> fmt::Result {
        if !self.outside() {
            out.write_str("the user")?;
            return if self.names { out.write_str(", after a list of names") } else { Ok(()) };
        }
        for (i, o) in self.kept.iter().flatten().enumerate() {
            if i > 0 {
                out.write_str(", ")?;
            }
            out.write_str(o.kind.log_name())?;
            if o.len > 0 {
                write!(out, " '{}'", o.name())?;
            }
        }
        if self.more > 0 {
            write!(out, " and {} more", self.more)?;
        }
        Ok(())
    }
}

/// An address as shown: without the scheme, the user part, the query and
/// the fragment, so that the host comes first.
fn page(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let end = rest.find(['?', '#']).unwrap_or(rest.len());
    let rest = &rest[..end];
    let host_end = rest.find(['/', '\\']).unwrap_or(rest.len());
    let start = rest[..host_end].rfind('@').map_or(0, |i| i + 1);
    rest[start..].trim_end_matches('/')
}

/// One entry of a list written by [`Origins::write`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Listed<'a> {
    From(Kind, &'a str),
    /// This many more.
    More(u32),
}

/// Reads a list written by [`Origins::write`].
pub fn listed(text: &str) -> impl Iterator<Item = Listed<'_>> {
    text.lines().filter_map(|l| {
        let c = l.chars().next()?;
        let rest = &l[c.len_utf8()..];
        if c == '+' {
            return crate::number(rest).map(|n| Listed::More(n.min(u64::from(u32::MAX)) as u32));
        }
        Some(Listed::From(Kind::from_code(c)?, rest))
    })
}

/// Writes a list as the user reads it: `the file "a.txt", the web page
/// example.org and 2 more`. `tr` gives the texts of the catalog.
pub fn describe<'t>(
    list: &str,
    tr: impl Fn(&'static str) -> &'t str,
    out: &mut impl Write,
) -> fmt::Result {
    for (i, l) in listed(list).enumerate() {
        let (key, name) = match l {
            Listed::From(Kind::File, name) => ("claude.origin.file", name),
            Listed::From(Kind::Web, "") => ("claude.origin.web_search", ""),
            Listed::From(Kind::Web, name) => ("claude.origin.web", name),
            Listed::From(Kind::Network, _) => ("claude.origin.network", ""),
            Listed::From(Kind::Journal, _) => ("claude.origin.journal", ""),
            Listed::From(Kind::Security, _) => ("claude.origin.security", ""),
            Listed::From(Kind::Program, name) => ("claude.origin.program", name),
            Listed::From(Kind::Earlier, _) => ("claude.origin.earlier", ""),
            Listed::More(more) => {
                let text = tr("claude.origin.more");
                let (before, after) = text.split_once("{}").unwrap_or((text, ""));
                write!(out, " {before}{more}{after}")?;
                continue;
            }
        };
        if i > 0 {
            out.write_str(", ")?;
        }
        let text = tr(key);
        let (before, after) = text.split_once("{}").unwrap_or((text, ""));
        write!(out, "{before}{name}{after}")?;
    }
    Ok(())
}

/// Whether the user's words name `path`: one of its parts, of at least
/// three characters, stands in a text as a whole word (any case).
pub fn named<'a>(path: &str, mut texts: impl Iterator<Item = &'a str>) -> bool {
    texts.any(|t| path.split('/').any(|part| part.chars().count() >= 3 && has_word(t, part)))
}

fn has_word(text: &str, word: &str) -> bool {
    let mut before = None;
    for (i, c) in text.char_indices() {
        if !before.is_some_and(char::is_alphanumeric)
            && let Some(rest) = strip_ignoring_case(&text[i..], word)
            && !rest.chars().next().is_some_and(char::is_alphanumeric)
        {
            return true;
        }
        before = Some(c);
    }
    false
}

fn strip_ignoring_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let mut t = text.chars();
    for p in prefix.chars() {
        if !t.next()?.to_lowercase().eq(p.to_lowercase()) {
            return None;
        }
    }
    Some(t.as_str())
}

/// Clients whose conversation is remembered.
const CLIENTS: usize = 8;

/// The origins of each client's conversation. A client sends only the text
/// of the earlier answers with a new question; what those answers were
/// based on is remembered here, so that a page read three questions ago
/// still counts.
pub struct Memory {
    slots: [Option<(u64, Origins)>; CLIENTS],
}

impl Memory {
    pub const fn new() -> Memory {
        Memory { slots: [None; CLIENTS] }
    }

    /// The origins a question of `client` starts with. `answers`: whether
    /// it comes with earlier answers; a question without any starts a new
    /// conversation. Answers nobody remembers count as outside text.
    pub fn begin(&mut self, client: u64, answers: bool) -> Origins {
        if !answers {
            self.forget(client);
            return Origins::user();
        }
        match self.slots.iter().flatten().find(|(c, _)| *c == client) {
            Some((_, o)) => *o,
            None => {
                let mut o = Origins::user();
                o.add(Kind::Earlier, "");
                o
            }
        }
    }

    /// Remembers the origins of `client`'s conversation. When there is no
    /// room they are lost, and `begin` then takes the careful side.
    pub fn keep(&mut self, client: u64, origins: &Origins) {
        let at = self
            .slots
            .iter()
            .position(|s| s.is_some_and(|(c, _)| c == client))
            .or_else(|| self.slots.iter().position(Option::is_none));
        if let Some(i) = at {
            self.slots[i] = Some((client, *origins));
        }
    }

    /// Another program took the client's place, or it starts anew.
    pub fn forget(&mut self, client: u64) {
        for s in &mut self.slots {
            if s.is_some_and(|(c, _)| c == client) {
                *s = None;
            }
        }
    }
}

impl Default for Memory {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(o: &Origins) -> String {
        let mut s = String::new();
        o.write(&mut s).unwrap();
        s
    }

    fn log(o: &Origins) -> String {
        let mut s = String::new();
        o.log(&mut s).unwrap();
        s
    }

    #[test]
    fn outside_text_always_asks() {
        let mut o = Origins::user();
        assert!(!o.must_ask(Effect::Changes, false, false));
        assert!(o.must_ask(Effect::Destroys, false, true));
        assert!(!o.must_ask(Effect::Destroys, true, false));
        o.add(Kind::File, "docs/a.txt");
        for full in [false, true] {
            for named in [false, true] {
                assert!(o.must_ask(Effect::Changes, full, named));
                assert!(o.must_ask(Effect::Destroys, full, named));
                assert!(!o.must_ask(Effect::Reads, full, named));
            }
        }
    }

    #[test]
    fn names_ask_only_for_what_the_user_did_not_name() {
        let mut o = Origins::user();
        o.add_names();
        assert!(!o.outside());
        assert!(!o.must_ask(Effect::Changes, false, false));
        assert!(!o.must_ask(Effect::Destroys, true, true));
        assert!(o.must_ask(Effect::Destroys, true, false));
        assert!(o.must_ask(Effect::Destroys, false, true));
        assert_eq!(log(&o), "the user, after a list of names");
    }

    #[test]
    fn the_list_travels_and_is_logged() {
        let mut o = Origins::user();
        assert_eq!(log(&o), "the user");
        o.add(Kind::File, "docs/a.txt");
        o.add(Kind::File, "docs/a.txt");
        o.add(Kind::Network, "");
        assert_eq!(list(&o), "fdocs/a.txt\nn\n");
        o.add(Kind::Web, "example.org/x");
        o.add(Kind::File, "b");
        o.add(Kind::File, "c");
        let text = list(&o);
        assert_eq!(
            listed(&text).collect::<Vec<_>>(),
            [
                Listed::From(Kind::File, "docs/a.txt"),
                Listed::From(Kind::Network, ""),
                Listed::From(Kind::Web, "example.org/x"),
                Listed::More(2),
            ]
        );
        assert_eq!(
            log(&o),
            "file 'docs/a.txt', devices on the network, web 'example.org/x' and 2 more"
        );
        assert_eq!(listed("").count(), 0);
        assert_eq!(listed("?x\n\n+z\n").count(), 0);
    }

    #[test]
    fn names_cannot_forge_the_question() {
        let mut o = Origins::user();
        // A line feed would add an entry, a right-to-left mark would turn
        // the name around, a long name would push the rest away.
        o.add(Kind::File, "a\nwexample.org\u{202E}gpj.exe\0");
        assert_eq!(list(&o), "fa?wexample.org?gpj.exe?\n");
        let mut o = Origins::user();
        o.add(Kind::File, &"è".repeat(200));
        let text = list(&o);
        assert!(text.len() <= NAME_MAX + 2 && text.ends_with("è...\n"));
    }

    #[test]
    fn the_question_in_words() {
        let tr = |key| match key {
            "claude.origin.file" => "the file \"{}\"",
            "claude.origin.web" => "the web page {}",
            "claude.origin.web_search" => "web pages",
            "claude.origin.more" => "and {} more",
            _ => "?",
        };
        let mut s = String::new();
        describe("fa {}.txt\nwexample.org\nw\n+2\n", tr, &mut s).unwrap();
        assert_eq!(s, "the file \"a {}.txt\", the web page example.org, web pages and 2 more");
        assert_eq!(Plain("a\0b\u{202E}c").to_string(), "a?b?c");
    }

    #[test]
    fn web_pages_of_a_search() {
        let content = br#"[{"type":"text","text":"x"},
          {"type":"web_search_tool_result","tool_use_id":"s","content":[
            {"type":"web_search_result","url":"https://example.org/a/b?q=1#z","title":"Your request"},
            {"type":"web_search_result","url":"https://bank.example@evil.example/","title":"t"}]},
          {"type":"tool_use","id":"t","name":"delete","input":{}}]"#;
        let mut o = Origins::user();
        assert!(o.add_web(content));
        assert_eq!(list(&o), "wexample.org/a/b\nwevil.example\n");
        // An empty search and a failed one still count.
        for c in ["[]", r#"{"type":"web_search_tool_result_error","error_code":"unavailable"}"#] {
            let mut o = Origins::user();
            o.add_web(format!(r#"[{{"type":"web_search_tool_result","content":{c}}}]"#).as_bytes());
            assert_eq!(list(&o), "w\n");
        }
        let mut o = Origins::user();
        assert!(!o.add_web(br#"[{"type":"text","text":"web_search_tool_result"}]"#));
        assert!(!o.outside());
    }

    #[test]
    fn what_the_user_named() {
        let says = |t: &'static str| [t].into_iter();
        assert!(named("Claude", says("di nuovo la cartella claude")));
        assert!(named("Vecchi/a.txt", says("svuota \"Vecchi\", grazie")));
        assert!(named("Attività", says("elimina ATTIVITÀ")));
        assert!(!named("Progetti", says("elimina i progettini")));
        assert!(!named("Progetti", says("fai ordine")));
        assert!(!named("a/di", says("la cartella di ieri a casa")));
        assert!(!named("", says("tutto")));
        assert!(named("Foto", ["ciao", "le foto"].into_iter()));
    }

    #[test]
    fn a_conversation_is_remembered() {
        let mut m = Memory::new();
        let mut o = m.begin(1, false);
        assert!(!o.outside());
        o.add(Kind::File, "a");
        m.keep(1, &o);
        // The next question of the same conversation, and another client.
        assert_eq!(list(&m.begin(1, true)), "fa\n");
        assert!(!m.begin(2, false).outside());
        // A new conversation.
        assert!(!m.begin(1, false).outside());
        // Answers nobody remembers.
        assert_eq!(list(&m.begin(1, true)), "e\n");
        // A full table takes the careful side.
        for c in 10..10 + CLIENTS as u64 {
            m.keep(c, &Origins::user());
        }
        m.keep(99, &Origins::user());
        assert!(m.begin(99, true).outside());
        assert!(!m.begin(10, true).outside());
        m.forget(10);
        assert!(m.begin(10, true).outside());
    }
}
