//! Filesystem and block-device protocols, and a client for them.
//!
//! The pieces (see `docs/abi/fs.md`):
//! - `vfs` keeps the mount table. A client asks it for a mount by name
//!   ("boot", "disk") and gets back a capability to that filesystem server,
//!   badged so the server can tell clients apart.
//! - A filesystem server (`initfs`, `fat`) speaks the FS protocol below.
//! - A block driver (`virtio-blk`) speaks the BLK protocol.
//!
//! Bulk data moves through a shared buffer: each client creates a memory
//! object, maps it, and hands it to the server once with `ATTACH`. Paths
//! and file data are then exchanged through that buffer. A reply's label
//! is 0 on success or a negative error code.

use crate::ipc::{self, Handle, Message, rights};
use crate::syscall::{EINVAL, EIO, ENOENT};

/// Size of the shared buffer between a client and a server.
pub const BUF_SIZE: usize = 64 * 1024;
/// Block size of block devices.
pub const SECTOR: usize = 512;

/// vfs: look up a mount. `data[0..5]` hold the name bytes, `data[5]` its
/// length (≤ 40). The reply carries a capability to the filesystem server.
pub const VFS_LOOKUP: u64 = 1;
/// vfs: add a mount (only from `storaged`): the name as for
/// [`VFS_LOOKUP`], `cap` the filesystem server's endpoint (send + grant).
pub const VFS_MOUNT: u64 = 2;
/// vfs: remove a mount added with [`VFS_MOUNT`] (only from `storaged`).
pub const VFS_UNMOUNT: u64 = 3;
/// vfs: the mount at position `data[0]` (from 0). Reply: its name as for
/// [`VFS_LOOKUP`]; `ENOENT` past the last one.
pub const VFS_LIST: u64 = 4;
/// The badge of `storaged`'s capability to vfs.
pub const VFS_STORAGED_BADGE: u64 = 0x5701;

/// FS: attach the shared buffer (`cap` = memory object).
pub const FS_ATTACH: u64 = 1;
/// FS: open the path held in the buffer (`data[0]` = length). Reply:
/// `data[0]` file id, `data[1]` size in bytes, `data[2]` 1 for a directory.
pub const FS_OPEN: u64 = 2;
/// FS: read (`data[0]` file id, `data[1]` offset, `data[2]` length ≤
/// `BUF_SIZE`) into the buffer. Reply: `data[0]` bytes read (0 at the end).
pub const FS_READ: u64 = 3;
/// FS: directory entry `data[1]` of directory `data[0]`. The name goes to
/// the buffer. Reply: `data[0]` name length, `data[1]` size, `data[2]` 1 for
/// a directory, `data[3]` 0 when there are no more entries.
pub const FS_READDIR: u64 = 4;
/// FS: close file id `data[0]`.
pub const FS_CLOSE: u64 = 5;
/// FS: create the file (`data[1]` = 0) or directory (`data[1]` = 1) whose
/// path is in the buffer (`data[0]` = length) and open it. Fails with
/// `EEXIST` if the name is taken. Reply as for `FS_OPEN`.
pub const FS_CREATE: u64 = 6;
/// FS: write `data[2]` bytes from the buffer to file `data[0]` at offset
/// `data[1]`, which must not be past the end; with [`WRITE_APPEND`] in
/// `data[3]` at the file's current end instead, so that several clients
/// appending to one file never overwrite each other. Reply: `data[0]`
/// bytes written, `data[1]` new size.
pub const FS_WRITE: u64 = 7;
/// `FS_WRITE` flag: write at the end of the file, ignoring `data[1]`.
pub const WRITE_APPEND: u64 = 1;
/// FS: shorten file `data[0]` to `data[1]` bytes.
pub const FS_TRUNCATE: u64 = 8;
/// FS: rename or move. The buffer holds the old path (`data[0]` bytes)
/// followed by the new path (`data[1]` bytes).
pub const FS_RENAME: u64 = 9;
/// FS: remove the file or empty directory whose path is in the buffer
/// (`data[0]` = length).
pub const FS_REMOVE: u64 = 10;
/// FS: size of the file system: replies `data[0]` = total bytes,
/// `data[1]` = free bytes; from `fat`, also `data[2]` = the disk's number
/// on the block driver plus one (0 when unknown) and `data[3]` = the
/// volume's first sector on that disk, and `data[4..6]` the volume label
/// (11 bytes, space padded).
pub const FS_STATFS: u64 = 11;
/// Set in the disk word of a [`FS_STATFS`] reply by servers that never
/// change their volume.
pub const STATFS_READ_ONLY: u64 = 1 << 32;
/// FS: the client is done with the server: its open files are closed and
/// its buffer slot is freed for another client.
pub const FS_DETACH: u64 = 12;
/// FS: claim an open file for Windows sharing modes: `data[0]` file id,
/// `data[1]` what this open does, `data[2]` what it lets other opens do
/// (bits [`SHARE_READ`], [`SHARE_WRITE`], [`SHARE_DELETE`] in both).
/// `EBUSY` when another open of the same file conflicts. Opens that
/// never claim are not checked. Servers without it answer `EINVAL`.
pub const FS_SHARE: u64 = 16;
/// FS: lock (or unlock) a byte range of an open file: `data[0]` file id,
/// `data[1]` offset, `data[2]` length, `data[3]` flags ([`LOCK_EXCLUSIVE`],
/// [`LOCK_UNLOCK`]). `EAGAIN` when another open holds a conflicting lock;
/// unlocking a range that is not locked answers `ENOENT`. While a range is
/// locked, `READ` and `WRITE` of other opens over it answer `EAGAIN`
/// (an exclusive lock stops both, a shared lock stops writes).
pub const FS_LOCK: u64 = 17;
pub const SHARE_READ: u64 = 1;
pub const SHARE_WRITE: u64 = 2;
pub const SHARE_DELETE: u64 = 4;
pub const LOCK_EXCLUSIVE: u64 = 1;
pub const LOCK_UNLOCK: u64 = 2;

/// FS: tells the disk that the free space holds no data (TRIM, ADR-0048).
/// Reply: `data[0]` sectors trimmed. `EINVAL` when the disk cannot trim.
pub const FS_TRIM: u64 = 13;
/// FS: fragmentation analysis. Reply: see [`Fragmentation::decode`].
pub const FS_FRAGMENTATION: u64 = 14;
/// FS: moves up to `data[0]` fragmented files (0: a default) into one run
/// of clusters each. Reply: `data[0]` files moved, `data[1]` fragmented
/// files left, `data[2]` files that found no free run big enough.
pub const FS_DEFRAG: u64 = 15;

