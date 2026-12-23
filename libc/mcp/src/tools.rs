//! The system's tools as the protocol lists them.
//!
//! The definitions are `claude-d`'s own, in the form of the Anthropic
//! API (`name`, `description`, `input_schema`); here they get the
//! protocol's names, and each tool belongs to one permission.

use foddi_json::{self as json, Writer};

use crate::clients::{APPS, Allow, CHANGE, READ, SYSTEM};

/// A tool offered to other programs. What is not in the list (the local
/// model, naming devices, music) is only for the user's own assistant.
struct Tool {
    name: &'static str,
    /// The permission it belongs to.
    allow: Allow,
    /// It only looks at something.
    reads: bool,
    /// It can delete or replace something.
    destroys: bool,
}

const fn reads(name: &'static str, allow: Allow) -> Tool {
    Tool { name, allow, reads: true, destroys: false }
}

const fn changes(name: &'static str, allow: Allow, destroys: bool) -> Tool {
    Tool { name, allow, reads: false, destroys }
}

const TOOLS: [Tool; 14] = [
    reads("list_folder", READ),
    reads("read_file", READ),
    changes("create_folder", CHANGE, false),
    changes("write_file", CHANGE, true),
    changes("move", CHANGE, false),
    changes("delete", CHANGE, true),
    changes("open_app", APPS, false),
    reads("list_windows", APPS),
    changes("focus_window", APPS, false),
    reads("system_health", SYSTEM),
    reads("network_devices", SYSTEM),
    reads("backup_status", SYSTEM),
    reads("security_status", SYSTEM),
    reads("system_events", SYSTEM),
];

fn tool(name: &[u8]) -> Option<&'static Tool> {
    TOOLS.iter().find(|t| t.name.as_bytes() == name)
}

/// The permission a tool belongs to; `None` for a tool other programs
/// do not get.
pub fn permission(name: &[u8]) -> Option<Allow> {
    tool(name).map(|t| t.allow)
}

/// Whether a tool only reads.
pub fn only_reads(name: &[u8]) -> bool {
    tool(name).is_some_and(|t| t.reads)
}

/// Writes the array of the tools `allow` opens, from `definitions` (a
/// JSON array). Returns how many there are.
pub fn list(definitions: &[u8], allow: Allow, w: &mut Writer) -> usize {
    let mut n = 0;
    w.raw("[");
    json::items(definitions, |d| {
        let name = json::field(d, "name").unwrap_or(b"\"\"");
        let Some(t) = tool(&name[1..name.len() - 1]).filter(|t| t.allow & allow != 0) else {
            return;
        };
        if n > 0 {
            w.raw(",");
        }
        n += 1;
        w.raw("{\"name\":");
        w.string(t.name);
        w.raw(",\"description\":");
        w.bytes(json::field(d, "description").unwrap_or(b"\"\""));
        w.raw(",\"inputSchema\":");
        w.bytes(json::field(d, "input_schema").unwrap_or(b"{\"type\":\"object\"}"));
        w.raw(",\"annotations\":{\"readOnlyHint\":");
        w.raw(if t.reads { "true" } else { "false" });
        if !t.reads {
            w.raw(",\"destructiveHint\":");
            w.raw(if t.destroys { "true" } else { "false" });
        }
        w.raw(",\"openWorldHint\":false}}");
    });
    w.raw("]");
    n
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::String;

    const DEFS: &[u8] = br#"[{"name":"read_file","description":"Reads \"a\".","input_schema":{"type":"object"}},
        {"name":"delete","description":"Deletes.","input_schema":{"type":"object","required":["path"]}},
        {"name":"ask_local_model","description":"No.","input_schema":{}}]"#;

    fn listed(allow: Allow) -> (usize, String) {
        let mut buf = [0; 2048];
        let mut w = Writer::new(&mut buf);
        let n = list(DEFS, allow, &mut w);
        (n, String::from_utf8(w.as_bytes().to_vec()).unwrap())
    }

    #[test]
    fn lists_only_what_the_program_may_use() {
        let (n, text) = listed(READ);
        assert_eq!(
            (n, text.as_str()),
            (
                1,
                r#"[{"name":"read_file","description":"Reads \"a\".","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true,"openWorldHint":false}}]"#
            )
        );
        let (n, text) = listed(READ | CHANGE | SYSTEM | APPS);
        assert_eq!(n, 2);
        assert!(text.contains(r#""readOnlyHint":false,"destructiveHint":true"#));
        assert!(!text.contains("ask_local_model"));
        assert_eq!(listed(SYSTEM), (0, "[]".into()));
    }

    #[test]
    fn a_tool_that_is_not_offered_has_no_permission() {
        assert_eq!(permission(b"delete"), Some(CHANGE));
        assert_eq!(permission(b"ask_local_model"), None);
        assert_eq!(permission(b"name_device"), None);
        assert_eq!(permission(b""), None);
    }
}
