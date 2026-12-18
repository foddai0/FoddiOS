//! The "Remote administration and sharing" switch (ADR-0051).
//!
//! The web administration panel (`webadmin`), the SMB server (`smbd`) and
//! the NFS server (`nfsd`) start only when the file [`FILE`] exists on the
//! disk. It is made and removed by the switch on Settings > System; the
//! servers read it when they start, so a change takes effect at the next
//! restart. A fresh disk has no such file: nothing listens on the network
//! until the user asks for it.

use crate::fs::Mount;

/// Present while remote administration and sharing are on.
pub const FILE: &str = "FoddiOS/sharing";

/// Whether the switch is on for this disk.
pub fn enabled(disk: &mut Mount) -> bool {
    match disk.open(FILE) {
        Ok(f) => {
            disk.close(f);
            true
        }
        Err(_) => false,
    }
}

/// Turns the switch on (makes [`FILE`]) or off (removes it).
pub fn set(disk: &mut Mount, on: bool) -> Result<(), i64> {
    if on == enabled(disk) {
        return Ok(());
    }
    if !on {
        return disk.remove(FILE);
    }
    // The system folder exists on any disk FoddiOS has started from, but
    // make it if it does not.
    if let Ok(dir) = disk.create("FoddiOS", true) {
        disk.close(dir);
    }
    let mut f = disk.create(FILE, false)?;
    let written = disk.write_all(&mut f, 0, b"on\n");
    disk.close(f);
    written
}
