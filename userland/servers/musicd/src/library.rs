//! The songs and playlists of the `Music` folder.
//!
//! A scan goes a folder or a file at a time, so that the service answers
//! in between, and keeps what it knows of files that did not change.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use foddi_music::find::{ENOUGH, Kind, Query, fold, matches};
use foddi_music::tags::Tags;
use foddi_music::{Decoder, Source, playlist};
use libfoddi::fs::{FileInfo, Mount};
use libfoddi::music::What;
use libfoddi::syscall;

pub const FOLDER: &str = "Music";
const SONGS_MAX: usize = 2000;
const LISTS_MAX: usize = 200;
/// Folders inside folders, and folders in all.
const DEPTH_MAX: usize = 6;
const DIRS_MAX: usize = 1000;
/// Entries looked at in one folder.
const ENTRIES_MAX: u64 = 4096;

pub struct Song {
    /// Stays the same from one scan to the next.
    pub id: u32,
    pub path: String,
    size: u64,
    modified: u32,
    pub tags: Tags,
    pub ms: u64,
    /// Title, artist and album as the search compares them.
    key: String,
}

pub struct Playlist {
    pub name: String,
    /// The songs' ids.
    pub songs: Vec<u32>,
}

/// A file of the disk as the decoders read it.
pub struct File<'a> {
    pub disk: &'a mut Mount,
    pub info: &'a FileInfo,
}

impl Source for File<'_> {
    fn size(&self) -> u64 {
        self.info.size
    }

    fn read_at(&mut self, offset: u64, out: &mut [u8]) -> usize {
        self.disk.read(self.info, offset, out).unwrap_or(0)
    }
}

/// A scan that is under way.
struct Scan {
    dirs: Vec<(String, usize)>,
    dirs_seen: usize,
    /// Path, size and time of the sound files not looked at yet.
    files: Vec<(String, u64, u32)>,
    lists: Vec<String>,
    songs: Vec<Song>,
    skipped: usize,
}

#[derive(Default)]
pub struct Library {
    pub songs: Vec<Song>,
    pub playlists: Vec<Playlist>,
    scan: Option<Scan>,
    next_id: u32,
    /// Goes up when songs or playlists change.
    pub version: u64,
}

fn has_ending(name: &str, endings: &[&str]) -> bool {
    name.rsplit_once('.').is_some_and(|(_, e)| endings.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl Library {
    pub fn start_scan(&mut self) {
        if self.scan.is_none() {
            self.scan = Some(Scan {
                dirs: alloc::vec![(String::from(FOLDER), 0)],
                dirs_seen: 0,
                files: Vec::new(),
                lists: Vec::new(),
                songs: Vec::new(),
                skipped: 0,
            });
        }
    }

    pub fn scanning(&self) -> bool {
        self.scan.is_some()
    }

    pub fn song(&self, id: u32) -> Option<&Song> {
        self.songs.iter().find(|s| s.id == id)
    }

    /// Does the next piece of the scan. Returns true when the library
    /// changed; then, and when nothing changed, the scan is over.
    pub fn step(&mut self, disk: &mut Mount) -> Option<bool> {
        let scan = self.scan.as_mut()?;
        if let Some((dir, depth)) = scan.dirs.pop() {
            scan.dirs_seen += 1;
            scan.read_dir(disk, &dir, depth);
            return None;
        }
        // Many unchanged files at once, but only one new file: its tags
        // take several reads.
        while let Some((path, size, modified)) = scan.files.pop() {
            let same = |s: &Song| s.path == path && (s.size, s.modified) == (size, modified);
            if let Some(i) = self.songs.iter().position(same) {
                // The old library is thrown away at the end of the scan,
                // but shows until then.
                let s = &self.songs[i];
                scan.songs.push(Song {
                    id: s.id,
                    path,
                    size,
                    modified,
                    tags: s.tags.clone(),
                    ms: s.ms,
                    key: s.key.clone(),
                });
                continue;
            }
            match read_song(disk, path, self.next_id) {
                Some(s) => {
                    self.next_id += 1;
                    scan.songs.push(s);
                }
                None => scan.skipped += 1,
            }
            return None;
        }
        let mut scan = self.scan.take()?;
        scan.songs.sort_by(|a, b| {
            let k =
                |s: &Song| (s.tags.artist.is_empty(), fold(&s.tags.artist), fold(&s.tags.album));
            k(a).cmp(&k(b))
                .then(a.tags.track.cmp(&b.tags.track))
                .then_with(|| fold(&a.tags.title).cmp(&fold(&b.tags.title)))
                .then_with(|| a.path.cmp(&b.path))
        });
        let mut playlists: Vec<Playlist> =
            scan.lists.iter().filter_map(|p| read_playlist(disk, p, &scan.songs)).collect();
        playlists.sort_by_key(|p| fold(&p.name));
        let ids = |v: &[Song]| v.iter().map(|s| s.id).collect::<Vec<_>>();
        let changed = ids(&scan.songs) != ids(&self.songs)
            || playlists.len() != self.playlists.len()
            || playlists
                .iter()
                .zip(&self.playlists)
                .any(|(a, b)| a.name != b.name || a.songs != b.songs);
        if changed {
            self.songs = scan.songs;
            self.playlists = playlists;
            self.version += 1;
            libfoddi::println!(
                "musicd: {} songs, {} playlists{}",
                self.songs.len(),
                self.playlists.len(),
                if scan.skipped > 0 {
                    format!(", {} files cannot be played", scan.skipped)
                } else {
                    String::new()
                }
            );
        }
        Some(changed)
    }

    /// What `text` means: its kind, name and songs.
    pub fn choose(&self, text: &str) -> Option<(What, String, Vec<u32>)> {
        let q = Query::new(text);
        if q.is_empty() {
            return self.everything();
        }
        let mut best: Option<(u32, What, usize)> = None;
        let mut offer = |score: u32, what: What, i: usize| {
            if score >= ENOUGH && best.is_none_or(|b| score > b.0) {
                best = Some((score, what, i));
            }
        };
        for (i, p) in self.playlists.iter().enumerate() {
            offer(q.score(Kind::Playlist, &p.name, ""), What::Playlist, i);
        }
        for (i, s) in self.songs.iter().enumerate() {
            let (t, before) = (&s.tags, i.checked_sub(1).map(|k| &self.songs[k].tags));
            // The songs are sorted: each artist and album comes up once.
            if before.is_none_or(|b| b.artist != t.artist) {
                offer(q.score(Kind::Artist, &t.artist, ""), What::Artist, i);
            }
            if before.is_none_or(|b| b.album != t.album) {
                offer(q.score(Kind::Album, &t.album, &t.artist), What::Album, i);
            }
            let more = format!("{} {}", t.artist, t.album);
            offer(q.score(Kind::Song, &t.title, &more), What::Song, i);
        }
        let (_, what, i) = best?;
        if what == What::Playlist {
            let p = &self.playlists[i];
            return Some((what, p.name.clone(), p.songs.clone()));
        }
        let t = &self.songs[i].tags;
        let with = |f: &dyn Fn(&Song) -> bool| -> Vec<u32> {
            self.songs.iter().filter(|s| f(s)).map(|s| s.id).collect()
        };
        Some(match what {
            What::Artist => {
                (what, t.artist.clone(), with(&|s| fold(&s.tags.artist) == fold(&t.artist)))
            }
            What::Album => (what, t.album.clone(), with(&|s| s.tags.album == t.album)),
            _ => (what, t.title.clone(), alloc::vec![self.songs[i].id]),
        })
    }

    /// Every song, in any order.
    pub fn everything(&self) -> Option<(What, String, Vec<u32>)> {
        let mut ids: Vec<u32> = self.songs.iter().map(|s| s.id).collect();
        for i in (1..ids.len()).rev() {
            let mut r = [0u8; 8];
            syscall::random(&mut r);
            ids.swap(i, (u64::from_le_bytes(r) % (i as u64 + 1)) as usize);
        }
        if ids.is_empty() { None } else { Some((What::Everything, String::new(), ids)) }
    }

    /// The songs that the search text finds, in the library's order.
    pub fn search<'a>(&'a self, text: &str) -> impl Iterator<Item = &'a Song> {
        let words = fold(text);
        self.songs.iter().filter(move |s| matches(&words, &s.key))
    }

    pub fn artists(&self) -> impl Iterator<Item = &str> {
        let mut last = "";
        self.songs.iter().map(|s| s.tags.artist.as_str()).filter(move |a| {
            let new = !a.is_empty() && *a != last;
            last = a;
            new
        })
    }
}

