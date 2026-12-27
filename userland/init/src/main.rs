//! `init`: the first user program and the system supervisor.
//!
//! The kernel gives init the root capabilities (see `start_init` in the
//! kernel): 0 framebuffer, 1 PS/2 controller I/O ports, 2 keyboard IRQ, 3 PCI
//! configuration ports, 4 all I/O ports, 5 the initrd, 6 MSI allocation,
//! 7 device memory, 8 mouse IRQ, 9 system control (power off, restart).
//! Start argument 3 carries flags in its top bits (63 crash test, 62
//! network test, 60-61 the system slot: 0 live from the ISO, 1 A, 2 B; 59
//! the update test; 58 text mode; 54 the server console instead of the
//! desktop; 53 the Linux VM test; 52 read-only disks, the hardware test
//! session; 50 the sound test). Init creates the IPC endpoints that connect the
//! services, starts every service with only the capabilities it needs, and
//! restarts a service when it exits or crashes. `updated` may ask it to
//! restart a restartable service from a new image, so that an update needs
//! no restart of the machine (ADR-0053, `libfoddi::supervisor`).

#![no_std]
#![no_main]

use libfoddi::audio;
use libfoddi::display;
use libfoddi::fs;
use libfoddi::ipc::{self, Handle, rights};
use libfoddi::println;
use libfoddi::process::{self, Grant};
use libfoddi::supervisor;
use libfoddi::syscall::{EINVAL, EIO, ENOENT};
use libfoddi::system;

libfoddi::entry!(main);

const FRAMEBUFFER: Handle = 0;
const KBD_PORTS: Handle = 1;
const KBD_IRQ: Handle = 2;
const PCI_PORTS: Handle = 3;
const ALL_PORTS: Handle = 4;
const INITRD: Handle = 5;
const IRQ_CONTROL: Handle = 6;
const DEVICE_MEMORY: Handle = 7;
const MOUSE_IRQ: Handle = 8;
const SYSTEM: Handle = 9;
const HYPERVISOR: Handle = 10;

/// Give up on a service after this many restarts in a row: a service that
/// then ran for [`STABLE_MS`] starts counting from zero again, so a rare
/// crash never adds up to the limit on a machine that stays on for months.
const MAX_RESTARTS: u32 = 5;
const STABLE_MS: u64 = 60_000;

/// The most capabilities a service starts with (the kernel's limit for
/// `PROC_SPAWN`).
const MAX_GRANTS: usize = 32;

/// The badge of `updated`'s capability to init's supervisor endpoint.
const UPDATED_BADGE: u64 = 1;

struct Service {
    name: &'static str,
    grants: [Option<Grant>; MAX_GRANTS],
    args: [u64; 4],
    /// Restart when it exits (false for one-shot tasks).
    keep_alive: bool,
    /// Runs before ordinary programs whenever it has work (input and the
    /// screen), so the pointer and the keys answer at once under load.
    interactive: bool,
    process: Option<Handle>,
    /// The image it runs when not the initrd's: a memory object and its
    /// length, given by `updated` (ADR-0053).
    image: Option<(Handle, u64)>,
    restarts: u32,
    /// When it was last started (milliseconds since boot).
    started: u64,
}

impl Service {
    fn new(name: &'static str, list: &[Grant], args: [u64; 4], keep_alive: bool) -> Service {
        assert!(list.len() <= MAX_GRANTS, "init: too many capabilities for {name}");
        let mut grants = [None; MAX_GRANTS];
        for (slot, g) in grants.iter_mut().zip(list) {
            *slot = Some(*g);
        }
        Service {
            name,
            grants,
            args,
            keep_alive,
            interactive: false,
            process: None,
            image: None,
            restarts: 0,
            started: 0,
        }
    }

    fn interactive(mut self) -> Service {
        self.interactive = true;
        self
    }

    fn start(&mut self, events: Handle, bit: u64) -> bool {
        let mut grants = [Grant::all(0); MAX_GRANTS];
        let mut n = 0;
        for g in self.grants.iter().flatten() {
            grants[n] = *g;
            n += 1;
        }
        let spawned = match self.image {
            Some((image, len)) => {
                process::spawn_image(self.name, image, len, &grants[..n], self.args)
            }
            None => process::spawn(self.name, &grants[..n], self.args),
        };
        match spawned {
            Ok(p) => {
                let _ = process::watch(p, events, bit);
                if self.interactive {
                    let _ = system::set_priority(SYSTEM, process::pid(p), system::PRIORITY_HIGH);
                }
                self.process = Some(p);
                self.started = libfoddi::syscall::uptime_ms();
                true
            }
            Err(e) => {
                println!("init: cannot start {}: error {e}", self.name);
                false
            }
        }
    }
}

/// Built by `make iso RELEASE=1` (ADR-0050): the image people download.
const RELEASE: bool = option_env!("FODDIOS_RELEASE").is_some();

