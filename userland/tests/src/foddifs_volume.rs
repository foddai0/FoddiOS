//! Part of `disk-check`: FoddiFS volumes (S5, ADR-0091) on a disk whose
//! model begins with "FoddiOS journal", over several boots.
//!
//! The first boot, on an empty disk, makes the volumes, checks files,
//! permissions, snapshots, a change of filesystem and (with a second disk)
//! a mirror, then keeps writing until the test cuts the power. The next
//! boots check that nothing that was made permanent is gone or damaged.
//! On "FoddiOS journal 5G" the file written is 5 GiB and the boot after
//! the cut finishes it.

use super::{Item, Storage, VFS, layout, stg, vol_name, write_read};
use alloc::vec;
use libfoddi::fs::{self, Access, ActingFor, Attributes, FileInfo, Mount};
use libfoddi::println;
use libfoddi::syscall::{EACCES, EINVAL, ENOENT, EROFS};

pub const MODEL: &str = "FoddiOS journal";
pub const MODEL_LARGE: &str = "FoddiOS journal 5G";
pub const MODEL_SECOND: &str = "FoddiOS second journal";

const BUF: u64 = 0x8000_0000;
const CHUNK: usize = 64 * 1024;
/// The file written when the power goes: `CHUNKS` chunks over and over, or
/// once to 5 GiB.
const CHUNKS: u64 = 512;
const LARGE_CHUNKS: u64 = (5 << 30) / CHUNK as u64;
/// Chunks between two syncs.
const SYNC_EVERY: u64 = 16;
const LARGE_SYNC_EVERY: u64 = 1024;
const KEPT: &str = "kept.txt";
const KEPT_TEXT: &[u8] = b"Scritto prima dello stacco";
const CUT: &str = "cut.bin";

fn failed(what: &str) -> i64 {
    println!("disk-check: FAILED: journal: {what}");
    -5
}

fn expect(ok: bool, what: &str) -> Result<(), i64> {
    if ok { Ok(()) } else { Err(failed(what)) }
}

/// Fills chunk `k` of round `round`: the round first, then words that
/// depend on both and on their place.
fn fill(out: &mut [u8], k: u64, round: u64) {
    let seed = (k << 20 ^ round).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    for (i, w) in out.chunks_exact_mut(8).enumerate() {
        let v = if i == 0 { round } else { seed.wrapping_add(i as u64) };
        w.copy_from_slice(&v.to_le_bytes());
    }
}

fn read_all(m: &mut Mount, f: &FileInfo, at: u64, out: &mut [u8]) -> Result<(), i64> {
    let mut n = 0;
    while n < out.len() {
        match m.read(f, at + n as u64, &mut out[n..])? {
            0 => return Err(failed("a file ends early")),
            k => n += k,
        }
    }
    Ok(())
}

fn holds(m: &mut Mount, path: &str, text: &[u8]) -> Result<bool, i64> {
    let mut back = [0u8; 128];
    let n = m.read_file(path, &mut back)?;
    Ok(&back[..n] == text)
}

/// The whole volume is sound: every checksum, every block accounted for.
fn check(m: &mut Mount, when: &str) -> Result<(), i64> {
    let [problems, files, directories, blocks, lost] = m.check_volume()?;
    println!(
        "disk-check: journal: {when}: {problems} problem(s), {lost} block(s) lost, \
         {files} file(s), {directories} folder(s), {blocks} block(s)"
    );
    expect(problems == 0 && lost == 0, "the volume is damaged")
}

fn volume(s: &Storage, disk: usize, kind: u64) -> Result<Item, i64> {
    let mut i = 0;
    while let Some(item) = s.item(disk, i)? {
        if item.kind == kind && item.volume > 0 {
            return Ok(item);
        }
        i += 1;
    }
    Err(failed("the volume is not there"))
}

fn connect(n: u32) -> Result<Mount, i64> {
    let mut name = [0u8; 8];
    Mount::connect(VFS, vol_name(n, &mut name), BUF)
}

