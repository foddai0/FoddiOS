# ADR-0125: Uniscribe and composed text

- Status: accepted (2026-12-22)

## Context
Day 38 of the Windows plan (ADR-0040). Edit controls, rich text, many
toolkits and older Chromium code paths lay out text with Uniscribe
(usp10.dll). Its functions:
- itemize text into runs of one script and direction;
- shape the runs into glyphs, and place and draw them;
- give caret positions and line-break attributes.

Italian text often arrives decomposed, as a letter followed by a
combining accent (from macOS file names, web forms and some keyboards).
The bundled faces (ADR-0124) hold precomposed Latin-1 letters only, so a
decomposed "è" used to show as an "e" with nothing on it.

All bundled faces hold the same characters: ASCII, Latin-1 and a few
signs. Falling back from one bundled face to another therefore gains
nothing.

## Decision
- **One module of character facts** (`winrun/src/text.rs`) serves GDI,
  Uniscribe and DirectWrite:
  - the script of a character, from Unicode's block ranges;
  - combining marks;
  - the canonical compositions of the Latin-1 letters.

  The data are Unicode's, written out for what FoddiOS needs.
- **Composition is FoddiOS's font fallback.** A letter followed by a
  combining mark is drawn with the precomposed letter when the face holds
  it. The same rule applies in every API, so all of them measure and draw
  the same text alike:
  - GDI: `TextOut`, `ExtTextOut` and text extents;
  - Uniscribe: one glyph, and one cluster of two characters;
  - DirectWrite: one cluster of two units.

  A mark with no precomposed letter stays a zero-width diacritic in the
  base letter's cluster.
- **Itemizing** splits text at changes of script. The scripts are
  neutral, Latin, digits, Greek, Cyrillic, Hebrew, Arabic, CJK and
  "complex" (scripts that need shaping FoddiOS does not do).
  - Neutral characters and marks join the run before them. Leading
    neutrals take the first strong script.
  - The bidirectional levels are those of strong runs: right-to-left
    scripts take odd levels. In a right-to-left paragraph, left-to-right
    runs and digits take the next even level.
  - The full Unicode Bidirectional Algorithm (weak types, brackets,
    explicit embeddings) is not run. It can come when a program needs it.
  - `ScriptLayout` applies rule L2 of the algorithm to the run levels.
- **Script numbers** are FoddiOS's own. The documentation says programs
  must learn what a script is from `ScriptGetProperties`, and that table
  gives each script's language, character set and flags.
- **Shaping** gives one glyph for each character (glyph index = FFNT
  index + 1, 0 is the default glyph), with the compositions above.
  - Right-to-left runs come out in visual order, with the cluster map
    mirrored.
  - Controls and zero-width characters become zero-width blanks.
  - A run of a script that has no glyph in the face answers
    `USP_E_SCRIPT_NOT_IN_FONT`, as documented, so the program can fall
    back to another font.
- **Placing** uses the faces' advances rounded to pixels, as GDI does.
  So Uniscribe, `GetTextExtentPoint32` and `ExtTextOut` agree to the
  pixel. `ScriptTextOut` and `ScriptStringOut` draw through the same
  GDI glyph path. A selection is drawn with the default highlight
  colours.
- **Breaks** follow simple rules:
  - a soft break comes before a word that follows a space or a hyphen,
    and between ideographs;
  - character stops are at the start of each cluster;
  - word stops are at the start of each word.
- **ScriptString** provides:
  - analysis, with password, tab and clip flags;
  - size, characters out and logical attributes;
  - caret and hit positions, logical widths and drawing.

  `ScriptStringGetOrder`, the OpenType functions (`ScriptShapeOpenType`
  and the others) and `ScriptApplyLogicalWidth` are reported as missing
  when called (ADR-0087).

## Consequences
- `usp10.exe` runs at every desktop boot. It checks:
  - items, levels and layout;
  - shaping with composition, lone marks, a missing script and
    right-to-left order;
  - carets, breaks and justification;
  - that `TextOut`, `ScriptTextOut` and `ScriptStringOut` match
    `ExtTextOut` pixel for pixel on decomposed Italian text;
  - that DirectWrite measures decomposed text as composed text.
- Greek, Cyrillic, Hebrew, Arabic and CJK text still has no glyphs in
  the bundled faces. Uniscribe reports this as documented, and GDI and
  DirectWrite draw the default glyph. Adding faces with those scripts is
  a separate decision about font size in the image.
- Interface facts come from Microsoft's Uniscribe documentation and the
  MinGW-w64 header `usp10.h`. The character data come from the Unicode
  Character Database. No code from another implementation was used.
