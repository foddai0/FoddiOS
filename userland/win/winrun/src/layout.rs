//! Where winrun puts things in its address space.
//!
//! winrun itself is a normal FoddiOS program linked at 0x400000 with its
//! stack just below 0x7fff_ffff_0000. The Windows program's image goes to
//! its preferred base or, when it can be relocated, to a random address in
//! the 4–5 GiB range (below 2 GiB for images that are not large address
//! aware). Everything else lives high up, out of the way.

/// Shared buffer of the filesystem connection.
pub const FS_BUFFER: u64 = 0x7e00_0000_0000;
/// The heap (Rust allocations and the Win32 heap functions).
pub const HEAP_BASE: u64 = 0x7d00_0000_0000;
pub const HEAP_LIMIT: u64 = 0x7d10_0000_0000;
/// Address ranges handed out by `VirtualAlloc`.
pub const VIRTUAL_BASE: u64 = 0x7c00_0000_0000;
pub const VIRTUAL_LIMIT: u64 = 0x7c40_0000_0000;
/// Views of file mappings (`mapping.rs`).
pub const VIEWS: u64 = 0x7c80_0000_0000;
pub const VIEWS_LIMIT: u64 = 0x7cc0_0000_0000;
/// Small code stubs (one per import FoddiOS does not provide), executable.
pub const STUBS: u64 = 0x7b00_0000_0000;
/// The same stubs, writable, to fill them in.
pub const STUBS_WRITABLE: u64 = 0x7b10_0000_0000;
/// The image, writable, while it is being loaded (sections are mapped
/// twice: here and at the image base with their own protection).
pub const IMAGE_WRITABLE: u64 = 0x7a00_0000_0000;
/// Thunks in front of the functions winrun provides (see `threads`),
/// executable, and the same memory writable.
pub const THUNKS: u64 = 0x7b20_0000_0000;
pub const THUNKS_WRITABLE: u64 = 0x7b30_0000_0000;
/// Slots for the threads a program creates: each holds the thread's stack
/// (at the start of the slot) and its TEB.
pub const THREADS: u64 = 0x7e80_0000_0000;
pub const THREAD_SLOT: u64 = 0x400_0000;
pub const THREAD_TEB: u64 = 0x200_0000;
pub const THREAD_SLOTS: u64 = 250;
/// Granularity of `VirtualAlloc` and of thread stacks.
pub const GRANULE: u64 = 0x1_0000;
/// Where `CreateProcess` writes the launch block of a new process.
pub const LAUNCH_BUFFER: u64 = 0x7e20_0000_0000;
/// Shared buffer of the connection to `winobj` (`named`).
pub const NAMED_BUFFER: u64 = 0x7e40_0000_0000;
/// One page for a path sent to the shell (ShellExecute).
pub const SHELL_BUFFER: u64 = 0x7e50_0000_0000;
/// The buffer shared with netd (Windows Sockets), `libfoddi::net::BUF_SIZE` bytes.
pub const NET_BUFFER: u64 = 0x7e60_0000_0000;
/// The buffer shared with audiod (winmm, WASAPI).
pub const AUDIO_BUFFER: u64 = 0x7e70_0000_0000;
/// Mappings of pipes (`pipe`), 64 KiB each.
pub const PIPES: u64 = 0x7e30_0000_0000;
pub const PIPE_SLOTS: u64 = 1024;
/// Thread environment block and process environment block.
pub const TEB: u64 = 0x7f00_0000_0000;
pub const TEB_SIZE: u64 = 0x2000;
pub const PEB: u64 = 0x7f00_0001_0000;
/// The Windows program's stack ends here.
pub const STACK_TOP: u64 = 0x7ff0_0000_0000;
/// Range for relocatable images that are large address aware.
pub const IMAGE_HIGH: u64 = 0x1_4000_0000;
/// Range for relocatable images that need addresses below 2 GiB.
pub const IMAGE_LOW: u64 = 0x1000_0000;
/// Number of 64 KiB slots a random image base is chosen from.
pub const IMAGE_SLOTS: u64 = 0x1000;

pub const PAGE: u64 = 0x1000;

pub const fn page_up(n: u64) -> u64 {
    (n + PAGE - 1) & !(PAGE - 1)
}