/// Files and folders, names in any case, a file far larger than FAT32 can
/// hold.
fn files(m: &mut Mount) -> Result<(), i64> {
    let dir = m.create("Documenti", true)?;
    m.close(dir);
    m.save("Documenti/Lettera.txt", b"Cara Anna")?;
    expect(holds(m, "documenti/LETTERA.TXT", b"Cara Anna")?, "a name in another case")?;
    m.rename("Documenti/Lettera.txt", "Documenti/nota.txt")?;
    expect(m.open("Documenti/Lettera.txt").err() == Some(ENOENT), "the old name is still there")?;
    let dir = m.open("Documenti")?;
    let first = m.read_dir(&dir, 0)?;
    let more = m.read_dir(&dir, 1)?.is_some();
    m.close(dir);
    let listed = first.is_some_and(|e| &e.name[..e.name_len] == b"nota.txt" && e.size == 9);
    expect(listed && !more, "the folder's listing")?;

    let mut big = m.create("grande.bin", false)?;
    let size = 5u64 << 30;
    m.truncate(&mut big, size)?;
    m.write_all(&mut big, size - 4, b"fine")?;
    m.close(big);
    let big = m.open("grande.bin")?;
    let mut end = [0xffu8; 8];
    read_all(m, &big, size - 8, &mut end)?;
    m.close(big);
    expect(big.size == size && &end == b"\0\0\0\0fine", "a file of 5 GiB")?;
    m.remove("grande.bin")?;
    println!("disk-check: journal: files and folders ok, 5 GiB file ok");
    Ok(())
}

fn permissions(m: &mut Mount) -> Result<(), i64> {
    let f = m.open("Documenti/nota.txt")?;
    let list =
        [Access { group: false, id: 1002, rights: 6 }, Access { group: true, id: 100, rights: 4 }];
    let set = Attributes { mode: 0o640, owner: 1001, group: 100, ..Attributes::default() };
    let what = fs::SET_MODE | fs::SET_OWNER | fs::SET_GROUP | fs::SET_ACCESS;
    m.set_attributes(&f, what, &set, &list)?;
    let mut back = [Access::default(); fs::MAX_ACCESS];
    let a = m.attributes(&f, &mut back)?;
    m.close(f);
    expect(
        (a.mode, a.owner, a.group, a.access) == (0o640, 1001, 100, 2) && back[..2] == list,
        "permissions are not what was set",
    )?;
    // For somebody who is not on the list, and then for one who is.
    let folder = m.open("Documenti")?;
    let own = Attributes { mode: fs::MODE_OWN | 0o700, ..Attributes::default() };
    let may_look = [Access { group: true, id: 100, rights: fs::RIGHT_READ | fs::RIGHT_ENTER }];
    m.set_attributes(&folder, what, &own, &may_look)?;
    m.act_as(Some(ActingFor::new(1005, &[101])))?;
    expect(m.open("Documenti/nota.txt").err() == Some(EACCES), "a closed folder was entered")?;
    expect(m.create("Documenti/x", true).err() == Some(EACCES), "a closed folder was changed")?;
    expect(m.set_attributes(&folder, what, &own, &[]) == Err(EACCES), "permissions were changed")?;
    m.act_as(Some(ActingFor::new(1005, &[101, 100])))?;
    expect(holds(m, "Documenti/nota.txt", b"Cara Anna")?, "a file open to a group")?;
    expect(m.save("Documenti/nota.txt", b"no") == Err(EACCES), "a file to read was written")?;
    expect(m.remove("Documenti/nota.txt") == Err(EACCES), "a file to read was removed")?;
    m.act_as(None)?;
    m.set_attributes(&folder, what, &Attributes { mode: 0o755, ..own }, &[])?;
    m.close(folder);
    println!("disk-check: journal: permissions ok");
    Ok(())
}

