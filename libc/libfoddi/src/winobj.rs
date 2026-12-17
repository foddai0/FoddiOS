//! The protocol of `winobj`, the named objects of the Windows subsystem
//! (see `docs/abi/winobj.md`): events, mutexes, semaphores and file
//! mappings that every winrun process can find by name.
//!
//! winrun finds the server through vfs (`VFS_LOOKUP` of [`SERVICE`]), which
//! gives each process a capability with a badge of its own, then attaches
//! a buffer (`ATTACH`, as filesystem clients do) for names and lists of
//! objects. Replies carry `-errno` in the label on failure.

/// The name vfs knows the server by. It is not listed as a mount.
pub const SERVICE: &str = "winobj";

/// `cap`: a memory object of at least [`BUF_SIZE`] bytes to share.
pub const ATTACH: u64 = 1;
/// Creates the object named by the buffer (`data[1]` bytes of UTF-8) or
/// opens it when it exists. `data[0]` kind; `data[2..5]` what a new object
/// starts as: an event `manual`, `set`; a mutex its owner thread (0: not
/// owned); a semaphore `count`, `max`; a mapping its size, with `cap` its
/// memory object. Reply: `data[0]` object id, `data[1]` 1 when the object
/// existed, `data[2]` a mapping's size, and `cap` its memory object when it
/// existed. `EBADF` when the name belongs to an object of another kind.
pub const CREATE: u64 = 2;
/// Opens an existing object: `data[0]` kind, `data[1]` name length. Reply
/// as for [`CREATE`] (`data[1]` is 1); `ENOENT` when there is none.
pub const OPEN: u64 = 3;
/// Closes object `data[0]` (one reference of this client).
pub const CLOSE: u64 = 4;
/// Tries to take objects without waiting: `data[0]` thread id, `data[1]`
/// 1 to take all or nothing, `data[2]` count (at most [`MAX_WAIT`]), the
/// ids in the buffer (little-endian u64 each). Reply: `data[0]` the index
/// taken (0 for all), or [`NOT_READY`]; `data[1]` 1 when a mutex was
/// abandoned by its owner.
pub const TRY_WAIT: u64 = 5;
/// Event `data[0]`: `data[1]` 0 reset, 1 set, 2 pulse.
pub const SET_EVENT: u64 = 6;
/// Releases mutex `data[0]` held by thread `data[1]`; `EPERM` otherwise.
pub const RELEASE_MUTEX: u64 = 7;
/// Adds `data[1]` to semaphore `data[0]`. Reply: `data[0]` the count
/// before; `EOVERFLOW` past its maximum.
pub const RELEASE_SEMAPHORE: u64 = 8;
/// Thread `data[0]` of this client ended: the mutexes it holds are
/// abandoned.
pub const THREAD_END: u64 = 9;
/// The client goes away: its references are dropped and the mutexes its
/// threads hold are abandoned.
pub const DETACH: u64 = 10;

pub const KIND_EVENT: u64 = 1;
pub const KIND_MUTEX: u64 = 2;
pub const KIND_SEMAPHORE: u64 = 3;
pub const KIND_MAPPING: u64 = 4;

/// The longest object name, in bytes.
pub const NAME_MAX: usize = 512;
/// The most objects one [`TRY_WAIT`] names (`MAXIMUM_WAIT_OBJECTS`).
pub const MAX_WAIT: usize = 64;
pub const BUF_SIZE: usize = 4096;
/// [`TRY_WAIT`]: nothing could be taken.
pub const NOT_READY: u64 = u64::MAX;