fn main() -> i32 {
    let [width, height, pitch, shifts] = libfoddi::start_args();
    let crash_test = shifts & (1 << 63) != 0;
    let net_test = shifts & (1 << 62) != 0;
    let slot = shifts >> 60 & 3;
    let update_test = shifts >> 59 & 1;
    // Text mode (`textmode` on the kernel command line): no desktop and no
    // demos, so the kernel's log on the screen is a short hardware report.
    let text_mode = shifts >> 58 & 1 != 0;
    let vm_net_test = shifts >> 57 & 1 != 0;
    let net6_test = shifts >> 56 & 1 != 0;
    let health_test = shifts >> 55 & 1 != 0;
    // `server` on the command line: the server console (`srvcon`) takes
    // the screen instead of the desktop shell.
    let server_mode = shifts >> 54 & 1 != 0;
    let vm_linux_test = shifts >> 53 & 1 != 0;
    let vmmd_test = shifts >> 52 & 1 != 0;
    // `readonlydisks`: the hardware test session (ADR-0049). devmgr refuses
    // every write and TRIM to the internal disks, whoever asks (files, the
    // installer, disk optimization).
    let readonly_disks = shifts >> 51 & 1 != 0;
    // `audiotest`: the sound test (ADR-0083) runs audio-check.
    let audio_test = shifts >> 50 & 1 != 0;
    // `winappstest`: real open-source Windows programs from the test disk
    // (ADR-0086).
    let winapps_test = shifts >> 49 & 1 != 0;
    // `soundtest`: the desktop's volume and microphone controls (ADR-0090);
    // audio-check plays one long tone while the test changes its level.
    let sound_test = shifts >> 48 & 1 != 0;
    // `wifitest`: Wi-Fi with a stand-in card (ADR-0097).
    let wifi_test = shifts >> 47 & 1 != 0 && !RELEASE;
    let shifts = shifts & !(0x1ffff << 47);
    // The display server's: the colour shifts, and in server mode the
    // flag that keeps the desktop off this machine's screens.
    let display_shifts =
        (shifts & 0xff_ffff) | if server_mode { display::START_CONSOLE } else { 0 };
    println!("init: starting system services{}", if RELEASE { " (release image)" } else { "" });

    // Graphics: the PS/2 driver and the desktop shell both talk to the
    // display server, told apart by badge.
    let display_ep = ipc::endpoint_create().expect("init: endpoint");
    let display_input =
        ipc::cap_mint(display_ep, rights::SEND | rights::GRANT, display::BADGE_INPUT)
            .expect("init: mint");
    // The remote desktop server lists remote screens and sends input
    // (ADR-0063); until it exists the capability goes to its test.
    let display_remote =
        ipc::cap_mint(display_ep, rights::SEND | rights::GRANT, display::BADGE_REMOTE)
            .expect("init: mint");
    let display_gpu = ipc::cap_mint(display_ep, rights::SEND | rights::GRANT, display::BADGE_GPU)
        .expect("init: mint");
    // The server console draws on this machine's screens, apart from the
    // desktop (ADR-0063).
    let display_console =
        ipc::cap_mint(display_ep, rights::SEND | rights::GRANT, display::BADGE_CONSOLE)
            .expect("init: mint");
    let display_shell =
        ipc::cap_mint(display_ep, rights::SEND | rights::GRANT, display::BADGE_SHELL)
            .expect("init: mint");
    let events = ipc::notify_create().expect("init: notification");
    // The power button shuts down until the desktop takes it over.
    bind_power_button(events);
    // Storage: devmgr -> block driver <- fat <- vfs <- clients.
    let block_ep = ipc::endpoint_create().expect("init: endpoint");
    let initfs_ep = ipc::endpoint_create().expect("init: endpoint");
    let fat_ep = ipc::endpoint_create().expect("init: endpoint");
    // The boot partition of an installed system (bootloader and system
    // slots), served by a second fat server as /system.
    let fat_system_ep = ipc::endpoint_create().expect("init: endpoint");
    // Each block client needs a badge of its own (its shared buffer is
    // found by badge); the shell keeps the unbadged one to mint more.
    let block_fat = ipc::cap_mint(block_ep, rights::SEND | rights::GRANT, 1).expect("init: mint");
    let block_fat_system =
        ipc::cap_mint(block_ep, rights::SEND | rights::GRANT, 2).expect("init: mint");
    let vfs_ep = ipc::endpoint_create().expect("init: endpoint");
    // Disk management (ADR-0024): storaged registers volumes with vfs
    // under its own badge; Settings and the web panel call it.
    let storaged_ep = ipc::endpoint_create().expect("init: endpoint");
    // disk-check's badge lets it set a disk's health verdict (tests only).
    let storaged_test =
        ipc::cap_mint(storaged_ep, rights::SEND | rights::GRANT, libfoddi::storage::TEST_BADGE)
            .expect("init: mint");
    let storaged_vfs = ipc::cap_mint(vfs_ep, rights::SEND | rights::GRANT, fs::VFS_STORAGED_BADGE)
        .expect("init: mint");
    // USB disk: devmgr -> xhci <- a second fat <- vfs (mounted as /usb).
    let usb_block_ep = ipc::endpoint_create().expect("init: endpoint");
    let storaged_usb =
        ipc::cap_mint(usb_block_ep, rights::SEND | rights::GRANT, 0x5b).expect("init: mint");
    let usb_fat_ep = ipc::endpoint_create().expect("init: endpoint");
    // Named objects of Windows programs, found through vfs.
    let winobj_ep = ipc::endpoint_create().expect("init: endpoint");

    // Sound (ADR-0083): devmgr -> HD Audio driver <- audiod <- programs.
    // init keeps no receive right on the card's endpoint (closed once
    // devmgr has it), so that without a card audiod's calls fail at once.
    let audio_dev_ep = ipc::endpoint_create().expect("init: endpoint");
    let audio_dev_client =
        ipc::cap_dup(audio_dev_ep, rights::SEND | rights::GRANT).expect("init: dup");
    let audiod_ep = ipc::endpoint_create().expect("init: endpoint");
    // Only the sound test's programs may record without asking
    // (`MAY_CAPTURE`, ADR-0084). The shell gets the endpoint without a
    // badge: it shows the volume, asks the user about the microphone and
    // tells audiod which program has which badge (ADR-0090).
    let audio_check =
        ipc::cap_mint(audiod_ep, rights::SEND | rights::GRANT, 1 | audio::MAY_CAPTURE)
            .expect("init: mint");
    // What a program without any permission has.
    let audio_plain =
        ipc::cap_mint(audiod_ep, rights::SEND | rights::GRANT, 3).expect("init: mint");

    // The music player's service (ADR-0110), under its own audiod badge.
    let musicd_ep = ipc::endpoint_create().expect("init: endpoint");
    let musicd_audio =
        ipc::cap_mint(audiod_ep, rights::SEND | rights::GRANT, 4).expect("init: mint");
    let musicd_claude =
        ipc::cap_mint(musicd_ep, rights::SEND | rights::GRANT, libfoddi::music::BADGE_CLAUDE)
            .expect("init: mint");

    // The voice service (ADR-0109): records under its own audiod badge,
    // only with the user's permission, and may only lower the music and
    // read its names.
    let voiced_ep = ipc::endpoint_create().expect("init: endpoint");
    let voiced_audio =
        ipc::cap_mint(audiod_ep, rights::SEND | rights::GRANT, 5).expect("init: mint");
    let voiced_music =
        ipc::cap_mint(musicd_ep, rights::SEND | rights::GRANT, libfoddi::music::BADGE_VOICE)
            .expect("init: mint");
    let voiced_check =
        ipc::cap_mint(voiced_ep, rights::SEND | rights::GRANT, 9).expect("init: mint");
    // Passed on by the shell to the assistant's panel.
    let voiced_shell =
        ipc::cap_mint(voiced_ep, rights::SEND | rights::GRANT, 10).expect("init: mint");

    // Network: devmgr -> NIC driver <- netd <- clients. The driver signals
    // netd's event notification when frames arrive.
    let nic_ep = ipc::endpoint_create().expect("init: endpoint");
    let netd_ep = ipc::endpoint_create().expect("init: endpoint");
    // Wi-Fi (ADR-0097): devmgr -> card driver <- wifid (sign-in) and netd
    // (data). As with the sound card, init keeps no receive right, so that
    // without a card the calls fail at once.
    let wifi_card_ep = ipc::endpoint_create().expect("init: endpoint");
    let wifi_card = |badge| {
        ipc::cap_mint(wifi_card_ep, rights::SEND | rights::GRANT, badge).expect("init: mint")
    };
    let wifi_card_netd = wifi_card(libfoddi::wifi::CARD_NETD);
    let wifi_card_wifid = wifi_card(libfoddi::wifi::CARD_WIFID);
    let wifi_card_test = wifi_card(libfoddi::wifi::CARD_TEST);
    let wifid_ep = ipc::endpoint_create().expect("init: endpoint");
    // In the Wi-Fi test the wired card carries the stand-in card's frames,
    // and netd's cable is one the test can pull out.
    let netd_cable = if wifi_test { wifi_card(libfoddi::wifi::CARD_CABLE) } else { nic_ep };
    let net_events = ipc::notify_create().expect("init: notification");
    let net_client = ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 1).expect("init: mint");
    let claude_net = ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 2).expect("init: mint");
    // May change the firewall: for net-check in the network test. (The
    // shell mints the one for Settings from netd's endpoint.)
    let net_admin =
        ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, libfoddi::net::BADGE_ADMIN)
            .expect("init: mint");
    let webadmin_net = ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 3).expect("init: mint");
    // The remote desktop server opens its own firewall rule while it is
    // on (ADR-0063), so its capability may change the firewall.
    let remoted_net =
        ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, libfoddi::net::BADGE_ADMIN | 9)
            .expect("init: mint");
    let smbd_net = ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 4).expect("init: mint");
    let nfsd_net = ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 5).expect("init: mint");
    let updated_net = ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 6).expect("init: mint");
    // The Security Center probes the home network's devices (A5).
    // It may also close firewall rules nobody needs under the user's
    // exposed-service rule, and put back the ones it closed (ADR-0061).
    let securityd_net = ipc::cap_mint(
        netd_ep,
        rights::SEND | rights::GRANT,
        7 | libfoddi::net::BADGE_FIREWALL_CARE,
    )
    .expect("init: mint");
    let timed_net = ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 8).expect("init: mint");
    // The NVIDIA driver downloads its firmware licence and, once the user
    // accepts it, the firmware (ADR-0049). devmgr passes its endpoint on to
    // the driver; init keeps only a capability to call it, so that without
    // a driver the calls fail at once. netd badge 49, after the ADR's number.
    let nvgpu_net = ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 49).expect("init: mint");
    let nvgpu_ep = ipc::endpoint_create().expect("init: endpoint");
    let nvgpu_client = ipc::cap_dup(nvgpu_ep, rights::SEND | rights::GRANT).expect("init: dup");
    // Backups to WebDAV and S3 destinations (ADR-0058).
    let backupd_net = ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 9).expect("init: mint");
    // timed's endpoint: Settings (through the shell) reads and changes the
    // time settings.
    let timed_ep = ipc::endpoint_create().expect("init: endpoint");
    // backupd's endpoint (ADR-0058): Settings (through the shell) and
    // the boot test call it.
    let backupd_ep = ipc::endpoint_create().expect("init: endpoint");
    // authd's endpoint (ADR-0096): the shell signs the user in, claude-d
    // gets the key that seals the saved API keys.
    let authd_ep = ipc::endpoint_create().expect("init: endpoint");
    let authd_backup =
        ipc::cap_mint(authd_ep, rights::SEND | rights::GRANT, libfoddi::auth::BADGE_BACKUP)
            .expect("init: mint");
    let authd_claude =
        ipc::cap_mint(authd_ep, rights::SEND | rights::GRANT, libfoddi::auth::BADGE_CLAUDE)
            .expect("init: mint");
    // authd hands the key of the encrypted files to the server of /disk.
    let authd_fat =
        ipc::cap_mint(fat_ep, rights::SEND | rights::GRANT, fs::KEYS_BADGE).expect("init: mint");
    // vmmd's endpoint: the Virtual machines app (through the shell) lists,
    // creates, starts and stops machines.
    let vmmd_ep = ipc::endpoint_create().expect("init: endpoint");
    // llmd's endpoint (local models, ADR-0055): the engine check uses
    // badge 1, the shell passes badge 2 on to the Models app, claude-d
    // asks a model that the user made an agent with badge 3 (ADR-0064).
    let llmd_ep = ipc::endpoint_create().expect("init: endpoint");
    // Model downloads (netd badge 55, after the ADR's number).
    let llmd_net = ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 55).expect("init: mint");
    let llmd_check = ipc::cap_mint(llmd_ep, rights::SEND | rights::GRANT, 1).expect("init: mint");
    // The API of the local models for other programs: netd badge 57, llmd
    // badge 4.
    let llm_check_net =
        ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 58).expect("init: mint");
    let llmapi_net = ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 57).expect("init: mint");
    let llmapi_llmd = ipc::cap_mint(llmd_ep, rights::SEND | rights::GRANT, 4).expect("init: mint");
    let llmd_apps = ipc::cap_mint(llmd_ep, rights::SEND | rights::GRANT, 2).expect("init: mint");
    // containersd's endpoint (containers, ADR-0056) and its network
    // badge (56, after the ADR's number) for image pulls, which may also
    // publish the container host's ports.
    let containersd_ep = ipc::endpoint_create().expect("init: endpoint");
    let containersd_net =
        ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 56 | libfoddi::net::BADGE_PUBLISH)
            .expect("init: mint");
    // The container host's port on netd's switch: machine 30, which vmmd
    // never uses (its machines start at 32).
    let containersd_vm =
        ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 0x100 + 30).expect("init: mint");
    let llmd_claude = ipc::cap_mint(llmd_ep, rights::SEND | rights::GRANT, 3).expect("init: mint");
    // claude-d reads the state of the backups (and may do nothing else).
    let backupd_claude =
        ipc::cap_mint(backupd_ep, rights::SEND | rights::GRANT, libfoddi::backup::BADGE_CLAUDE)
            .expect("init: mint");
    // updated's endpoint: Settings (through the shell) asks it for the
    // update status.
    let updated_ep = ipc::endpoint_create().expect("init: endpoint");
    // init's own endpoint: `updated` asks it to restart services from new
    // images (ADR-0053). Nobody else gets a capability to it.
    let supervisor_ep = ipc::endpoint_create().expect("init: endpoint");
    let supervisor_updated =
        ipc::cap_mint(supervisor_ep, rights::SEND | rights::GRANT, UPDATED_BADGE)
            .expect("init: mint");
    // The health monitor (A2): claude-d and Settings ask it for reports.
    let healthd_ep = ipc::endpoint_create().expect("init: endpoint");
    let health_claude =
        ipc::cap_mint(healthd_ep, rights::SEND | rights::GRANT, libfoddi::health::BADGE_CLAUDE)
            .expect("init: mint");
    let health_settings =
        ipc::cap_mint(healthd_ep, rights::SEND | rights::GRANT, libfoddi::health::BADGE_SETTINGS)
            .expect("init: mint");
    // securityd logs its fixes in the history (ADR-0061).
    let health_security =
        ipc::cap_mint(healthd_ep, rights::SEND | rights::GRANT, libfoddi::health::BADGE_SECURITY)
            .expect("init: mint");
    // The Security Center (A4): claude-d asks it for reports.
    let securityd_ep = ipc::endpoint_create().expect("init: endpoint");
    let security_claude =
        ipc::cap_mint(securityd_ep, rights::SEND | rights::GRANT, libfoddi::security::BADGE_CLAUDE)
            .expect("init: mint");
    let security_settings = ipc::cap_mint(
        securityd_ep,
        rights::SEND | rights::GRANT,
        libfoddi::security::BADGE_SETTINGS,
    )
    .expect("init: mint");
    let claude_ep = ipc::endpoint_create().expect("init: endpoint");
    let claude_client =
        ipc::cap_mint(claude_ep, rights::SEND | rights::GRANT, 1).expect("init: mint");
    // Settings gets its own badge: only it may turn on full control.
    let claude_settings =
        ipc::cap_mint(claude_ep, rights::SEND | rights::GRANT, 2).expect("init: mint");
    // The optimization service (ADR-0048): it may only look at disks and
    // run maintenance (TRIM, defragmentation), never change them, so its
    // storaged capability carries the limited badge. Its own claude-d
    // badge keeps its optimization sessions apart from the apps'.
    let optimd_ep = ipc::endpoint_create().expect("init: endpoint");
    let optimd_storage =
        ipc::cap_mint(storaged_ep, rights::SEND | rights::GRANT, libfoddi::storage::OPTIMIZE_BADGE)
            .expect("init: mint");
    let optimd_claude =
        ipc::cap_mint(claude_ep, rights::SEND | rights::GRANT, 3).expect("init: mint");
    // Other AI programs (ADR-0101): mcpd hands their requests to claude-d;
    // consentd puts claude-d's questions about them on the desktop.
    let mcpd_net = ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 59).expect("init: mint");
    let mcpd_claude =
        ipc::cap_mint(claude_ep, rights::SEND | rights::GRANT, libfoddi::claude::BADGE_MCP)
            .expect("init: mint");
    let mcp_check_net =
        ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 60).expect("init: mint");
    let consentd_ep = ipc::endpoint_create().expect("init: endpoint");
    let consent_asker =
        ipc::cap_mint(consentd_ep, rights::SEND | rights::GRANT, libfoddi::consent::BADGE_ASKER)
            .expect("init: mint");
    let consent_shell =
        ipc::cap_mint(consentd_ep, rights::SEND | rights::GRANT, libfoddi::consent::BADGE_SHELL)
            .expect("init: mint");
    // The shell's endpoint for Claude's app and window tools: the shell
    // receives on it, claude-d calls it.
    let shell_ep = ipc::endpoint_create().expect("init: endpoint");
    // Apps (Files) call it too, with their own badge.
    let shell_apps =
        ipc::cap_mint(shell_ep, rights::SEND | rights::GRANT, libfoddi::shell::BADGE_APPS)
            .expect("init: mint");
    // Mail may open Calendar, and ask Claude questions that come without
    // any tool: a message is text from a stranger.
    let shell_mail =
        ipc::cap_mint(shell_ep, rights::SEND | rights::GRANT, libfoddi::shell::BADGE_MAIL)
            .expect("init: mint");
    let claude_mail =
        ipc::cap_mint(claude_ep, rights::SEND | rights::GRANT, libfoddi::claude::BADGE_MAIL)
            .expect("init: mint");

    // The second Windows demo gets its path in a memory object.
    const MISSING_EXE: &[u8] = b"/boot/missing.exe";
    let missing_exe = text_object(MISSING_EXE, 0x5000_0000);
    const CRT_EXE: &[u8] = b"/boot/crt.exe";
    let crt_exe = text_object(CRT_EXE, 0x5000_1000);
    const FILES_EXE: &[u8] = b"/boot/files.exe";
    let files_exe = text_object(FILES_EXE, 0x5000_2000);
    const SEH_EXE: &[u8] = b"/boot/seh.exe";
    let seh_exe = text_object(SEH_EXE, 0x5000_3000);
    const CXX_EXE: &[u8] = b"/boot/cxx.exe";
    let cxx_exe = text_object(CXX_EXE, 0x5000_4000);
    const UCRT_EXE: &[u8] = b"/boot/ucrt.exe";
    let ucrt_exe = text_object(UCRT_EXE, 0x5000_5000);
    const VCXX_EXE: &[u8] = b"/boot/vcxx.exe";
    let vcxx_exe = text_object(VCXX_EXE, 0x5000_6000);
    const THREADS_EXE: &[u8] = b"/boot/threads.exe";
    let threads_exe = text_object(THREADS_EXE, 0x5000_7000);
    const MEMORY_EXE: &[u8] = b"/boot/memory.exe";
    let memory_exe = text_object(MEMORY_EXE, 0x5000_8000);
    const CXXTHREADS_EXE: &[u8] = b"/boot/cxxthreads.exe";
    let cxxthreads_exe = text_object(CXXTHREADS_EXE, 0x5000_9000);
    const PROCS_EXE: &[u8] = b"/boot/procs.exe";
    let procs_exe = text_object(PROCS_EXE, 0x5000_a000);
    const DLLS_EXE: &[u8] = b"/boot/dlls.exe";
    let dlls_exe = text_object(DLLS_EXE, 0x5000_b000);
    const REGISTRY_EXE: &[u8] = b"/boot/registry.exe";
    let registry_exe = text_object(REGISTRY_EXE, 0x5000_c000);
    const GUI_EXE: &[u8] = b"/boot/gui.exe";
    let gui_exe = text_object(GUI_EXE, 0x5000_d000);
    const DIALOGS_EXE: &[u8] = b"/boot/dialogs.exe";
    let dialogs_exe = text_object(DIALOGS_EXE, 0x5000_e000);
    const MENUS_EXE: &[u8] = b"/boot/menus.exe";
    let menus_exe = text_object(MENUS_EXE, 0x5000_f000);
    const LISTS_EXE: &[u8] = b"/boot/lists.exe";
    let lists_exe = text_object(LISTS_EXE, 0x5001_0000);
    const FILEDLG_EXE: &[u8] = b"/boot/filedlg.exe";
    let filedlg_exe = text_object(FILEDLG_EXE, 0x5001_1000);
    const CONSOLE_EXE: &[u8] = b"/boot/console.exe";
    let console_exe = text_object(CONSOLE_EXE, 0x5001_2000);
    const CONIN_EXE: &[u8] = b"/boot/conin.exe";
    let conin_exe = text_object(CONIN_EXE, 0x5001_3000);
    const VCXX4_EXE: &[u8] = b"/boot/vcxx4.exe";
    let vcxx4_exe = text_object(VCXX4_EXE, 0x5001_4000);
    const ENVS_EXE: &[u8] = b"/boot/envs.exe";
    let envs_exe = text_object(ENVS_EXE, 0x5001_5000);
    const FILEMAP_EXE: &[u8] = b"/boot/filemap.exe";
    let filemap_exe = text_object(FILEMAP_EXE, 0x5001_6000);
    const NAMED_EXE: &[u8] = b"/boot/named.exe";
    let named_exe = text_object(NAMED_EXE, 0x5001_7000);
    const OSVER_EXE: &[u8] = b"/boot/osver.exe";
    let osver_exe = text_object(OSVER_EXE, 0x5001_8000);
    const LOCALES_EXE: &[u8] = b"/boot/locales.exe";
    let locales_exe = text_object(LOCALES_EXE, 0x5001_9000);
    const SYSINFO_EXE: &[u8] = b"/boot/sysinfo.exe";
    let sysinfo_exe = text_object(SYSINFO_EXE, 0x5001_a000);
    const COM_EXE: &[u8] = b"/boot/com.exe";
    let com_exe = text_object(COM_EXE, 0x5001_b000);
    const COMCTL_EXE: &[u8] = b"/boot/comctl.exe";
    let comctl_exe = text_object(COMCTL_EXE, 0x5001_c000);
    const VIEWS_EXE: &[u8] = b"/boot/views.exe";
    let views_exe = text_object(VIEWS_EXE, 0x5001_d000);
    const WINPOS_EXE: &[u8] = b"/boot/winpos.exe";
    let winpos_exe = text_object(WINPOS_EXE, 0x5001_e000);
    const ICONS_EXE: &[u8] = b"/boot/icons.exe";
    let icons_exe = text_object(ICONS_EXE, 0x5001_f000);
    const FONTS_EXE: &[u8] = b"/boot/fonts.exe";
    let fonts_exe = text_object(FONTS_EXE, 0x5002_0000);
    const SHELL_EXE: &[u8] = b"/boot/shell.exe";
    let shell_exe = text_object(SHELL_EXE, 0x5002_1000);
    const WINSOCK_EXE: &[u8] = b"/boot/winsock.exe";
    let winsock_exe = text_object(WINSOCK_EXE, 0x5002_2000);
    // Windows Sockets reach netd with a badge of their own.
    let winsock_net = ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 10).expect("init: mint");
    const WINHTTP_EXE: &[u8] = b"/boot/winhttp.exe";
    let winhttp_exe = text_object(WINHTTP_EXE, 0x5002_4000);
    let winhttp_net = ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 12).expect("init: mint");
    const CRYPTO_EXE: &[u8] = b"/boot/crypto.exe";
    let crypto_exe = text_object(CRYPTO_EXE, 0x5002_5000);
    const CALC32_EXE: &[u8] = b"/boot/calc32.exe";
    let calc32_exe = text_object(CALC32_EXE, 0x5002_6000);
    const HELLO32_EXE: &[u8] = b"/boot/hello32.exe";
    let hello32_exe = text_object(HELLO32_EXE, 0x5002_7000);
    const CRT32_EXE: &[u8] = b"/boot/crt32.exe";
    let crt32_exe = text_object(CRT32_EXE, 0x5002_8000);
    const SEH32_EXE: &[u8] = b"/boot/seh32.exe";
    let seh32_exe = text_object(SEH32_EXE, 0x5002_9000);
    const THREADS32_EXE: &[u8] = b"/boot/threads32.exe";
    let threads32_exe = text_object(THREADS32_EXE, 0x5002_a000);
    const CXX32_EXE: &[u8] = b"/boot/cxx32.exe";
    let cxx32_exe = text_object(CXX32_EXE, 0x5002_b000);
    const GUI32_EXE: &[u8] = b"/boot/gui32.exe";
    let gui32_exe = text_object(GUI32_EXE, 0x5002_c000);
    const DIALOGS32_EXE: &[u8] = b"/boot/dialogs32.exe";
    let dialogs32_exe = text_object(DIALOGS32_EXE, 0x5002_d000);
    const MENUS32_EXE: &[u8] = b"/boot/menus32.exe";
    let menus32_exe = text_object(MENUS32_EXE, 0x5002_e000);
    const COMCTL32_EXE: &[u8] = b"/boot/comctl32.exe";
    let comctl32_exe = text_object(COMCTL32_EXE, 0x5002_f000);
    const VIEWS32_EXE: &[u8] = b"/boot/views32.exe";
    let views32_exe = text_object(VIEWS32_EXE, 0x5003_0000);
    const INSTALLCHECK_EXE: &[u8] = b"/boot/installcheck.exe";
    let installcheck_exe = text_object(INSTALLCHECK_EXE, 0x5003_1000);
    const GDIPLUS_EXE: &[u8] = b"/boot/gdiplus.exe";
    let gdiplus_exe = text_object(GDIPLUS_EXE, 0x5003_3000);
    const DXGI_EXE: &[u8] = b"/boot/dxgi.exe";
    let dxgi_exe = text_object(DXGI_EXE, 0x5003_5000);
    const D3D11RES_EXE: &[u8] = b"/boot/d3d11res.exe";
    let d3d11res_exe = text_object(D3D11RES_EXE, 0x5003_6000);
    const D3D11DRAW_EXE: &[u8] = b"/boot/d3d11draw.exe";
    let d3d11draw_exe = text_object(D3D11DRAW_EXE, 0x5003_7000);
    const D3D11TEX_EXE: &[u8] = b"/boot/d3d11tex.exe";
    let d3d11tex_exe = text_object(D3D11TEX_EXE, 0x5003_8000);
    const D2D_EXE: &[u8] = b"/boot/d2d.exe";
    let d2d_exe = text_object(D2D_EXE, 0x5003_9000);
    const DWRITE_EXE: &[u8] = b"/boot/dwrite.exe";
    let dwrite_exe = text_object(DWRITE_EXE, 0x5003_a000);
    const DWLAYOUT_EXE: &[u8] = b"/boot/dwlayout.exe";
    let dwlayout_exe = text_object(DWLAYOUT_EXE, 0x5003_b000);
    const USP10_EXE: &[u8] = b"/boot/usp10.exe";
    let usp10_exe = text_object(USP10_EXE, 0x5003_c000);
    const IME_EXE: &[u8] = b"/boot/ime.exe";
    let ime_exe = text_object(IME_EXE, 0x5003_d000);
    const NTQUERY_EXE: &[u8] = b"/boot/ntquery.exe";
    let ntquery_exe = text_object(NTQUERY_EXE, 0x5003_e000);
    const SECTIONS_EXE: &[u8] = b"/boot/sections.exe";
    let sections_exe = text_object(SECTIONS_EXE, 0x5003_f000);
    const JOBS_EXE: &[u8] = b"/boot/jobs.exe";
    let jobs_exe = text_object(JOBS_EXE, 0x5004_0000);
    const SANDBOX_EXE: &[u8] = b"/boot/sandbox.exe";
    let sandbox_exe = text_object(SANDBOX_EXE, 0x5004_1000);
    const NPIPE_EXE: &[u8] = b"/boot/npipe.exe";
    let npipe_exe = text_object(NPIPE_EXE, 0x5004_2000);
    const NPIPE32_EXE: &[u8] = b"/boot/npipe32.exe";
    let npipe32_exe = text_object(NPIPE32_EXE, 0x5004_3000);
    const INST32_EXE: &[u8] = b"/boot/inst32.exe";
    let inst32_exe = text_object(INST32_EXE, 0x5004_4000);
    // The Windows sound fixture of the sound test (its own audiod badge).
    const WINAUDIO_EXE: &[u8] = b"/boot/winaudio.exe";
    let winaudio_exe = text_object(WINAUDIO_EXE, 0x5003_2000);
    // The real-programs runner of the Windows programs test (ADR-0086).
    const WINAPPS_EXE: &[u8] = b"/boot/winapps.exe";
    let winapps_exe = text_object(WINAPPS_EXE, 0x5003_4000);
    // Chromium's network service loads the HTTPS test page through netd.
    let winapps_net = ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 13).expect("init: mint");
    let winaudio_audio =
        ipc::cap_mint(audiod_ep, rights::SEND | rights::GRANT, 2 | audio::MAY_CAPTURE)
            .expect("init: mint");
    // The Windows echo server of the network test (its own netd badge).
    const WSSERVER_EXE: &[u8] = b"/boot/wsserver.exe";
    let wsserver_exe = text_object(WSSERVER_EXE, 0x5002_3000);
    let wsserver_net =
        ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 11).expect("init: mint");
    // winrun passes the filesystem on to the programs it starts
    // (`CreateProcess`), so it may grant its capability.
    const WINRUN_VFS: u32 = rights::SEND | rights::GRANT;

    // The network test also checks firewall changes.
    let net_check_grants = [Grant::all(net_client), Grant::only(net_admin, rights::SEND)];
    let mut services = [
        Service::new(
            "display",
            &[
                // RECV to serve; SEND and GRANT to mint client capabilities.
                Grant::all(display_ep),
                Grant::only(FRAMEBUFFER, rights::READ | rights::WRITE),
            ],
            [width, height, pitch, display_shifts],
            true,
        )
        .interactive(),
        Service::new(
            "ps2",
            &[
                Grant::only(KBD_PORTS, rights::READ | rights::WRITE),
                Grant::all(KBD_IRQ),
                Grant::all(MOUSE_IRQ),
                Grant::only(display_input, rights::SEND),
            ],
            // In the crash test the first keyboard driver crashes on purpose.
            [u64::from(crash_test), 0, 0, 0],
            true,
        )
        .interactive(),
        Service::new(
            "devmgr",
            &[
                Grant::only(PCI_PORTS, rights::READ | rights::WRITE),
                Grant::all(ALL_PORTS),
                Grant::all(block_ep),
                Grant::all(IRQ_CONTROL),
                Grant::all(DEVICE_MEMORY),
                Grant::all(nic_ep),
                Grant::only(net_events, rights::SEND | rights::GRANT),
                Grant::only(display_gpu, rights::SEND | rights::GRANT),
                // To raise the priority of the screen's driver.
                Grant::all(SYSTEM),
                // For USB keyboards and mice, and the USB disk.
                Grant::only(display_input, rights::SEND | rights::GRANT),
                Grant::all(usb_block_ep),
                // For the NVIDIA driver.
                Grant::all(nvgpu_net),
                Grant::all(nvgpu_ep),
                // For the sound card driver.
                Grant::all(audio_dev_ep),
                // For the Wi-Fi card driver.
                Grant::all(wifi_card_ep),
            ],
            [
                0,
                u64::from(text_mode),
                u64::from(readonly_disks),
                if wifi_test { 2 } else { u64::from(net_test) },
            ],
            false,
        ),
        Service::new(
            "initfs",
            &[Grant::only(initfs_ep, rights::RECV), Grant::only(INITRD, rights::READ)],
            [0; 4],
            true,
        ),
        // Exits when there is no FAT32 disk; nothing to restart then.
        Service::new(
            "fat",
            &[Grant::only(fat_ep, rights::RECV), Grant::only(block_fat, rights::SEND)],
            [0; 4],
            false,
        ),
        // The USB disk (removable: start argument 2).
        Service::new(
            "fat",
            &[Grant::only(usb_fat_ep, rights::RECV), Grant::only(usb_block_ep, rights::SEND)],
            [2, 0, 0, 0],
            false,
        ),
        Service::new(
            "fat",
            &[
                Grant::only(fat_system_ep, rights::RECV),
                Grant::only(block_fat_system, rights::SEND),
            ],
            [1, 0, 0, 0],
            false,
        ),
        Service::new(
            "vfs",
            &[
                Grant::only(vfs_ep, rights::RECV),
                Grant::all(initfs_ep),
                Grant::all(fat_ep),
                Grant::all(fat_system_ep),
                Grant::all(usb_fat_ep),
                Grant::all(winobj_ep),
            ],
            [0; 4],
            true,
        ),
        Service::new("winobj", &[Grant::only(winobj_ep, rights::RECV)], [0; 4], true),
        Service::new(
            "storaged",
            &[
                Grant::only(storaged_ep, rights::RECV),
                Grant::only(block_ep, rights::SEND | rights::GRANT),
                Grant::only(storaged_vfs, rights::SEND),
                // The USB disk (hot-plug), under storaged's own badge.
                Grant::only(storaged_usb, rights::SEND),
                // The same, for the servers of the Windows volumes on it.
                Grant::only(usb_block_ep, rights::SEND | rights::GRANT),
            ],
            [0; 4],
            true,
        ),
        // Exits when there is no network card.
        Service::new(
            "netd",
            &[
                Grant::only(netd_ep, rights::RECV),
                Grant::only(netd_cable, rights::SEND),
                Grant::all(net_events),
                // The firewall's rules are saved on the disk.
                Grant::only(vfs_ep, rights::SEND),
                Grant::only(wifi_card_netd, rights::SEND),
            ],
            // The network test also runs netd's loss test (backlog NET2).
            [u64::from(net_test), 0, 0, 0],
            false,
        ),
        // The user's password and the key it protects (ADR-0096).
        Service::new(
            "authd",
            &[
                Grant::only(authd_ep, rights::RECV),
                Grant::only(vfs_ep, rights::SEND),
                Grant::only(authd_fat, rights::SEND),
            ],
            [0; 4],
            true,
        ),
        // Finds Wi-Fi networks and signs in to them.
        Service::new(
            "wifid",
            &[
                Grant::only(wifid_ep, rights::RECV),
                Grant::only(wifi_card_wifid, rights::SEND),
                Grant::only(vfs_ep, rights::SEND),
            ],
            [0; 4],
            false,
        ),
        // Joins the stand-in card's networks (the Wi-Fi test only).
        Service::new(
            "wifi-check",
            &[
                Grant::only(wifid_ep, rights::SEND),
                Grant::only(net_client, rights::SEND),
                Grant::only(wifi_card_test, rights::SEND),
            ],
            [0; 4],
            false,
        ),
        // Holds the Claude API key; exits when there is no network.
        Service::new(
            "claude-d",
            &[
                Grant::only(claude_ep, rights::RECV),
                Grant::all(claude_net),
                Grant::only(vfs_ep, rights::SEND),
                Grant::only(shell_ep, rights::SEND),
                Grant::only(health_claude, rights::SEND),
                Grant::only(security_claude, rights::SEND),
                Grant::only(backupd_claude, rights::SEND),
                Grant::only(llmd_claude, rights::SEND),
                Grant::only(authd_claude, rights::SEND),
                Grant::only(consent_asker, rights::SEND),
                Grant::only(musicd_claude, rights::SEND),
            ],
            [0; 4],
            false,
        ),
        // Daily disk optimization (ADR-0048), with or without Claude.
        Service::new(
            "optimd",
            &[
                Grant::only(optimd_ep, rights::RECV),
                Grant::only(optimd_storage, rights::SEND),
                Grant::all(optimd_claude),
                Grant::only(vfs_ep, rights::SEND),
            ],
            [0; 4],
            true,
        ),
        // The system journal (ADR-0032): reads the kernel's log ring and
        // keeps the lines and events on the disk.
        Service::new(
            "eventd",
            &[Grant::all(SYSTEM), Grant::only(vfs_ep, rights::SEND)],
            [0; 4],
            true,
        ),
        // The health monitor (A2, ADR-0033).
        Service::new(
            "healthd",
            &[
                Grant::all(SYSTEM),
                Grant::only(vfs_ep, rights::SEND),
                Grant::only(healthd_ep, rights::RECV),
            ],
            [0; 4],
            true,
        ),
        // The Security Center's file scanner (A4, ADR-0035).
        Service::new(
            "securityd",
            &[
                Grant::only(vfs_ep, rights::SEND),
                Grant::only(securityd_ep, rights::RECV),
                Grant::all(securityd_net),
                Grant::only(health_security, rights::SEND),
            ],
            [0; 4],
            true,
        ),
        // Installs updates on an installed system (exits when live).
        Service::new(
            "updated",
            &[
                Grant::only(vfs_ep, rights::SEND),
                Grant::all(updated_net),
                Grant::all(SYSTEM),
                Grant::only(updated_ep, rights::RECV),
                Grant::only(supervisor_updated, rights::SEND | rights::GRANT),
            ],
            [slot, update_test, 0, 0],
            false,
        ),
        // Sets the clock from the network and keeps the time zone.
        Service::new(
            "timed",
            &[
                Grant::only(vfs_ep, rights::SEND),
                Grant::all(timed_net),
                Grant::all(SYSTEM),
                Grant::only(timed_ep, rights::RECV),
            ],
            [0; 4],
            true,
        ),
        // Backups to the destinations the user picks (ADR-0058).
        Service::new(
            "backupd",
            &[
                Grant::only(vfs_ep, rights::SEND),
                Grant::only(backupd_ep, rights::RECV),
                Grant::all(backupd_net),
                Grant::only(authd_backup, rights::SEND),
            ],
            [u64::from(net_test), 0, 0, 0],
            true,
        ),
        // The virtual machine manager (V5): one monitor per running
        // machine, each with its own port on netd's switch.
        Service::new(
            "vmmd",
            &[
                // Passed on to the monitors.
                Grant::only(vfs_ep, rights::SEND | rights::GRANT),
                Grant::all(HYPERVISOR),
                Grant::only(netd_ep, rights::SEND | rights::GRANT),
                Grant::only(vmmd_ep, rights::RECV),
            ],
            [0; 4],
            true,
        ),
        // Local language models (ADR-0055).
        Service::new(
            "llmd",
            &[
                Grant::only(vfs_ep, rights::SEND),
                Grant::only(llmd_ep, rights::RECV),
                Grant::all(llmd_net),
            ],
            [0; 4],
            true,
        ),
        // Their API for programs of this computer, off until the user
        // turns it on.
        Service::new("llmapi", &[Grant::all(llmapi_net), Grant::all(llmapi_llmd)], [0; 4], true),
        // The tools of the system for other AI programs of this computer,
        // off until the user turns them on (ADR-0101).
        Service::new(
            "mcpd",
            &[Grant::all(mcpd_net), Grant::only(mcpd_claude, rights::SEND)],
            [0; 4],
            true,
        ),
        Service::new("consentd", &[Grant::only(consentd_ep, rights::RECV)], [0; 4], true),
        // Containers (ADR-0056): the image store, image pulls, and the
        // container host it runs as a virtual machine (one vmm).
        Service::new(
            "containersd",
            &[
                // Passed on to the container host's monitor.
                Grant::only(vfs_ep, rights::SEND | rights::GRANT),
                Grant::only(containersd_ep, rights::RECV),
                Grant::all(containersd_net),
                Grant::all(HYPERVISOR),
                Grant::all(containersd_vm),
            ],
            [0; 4],
            true,
        ),
        Service::new(
            "shell",
            &[
                Grant::only(display_shell, rights::SEND),
                // Passed on to apps that use files.
                Grant::only(vfs_ep, rights::SEND | rights::GRANT),
                // Passed on to apps that use Claude.
                Grant::all(claude_client),
                // Passed on to Settings.
                Grant::all(claude_settings),
                // Requests from claude-d (app and window tools).
                Grant::only(shell_ep, rights::RECV),
                // Passed on to Files (runs Windows programs).
                Grant::all(shell_apps),
                // Passed on to the installer.
                Grant::only(block_ep, rights::SEND | rights::GRANT),
                // Power off and restart; passed on to the Task Manager and
                // the installer.
                Grant::all(SYSTEM),
                // Passed on to Settings.
                Grant::only(updated_ep, rights::SEND | rights::GRANT),
                // The browser's network access: the shell mints a badge
                // for each start.
                Grant::only(netd_ep, rights::SEND | rights::GRANT),
                // Disk management, passed on to Settings.
                Grant::only(storaged_ep, rights::SEND | rights::GRANT),
                // The health monitor, passed on to Settings.
                Grant::only(health_settings, rights::SEND | rights::GRANT),
                // The optimization service, passed on to Settings.
                Grant::only(optimd_ep, rights::SEND | rights::GRANT),
                // The time service, passed on to Settings.
                Grant::only(timed_ep, rights::SEND | rights::GRANT),
                // The Security Center, passed on to Settings.
                Grant::only(security_settings, rights::SEND | rights::GRANT),
                // The backup service, passed on to Settings.
                Grant::only(backupd_ep, rights::SEND | rights::GRANT),
                // The virtual machine manager, passed on to the Virtual
                // machines app.
                Grant::only(vmmd_ep, rights::SEND | rights::GRANT),
                // Local models, passed on to the Models app.
                Grant::all(llmd_apps),
                // The NVIDIA driver, passed on to Settings only: only the
                // user accepts NVIDIA's licence there (ADR-0049).
                Grant::only(nvgpu_client, rights::SEND | rights::GRANT),
                // The sound server, unbadged: the shell mints a badge for
                // each Windows program it starts (ADR-0083).
                Grant::only(audiod_ep, rights::SEND | rights::GRANT),
                // The user's password (ADR-0096), unbadged: the shell signs
                // the user in and mints a badge for Settings and for each
                // app that keeps secrets.
                Grant::only(authd_ep, rights::SEND | rights::GRANT),
                // The Wi-Fi service, passed on to Settings only.
                Grant::only(wifid_ep, rights::SEND | rights::GRANT),
                // Both passed on to Mail.
                Grant::all(claude_mail),
                Grant::all(shell_mail),
                // Questions about other AI programs; passed on to nobody.
                Grant::only(consent_shell, rights::SEND),
                // Containers, unbadged: the shell mints a badge for each
                // Terminal (ADR-0056).
                Grant::only(containersd_ep, rights::SEND | rights::GRANT),
                // The music player next to the taskbar.
                Grant::only(musicd_ep, rights::SEND),
                // The voice service, passed on to the assistant's panel.
                Grant::only(voiced_shell, rights::SEND | rights::GRANT),
            ],
            [slot, 0, 0, 0],
            true,
        ),
        // The screen of a server without a desktop (in place of the
        // shell with `server` on the command line).
        Service::new(
            "srvcon",
            &[Grant::only(display_console, rights::SEND), Grant::only(vfs_ep, rights::SEND)],
            [0; 4],
            true,
        ),
        Service::new("fs-check", &[Grant::only(vfs_ep, rights::SEND)], [0; 4], false),
        // Checks backups when a USB disk is attached (the USB test).
        Service::new(
            "backup-check",
            &[Grant::only(vfs_ep, rights::SEND), Grant::only(backupd_ep, rights::SEND)],
            [0; 4],
            false,
        ),
        // Checks disk management on a scratch disk (only tests attach one).
        Service::new(
            "disk-check",
            &[Grant::only(vfs_ep, rights::SEND), Grant::only(storaged_test, rights::SEND)],
            [0; 4],
            false,
        ),
        // Checks the display server's remote screens (only when the test
        // disk asks for it).
        Service::new(
            "remote-check",
            &[Grant::only(vfs_ep, rights::SEND), Grant::only(display_remote, rights::SEND)],
            [0; 4],
            false,
        ),
        // The sound server (ADR-0083); without a card it answers "no
        // device".
        Service::new(
            "audiod",
            &[Grant::only(audio_dev_client, rights::SEND), Grant::only(audiod_ep, rights::RECV)],
            [0; 4],
            true,
        ),
        // The music player's service: library, queue and playback.
        Service::new(
            "musicd",
            &[
                Grant::only(musicd_ep, rights::RECV),
                Grant::only(vfs_ep, rights::SEND),
                Grant::only(musicd_audio, rights::SEND),
            ],
            [0; 4],
            true,
        ),
        // Listens for a sentence and turns it into text on the computer.
        Service::new(
            "voiced",
            &[
                Grant::only(voiced_ep, rights::RECV),
                Grant::only(vfs_ep, rights::SEND),
                Grant::only(voiced_audio, rights::SEND),
                Grant::only(voiced_music, rights::SEND),
            ],
            [0; 4],
            true,
        ),
        // Plays two tones and captures, or plays one long tone (the sound
        // tests only).
        Service::new(
            "audio-check",
            &[
                Grant::only(audio_check, rights::SEND),
                Grant::only(audio_plain, rights::SEND | rights::GRANT),
            ],
            [if sound_test { 2 } else { 0 }, 0, 0, 0],
            false,
        ),
        // Checks system information, the process list and ending processes.
        Service::new("sys-check", &[Grant::all(SYSTEM)], [0; 4], false),
        // Checks the local model engine on the tiny test models, when the
        // disk has them (only tests put them there; ADR-0055).
        Service::new(
            "llm-check",
            &[
                Grant::only(vfs_ep, rights::SEND),
                Grant::all(llmd_check),
                Grant::all(llm_check_net),
                Grant::only(voiced_check, rights::SEND),
            ],
            [0; 4],
            false,
        ),
        // Acts as another AI program (ADR-0101), when the disk has its
        // token (only tests put it there).
        Service::new(
            "mcp-check",
            &[Grant::only(vfs_ep, rights::SEND), Grant::all(mcp_check_net)],
            [0; 4],
            false,
        ),
        // Demos of the Windows subsystem: /boot/hello.exe (the default),
        // a program that calls a function FoddiOS does not provide, and a
        // C runtime program.
        Service::new("winrun", &[Grant::only(vfs_ep, WINRUN_VFS)], [0; 4], false),
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(missing_exe, rights::READ)],
            [MISSING_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // A C program built with MinGW-w64 (msvcrt, TLS).
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(crt_exe, rights::READ)],
            [CRT_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Files on drive C: (the disk).
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(files_exe, rights::READ)],
            [FILES_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Exceptions: __try/__except (clang) and C++ throw/catch (MinGW).
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(seh_exe, rights::READ)],
            [SEH_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(cxx_exe, rights::READ)],
            [CXX_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // A program on the Universal C Runtime (as Visual C++ builds them).
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(ucrt_exe, rights::READ)],
            [UCRT_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // C++ exceptions as Visual C++ programs use them.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(vcxx_exe, rights::READ)],
            [VCXX_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Threads and synchronization.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(threads_exe, rights::READ)],
            [THREADS_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Virtual memory and code generated at run time.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(memory_exe, rights::READ)],
            [MEMORY_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // The C++ standard library's threads (GCC's libstdc++).
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(cxxthreads_exe, rights::READ)],
            [CXXTHREADS_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Starting other programs: procs.exe runs copies of itself.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(procs_exe, rights::READ)],
            [PROCS_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // DLL files next to the program (mathlib.dll, plugin.dll).
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(dlls_exe, rights::READ)],
            [DLLS_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // The registry (files under C:\FoddiOS\Registry).
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(registry_exe, rights::READ)],
            [REGISTRY_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Windows and drawing (no display: the windows are drawn in memory).
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(gui_exe, rights::READ)],
            [GUI_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Resources, dialogs and controls.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(dialogs_exe, rights::READ)],
            [DIALOGS_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Menus and accelerators.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(menus_exe, rights::READ)],
            [MENUS_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Scroll bars, list boxes and combo boxes.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(lists_exe, rights::READ)],
            [LISTS_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // The Open and Save As dialogs.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(filedlg_exe, rights::READ)],
            [FILEDLG_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // The console screen buffer: attributes, cells, VT sequences.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(console_exe, rights::READ)],
            [CONSOLE_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Console input: key records, input modes, _getch, Ctrl+C handlers.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(conin_exe, rights::READ)],
            [CONIN_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // C++ exceptions with the tables of Visual C++ 2019 and later
        // (__CxxFrameHandler4), ending with a fast fail.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(vcxx4_exe, rights::READ)],
            [VCXX4_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Environment variables, child processes sharing the console,
        // command line splitting, temporary files.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(envs_exe, rights::READ)],
            [ENVS_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Sharing modes, byte-range locks, file mappings, handle and
        // volume information.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(filemap_exe, rights::READ)],
            [FILEMAP_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Named objects shared with child processes (winobj).
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(named_exe, rights::READ)],
            [NAMED_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Version resources, the Windows version, the native API.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(osver_exe, rights::READ)],
            [OSVER_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Locales, formats, comparison, code pages, the C runtime's locale.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(locales_exe, rights::READ)],
            [LOCALES_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Time zones, system information, the known folders.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(sysinfo_exe, rights::READ)],
            [SYSINFO_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // The COM runtime with an in-process server, BSTR, VARIANT, SAFEARRAY.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(com_exe, rights::READ)],
            [COM_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // The common controls: toolbar, status bar, tooltips and others.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(comctl_exe, rights::READ)],
            [COMCTL_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // The common controls, part 2: list views, tree view, tab control.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(views_exe, rights::READ)],
            [VIEWS_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Window positions, states, z order, monitors, DPI and DWM.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(winpos_exe, rights::READ)],
            [WINPOS_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Icons, cursors and bitmap images.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(icons_exe, rights::READ)],
            [ICONS_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Checks the NVIDIA driver's licence and firmware download against
        // the test server (network boot test only; devmgr starts the driver
        // without a card then).
        Service::new(
            "gpu-check",
            &[Grant::only(nvgpu_client, rights::SEND | rights::GRANT)],
            [0; 4],
            false,
        ),
        // Fonts and the colour, font and print dialogs.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(fonts_exe, rights::READ)],
            [FONTS_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Shell functions: file operations, shortcuts, ShellExecute.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(shell_exe, rights::READ)],
            [SHELL_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Windows Sockets: name lookups, TCP and UDP on the test network.
        Service::new(
            "winrun",
            &[
                Grant::only(vfs_ep, WINRUN_VFS),
                Grant::only(winsock_exe, rights::READ),
                Grant::only(winsock_net, rights::SEND | rights::GRANT),
            ],
            // Bit 62 of argument 3: capability 2 is netd.
            [WINSOCK_EXE.len() as u64, 0, 0, 1 << 62],
            false,
        ),
        // WinHTTP, WinINet and URLDownloadToFile from the test servers.
        Service::new(
            "winrun",
            &[
                Grant::only(vfs_ep, WINRUN_VFS),
                Grant::only(winhttp_exe, rights::READ),
                Grant::only(winhttp_net, rights::SEND | rights::GRANT),
            ],
            [WINHTTP_EXE.len() as u64, 0, 0, 1 << 62],
            false,
        ),
        // bcrypt, the CryptoAPI and crypt32: known answers, the test
        // server's certificate chain, DPAPI.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(crypto_exe, rights::READ)],
            [CRYPTO_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // A 32-bit program made by hand: 32-bit code and a thunk.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(calc32_exe, rights::READ)],
            [CALC32_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // hello.exe and crt.exe built for 32-bit x86: thunks generated from
        // signatures, callbacks, the 32-bit TEB and TLS.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(hello32_exe, rights::READ)],
            [HELLO32_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(crt32_exe, rights::READ)],
            [CRT32_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Structured exception handling in 32-bit code: the x86 SEH chain.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(seh32_exe, rights::READ)],
            [SEH32_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Threads of a 32-bit program: their own TEB, stack and TLS.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(threads32_exe, rights::READ)],
            [THREADS32_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // C++ exceptions of a 32-bit Visual C++ program.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(cxx32_exe, rights::READ)],
            [CXX32_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Windows and drawing of a 32-bit program.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(gui32_exe, rights::READ)],
            [GUI32_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Dialogs, resources and menus of 32-bit programs.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(dialogs32_exe, rights::READ)],
            [DIALOGS32_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(menus32_exe, rights::READ)],
            [MENUS32_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // The common controls in a 32-bit program.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(comctl32_exe, rights::READ)],
            [COMCTL32_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(views32_exe, rights::READ)],
            [VIEWS32_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // An installer made with our packer: installed, run, uninstalled.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(installcheck_exe, rights::READ)],
            [INSTALLCHECK_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Real open-source programs from the test disk, run by their own
        // tests (the Windows programs test only, see below).
        Service::new(
            "winrun",
            &[
                Grant::only(vfs_ep, WINRUN_VFS),
                Grant::only(winapps_exe, rights::READ),
                Grant::only(winapps_net, rights::SEND | rights::GRANT),
            ],
            // Bit 62 of argument 3: capability 2 is netd.
            [WINAPPS_EXE.len() as u64, 0, 0, 1 << 62],
            false,
        ),
        // GDI+: shapes, pictures and text, checked pixel by pixel.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(gdiplus_exe, rights::READ)],
            [GDIPLUS_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // DXGI and Direct3D 11: swap chains cleared and presented.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(dxgi_exe, rights::READ)],
            [DXGI_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Direct3D 11 resources: buffers, textures, views and copies.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(d3d11res_exe, rights::READ)],
            [D3D11RES_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Direct3D 11 drawing: shaders, the rasterizer, depth and blending.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(d3d11draw_exe, rights::READ)],
            [D3D11DRAW_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Direct3D 11 textures: samplers, mip levels, ld and instancing.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(d3d11tex_exe, rights::READ)],
            [D3D11TEX_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Direct2D: brushes, geometries and fills on a surface and a window.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(d2d_exe, rights::READ)],
            [D2D_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // DirectWrite: the system fonts, metrics, font files and formats.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(dwrite_exe, rights::READ)],
            [DWRITE_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // DirectWrite text layouts, drawn through Direct2D.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(dwlayout_exe, rights::READ)],
            [DWLAYOUT_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Uniscribe and composed text in GDI and DirectWrite.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(usp10_exe, rights::READ)],
            [USP10_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Text input: keyboard layouts, SendInput and IMM32.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(ime_exe, rights::READ)],
            [IME_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // ntdll's query functions and their information classes.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(ntquery_exe, rights::READ)],
            [NTQUERY_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Sections across processes and inherited handles.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(sections_exe, rights::READ)],
            [SECTIONS_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Job objects and completion ports.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(jobs_exe, rights::READ)],
            [JOBS_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Tokens, integrity levels and desktops.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(sandbox_exe, rights::READ)],
            [SANDBOX_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // Named pipes between processes, overlapped I/O, completion ports.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(npipe_exe, rights::READ)],
            [NPIPE_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // The same, as a 32-bit program (32-bit OVERLAPPED structures).
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(npipe32_exe, rights::READ)],
            [NPIPE32_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // What a 32-bit installer calls whose structures change size.
        Service::new(
            "winrun",
            &[Grant::only(vfs_ep, WINRUN_VFS), Grant::only(inst32_exe, rights::READ)],
            [INST32_EXE.len() as u64, 0, 0, 0],
            false,
        ),
        // winmm and WASAPI: a tone through each API, then recording (the
        // sound test only, see below).
        Service::new(
            "winrun",
            &[
                Grant::only(vfs_ep, WINRUN_VFS),
                Grant::only(winaudio_exe, rights::READ),
                Grant::only(winaudio_audio, rights::SEND | rights::GRANT),
            ],
            // Bit 61 of argument 3: the next capability is audiod.
            [WINAUDIO_EXE.len() as u64, 0, 0, 1 << 61],
            false,
        ),
        // Windows Sockets 2 and iphlpapi: an echo server that the host's
        // checker talks to (network test only, see below).
        Service::new(
            "winrun",
            &[
                Grant::only(vfs_ep, WINRUN_VFS),
                Grant::only(wsserver_exe, rights::READ),
                Grant::only(wsserver_net, rights::SEND | rights::GRANT),
            ],
            [WSSERVER_EXE.len() as u64, 0, 0, 1 << 62],
            false,
        ),
        Service::new(
            "net-check",
            &net_check_grants[..if net_test { 2 } else { 1 }],
            [if net6_test { 2 } else { u64::from(net_test) }, 0, 0, 0],
            false,
        ),
        // The web administration panel (port 80); ends when there is no
        // network.
        Service::new(
            "webadmin",
            &[
                Grant::all(webadmin_net),
                Grant::only(vfs_ep, rights::SEND),
                Grant::only(storaged_ep, rights::SEND),
            ],
            [0; 4],
            false,
        ),
        // FoddiOS Remote Desktop server: ends at once unless it was
        // turned on.
        Service::new(
            "remoted",
            &[
                Grant::all(remoted_net),
                Grant::only(vfs_ep, rights::SEND),
                Grant::only(display_remote, rights::SEND),
            ],
            [0; 4],
            false,
        ),
        // SMB file server: shares the disk with other computers; it
        // stops by itself without a network.
        Service::new(
            "smbd",
            &[Grant::all(smbd_net), Grant::only(vfs_ep, rights::SEND)],
            [0; 4],
            false,
        ),
        // NFS server: off until the web panel allows a network.
        Service::new(
            "nfsd",
            &[Grant::all(nfsd_net), Grant::only(vfs_ep, rights::SEND)],
            [0; 4],
            false,
        ),
    ];
    for (i, s) in services.iter_mut().enumerate() {
        // Without a framebuffer the console has nothing to draw on; the
        // desktop still runs, for remote sessions (ADR-0063).
        if width == 0 && s.name == "srvcon" {
            s.keep_alive = false;
            continue;
        }
        if text_mode
            && matches!(
                s.name,
                "fs-check"
                    | "disk-check"
                    | "backup-check"
                    | "remote-check"
                    | "winrun"
                    | "net-check"
            )
        {
            continue;
        }
        if s.name == "audio-check" && (!(audio_test || sound_test) || RELEASE) {
            continue;
        }
        // The Wi-Fi test runs nothing else that uses the network.
        if (s.name == "wifi-check") != wifi_test
            && (s.name == "wifi-check" || matches!(s.name, "winrun" | "net-check"))
        {
            continue;
        }
        // The sound test keeps the machine quiet for the tones: of the
        // Windows test programs only the sound one runs, and only there
        // (in the sound controls test, none).
        // The same for the real programs test and its runner.
        let fixture = |exe| s.name == "winrun" && s.grants[1].is_some_and(|g| g.handle == exe);
        let (winaudio, winapps) = (fixture(winaudio_exe), fixture(winapps_exe));
        if s.name == "winrun" && (winaudio != audio_test || winapps != winapps_test || sound_test) {
            continue;
        }
        if s.name == "gpu-check" && (!net_test || RELEASE) {
            continue;
        }
        // The Windows echo server waits for the host's checker, which only
        // the network test runs.
        if !net_test && s.name == "winrun" && s.grants[1].is_some_and(|g| g.handle == wsserver_exe)
        {
            continue;
        }
        // The health test uses short limits for idle programs (ADR-0061).
        if health_test && s.name == "healthd" {
            s.args[0] = 1;
        }
        // A release image (ADR-0050) runs none of the boot checks: they
        // write test files to the user's disk and reach test servers.
        if RELEASE
            && matches!(
                s.name,
                "fs-check"
                    | "disk-check"
                    | "sys-check"
                    | "winrun"
                    | "net-check"
                    | "llm-check"
                    | "mcp-check"
            )
        {
            continue;
        }
        // A server's screen shows the console and its desktop is for
        // remote sessions only (ADR-0063); it runs no Windows demos, plays
        // no music and does not listen.
        if (server_mode && matches!(s.name, "winrun" | "musicd" | "voiced"))
            || (!server_mode && s.name == "srvcon")
        {
            s.keep_alive = false;
            continue;
        }
        // The health test watches one leaking program: the Windows test
        // programs (checked by the normal boot) would use up the memory
        // the leak needs to be told apart from a full system.
        if health_test && s.name == "winrun" {
            continue;
        }
        if s.start(events, service_bit(i)) {
            println!("init: started {} (pid {})", s.name, process::pid(s.process.unwrap()));
        }
    }
    // devmgr has the NVIDIA driver's endpoint now (and is not restarted).
    let _ = ipc::cap_close(nvgpu_ep);
    let _ = ipc::cap_close(audio_dev_ep);
    let _ = ipc::cap_close(wifi_card_ep);
    // Later starts of the PS/2 driver are normal ones.
    services[1].args[0] = 0;
    println!("init: all services running");
    if health_test {
        // A program that leaks memory, for the health monitor to find.
        match process::spawn("leak", &[], [0; 4]) {
            Ok(p) => println!("init: started leak (pid {})", process::pid(p)),
            Err(e) => println!("init: cannot start leak: error {e}"),
        }
    }
    if vm_net_test {
        // vm1 and vm2 on the external switch; vm3 and vm4 on the NAT
        // switch, pinging the network above and each other; vm5 alone on
        // the internal switch, which reaches neither.
        const OUTSIDE: u64 = 0x0a00_0202; // 10.0.2.2
        const NAT_VM3: u64 = 0xc0a8_8967; // 192.168.137.103
        const NAT_VM4: u64 = 0xc0a8_8968; // 192.168.137.104
        start_test_vms(
            HYPERVISOR,
            vfs_ep,
            netd_ep,
            &[
                [1, 0, 0, 0],
                [2, 0, 0, 0],
                [3, 0, 2, OUTSIDE | NAT_VM4 << 32],
                [4, 0, 2, OUTSIDE | NAT_VM3 << 32],
                [5, 0, 1, OUTSIDE | NAT_VM3 << 32],
            ],
        );
    }
    if vmmd_test {
        let grants = [Grant::only(vmmd_ep, rights::SEND), Grant::only(vfs_ep, rights::SEND)];
        match process::spawn("vms-check", &grants, [0; 4]) {
            Ok(_) => println!("init: started vms-check"),
            Err(e) => println!("init: cannot start vms-check: error {e}"),
        }
    }
    if vm_linux_test {
        // One Linux guest from /disk/vms/linux (V3), on the NAT switch
        // (V4).
        start_test_vms(HYPERVISOR, vfs_ep, netd_ep, &[[1, 1, 2, 0]]);
    }
    if text_mode {
        // Give the drivers time to find their devices and the network.
        libfoddi::syscall::sleep_ms(10_000);
        println!("init: text mode: this is the hardware report, the desktop is not started.");
        println!("init:   devmgr lists the disk, network and USB controllers and their drivers;");
        println!("init:   ahci or virtio-blk show the disk, e1000 or virtio-net the network card,");
        println!("init:   netd the address the network gave this computer.");
        println!("init: take a photo of this screen, then switch off with the power button.");
    }

    // Exits, the power button and requests from `updated` all arrive on
    // the supervisor endpoint.
    if let Err(e) = ipc::notify_bind(supervisor_ep, events) {
        println!("init: cannot bind the service events: error {e}");
        return 1;
    }
    let mut msg = ipc::Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(supervisor_ep, &mut msg) else { return 1 };
        if msg.label != ipc::NOTIFICATION {
            let mut reply = ipc::Message::new(0);
            let result = match msg.label {
                // Only `updated` may ask.
                _ if badge != UPDATED_BADGE => {
                    if msg.cap != ipc::NO_CAP {
                        let _ = ipc::cap_close(msg.cap as Handle);
                    }
                    Err(EINVAL)
                }
                supervisor::RESTART_SERVICE => restart_request(&mut services, events, &msg),
                _ => Err(EINVAL),
            };
            match result {
                Ok(pid) => reply.data[0] = pid,
                Err(e) => reply.label = e as u64,
            }
            let _ = ipc::reply(token, &reply);
            continue;
        }
        let bits = msg.data[0];
        if bits & POWER_BUTTON != 0 {
            println!("init: power button pressed, shutting down");
            let e = system::power_off(SYSTEM);
            println!("init: cannot shut down: error {e}");
        }
        for (i, s) in services.iter_mut().enumerate() {
            if bits & service_bit(i) == 0 {
                continue;
            }
            // Services can share a bit (there are more of them than bits),
            // and a bit can come late for a process that was already
            // replaced: only an ended process counts.
            let Some(code) = s.process.and_then(process::exit_code) else { continue };
            let Some(p) = s.process.take() else { continue };
            let pid = process::pid(p);
            let _ = ipc::cap_close(p);
            if !s.keep_alive {
                println!("init: {} (pid {pid}) finished with code {code}", s.name);
                continue;
            }
            println!("init: {} (pid {pid}) exited with code {code}", s.name);
            if s.name == "shell" {
                // The shell had the power button; take it back until the
                // new shell binds it again.
                bind_power_button(events);
            }
            if libfoddi::syscall::uptime_ms().saturating_sub(s.started) >= STABLE_MS {
                s.restarts = 0;
            }
            if s.restarts >= MAX_RESTARTS {
                println!("init: {} failed too often, giving up", s.name);
                continue;
            }
            s.restarts += 1;
            if s.start(events, service_bit(i)) {
                println!("init: restarted {} (pid {})", s.name, process::pid(s.process.unwrap()));
            }
        }
    }
}

/// Notification bit of service `i` when it ends: bits 0 to 61, shared
/// when there are more services than that (62 is the power button, 63
/// would read as an error from `notify_wait`).
fn service_bit(i: usize) -> u64 {
    1 << (i % 62)
}

/// Handles `supervisor::RESTART_SERVICE`: returns the new process id.
fn restart_request(
    services: &mut [Service],
    events: Handle,
    msg: &ipc::Message,
) -> Result<u64, i64> {
    let image = msg.cap;
    let mut buf = [0u8; 16];
    let name = supervisor::name_from_words([msg.data[0], msg.data[1]], &mut buf);
    let found = services
        .iter_mut()
        .enumerate()
        .find(|(_, s)| s.name == name && s.keep_alive && s.process.is_some());
    let result = match found {
        _ if image == ipc::NO_CAP || msg.data[2] == 0 => Err(EINVAL),
        _ if !supervisor::RESTARTABLE.contains(&name) => Err(EINVAL),
        None => Err(ENOENT),
        Some((i, s)) => restart_from_image(s, events, service_bit(i), image as Handle, msg.data[2]),
    };
    if result.is_err() && image != ipc::NO_CAP {
        // Kept only when the new image runs.
        let _ = ipc::cap_close(image as Handle);
    }
    match result {
        Ok(pid) => println!("init: restarted {name} from its update (pid {pid})"),
        Err(e) => println!("init: cannot restart {name} from its update: error {e}"),
    }
    result
}

/// Ends `s` and starts it again from `image`; when the new image does not
/// keep running, starts the previous one again and returns `EIO`.
fn restart_from_image(
    s: &mut Service,
    events: Handle,
    bit: u64,
    image: Handle,
    len: u64,
) -> Result<u64, i64> {
    let Some(old) = s.process.take() else { return Err(ENOENT) };
    if let Err(e) = process::terminate(old, 0) {
        s.process = Some(old);
        return Err(e);
    }
    // It ends at once; wait for that so two copies never serve together.
    for _ in 0..200 {
        if process::exit_code(old).is_some() {
            break;
        }
        libfoddi::syscall::sleep_ms(5);
    }
    let _ = ipc::cap_close(old);
    let previous = s.image.replace((image, len));
    if s.start(events, bit) {
        // A new image that does not start properly ends within moments.
        libfoddi::syscall::sleep_ms(500);
        if let Some(p) = s.process
            && process::exit_code(p).is_none()
        {
            if let Some((h, _)) = previous {
                let _ = ipc::cap_close(h);
            }
            return Ok(process::pid(p));
        }
        if let Some(p) = s.process.take() {
            let _ = ipc::cap_close(p);
        }
    }
    // Back to the image it ran before; the caller closes the new one.
    s.image = previous;
    if s.start(events, bit) {
        println!("init: {} runs its previous image again", s.name);
    }
    Err(EIO)
}

/// Notification bit of a power button press (the services use the low
/// bits; bit 63 would read as an error from `notify_wait`).
const POWER_BUTTON: u64 = 1 << 62;

/// Makes the power button signal init (ADR-0071).
fn bind_power_button(events: Handle) {
    if let Err(e) = system::power_button(SYSTEM, events, POWER_BUTTON) {
        println!("init: cannot watch the power button: error {e}");
    }
}

/// A memory object holding `text`, for programs that take a path. It is
/// mapped at `at` in init to fill it.
/// Starts a monitor for each of `vms`, with its start arguments: machine
/// number, guest (0 the test guest, 1 Linux), switch (0 external, 1
/// internal, 2 NAT) and the test guest's addresses to ping. Each machine
/// gets its own port on netd's virtual switch (ADR-0015).
fn start_test_vms(hypervisor: Handle, vfs: Handle, netd: Handle, vms: &[[u64; 4]]) {
    for &args in vms {
        let vm = args[0];
        let Ok(port) = ipc::cap_mint(netd, rights::SEND | rights::GRANT, 0x100 + vm) else {
            continue;
        };
        let grants = [
            Grant::all(hypervisor),
            Grant::only(vfs, rights::SEND),
            Grant::only(port, rights::SEND),
        ];
        match process::spawn("vmm", &grants, args) {
            Ok(p) => println!("init: started vmm for vm{vm} (pid {})", process::pid(p)),
            Err(e) => println!("init: cannot start vmm: error {e}"),
        }
    }
}

fn text_object(text: &[u8], at: u64) -> Handle {
    let mem = ipc::mem_create(4096).expect("init: memory");
    ipc::mem_map(mem, at).expect("init: map");
    // SAFETY: the page was just mapped writable at `at` and is unused.
    unsafe { core::ptr::copy_nonoverlapping(text.as_ptr(), at as *mut u8, text.len()) };
    mem
}