fn snapshots(m: &mut Mount) -> Result<(), i64> {
    m.snapshot(fs::SNAP_CREATE, "prima")?;
    m.save("Documenti/nota.txt", b"Cambiata")?;
    m.save("nuovo.txt", b"Dopo la prima")?;
    m.snapshot(fs::SNAP_CREATE, "seconda")?;
    let mut name = [0u8; fs::NAME_MAX];
    let first = m.snapshot_at(0, &mut name)?;
    let named = first.is_some_and(|(n, _)| &name[..n] == b"prima");
    let two = m.snapshot_at(1, &mut name)?.is_some() && m.snapshot_at(2, &mut name)?.is_none();
    expect(named && two, "the list of snapshots")?;
    let old = ".snapshots/prima/Documenti/nota.txt";
    expect(holds(m, old, b"Cara Anna")?, "a snapshot changed with its file")?;
    expect(m.save(old, b"no") == Err(EROFS), "a snapshot can be written")?;
    m.snapshot(fs::SNAP_RESTORE, "prima")?;
    expect(
        holds(m, "Documenti/nota.txt", b"Cara Anna")? && m.open("nuovo.txt").is_err(),
        "the volume did not go back",
    )?;
    m.snapshot(fs::SNAP_DELETE, "seconda")?;
    println!("disk-check: journal: snapshots ok");
    Ok(())
}

/// A partition that goes from FoddiFS to FAT32 and back, only when asked.
fn change(s: &Storage, d: usize, entry: usize) -> Result<(), i64> {
    expect(s.format_as(d, entry, "X", 9) == Err(EINVAL), "an unknown filesystem was made")?;
    for (kind, item, file) in [
        (stg::FORMAT_FODDIFS, stg::KIND_FODDIFS, "uno.txt"),
        (stg::FORMAT_FAT32, stg::KIND_FAT32, "due.txt"),
        (stg::FORMAT_FODDIFS, stg::KIND_FODDIFS, "tre.txt"),
    ] {
        let n = s.format_as(d, entry, "CAMBIA", kind)?;
        write_read(n, file, "Cambio di file system", BUF)?;
        let _ = libfoddi::ipc::mem_unmap(BUF);
        let mut found = false;
        let mut i = 0;
        while let Some(it) = s.item(d, i)? {
            found |= it.kind == item && it.entry == entry && it.name() == "CAMBIA";
            i += 1;
        }
        expect(found, "the partition has another filesystem")?;
    }
    println!("disk-check: journal: change of filesystem ok");
    Ok(())
}

/// Writes until the power goes (or, for the 5 GiB file, to its end).
fn write_on(m: &mut Mount, large: bool, mut k: u64, mut round: u64) -> Result<(), i64> {
    let (chunks, every) =
        if large { (LARGE_CHUNKS, LARGE_SYNC_EVERY) } else { (CHUNKS, SYNC_EVERY) };
    let mut f = match m.open(CUT) {
        Ok(f) => f,
        Err(ENOENT) => m.create(CUT, false)?,
        Err(e) => return Err(e),
    };
    let mut buf = vec![0u8; CHUNK];
    println!("disk-check: journal: writing until the power goes");
    loop {
        if k == chunks {
            if large {
                m.close(f);
                return Ok(());
            }
            (k, round) = (0, round + 1);
        }
        fill(&mut buf, k, round);
        m.write_all(&mut f, k * CHUNK as u64, &buf)?;
        k += 1;
        if k.is_multiple_of(every) {
            m.sync()?;
            println!("disk-check: journal: synced {}", round * chunks + k);
        }
    }
}

/// Reads the file being written at the cut: every chunk is whole, and
/// belongs to the last round or the one before. Returns how many chunks
/// were written in all.
fn written(m: &mut Mount) -> Result<u64, i64> {
    let f = m.open(CUT)?;
    let chunks = f.size / CHUNK as u64;
    expect(f.size.is_multiple_of(CHUNK as u64), "half a chunk was kept")?;
    let mut buf = vec![0u8; CHUNK];
    let mut want = vec![0u8; CHUNK];
    let mut newest = 0;
    let mut last = 0;
    let mut end = chunks;
    for k in 0..chunks {
        read_all(m, &f, k * CHUNK as u64, &mut buf)?;
        let round = u64::from_le_bytes(buf[..8].try_into().unwrap());
        fill(&mut want, k, round);
        expect(buf == want, "a chunk is not what was written")?;
        if k == 0 {
            newest = round;
        } else if round + 1 == last {
            end = k;
        } else {
            expect(round == last, "chunks of the wrong round")?;
        }
        last = round;
    }
    m.close(f);
    Ok(newest * CHUNKS + end)
}