/// FS: makes every change so far permanent (ADR-0091). Reply once it
/// survives a power cut; `EIO` when earlier changes were lost to a disk
/// error. Servers that write through answer `EINVAL`.
pub const FS_SYNC: u64 = 18;
/// FS: owner, group, permission bits, times and access list of the open
/// file `data[0]`. Reply: see [`Attributes::decode`]; the access list is
/// in the buffer, 8 bytes an entry. Only from `foddifs`.
pub const FS_ATTRIBUTES: u64 = 19;
/// FS: sets some of them: `data[0]` file id | what to set << 32
/// ([`SET_MODE`], ...), the rest as [`Attributes::encode`] writes them.
pub const FS_SET_ATTRIBUTES: u64 = 20;
/// FS: snapshots (ADR-0091): `data[0]` what to do. [`SNAP_LIST`]: the one
/// at position `data[1]`: its name in the buffer, reply `data[0]` the
/// name's length, `data[1]` when it was made (milliseconds since 1970);
/// `ENOENT` past the last. [`SNAP_CREATE`], [`SNAP_DELETE`],
/// [`SNAP_RESTORE`]: the name in the buffer, `data[1]` its length. The
/// contents are under `.snapshots/<name>`, read only.
pub const FS_SNAPSHOT: u64 = 21;
pub const SNAP_LIST: u64 = 0;
pub const SNAP_CREATE: u64 = 1;
pub const SNAP_DELETE: u64 = 2;
/// Brings the whole volume back; every open file is closed.
pub const SNAP_RESTORE: u64 = 3;
/// FS: checks the whole volume, file contents included, without changing
/// it. Reply: `data[0]` problems found (logged by the server), `data[1]`
/// files, `data[2]` directories, `data[3]` blocks in use, `data[4]` blocks
/// lost.
pub const FS_CHECK: u64 = 22;
/// FS: says for whom the client asks from now on, until it says otherwise:
/// `data[0]` the user's number, `data[1]` 1, `data[2]` how many groups they
/// are in, whose numbers (4 bytes each) are in the buffer. `data[1]` 0: for
/// itself again, as a client starts, with no limits. File servers say so
/// before they do what somebody on the network wants. What the user may not
/// do answers `EACCES`; a file stays open with the rights it was opened
/// with. Servers without permissions answer `EINVAL` and refuse nothing.
pub const FS_IDENTITY: u64 = 23;
/// FS, `/disk` only: the key of the encrypted files, from `authd` after the
/// sign-in (badge [`KEYS_BADGE`]; `EPERM` from anyone else). `data[0]` 1:
/// the files under `Users/` are to be encrypted, 0: they are to be changed
/// back; `data[1..5]` the key, little endian. It needs no `FS_ATTACH`.
/// Until then an encrypted file answers `EACCES` when it is opened.
pub const FS_ENCRYPT: u64 = 24;
/// FS: how far that is. Reply: `data[0]` bit 0 on, bit 1 the files can be
/// opened; `data[1]` files changed since the choice or the start; `data[2]`
/// files left out (no room for a second copy, or an error); `data[3]` 1
/// while there are more to change.
pub const FS_ENCRYPTION: u64 = 25;
/// FS, `/disk` only, from `authd` like [`FS_ENCRYPT`]: whether any file on
/// the volume is encrypted. Reply: `data[0]` 1 or 0. It looks at every
/// folder, so it is only asked before a first key is made.
pub const FS_ANY_ENCRYPTED: u64 = 26;
/// `authd`'s badge on the server of `/disk`; `vfs` counts its own from 1.
pub const KEYS_BADGE: u64 = 1 << 63;
/// Groups of a user at most ([`FS_IDENTITY`]).
pub const MAX_USER_GROUPS: usize = 16;

pub const SET_MODE: u64 = 1;
pub const SET_OWNER: u64 = 2;
pub const SET_GROUP: u64 = 4;
pub const SET_MODIFIED: u64 = 8;
pub const SET_ACCESS: u64 = 16;
/// Entries of an access list at most.
pub const MAX_ACCESS: usize = 32;

/// The answer to [`FS_ENCRYPTION`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Encryption {
    pub on: bool,
    /// Files changed since the choice or the start, and those left out.
    pub done: u64,
    pub left_out: u64,
    /// There are more to change.
    pub working: bool,
}

/// One entry of a file's access list: a user's or a group's rights.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Access {
    pub group: bool,
    pub id: u32,
    /// 4 read, 2 write, 1 run or enter.
    pub rights: u8,
}

impl Access {
    pub fn to_bytes(self) -> [u8; 8] {
        let id = self.id.to_le_bytes();
        [self.group as u8, self.rights, 0, 0, id[0], id[1], id[2], id[3]]
    }

    pub fn from_bytes(b: &[u8]) -> Access {
        let id = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
        Access { group: b[0] != 0, rights: b[1] & 7, id }
    }
}

/// Somebody file servers act for: their number and their groups' numbers
/// (`FoddiOS/accounts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActingFor {
    pub user: u32,
    groups: [u32; MAX_USER_GROUPS],
    count: usize,
}

impl ActingFor {
    /// Groups after the first [`MAX_USER_GROUPS`] are left out.
    pub fn new(user: u32, groups: &[u32]) -> ActingFor {
        let count = groups.len().min(MAX_USER_GROUPS);
        let mut i = ActingFor { user, groups: [0; MAX_USER_GROUPS], count };
        i.groups[..count].copy_from_slice(&groups[..count]);
        i
    }

    pub fn groups(&self) -> &[u32] {
        &self.groups[..self.count]
    }

    /// The server's side: who the request `msg` with buffer `buf` names.
    pub fn decode(msg: &Message, buf: &[u8]) -> Result<Option<ActingFor>, i64> {
        let (user, count) = (msg.data[0] as u32, msg.data[2] as usize);
        match msg.data[1] {
            0 => return Ok(None),
            1 if count <= MAX_USER_GROUPS => {}
            _ => return Err(EINVAL),
        }
        let mut i = ActingFor { user, groups: [0; MAX_USER_GROUPS], count };
        for (g, b) in i.groups[..count].iter_mut().zip(buf.chunks_exact(4)) {
            *g = u32::from_le_bytes(b.try_into().unwrap());
        }
        Ok(Some(i))
    }
}

/// In [`Attributes::mode`]: the permissions of this file or directory
/// count. Without it, as everything is made, the ones of the directory it
/// is in do (the root of a volume is open to all).
pub const MODE_OWN: u32 = 0o1000;
/// The rights of [`Access::rights`] and [`FileInfo::denied`].
pub const RIGHT_READ: u8 = 4;
pub const RIGHT_WRITE: u8 = 2;
pub const RIGHT_ENTER: u8 = 1;

