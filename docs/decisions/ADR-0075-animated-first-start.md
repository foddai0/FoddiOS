# ADR-0075: An animated first start

- Status: accepted (2026-12-18)

## Context
The first thing a new user sees is the welcome screen: language and name
on a panel over the wallpaper. It was a still picture that appeared at
once and gave way to the desktop at once. Valerio asked for a first start
that feels alive, in the spirit of the design system (ADR-0062) and with
the aurora (ADR-0068) behind it.

Dozens of boot tests drive this screen by coordinates (click "Italiano",
type a name, Enter), and everything is drawn by the CPU, under emulation
tens of times slower.

## Decision
- **Same screen, same places.** The panel keeps its layout and its final
  position, so nothing the tests or the documentation say about it
  changes. The motion is added around it.
- **The wallpaper moves behind it**, paced like on the desktop (the wait
  after a frame is eight times what the frame took, forty where it is
  slow).
- **The panel rises into place**: 28 pixels in `anim::LONG` (400 ms) with
  the decelerate curve. The shell prints "shell: ready" only when the
  panel stands still ("shell: setup panel in place" before it when it
  did move), so whoever drives the screen never clicks a moving target.
- **A greeting closes it.** After the name, "Hello, <name>" (`setup.greeting`)
  rises 28 pixels in the middle of the dimmed wallpaper in `anim::HERO`
  (700 ms), coming out of the sky's colour, and stays for 900 ms; the
  shell prints "shell: greeting shown" when it has arrived. Then the
  desktop opens.
- **Time decides, not frames.** Both animations follow a `Timeline`, so a
  slow machine shows fewer frames, not a longer animation.
- **Animations off** (ADR-0062): the panel is in place at once and there
  is no greeting.

## Consequences
- A first start takes about 1.6 s longer (the greeting). Later starts go
  through the sign-in screen and are not affected.
- Input that arrives during the greeting is dropped; it lasts under two
  seconds and nothing is shown that could take it.
- Further steps (a profile picture, a choice of look) can join this
  screen later; they would change its layout and the tests with it.