fn prepare(s: &Storage, d: usize, second: Option<usize>, large: bool) -> Result<(), i64> {
    s.new_table(d)?;
    let free = s.item(d, 0)?.ok_or(-2)?;
    let part = if large { 0 } else { free.sectors / 2 };
    let entry = s.create(d, free.first, part, "Journal")?;
    let n = s.format_as(d, entry, "Archivio", stg::FORMAT_FODDIFS)?;
    let mut m = connect(n)?;
    let mut label = [0u8; 16];
    expect(m.label(&mut label)? == "Archivio", "the volume's label")?;
    if !large {
        files(&mut m)?;
        permissions(&mut m)?;
        snapshots(&mut m)?;
        // The rest of the disk, first on its own and then in a mirror.
        let mut rest = None;
        let mut i = 0;
        while let Some(item) = s.item(d, i)? {
            if item.kind == stg::KIND_FREE && item.first > free.first {
                rest = Some(item.first);
            }
            i += 1;
        }
        let other = s.create(d, rest.ok_or(-2)?, 0, "Cambia")?;
        m.detach();
        change(s, d, other)?;
        s.delete(d, other)?;
        if let Some(d2) = second {
            s.new_table(d2)?;
            let v = s.mirror_as(d, d2, "Specchio", stg::FORMAT_FODDIFS)?;
            write_read(v, "specchio.txt", "Copia su due dischi", BUF)?;
            let _ = libfoddi::ipc::mem_unmap(BUF);
            println!("disk-check: journal: mirror ok");
        }
        layout(s, d);
        m = connect(n)?;
    }
    m.save(KEPT, KEPT_TEXT)?;
    m.snapshot(fs::SNAP_CREATE, "stacco")?;
    check(&mut m, "before the cut")?;
    write_on(&mut m, large, 0, 0)
}

/// The boots after the first.
fn again(s: &Storage, d: usize, large: bool) -> Result<(), i64> {
    layout(s, d);
    let mut m = connect(volume(s, d, stg::KIND_FODDIFS)?.volume)?;
    check(&mut m, "after the cut")?;
    expect(holds(&mut m, KEPT, KEPT_TEXT)?, "the file from before is not intact")?;
    expect(holds(&mut m, ".snapshots/stacco/kept.txt", KEPT_TEXT)?, "the snapshot is not intact")?;
    if !large {
        expect(holds(&mut m, "Documenti/nota.txt", b"Cara Anna")?, "a file is not intact")?;
    }
    let n = written(&mut m)?;
    println!("disk-check: journal: found {n} whole chunks");
    if large && n < LARGE_CHUNKS {
        write_on(&mut m, true, n, 0)?;
        expect(written(&mut m)? == LARGE_CHUNKS, "the 5 GiB file is not complete")?;
        check(&mut m, "after the end of the file")?;
        println!("disk-check: journal: 5 GiB file complete and intact");
    }
    Ok(())
}

/// Runs the checks if the disks for them are there.
pub fn run(s: &Storage) -> Result<(), i64> {
    let mut disk = None;
    let mut second = None;
    for d in 0..s.disks()? {
        let info = s.disk(d)?;
        let empty = info.flags & (stg::DISK_GPT | stg::DISK_MBR) == 0
            && s.item(d, 0)?.is_none_or(|i| i.kind == stg::KIND_FREE);
        match info.model() {
            MODEL => disk = Some((d, empty, false)),
            MODEL_LARGE => disk = Some((d, empty, true)),
            MODEL_SECOND if empty => second = Some(d),
            _ => {}
        }
    }
    let Some((d, empty, large)) = disk else { return Ok(()) };
    if empty {
        prepare(s, d, second, large)?
    } else {
        again(s, d, large)?
    }
    println!("disk-check: journal: done");
    Ok(())
}