impl Scan {
    fn read_dir(&mut self, disk: &mut Mount, dir: &str, depth: usize) -> Option<()> {
        let d = disk.open(dir).ok()?;
        for i in 0..ENTRIES_MAX {
            if !d.is_dir {
                break;
            }
            let Ok(Some(e)) = disk.read_dir(&d, i) else { break };
            let name = e.name();
            if name.starts_with('.') || name == "?" {
                continue;
            }
            let path = format!("{dir}/{name}");
            if e.is_dir {
                if depth < DEPTH_MAX && self.dirs_seen + self.dirs.len() < DIRS_MAX {
                    self.dirs.push((path, depth + 1));
                }
            } else if has_ending(name, &["m3u", "m3u8"]) {
                if self.lists.len() < LISTS_MAX {
                    self.lists.push(path);
                }
            } else if has_ending(name, &["wav", "flac", "mp3"]) && self.files.len() < SONGS_MAX {
                self.files.push((path, e.size, e.modified));
            }
        }
        disk.close(d);
        Some(())
    }
}

fn read_song(disk: &mut Mount, path: String, id: u32) -> Option<Song> {
    let info = disk.open(&path).ok()?;
    let mut f = File { disk, info: &info };
    let song = Decoder::open(&mut f).ok().map(|d| {
        let tags = Tags::read(&mut f, file_name(&path));
        let key = fold(&format!("{} {} {}", tags.title, tags.artist, tags.album));
        let ms = d.info().length_ms();
        Song { id, path, size: info.size, modified: info.modified, tags, ms, key }
    });
    disk.close(info);
    song
}

fn read_playlist(disk: &mut Mount, path: &str, songs: &[Song]) -> Option<Playlist> {
    let info = disk.open(path).ok()?;
    let mut text = alloc::vec![0u8; (info.size as usize).min(playlist::FILE_MAX)];
    let read = foddi_music::read_exact(&mut File { disk, info: &info }, 0, &mut text);
    disk.close(info);
    read?;
    let dir = path.rsplit_once('/').map_or("", |p| p.0);
    let ids: Vec<u32> = playlist::paths(&text, dir)
        .iter()
        .filter_map(|p| songs.iter().find(|s| s.path.eq_ignore_ascii_case(p)))
        .map(|s| s.id)
        .collect();
    let name = file_name(path).rsplit_once('.').map_or("", |p| p.0);
    if ids.is_empty() { None } else { Some(Playlist { name: String::from(name), songs: ids }) }
}
