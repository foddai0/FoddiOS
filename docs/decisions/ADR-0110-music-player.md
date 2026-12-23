# ADR-0110: Music player

- Status: accepted (2026-12-23)

## Context
Roadmap item A9 asks for a music player: a small one to the right of the
taskbar that expands, like the quick panel (ADR-0095), to pick another
song, and that starts a playlist when the user asks the assistant.
Valerio chose the shape on 2026-12-23 and asked for local files first;
streaming services are for later.

## Decision
- **A service plays, everything else asks it.** `musicd` has the library,
  the queue and the playback through `audiod`. The shell draws the player,
  `claude-d` starts music by name, and the voice service lowers it while
  somebody speaks. All of them use one small protocol
  (`docs/abi/music.md`), so music goes on whatever window is closed.
- **The library is the `Music` folder of the disk**, with its folders, read
  only. Titles, artists, albums and covers come from the files' own tags,
  else from the name. There is no database: a scan reads the head of each
  file in small steps, and later scans read only what changed. Playlists
  are `.m3u` and `.m3u8` files. Limits: 2000 songs, 200 playlists.
- **Our own decoders** (`libc/music`, tested on the host): WAV, FLAC from
  RFC 9639 and MP3 from ISO/IEC 11172-3 and 13818-3. The last patents on
  MP3 expired in 2017 and the licensing program ended that year. No code of
  other decoders was read or used. The numbers of the MP3 standard that
  cannot be computed (the variable length codes and the synthesis window)
  were measured: frames with chosen bits were given to an existing decoder
  used as a black box, and the sound that came out tells the numbers. The
  results were compared with two other decoders on files at every sampling
  rate and on made-up frames with every kind of block.
- **Names are found loosely**: without accents and case, by words, first
  playlists, then artists, albums and songs. "Favourite" is the playlist
  played most; the counts are in `FoddiOS/music` on the disk and nowhere
  else.
- **What somebody listens to is theirs.** The system's journal says that
  music plays, never which. The assistant sees names of songs only when it
  uses its music tools, that is when the user asks for music. The activity
  log of the assistant, a file of the user's, has the name it was asked
  for, like every other change.
- **The assistant's tools** are `play_music`, `music_control` and
  `list_music`. Starting music can be undone at once, so it needs no
  question, except after the chat has read outside text (ADR-0100). Other
  AI programs (ADR-0101) do not get these tools.
- **The look.** Next to a floating horizontal taskbar the player is a glass
  of its own, as tall as the bar, at most 212 px wide and only the cover
  when there is less room. With a docked, vertical or thin bar (the one at
  the top) it is a button among the system icons. It shows only when there is a sound card and at
  least one song. Songs without a cover get one drawn from their album's
  name: a disc and waves in one of eight pairs of colours.

## Alternatives
- *A normal app*: closing its window would end the music, and the voice
  service and the assistant would have to start it first.
- *Playing inside the shell*: a decoder reads files from anywhere; a
  damaged file must not be able to end the taskbar. `musicd` has only the
  disk and the sound server.

## Consequences
- `musicd` decodes about two seconds ahead, so short pauses of the disk or
  of the processor are not heard.
- AAC, Ogg and Opus files are not played yet, and there is no volume of its
  own: the system's volume applies.
- The lock screen has no controls: music goes on while the screen is
  locked and the user stops it after signing in.