/// Who a file belongs to and who may do what with it ([`FS_ATTRIBUTES`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attributes {
    /// Nine bits: read, write, run for the owner, the group and others,
    /// and [`MODE_OWN`].
    pub mode: u32,
    pub owner: u32,
    pub group: u32,
    /// Milliseconds since 1970 (UTC).
    pub modified: u64,
    pub created: u64,
    /// Entries in the access list.
    pub access: usize,
}

impl Attributes {
    /// `data[1]` mode, `data[2]` owner | group << 32, `data[3]` modified,
    /// `data[4]` created, `data[5]` entries.
    pub fn encode(&self, msg: &mut Message) {
        msg.data[1..6].copy_from_slice(&[
            self.mode as u64,
            self.owner as u64 | (self.group as u64) << 32,
            self.modified,
            self.created,
            self.access as u64,
        ]);
    }

    pub fn decode(msg: &Message) -> Attributes {
        let d = msg.data;
        Attributes {
            mode: d[1] as u32,
            owner: d[2] as u32,
            group: (d[2] >> 32) as u32,
            modified: d[3],
            created: d[4],
            access: (d[5] as usize).min(MAX_ACCESS),
        }
    }
}

/// The result of [`FS_FRAGMENTATION`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fragmentation {
    /// Files with data (empty files and folders not counted).
    pub files: u64,
    /// Files in more than one run of clusters.
    pub fragmented: u64,
    /// Runs of clusters over all files.
    pub runs: u64,
    /// Clusters of all files, and of the fragmented ones.
    pub clusters: u64,
    pub fragmented_clusters: u64,
    /// Runs of free clusters.
    pub free_runs: u64,
}

impl Fragmentation {
    /// The share of file data in fragmented files, in percent.
    pub fn percent(&self) -> u64 {
        (self.fragmented_clusters * 100).checked_div(self.clusters).unwrap_or(0)
    }

    pub fn encode(&self, msg: &mut Message) {
        msg.data = [
            self.files,
            self.fragmented,
            self.runs,
            self.clusters,
            self.fragmented_clusters,
            self.free_runs,
        ];
    }

    pub fn decode(msg: &Message) -> Fragmentation {
        let d = msg.data;
        Fragmentation {
            files: d[0],
            fragmented: d[1],
            runs: d[2],
            clusters: d[3],
            fragmented_clusters: d[4],
            free_runs: d[5],
        }
    }
}

/// What one [`FS_DEFRAG`] call did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DefragStep {
    pub moved: u64,
    pub left: u64,
    pub no_room: u64,
}

/// Longest name a directory entry reply carries, in bytes.
pub const NAME_MAX: usize = 255;

/// BLK: attach the shared buffer (`cap` = memory object).
pub const BLK_ATTACH: u64 = 1;
/// BLK: the client's disk (the first one until it selects another).
/// Reply: `data[0]` number of sectors, `data[1]` number of disks the
/// driver has, `data[2..6]` the disk's model name (32 bytes, zero padded).
pub const BLK_INFO: u64 = 2;
/// BLK: read `data[1]` sectors from sector `data[0]` into the buffer.
pub const BLK_READ: u64 = 3;
/// BLK: write `data[1]` sectors at sector `data[0]` from the buffer.
pub const BLK_WRITE: u64 = 4;
/// BLK: make disk `data[0]` (from 0) the one this client's later
/// requests use. The client must have attached its buffer.
pub const BLK_SELECT: u64 = 5;
/// BLK: the health of the client's disk, from its self-monitoring
/// (S.M.A.R.T.). Reply: see [`Health::encode`]. Drivers without it
/// answer `EINVAL`.
pub const BLK_HEALTH: u64 = 6;
/// BLK: what the client's disk is (ADR-0048). Reply: see
/// [`Identity::encode`]. Drivers from before it answer `EINVAL`.
pub const BLK_IDENTIFY: u64 = 7;
/// BLK: the `data[1]` sectors from sector `data[0]` hold no data any more
/// (TRIM, deallocate, discard). Disks without it answer `EINVAL`.
pub const BLK_TRIM: u64 = 8;
/// BLK: how much the client's disk has read and written since the driver
/// started (ADR-0072). Reply: see [`IoStats::encode`]. Drivers from before
/// it answer `EINVAL`.
pub const BLK_STATS: u64 = 9;

/// BLK: returns once everything written so far to the client's disk is on
/// the medium, past the disk's own write cache (ADR-0091). Drivers from
/// before it answer `EINVAL`.
pub const BLK_FLUSH: u64 = 10;

/// What kind of medium a disk is ([`BLK_IDENTIFY`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Media {
    #[default]
    Unknown,
    /// A rotating hard disk.
    Hdd,
    /// A SATA solid-state disk.
    Ssd,
    /// An NVMe solid-state disk.
    Nvme,
    /// A disk of a virtual machine (virtio).
    Virtual,
    /// A USB disk.
    Usb,
    /// A mirror of two disks (served by `mirror`).
    Mirror,
}

impl Media {
    pub fn code(self) -> u64 {
        match self {
            Media::Unknown => 0,
            Media::Hdd => 1,
            Media::Ssd => 2,
            Media::Nvme => 3,
            Media::Virtual => 4,
            Media::Usb => 5,
            Media::Mirror => 6,
        }
    }

    pub fn from_code(code: u64) -> Media {
        match code {
            1 => Media::Hdd,
            2 => Media::Ssd,
            3 => Media::Nvme,
            4 => Media::Virtual,
            5 => Media::Usb,
            6 => Media::Mirror,
            _ => Media::Unknown,
        }
    }

    /// Flash media: they get TRIM, never defragmentation.
    pub fn is_flash(self) -> bool {
        matches!(self, Media::Ssd | Media::Nvme)
    }
}

/// The disk supports [`BLK_TRIM`].
pub const FEATURE_TRIM: u64 = 1 << 0;
/// The disk has self-monitoring (S.M.A.R.T. or the NVMe health log).
pub const FEATURE_SMART: u64 = 1 << 1;

/// What a disk is, from its identification data ([`BLK_IDENTIFY`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    pub media: Media,
    /// [`FEATURE_TRIM`], [`FEATURE_SMART`].
    pub features: u64,
    /// Rotation rate in revolutions per minute (0: unknown or not a
    /// rotating disk).
    pub rpm: u16,
    /// Serial number, space or zero padded.
    pub serial: [u8; 20],
    /// Firmware revision.
    pub firmware: [u8; 8],
}

/// Text from identification bytes: printable ASCII, trimmed.
pub fn id_text(raw: &[u8]) -> &str {
    let n = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
    let raw = &raw[..n];
    if !raw.iter().all(|c| (0x20..0x7f).contains(c)) {
        return "";
    }
    core::str::from_utf8(raw).unwrap_or("").trim()
}

impl Identity {
    pub fn serial(&self) -> &str {
        id_text(&self.serial)
    }

