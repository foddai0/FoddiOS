//! Windows programs in the Start menu (ADR-0082): the shortcuts that
//! installers put in `C:\ProgramData\Microsoft\Windows\Start Menu\Programs`
//! (`/disk/ProgramData/...`), read with `foddi_winapps`. The shell lists
//! them under its own apps and opens them in winrun.

use libfoddi::fs::Mount;

/// The most Windows programs the Start menu shows.
pub const MAX: usize = 4;

/// A shortcut of the Start menu folder.
#[derive(Clone, Copy)]
pub struct WinApp {
    name: [u8; 48],
    name_len: usize,
    /// The target's FoddiOS path.
    path: [u8; 256],
    path_len: usize,
    /// The target's Windows path.
    win: [u8; 256],
    win_len: usize,
    /// The arguments the shortcut passes, after the target (Windows lets a
    /// shortcut hold 1024 characters of them; browsers use several hundred).
    args: [u8; 2048],
    args_len: usize,
}

impl WinApp {
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("?")
    }

    pub fn path(&self) -> &str {
        core::str::from_utf8(&self.path[..self.path_len]).unwrap_or("")
    }

    /// winrun's launch block for it: the path, the command line (the
    /// quoted Windows path and the shortcut's arguments) and the current directory (the target's
    /// folder), separated by NULs. Returns its length in `out`.
    pub fn launch_block(&self, out: &mut [u8]) -> usize {
        let win = &self.win[..self.win_len];
        let dir = &win[..win.iter().rposition(|&c| c == b'\\').unwrap_or(win.len())];
        let args = &self.args[..self.args_len];
        let space: &[u8] = if args.is_empty() { b"" } else { b" " };
        let parts: [&[u8]; 8] =
            [self.path().as_bytes(), b"\0\"", win, b"\"", space, args, b"\0", dir];
        let mut n = 0;
        for p in parts {
            let Some(slot) = out.get_mut(n..n + p.len()) else { return 0 };
            slot.copy_from_slice(p);
            n += p.len();
        }
        n
    }
}

/// Reads the Start menu folder of `disk` into `apps`, sorted by name;
/// returns how many were found.
pub fn scan(disk: &mut Option<Mount>, apps: &mut [Option<WinApp>; MAX]) -> usize {
    *apps = [None; MAX];
    let Some(m) = disk.as_mut() else { return 0 };
    let Ok(dir) = m.open(foddi_winapps::START_MENU) else { return 0 };
    let mut n = 0;
    let mut index = 0;
    while n < MAX {
        let Ok(Some(e)) = m.read_dir(&dir, index) else { break };
        index += 1;
        let name = e.name();
        let Some(stem) = name.strip_suffix(".lnk").or_else(|| name.strip_suffix(".LNK")) else {
            continue;
        };
        if e.is_dir || stem.is_empty() || e.size > 64 << 10 {
            continue;
        }
        let mut file = [0u8; 4096];
        let mut full = [0u8; 160];
        let Some(full) = join(&mut full, foddi_winapps::START_MENU, name) else { continue };
        let Ok(len) = m.read_file(full, &mut file) else { continue };
        let mut app = WinApp {
            name: [0; 48],
            name_len: 0,
            path: [0; 256],
            path_len: 0,
            win: [0; 256],
            win_len: 0,
            args: [0; 2048],
            args_len: 0,
        };
        let Some(win_len) = foddi_winapps::link_target(&file[..len], &mut app.win) else {
            continue;
        };
        app.win_len = win_len;
        app.args_len = match foddi_winapps::link_arguments(&file[..len], &mut app.args) {
            Some(n) => n,
            None => {
                libfoddi::println!(
                    "shell: the shortcut '{stem}' has arguments it cannot read; started without them"
                );
                0
            }
        };
        let win = core::str::from_utf8(&app.win[..win_len]).unwrap_or("");
        let Some(path_len) = foddi_winapps::foddi_path(win, &mut app.path) else { continue };
        app.path_len = path_len;
        let mut end = stem.len().min(app.name.len());
        while !stem.is_char_boundary(end) {
            end -= 1;
        }
        app.name[..end].copy_from_slice(&stem.as_bytes()[..end]);
        app.name_len = end;
        apps[n] = Some(app);
        n += 1;
    }
    m.close(dir);
    apps[..n].sort_unstable_by(|a, b| {
        let key = |x: &Option<WinApp>| x.map(|a| a.name).unwrap_or([0; 48]);
        key(a).cmp(&key(b))
    });
    n
}

/// `dir/name` in `buf`.
fn join<'a>(buf: &'a mut [u8], dir: &str, name: &str) -> Option<&'a str> {
    let total = dir.len() + 1 + name.len();
    let out = buf.get_mut(..total)?;
    out[..dir.len()].copy_from_slice(dir.as_bytes());
    out[dir.len()] = b'/';
    out[dir.len() + 1..].copy_from_slice(name.as_bytes());
    core::str::from_utf8(out).ok()
}
