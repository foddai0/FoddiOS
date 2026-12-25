//! Starting the container's process: new namespaces, its own `/proc`
//! and `/dev`, its root, its user, then `execve`.
//!
//! The process gets new PID, mount, UTS (host name) and IPC namespaces.
//! It shares the guest's network for now (the guest has none of its own
//! beyond the virtual card, which step 4 sets up). The root is changed
//! with `chroot`: the agent is the only other process in the guest and
//! holds nothing secret; a root container can still leave the chroot, but
//! only into this throw-away guest, which ends when the container stops
//! (ADR-0056).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use foddi_ctjob::Spec;
use linux_rt::println;
use linux_rt::sys::*;

pub const ROOT: &str = "/ct/root";
const DEFAULT_PATH: &str = "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Why the container's process could not start, and the step.
pub struct Failed(pub &'static str, pub i32);

fn step<T>(what: &'static str, r: Result<T>) -> core::result::Result<T, Failed> {
    r.map_err(|e| Failed(what, e))
}

fn ensure_dir(path: &str, mode: u32) -> Result<()> {
    match mkdirat(AT_FDCWD, path, mode) {
        Ok(()) | Err(EEXIST) => {}
        Err(e) => return Err(e),
    }
    // The image may have put a file or a link there.
    match lmode(AT_FDCWD, path)? & S_IFMT {
        S_IFDIR => Ok(()),
        _ => Err(20), // ENOTDIR
    }
}

/// The container's `/dev`: a tmpfs with the usual character devices.
fn make_dev() -> Result<()> {
    let dev = format!("{ROOT}/dev");
    ensure_dir(&dev, 0o755)?;
    mount("tmpfs", &dev, "tmpfs", MS_NOSUID | MS_NOEXEC, "mode=755,size=64k")?;
    let nodes: [(&str, u32, u32, u32); 6] = [
        ("null", 1, 3, 0o666),
        ("zero", 1, 5, 0o666),
        ("full", 1, 7, 0o666),
        ("random", 1, 8, 0o666),
        ("urandom", 1, 9, 0o666),
        ("tty", 5, 0, 0o666),
    ];
    for (name, major, minor, mode) in nodes {
        let p = format!("{dev}/{name}");
        mknodat(AT_FDCWD, &p, S_IFCHR | mode, linux_rt::sys::dev(major, minor))?;
        // mknod applies the umask; the modes above are meant as they are.
        fchmodat(AT_FDCWD, &p, mode)?;
    }
    for d in ["pts", "shm"] {
        mkdirat(AT_FDCWD, &format!("{dev}/{d}"), 0o755)?;
    }
    for (name, to) in [
        ("fd", "/proc/self/fd"),
        ("stdin", "/proc/self/fd/0"),
        ("stdout", "/proc/self/fd/1"),
        ("stderr", "/proc/self/fd/2"),
    ] {
        symlinkat(to, AT_FDCWD, &format!("{dev}/{name}"))?;
    }
    Ok(())
}

fn read_file(path: &str) -> Option<String> {
    let fd = openat(AT_FDCWD, path, O_RDONLY, 0).ok()?;
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    while out.len() < 1 << 20 {
        match read(fd, &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
        }
    }
    close(fd);
    String::from_utf8(out).ok()
}

/// The `name:x:id:...` line of `name` in a passwd or group file: its
/// fields.
fn lookup(file: &str, name: &str) -> Option<Vec<String>> {
    let text = read_file(file)?;
    text.lines()
        .map(|l| l.split(':').map(String::from).collect::<Vec<_>>())
        .find(|f| f.len() >= 3 && f[0] == name)
}

/// The numeric user and group for the image's `User` (read after
/// `chroot`, from the image's own `/etc/passwd` and `/etc/group`).
fn ids(user: &str) -> core::result::Result<(u32, u32), Failed> {
    let (u, g) = match user.split_once(':') {
        Some((u, g)) => (u, Some(g)),
        None => (user, None),
    };
    let unknown = Failed("find the image's user", 22);
    let (uid, primary) = if u.is_empty() {
        (0, 0)
    } else if let Ok(n) = u.parse::<u32>() {
        // A number: its group is the passwd entry's, if it has one.
        let gid = read_file("/etc/passwd")
            .and_then(|t| {
                t.lines().find_map(|l| {
                    let f: Vec<&str> = l.split(':').collect();
                    (f.len() >= 4 && f[2] == u).then(|| f[3].parse().ok()).flatten()
                })
            })
            .unwrap_or(0);
        (n, gid)
    } else {
        let f = lookup("/etc/passwd", u).ok_or(unknown)?;
        let uid = f[2].parse().map_err(|_| Failed("find the image's user", 22))?;
        let gid = f.get(3).and_then(|g| g.parse().ok()).unwrap_or(uid);
        (uid, gid)
    };
    let gid = match g {
        None | Some("") => primary,
        Some(g) => match g.parse::<u32>() {
            Ok(n) => n,
            Err(_) => {
                let f = lookup("/etc/group", g).ok_or(Failed("find the image's group", 22))?;
                f[2].parse().map_err(|_| Failed("find the image's group", 22))?
            }
        },
    };
    Ok((uid, gid))
}

fn executable(path: &str) -> bool {
    mode(AT_FDCWD, path).is_ok_and(|m| m & S_IFMT == S_IFREG && m & 0o111 != 0)
}

/// The program to run: `arg0` itself if it has a `/`, else the first
/// match on the container's `PATH`.
fn find(arg0: &str, env: &[String]) -> String {
    if arg0.contains('/') {
        return String::from(arg0);
    }
    let path = env.iter().rev().find_map(|e| e.strip_prefix("PATH=")).unwrap_or(&DEFAULT_PATH[5..]);
    for dir in path.split(':').filter(|d| !d.is_empty()) {
        let p = format!("{}/{arg0}", dir.trim_end_matches('/'));
        if executable(&p) {
            return p;
        }
    }
    String::from(arg0)
}

/// In the child, after `clone` with the new namespaces: never returns
/// unless something failed.
pub fn start(spec: &Spec, volumes: &[crate::volume::Volume]) -> Failed {
    match prepare(spec, volumes) {
        Ok((program, env)) => Failed("start the program", execve(&program, &spec.args, &env)),
        Err(f) => f,
    }
}

/// The host's network, which the kernel set up from netd's DHCP answer
/// (`ip=dhcp`): logs whether it is up and gives the container the DNS
/// servers in its `/etc/resolv.conf`, as container engines do, when the
/// image has an `/etc` folder.
pub fn network() {
    let pnp = read_file("/proc/net/pnp").unwrap_or_default();
    let servers: Vec<&str> = pnp.lines().filter(|l| l.starts_with("nameserver ")).collect();
    if servers.is_empty() {
        println!("ct-agent: no network (no address from DHCP)");
        return;
    }
    println!("ct-agent: the network is up");
    let etc = format!("{ROOT}/etc");
    if !lmode(AT_FDCWD, &etc).is_ok_and(|m| m & 0o170000 == 0o040000) {
        return;
    }
    let mut text = String::new();
    for s in servers {
        text.push_str(s);
        text.push('\n');
    }
    // Never through a link the image put there.
    let path = format!("{etc}/resolv.conf");
    let _ = unlinkat(AT_FDCWD, &path, 0);
    if let Ok(fd) = openat(AT_FDCWD, &path, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW, 0o644) {
        let _ = linux_rt::write_all(fd, text.as_bytes());
        close(fd);
    }
}

fn prepare(
    spec: &Spec,
    volumes: &[crate::volume::Volume],
) -> core::result::Result<(String, Vec<String>), Failed> {
    if spec.args.is_empty() {
        return Err(Failed("find the command (the image has none)", 22));
    }
    // Mounts made from here on stay in the container's namespace.
    step("make the mounts private", mount_propagation("/", MS_REC | MS_PRIVATE))?;
    if !spec.hostname.is_empty() {
        step("set the host name", sethostname(&spec.hostname))?;
    }
    let proc_dir = format!("{ROOT}/proc");
    step("make /proc", ensure_dir(&proc_dir, 0o555))?;
    step("mount /proc", mount("proc", &proc_dir, "proc", MS_NOSUID | MS_NODEV | MS_NOEXEC, ""))?;
    step("make /dev", make_dev())?;
    step("mount the volumes", crate::volume::mount_all(ROOT, volumes))?;
    step("change the root", chroot(ROOT))?;
    step("change the root", chdir("/"))?;
    let (uid, gid) = ids(&spec.user)?;
    step("give the new volumes to the user", crate::volume::give_new(volumes, uid, gid))?;
    let workdir = if spec.workdir.is_empty() { "/" } else { spec.workdir.as_str() };
    // The image's working folder is created if missing, as other
    // container engines do; it belongs to the container's user.
    if workdir != "/" {
        let mut at = String::new();
        for part in workdir.split('/').filter(|p| !p.is_empty()) {
            at.push('/');
            at.push_str(part);
            if mkdirat(AT_FDCWD, &at, 0o755).is_ok() {
                let _ = fchownat(AT_FDCWD, &at, uid, gid, AT_SYMLINK_NOFOLLOW);
            }
        }
    }
    // Standard input is empty; output goes to the console, which the
    // monitor logs.
    let null = step("open /dev/null", openat(AT_FDCWD, "/dev/null", O_RDONLY, 0))?;
    step("set up standard input", dup2(null, 0))?;
    close(null);
    step("drop supplementary groups", setgroups_none())?;
    step("set the group", setgid(gid))?;
    step("set the user", setuid(uid))?;
    step("enter the working folder", chdir(workdir))?;
    let mut env = spec.env.clone();
    if !env.iter().any(|e| e.starts_with("PATH=")) {
        env.push(String::from(DEFAULT_PATH));
    }
    if !env.iter().any(|e| e.starts_with("HOSTNAME=")) && !spec.hostname.is_empty() {
        env.push(format!("HOSTNAME={}", spec.hostname));
    }
    umask(0o022);
    let program = find(&spec.args[0], &env);
    Ok((program, env))
}