    pub fn firmware(&self) -> &str {
        id_text(&self.firmware)
    }

    pub fn trim(&self) -> bool {
        self.features & FEATURE_TRIM != 0
    }

    /// `data[0]`: media code | features << 8 | rpm << 32; `data[1..4]`:
    /// the serial number (20 bytes, zero padded to 24); `data[4]`: the
    /// firmware revision (8 bytes).
    pub fn encode(&self, msg: &mut Message) {
        msg.data[0] =
            self.media.code() | (self.features & 0xff_ffff) << 8 | (self.rpm as u64) << 32;
        let mut serial = [0u8; 24];
        serial[..20].copy_from_slice(&self.serial);
        for (i, w) in msg.data[1..4].iter_mut().enumerate() {
            *w = u64::from_le_bytes(serial[i * 8..i * 8 + 8].try_into().unwrap());
        }
        msg.data[4] = u64::from_le_bytes(self.firmware);
    }

    pub fn decode(msg: &Message) -> Identity {
        let mut serial = [0u8; 24];
        for (i, w) in msg.data[1..4].iter().enumerate() {
            serial[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        Identity {
            media: Media::from_code(msg.data[0] & 0xff),
            features: msg.data[0] >> 8 & 0xff_ffff,
            rpm: (msg.data[0] >> 32) as u16,
            serial: serial[..20].try_into().unwrap(),
            firmware: msg.data[4].to_le_bytes(),
        }
    }
}

/// Asks the block driver behind `block` what the caller's disk is.
pub fn disk_identify(block: Handle) -> Result<Identity, i64> {
    let mut msg = Message::new(BLK_IDENTIFY);
    ipc::call(block, &mut msg)?;
    check(&msg)?;
    Ok(Identity::decode(&msg))
}

/// Tells the block driver behind `block` that `count` sectors from
/// `sector` of the caller's disk are unused.
pub fn disk_trim(block: Handle, sector: u64, count: u64) -> Result<(), i64> {
    let mut msg = Message::new(BLK_TRIM);
    msg.data[0] = sector;
    msg.data[1] = count;
    ipc::call(block, &mut msg)?;
    check(&msg)
}

/// Makes everything written to the caller's disk survive a power cut.
pub fn disk_flush(block: Handle) -> Result<(), i64> {
    let mut msg = Message::new(BLK_FLUSH);
    ipc::call(block, &mut msg)?;
    check(&msg)
}

/// A disk's health as its self-monitoring reports it ([`BLK_HEALTH`]).
/// `None` fields are values the disk does not report.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Health {
    /// The disk has self-monitoring and it is turned on.
    pub monitored: bool,
    /// The disk says an attribute passed its failure threshold.
    pub failing: bool,
    pub temperature: Option<u8>,
    pub power_on_hours: Option<u32>,
    /// Sectors moved to spare areas (attribute 5).
    pub reallocated: Option<u32>,
    /// Sectors waiting to be moved (attribute 197).
    pub pending: Option<u32>,
    /// Share of the rated life used, in percent (NVMe "percentage
    /// used"; may pass 100).
    pub wear: Option<u8>,
    /// Unrecovered data errors the disk counted (NVMe "media errors").
    pub media_errors: Option<u32>,
}

impl Health {
    const NONE: u64 = u64::MAX;

    /// `data[0]`: bit 0 monitored, bit 1 failing; `data[1..5]`:
    /// temperature (°C), power-on hours, reallocated and pending sectors,
    /// `u64::MAX` when unknown.
    pub fn encode(&self, msg: &mut Message) {
        msg.data[0] = self.monitored as u64 | (self.failing as u64) << 1;
        let opt = |v: Option<u32>| v.map_or(Health::NONE, |v| v as u64);
        msg.data[1] = opt(self.temperature.map(|t| t as u32));
        msg.data[2] = opt(self.power_on_hours);
        msg.data[3] = opt(self.reallocated);
        msg.data[4] = opt(self.pending);
        // Bits 0-7 the wear (255 unknown), bits 8-63 the media errors
        // (all ones unknown).
        msg.data[5] = self.wear.map_or(0xff, |w| w.min(254) as u64)
            | self.media_errors.map_or(Health::NONE << 8, |e| (e as u64) << 8);
    }

    pub fn decode(msg: &Message) -> Health {
        let opt = |v: u64| if v == Health::NONE { None } else { Some(v as u32) };
        Health {
            monitored: msg.data[0] & 1 != 0,
            failing: msg.data[0] & 2 != 0,
            temperature: opt(msg.data[1]).map(|t| t.min(255) as u8),
            power_on_hours: opt(msg.data[2]),
            reallocated: opt(msg.data[3]),
            pending: opt(msg.data[4]),
            wear: match msg.data[5] & 0xff {
                0xff => None,
                w => Some(w as u8),
            },
            media_errors: match msg.data[5] >> 8 {
                e if e == Health::NONE >> 8 => None,
                e => Some(e.min(u32::MAX as u64) as u32),
            },
        }
    }

    /// Fills the attribute values from a S.M.A.R.T. READ DATA sector
    /// (ATA8-ACS: 30 entries of 12 bytes from byte 2; id, flags, value,
    /// worst, 6 raw bytes, reserved).
    pub fn read_attributes(&mut self, data: &[u8]) {
        for entry in data.get(2..2 + 30 * 12).unwrap_or(&[]).chunks_exact(12) {
            let raw = |n: usize| entry[5..5 + n].iter().rev().fold(0u64, |a, &b| a << 8 | b as u64);
            match entry[0] {
                5 => self.reallocated = Some(raw(4) as u32),
                9 => self.power_on_hours = Some(raw(4) as u32),
                // 194: temperature; 190: airflow temperature, used when
                // the disk has no 194.
                194 => self.temperature = Some(entry[5]),
                190 if self.temperature.is_none() => self.temperature = Some(entry[5]),
                197 => self.pending = Some(raw(4) as u32),
                _ => {}
            }
        }
    }
}

/// Asks the block driver behind `block` for the health of the caller's
/// disk.
pub fn disk_health(block: Handle) -> Result<Health, i64> {
    let mut msg = Message::new(BLK_HEALTH);
    ipc::call(block, &mut msg)?;
    check(&msg)?;
    Ok(Health::decode(&msg))
}

/// A disk's reads and writes since its driver started ([`BLK_STATS`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IoStats {
    pub reads: u64,
    pub read_bytes: u64,
    pub writes: u64,
    pub written_bytes: u64,
    /// Time spent on requests, in time-stamp counter ticks
    /// (`system::Info::tsc_hz` per second).
    pub busy_ticks: u64,
}

/// Reads the time-stamp counter (user mode may: the kernel leaves CR4.TSD clear).
pub fn tsc() -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: `rdtsc` only reads the counter into EDX:EAX.
    unsafe { core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack)) };
    ((hi as u64) << 32) | lo as u64
}

