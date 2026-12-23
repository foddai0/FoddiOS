# ADR-0095: Quick panel and the assistant's panel

- Status: accepted (2026-12-22)

## Context
What people change often (the volume, the dark mode, Do not disturb) was
spread over Settings pages, and the assistant was an app window like any
other. Valerio asked for one small panel that opens from the taskbar,
holds the chat with the assistant, and grows to almost the whole screen
when there is more to say, with good animations. He approved a prototype
of the shapes and of the motion on 2026-12-21.

## Decision
- **The shell draws the quick panel.** A button at the left of the system
  icons opens it: tiles for the network, Do not disturb, the dark mode and
  the animations, the volume when there is a sound card, Settings, Shut
  down, and a field to ask the assistant. It uses the same calls as the
  Settings app and the volume flyout, so everything stays in agreement.
- **The chat is the Claude app in a second mode.** The shell starts the
  same program with a flag; it then draws in a popup instead of a window.
  The chat, the confirmations of what the assistant may do and the choice
  of the AI service are the same code, and the shell gets none of the
  assistant's rights.
- **One movement across two programs.** The shell hands over the rectangle
  of the quick panel and the character typed, if any. The chat's panel
  starts at that rectangle, with the field in the same place, and grows
  from there. The quick panel stays below it until the window list says
  that the other one has the focus, so nothing flashes in between.
- **Three steps.** Quick panel, chat (430 x 590), almost the whole screen
  (24 px from the screen's edges and 10 px from the taskbar, at most 1600 x 1100, the text in a middle column).
  When the assistant asks before deleting or replacing something, the
  question has the panel's full width and as many lines as it needs.
  The arrow and Ctrl+Up / Ctrl+Down change the size; Escape goes back one
  step; a click outside hides the panel. The program keeps running while
  hidden: the shell brings the same conversation back with
  `CLIENT_SUMMON`.
- **The surface has the largest size from the start.** Only the panel
  drawn in it moves, so no memory changes hands during the animation. A
  popup with glass therefore ends at its glass: a click on the empty part
  of the surface counts as outside.
- **The blur's working memory grows** from 320 KiB to 880 KiB, enough for a
  pane of 1600 x 1100 pixels (see ADR-0070).
- **Do not disturb** keeps notifications in the list without showing their
  card; the card of a failing disk and the one that asks about a repair
  still show. It ends at a restart, so
  nobody misses notices for weeks because of a forgotten switch.

## Alternatives
- *Chat inside the shell*: no hand-over, but the shell would hold the
  assistant's capabilities and its confirmations would run in the process
  that draws the taskbar.
- *Resizing the surface at each frame*: a new shared memory object and a
  round trip for each frame.

## Consequences
- The floating taskbar is 40 px longer.
- While the large panel grows, each frame blurs a large part of the
  screen; it runs at the slower frame rate of large animations.
- The assistant's window is still there: Ctrl+Space and the icon in the
  taskbar's app row open it.
- The music player (A9, not built yet) gets its own small glass to the
  right of the taskbar, not to its left (Valerio, 2026-12-23): cover, title
  and play. A click grows it upwards like the quick panel, with the
  position in the song, previous, play and next, a search and the list of
  songs. Only one of the panels is open at a time.
- Not done yet: that player, a list of past
  conversations, notifications that expand in place.
