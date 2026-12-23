# Music protocol (provisional)

**MUSIC** is between programs and `musicd` (ADR-0110). Constants and a
client (`libfoddi::music::Music`) live in `libc/libfoddi/src/music.rs`.

Each client attaches one shared buffer (64 KiB) for texts, in UTF-8. A
reply's label is 0 on success or a negative error code. Badges: the shell
has none and may do everything, 1 is `claude-d`, 2 the voice service, which
may only use `LIST` and `DUCK` (`EACCES` for the rest).

| Label | Name | Request | Reply |
|---|---|---|---|
| 1 | `ATTACH` | `cap` = the memory object | |
| 2 | `PLAY` | `data[0]` = length of the name in the buffer, `data[1]` = flags (1: the favourite playlist). Without both: go on, or play everything | `data[0]` = what was found (0 everything, 1 playlist, 2 artist, 3 album, 4 song, 5 the paused music), `data[1]` = songs, `data[2]` = length of its name in the buffer; `ENOENT`: nothing like that |
| 3 | `PLAY_SONG` | `data[0]` = song, `data[1]` = length of a search text in the buffer: the songs it finds follow | |
| 4 | `CONTROL` | `data[0]` = 0 pause, 1 resume, 2 either, 3 next, 4 previous, 5 stop, 6 seek to `data[1]` ms, 7 look for new songs | |
| 5 | `STATE` | | `data[0]` = 1 playing, 2 a song is loaded; `data[1]` = song, `data[2]` = position and `data[3]` = length in ms, `data[4]` = songs in the library, `data[5]` = a number that changes with the library; the buffer has title, artist and album, a line each, then a zero byte |
| 6 | `LIST` | `data[0]` = 0 songs, 1 playlists, 2 artists; `data[1]` = the first one wanted, `data[2]` = length of a search text in the buffer | `data[0]` = lines in the buffer, `data[1]` = how many there are, `data[2]` = bytes. A song's line is `id TAB ms TAB title TAB artist` |
| 7 | `COVER` | `data[0]` = song, `data[1]` = side in pixels, at most 128 | the buffer has the square, 4 bytes a pixel (red, green, blue, 255); `ENOENT`: no cover |
| 8 | `WATCH` | `cap` = a notification, `data[0]` = the bits to signal when the song, the state or the library changes | |
| 9 | `DUCK` | `data[0]` = 1: lower the music, 0: as before; it ends by itself after 30 s | |

Song numbers stay the same while `musicd` runs. Without a sound card
`PLAY` and `PLAY_SONG` answer `ENODEV`.