impl IoStats {
    /// Counts one request of `bytes` that started at `start` (from [`tsc`])
    /// and ended now.
    pub fn record(&mut self, write: bool, bytes: usize, start: u64) {
        let bytes = bytes as u64;
        if write {
            self.writes += 1;
            self.written_bytes += bytes;
        } else {
            self.reads += 1;
            self.read_bytes += bytes;
        }
        self.busy_ticks += tsc().wrapping_sub(start);
    }

    /// `data[0]` reads, `data[1]` bytes read, `data[2]` writes, `data[3]`
    /// bytes written, `data[4]` busy time in time-stamp counter ticks.
    pub fn encode(&self, msg: &mut Message) {
        msg.data[..5].copy_from_slice(&[
            self.reads,
            self.read_bytes,
            self.writes,
            self.written_bytes,
            self.busy_ticks,
        ]);
    }

    pub fn decode(msg: &Message) -> IoStats {
        let d = msg.data;
        IoStats {
            reads: d[0],
            read_bytes: d[1],
            writes: d[2],
            written_bytes: d[3],
            busy_ticks: d[4],
        }
    }
}

/// Reads the I/O counters of the disk `block` has selected.
pub fn disk_stats(block: Handle) -> Result<IoStats, i64> {
    let mut msg = Message::new(BLK_STATS);
    ipc::call(block, &mut msg)?;
    check(&msg)?;
    Ok(IoStats::decode(&msg))
}

/// What a block driver says about a disk ([`BLK_INFO`]).
#[derive(Clone, Copy)]
pub struct DiskInfo {
    pub sectors: u64,
    /// How many disks the driver has.
    pub disks: usize,
    model: [u8; 32],
}

impl DiskInfo {
    pub fn new(sectors: u64, disks: usize, model: &[u8]) -> DiskInfo {
        let mut m = [0u8; 32];
        let n = model.len().min(32);
        m[..n].copy_from_slice(&model[..n]);
        DiskInfo { sectors, disks, model: m }
    }

    /// The model name; empty when the driver knows none.
    pub fn model(&self) -> &str {
        let n = self.model.iter().position(|&c| c == 0).unwrap_or(32);
        core::str::from_utf8(&self.model[..n]).unwrap_or("").trim()
    }

    pub fn encode(&self, msg: &mut Message) {
        msg.data[0] = self.sectors;
        msg.data[1] = self.disks as u64;
        for (i, w) in msg.data[2..6].iter_mut().enumerate() {
            *w = u64::from_le_bytes(self.model[i * 8..i * 8 + 8].try_into().unwrap());
        }
    }

    pub fn decode(msg: &Message) -> DiskInfo {
        let mut model = [0u8; 32];
        for (i, w) in msg.data[2..6].iter().enumerate() {
            model[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        // Drivers from before BLK_SELECT answer with the size only.
        DiskInfo { sectors: msg.data[0], disks: (msg.data[1] as usize).max(1), model }
    }
}

/// Asks the block driver behind `block` about the caller's disk.
pub fn disk_info(block: Handle) -> Result<DiskInfo, i64> {
    let mut msg = Message::new(BLK_INFO);
    ipc::call(block, &mut msg)?;
    check(&msg)?;
    Ok(DiskInfo::decode(&msg))
}

/// Makes disk `index` the caller's disk on the block driver.
pub fn disk_select(block: Handle, index: usize) -> Result<(), i64> {
    let mut msg = Message::new(BLK_SELECT);
    msg.data[0] = index as u64;
    ipc::call(block, &mut msg)?;
    check(&msg)
}

/// Packs a short name into message words (for `VFS_LOOKUP`).
pub fn pack_name(name: &str, msg: &mut Message) -> Result<(), i64> {
    let bytes = name.as_bytes();
    if bytes.len() > 40 {
        return Err(EINVAL);
    }
    let mut raw = [0u8; 40];
    raw[..bytes.len()].copy_from_slice(bytes);
    for (i, chunk) in raw.chunks_exact(8).enumerate() {
        msg.data[i] = u64::from_le_bytes(chunk.try_into().unwrap());
    }
    msg.data[5] = bytes.len() as u64;
    Ok(())
}

/// Unpacks a name packed by [`pack_name`] into `out`; returns its length.
pub fn unpack_name(msg: &Message, out: &mut [u8; 40]) -> Option<usize> {
    let len = msg.data[5] as usize;
    if len > 40 {
        return None;
    }
    for i in 0..5 {
        out[i * 8..i * 8 + 8].copy_from_slice(&msg.data[i].to_le_bytes());
    }
    Some(len)
}

/// The mounts vfs knows, in order (`VFS_LIST`): calls `f` with each name.
pub fn list_mounts(vfs: Handle, mut f: impl FnMut(&str)) -> Result<(), i64> {
    for index in 0..64 {
        let mut msg = Message::new(VFS_LIST);
        msg.data[0] = index;
        ipc::call(vfs, &mut msg)?;
        if msg.label as i64 == ENOENT {
            break;
        }
        check(&msg)?;
        let mut raw = [0u8; 40];
        let Some(len) = unpack_name(&msg, &mut raw) else { break };
        f(core::str::from_utf8(&raw[..len]).unwrap_or(""));
    }
    Ok(())
}

/// Turns a reply label into a result.
pub fn check(msg: &Message) -> Result<(), i64> {
    let code = msg.label as i64;
    if code < 0 { Err(code) } else { Ok(()) }
}

/// Information about an open file.
#[derive(Clone, Copy, Debug)]
pub struct FileInfo {
    pub id: u64,
    pub size: u64,
    pub is_dir: bool,
    /// Last change as a FAT date and time (date in the high 16 bits);
    /// 0 when the filesystem does not record it.
    pub modified: u32,
    /// What the user the client acts for ([`Mount::act_as`]) may not do
    /// with it: [`RIGHT_READ`], [`RIGHT_WRITE`], [`RIGHT_ENTER`].
    pub denied: u8,
}

/// One directory entry. The name is in the client's buffer copy.
#[derive(Clone, Copy, Debug)]
pub struct DirEntry {
    pub name: [u8; NAME_MAX],
    pub name_len: usize,
    pub size: u64,
    pub is_dir: bool,
    /// See [`FileInfo::modified`].
    pub modified: u32,
}

impl DirEntry {
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("?")
    }
}

/// A connection to one mounted filesystem.
pub struct Mount {
    server: Handle,
    buf: &'static mut [u8],
    /// Whom the server knows this client acts for.
    acting: Option<ActingFor>,
}

impl Mount {
    /// Looks up `name` in vfs and connects to its server, using a buffer
    /// mapped at `buf_addr` (page aligned, `BUF_SIZE` bytes free).
    pub fn connect(vfs: Handle, name: &str, buf_addr: u64) -> Result<Mount, i64> {
        let mut msg = Message::new(VFS_LOOKUP);
        pack_name(name, &mut msg)?;
        ipc::call(vfs, &mut msg)?;
        check(&msg)?;
        let server = msg.cap as Handle;
        Mount::attach(server, buf_addr).inspect_err(|_| {
            let _ = ipc::cap_close(server);
        })
    }

    /// Connects to a filesystem server directly (a capability with a
    /// badge of its own), with a buffer mapped at `buf_addr`.
    pub fn attach(server: Handle, buf_addr: u64) -> Result<Mount, i64> {
        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        if let Err(e) = ipc::mem_map(mem, buf_addr) {
            let _ = ipc::cap_close(mem);
            return Err(e);
        }
        let mut msg = Message::new(FS_ATTACH);
        msg.cap = mem as u64;
        // A server that serves as many clients as it can refuses: undo the
        // mapping so the caller may try again later at the same address.
        if let Err(e) = ipc::call(server, &mut msg).and_then(|_| check(&msg)) {
            let _ = ipc::mem_unmap(buf_addr);
            let _ = ipc::cap_close(mem);
            return Err(e);
        }
        // SAFETY: the object was just mapped there, writable, BUF_SIZE bytes,
        // and nothing else in this process uses that range.
        let buf = unsafe { core::slice::from_raw_parts_mut(buf_addr as *mut u8, BUF_SIZE) };
        Ok(Mount { server, buf, acting: None })
    }

    /// Copies a path into the shared buffer at `at`; returns its length.
    fn put(&mut self, at: usize, path: &str) -> Result<u64, i64> {
        let path = path.as_bytes();
        let end = at.checked_add(path.len()).ok_or(EINVAL)?;
        if end > self.buf.len() {
            return Err(EINVAL);
        }
        self.buf[at..end].copy_from_slice(path);
        Ok(path.len() as u64)
    }

    /// Sends a request whose reply describes an opened file.
    fn call_open(&mut self, mut msg: Message) -> Result<FileInfo, i64> {
        ipc::call(self.server, &mut msg)?;
        check(&msg)?;
        Ok(FileInfo {
            id: msg.data[0],
            size: msg.data[1],
            is_dir: msg.data[2] != 0,
            modified: msg.data[3] as u32,
            denied: msg.data[4] as u8,
        })
    }

    /// From now on asks for `who`, whose permissions then count
    /// ([`FS_IDENTITY`]); `None`: for this program itself, without limits.
    /// Nothing may be done for them if this fails.
    pub fn act_as(&mut self, who: Option<ActingFor>) -> Result<(), i64> {
        if self.acting == who {
            return Ok(());
        }
        let mut msg = Message::new(FS_IDENTITY);
        if let Some(who) = &who {
            for (g, b) in who.groups().iter().zip(self.buf.chunks_exact_mut(4)) {
                b.copy_from_slice(&g.to_le_bytes());
            }
            msg.data[..3].copy_from_slice(&[who.user as u64, 1, who.count as u64]);
        }
        match self.call_plain(msg) {
            // No permissions there.
            Ok(_) | Err(EINVAL) => {
                self.acting = who;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// Sends a request that only reports success or failure.
    fn call_plain(&mut self, mut msg: Message) -> Result<Message, i64> {
        ipc::call(self.server, &mut msg)?;
        check(&msg)?;
        Ok(msg)
    }

    /// Opens a path relative to the mount ("" or "/" is the root directory).
    pub fn open(&mut self, path: &str) -> Result<FileInfo, i64> {
        let mut msg = Message::new(FS_OPEN);
        msg.data[0] = self.put(0, path)?;
        self.call_open(msg)
    }

    /// Creates and opens a new file or directory.
    pub fn create(&mut self, path: &str, is_dir: bool) -> Result<FileInfo, i64> {
        let mut msg = Message::new(FS_CREATE);
        msg.data[0] = self.put(0, path)?;
        msg.data[1] = is_dir as u64;
        self.call_open(msg)
    }

    /// Writes `data` at `offset` (at most the file's size). Returns the
    /// number of bytes written and updates `file.size`.
    pub fn write(&mut self, file: &mut FileInfo, offset: u64, data: &[u8]) -> Result<usize, i64> {
        let len = data.len().min(self.buf.len());
        self.buf[..len].copy_from_slice(&data[..len]);
        let mut msg = Message::new(FS_WRITE);
        msg.data[0] = file.id;
        msg.data[1] = offset;
        msg.data[2] = len as u64;
        let reply = self.call_plain(msg)?;
        file.size = reply.data[1];
        Ok(reply.data[0] as usize)
    }

    /// Writes all of `data` at the file's current end, which may have
    /// moved since `file` was opened (another client wrote to it).
    pub fn append(&mut self, file: &mut FileInfo, data: &[u8]) -> Result<(), i64> {
        let mut done = 0;
        while done < data.len() {
            let len = (data.len() - done).min(self.buf.len());
            self.buf[..len].copy_from_slice(&data[done..done + len]);
            let mut msg = Message::new(FS_WRITE);
            msg.data[0] = file.id;
            msg.data[2] = len as u64;
            msg.data[3] = WRITE_APPEND;
            let reply = self.call_plain(msg)?;
            file.size = reply.data[1];
            if reply.data[0] == 0 {
                return Err(EIO);
            }
            done += reply.data[0] as usize;
        }
        Ok(())
    }

    /// Writes all of `data` at `offset`, in as many requests as needed.
    pub fn write_all(&mut self, file: &mut FileInfo, offset: u64, data: &[u8]) -> Result<(), i64> {
        let mut done = 0;
        while done < data.len() {
            let n = self.write(file, offset + done as u64, &data[done..])?;
            if n == 0 {
                return Err(EIO);
            }
            done += n;
        }
        Ok(())
    }

    /// Shortens a file to `size` bytes.
    pub fn truncate(&mut self, file: &mut FileInfo, size: u64) -> Result<(), i64> {
        let mut msg = Message::new(FS_TRUNCATE);
        msg.data[0] = file.id;
        msg.data[1] = size;
        self.call_plain(msg)?;
        file.size = size;
        Ok(())
    }

    /// Claims `file` for sharing modes (see [`FS_SHARE`]).
    pub fn share(&mut self, file: &FileInfo, access: u64, share: u64) -> Result<(), i64> {
        let mut msg = Message::new(FS_SHARE);
        msg.data[0] = file.id;
        msg.data[1] = access;
        msg.data[2] = share;
        self.call_plain(msg).map(|_| ())
    }

    /// Locks or unlocks a byte range (see [`FS_LOCK`]).
    pub fn lock(&mut self, file: &FileInfo, offset: u64, len: u64, flags: u64) -> Result<(), i64> {
        let mut msg = Message::new(FS_LOCK);
        msg.data[0] = file.id;
        msg.data[1] = offset;
        msg.data[2] = len;
        msg.data[3] = flags;
        self.call_plain(msg).map(|_| ())
    }

    /// Renames or moves a file or directory.
    pub fn rename(&mut self, old: &str, new: &str) -> Result<(), i64> {
        let mut msg = Message::new(FS_RENAME);
        msg.data[0] = self.put(0, old)?;
        msg.data[1] = self.put(old.len(), new)?;
        self.call_plain(msg).map(|_| ())
    }

    /// Removes a file or an empty directory.
    pub fn remove(&mut self, path: &str) -> Result<(), i64> {
        let mut msg = Message::new(FS_REMOVE);
        msg.data[0] = self.put(0, path)?;
        self.call_plain(msg).map(|_| ())
    }

    /// Replaces the whole contents of the file at `path`, creating it if
    /// needed.
    pub fn save(&mut self, path: &str, data: &[u8]) -> Result<(), i64> {
        let mut file = match self.open(path) {
            Ok(f) => f,
            Err(ENOENT) => self.create(path, false)?,
            Err(e) => return Err(e),
        };
        let result = self.truncate(&mut file, 0).and_then(|_| self.write_all(&mut file, 0, data));
        self.close(file);
        result
    }

    /// Reads the whole file at `path` into `out`, up to its size. Returns
    /// the number of bytes read; a file larger than `out` is cut short.
    pub fn read_file(&mut self, path: &str, out: &mut [u8]) -> Result<usize, i64> {
        let file = self.open(path)?;
        let want = (file.size as usize).min(out.len());
        let mut n = 0;
        let mut result = Ok(());
        while n < want {
            match self.read(&file, n as u64, &mut out[n..want]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        self.close(file);
        result.map(|_| n)
    }

    /// Reads from `offset` into `out`. Returns the number of bytes read.
    pub fn read(&mut self, file: &FileInfo, offset: u64, out: &mut [u8]) -> Result<usize, i64> {
        let len = out.len().min(self.buf.len());
        let mut msg = Message::new(FS_READ);
        msg.data[0] = file.id;
        msg.data[1] = offset;
        msg.data[2] = len as u64;
        ipc::call(self.server, &mut msg)?;
        check(&msg)?;
        let n = msg.data[0] as usize;
        if n > len {
            return Err(EIO);
        }
        out[..n].copy_from_slice(&self.buf[..n]);
        Ok(n)
    }

    /// Entry `index` of a directory, or `None` past the last one.
    pub fn read_dir(&mut self, dir: &FileInfo, index: u64) -> Result<Option<DirEntry>, i64> {
        let mut msg = Message::new(FS_READDIR);
        msg.data[0] = dir.id;
        msg.data[1] = index;
        ipc::call(self.server, &mut msg)?;
        check(&msg)?;
        if msg.data[3] == 0 {
            return Ok(None);
        }
        let mut entry = DirEntry {
            name: [0; NAME_MAX],
            name_len: (msg.data[0] as usize).min(NAME_MAX),
            size: msg.data[1],
            is_dir: msg.data[2] != 0,
            modified: msg.data[4] as u32,
        };
        entry.name[..entry.name_len].copy_from_slice(&self.buf[..entry.name_len]);
        Ok(Some(entry))
    }

    /// The file system's size and free space in bytes: (total, free).
    pub fn statfs(&mut self) -> Result<(u64, u64), i64> {
        let reply = self.call_plain(Message::new(FS_STATFS))?;
        Ok((reply.data[0], reply.data[1]))
    }

    /// How far the encryption of the user's files is ([`FS_ENCRYPTION`]).
    pub fn encryption(&mut self) -> Result<Encryption, i64> {
        let r = self.call_plain(Message::new(FS_ENCRYPTION))?;
        Ok(Encryption {
            on: r.data[0] & 1 != 0,
            done: r.data[1],
            left_out: r.data[2],
            working: r.data[3] == 1,
        })
    }

    /// The volume label (FAT32: up to 11 characters), into `out`; empty
    /// when the volume has none.
    pub fn label<'a>(&mut self, out: &'a mut [u8; 16]) -> Result<&'a str, i64> {
        let reply = self.call_plain(Message::new(FS_STATFS))?;
        out[..8].copy_from_slice(&reply.data[4].to_le_bytes());
        out[8..].copy_from_slice(&reply.data[5].to_le_bytes());
        let end = out.iter().rposition(|&b| b != 0 && b != b' ').map_or(0, |i| i + 1);
        let text = core::str::from_utf8(&out[..end]).unwrap_or("");
        Ok(if text == "NO NAME" { "" } else { text })
    }

    /// Where the volume lies: (disk index on the block driver, first
    /// sector), if the server says.
    pub fn location(&mut self) -> Result<Option<(usize, u64)>, i64> {
        let reply = self.call_plain(Message::new(FS_STATFS))?;
        let disk = reply.data[2] & !STATFS_READ_ONLY;
        Ok(disk.checked_sub(1).map(|d| (d as usize, reply.data[3])))
    }

    /// Whether the server never changes the volume (a Windows disk); so
    /// it is treated when the server does not answer.
    pub fn read_only(&mut self) -> bool {
        self.call_plain(Message::new(FS_STATFS)).map_or(true, |r| r.data[2] & STATFS_READ_ONLY != 0)
    }

    /// Makes every change so far permanent ([`FS_SYNC`]). Servers that
    /// write through have nothing to do.
    pub fn sync(&mut self) -> Result<(), i64> {
        match self.call_plain(Message::new(FS_SYNC)) {
            Err(EINVAL) => Ok(()),
            r => r.map(|_| ()),
        }
    }

    /// The attributes of `file` and its access list, into `list`.
    pub fn attributes(
        &mut self,
        file: &FileInfo,
        list: &mut [Access; MAX_ACCESS],
    ) -> Result<Attributes, i64> {
        let mut msg = Message::new(FS_ATTRIBUTES);
        msg.data[0] = file.id;
        let a = Attributes::decode(&self.call_plain(msg)?);
        for (entry, b) in list[..a.access].iter_mut().zip(self.buf.chunks_exact(8)) {
            *entry = Access::from_bytes(b);
        }
        Ok(a)
    }

    /// Sets the attributes named in `what` ([`SET_MODE`], ...).
    pub fn set_attributes(
        &mut self,
        file: &FileInfo,
        what: u64,
        a: &Attributes,
        list: &[Access],
    ) -> Result<(), i64> {
        if list.len() > MAX_ACCESS {
            return Err(EINVAL);
        }
        for (entry, b) in list.iter().zip(self.buf.chunks_exact_mut(8)) {
            b.copy_from_slice(&entry.to_bytes());
        }
        let mut msg = Message::new(FS_SET_ATTRIBUTES);
        Attributes { access: list.len(), ..*a }.encode(&mut msg);
        msg.data[0] = file.id | what << 32;
        self.call_plain(msg).map(|_| ())
    }

    /// [`SNAP_CREATE`], [`SNAP_DELETE`] or [`SNAP_RESTORE`] of `name`.
    pub fn snapshot(&mut self, action: u64, name: &str) -> Result<(), i64> {
        let mut msg = Message::new(FS_SNAPSHOT);
        msg.data[0] = action;
        msg.data[1] = self.put(0, name)?;
        self.call_plain(msg).map(|_| ())
    }

    /// The snapshot at position `index`: its name into `name`, its length
    /// and when it was made; `None` past the last.
    pub fn snapshot_at(
        &mut self,
        index: usize,
        name: &mut [u8; NAME_MAX],
    ) -> Result<Option<(usize, u64)>, i64> {
        let mut msg = Message::new(FS_SNAPSHOT);
        msg.data[0] = SNAP_LIST;
        msg.data[1] = index as u64;
        let reply = match self.call_plain(msg) {
            Err(ENOENT) => return Ok(None),
            r => r?,
        };
        let n = (reply.data[0] as usize).min(NAME_MAX);
        name[..n].copy_from_slice(&self.buf[..n]);
        Ok(Some((n, reply.data[1])))
    }

    /// Checks the volume ([`FS_CHECK`]): problems, files, directories,
    /// blocks in use, blocks lost.
    pub fn check_volume(&mut self) -> Result<[u64; 5], i64> {
        let r = self.call_plain(Message::new(FS_CHECK))?;
        Ok(r.data[..5].try_into().unwrap())
    }

    /// Trims the free space of the volume ([`FS_TRIM`]); returns the
    /// sectors trimmed.
    pub fn trim(&mut self) -> Result<u64, i64> {
        Ok(self.call_plain(Message::new(FS_TRIM))?.data[0])
    }

    /// Analyses the fragmentation of the volume ([`FS_FRAGMENTATION`]).
    pub fn fragmentation(&mut self) -> Result<Fragmentation, i64> {
        Ok(Fragmentation::decode(&self.call_plain(Message::new(FS_FRAGMENTATION))?))
    }

    /// Defragments up to `files` files ([`FS_DEFRAG`]).
    pub fn defrag_step(&mut self, files: u64) -> Result<DefragStep, i64> {
        let mut msg = Message::new(FS_DEFRAG);
        msg.data[0] = files;
        let r = self.call_plain(msg)?;
        Ok(DefragStep { moved: r.data[0], left: r.data[1], no_room: r.data[2] })
    }

    pub fn close(&mut self, file: FileInfo) {
        let mut msg = Message::new(FS_CLOSE);
        msg.data[0] = file.id;
        let _ = ipc::call(self.server, &mut msg);
    }

    /// Lets go of the mount: unmaps the shared buffer (its window can be
    /// used again) and closes the capability to the server.
    pub fn detach(self) {
        let _ = ipc::call(self.server, &mut Message::new(FS_DETACH));
        let _ = ipc::mem_unmap(self.buf.as_ptr() as u64);
        let _ = ipc::cap_close(self.server);
    }
}

/// Server side: the shared buffers of up to `MAX_CLIENTS` clients, found by
/// badge. Each buffer gets its own 16 MiB window starting at `base`, so a
/// client cannot make its buffer overlap another one's.
pub struct Clients {
    base: u64,
    slots: [(u64, usize); MAX_CLIENTS],
    used: usize,
}

/// Enough for every service and the Windows test programs that start
/// together at boot (each buffer window is 16 MiB, so servers keep 1 GiB
/// of address space above `base` free for them).
pub const MAX_CLIENTS: usize = 64;
/// The badge of a free client slot (badges are minted below it).
const FREE: u64 = u64::MAX;
const WINDOW: u64 = 16 << 20;

impl Clients {
    pub const fn new(base: u64) -> Clients {
        Clients { base, slots: [(0, 0); MAX_CLIENTS], used: 0 }
    }

    /// Maps the buffer `mem` sent by the client with `badge`.
    pub fn attach(&mut self, badge: u64, mem: Handle) -> Result<(), i64> {
        // A client that attaches again replaces its buffer (storaged
        // reuses badges as volumes come and go).
        if let Some(i) = self.slots[..self.used].iter().position(|s| s.0 == badge) {
            let addr = self.base + i as u64 * WINDOW;
            let _ = ipc::mem_unmap(addr);
            let size = ipc::mem_map(mem, addr)?;
            self.slots[i].1 = (size as usize).min(BUF_SIZE);
            return Ok(());
        }
        // A slot a client detached from is used again first.
        let i = match self.slots[..self.used].iter().position(|s| s.0 == FREE) {
            Some(i) => i,
            None if self.used < MAX_CLIENTS => {
                self.used += 1;
                self.used - 1
            }
            None => return Err(EINVAL),
        };
        let addr = self.base + i as u64 * WINDOW;
        match ipc::mem_map(mem, addr) {
            Ok(size) => {
                self.slots[i] = (badge, (size as usize).min(BUF_SIZE));
                Ok(())
            }
            Err(e) => {
                self.slots[i] = (FREE, 0);
                Err(e)
            }
        }
    }

    /// `FS_DETACH`: forgets the client with `badge` and unmaps its buffer,
    /// so the slot can serve another client. Servers close the client's
    /// open files themselves.
    pub fn detach(&mut self, badge: u64) {
        if let Some(i) = self.index(badge) {
            let _ = ipc::mem_unmap(self.base + i as u64 * WINDOW);
            self.slots[i] = (FREE, 0);
        }
    }

    /// The slot (below [`MAX_CLIENTS`]) of the client with `badge`, if it
    /// attached a buffer: servers keep per-client state by it.
    pub fn index(&self, badge: u64) -> Option<usize> {
        self.slots[..self.used].iter().position(|s| s.0 == badge)
    }

    /// The buffer of the client with `badge`, if it attached one.
    pub fn buffer(&mut self, badge: u64) -> Option<&'static mut [u8]> {
        let i = self.slots[..self.used].iter().position(|s| s.0 == badge)?;
        let addr = self.base + i as u64 * WINDOW;
        // SAFETY: the window holds a mapping of at least `len` bytes made by
        // `attach`; the server is single-threaded and uses one buffer at a time.
        Some(unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, self.slots[i].1) })
    }
}

/// Rights a filesystem client gets on its server capability.
pub const CLIENT_RIGHTS: u32 = rights::SEND | rights::GRANT;
