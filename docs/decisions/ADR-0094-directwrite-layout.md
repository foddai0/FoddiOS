# ADR-0094: DirectWrite text layouts drawn through Direct2D

- Status: accepted (2026-12-22)

## Context
Day 37 of the Windows plan (ADR-0040). Day 36 (ADR-0093) gave DirectWrite
its fonts, metrics and text formats. Programs draw text through
`IDWriteTextLayout`: they lay a paragraph out in a box, ask for its
metrics, hit-test the mouse and the caret, and draw it, either with their
own `IDWriteTextRenderer` or through Direct2D's `DrawTextLayout`,
`DrawText` and `DrawGlyphRun`. Chromium and Electron need all of it.

## Decision
- **One cluster per character.** A cluster is one UTF-16 unit, a
  surrogate pair or CR LF. Its advance is the design advance of its
  character in the font its range asks for, scaled to the range's size.
  Shaping beyond one glyph per character, bidirectional reordering and
  vertical text are not done. Script analysis is day 38.
- **Line breaking** is greedy:
  - lines may break after spaces and hyphens;
  - a word wider than the box breaks between characters (emergency
    breaking);
  - trailing spaces hang past the end of the line and do not count in
    its width;
  - LF, CR, CR LF, VT, FF, NEL, U+2028 and U+2029 end lines;
  - text that ends with a line break has an empty last line.

  `DWRITE_WORD_WRAPPING_NO_WRAP` keeps each paragraph on one line. Tabs
  advance to the next multiple of the incremental tab stop.
- **Lines** take the height and baseline of the tallest font on them
  (the ascent and line height of the bundled face, scaled). Uniform and
  proportional line spacing replace or scale them, as documented.
- **Alignment**: leading, trailing and centred text, and near, far and
  centred paragraphs. Justified text is laid out as leading.
- **Ranges** of the text can change:
  - family, collection, weight, style, stretch and size;
  - underline and strikethrough;
  - drawing effect, typography and locale.

  Getters answer the value at a position and the range around it that
  shares it. Inline objects are not provided (`SetInlineObject` is
  reported as missing, ADR-0087).
- **Metrics and hit testing**: line, cluster, text and overhang
  metrics, `DetermineMinWidth`, and the three hit tests, with the
  documented `E_NOT_SUFFICIENT_BUFFER` when an array is too small.
- **Drawing with a program's renderer.** `Draw` calls the renderer's
  `DrawGlyphRun` once for each run (consecutive clusters of one line and
  one range), then `DrawUnderline` and `DrawStrikethrough`, at the
  run's baseline origin. The runs carry a font face object, glyph
  indices, advances, a description with the text and cluster map, and
  the range's drawing effect. These methods take `FLOAT` arguments in
  XMM registers and on the stack. A small assembly routine,
  `winrun_dw_call`, calls them with each argument in both its integer
  and its XMM register.
- **Drawing with Direct2D.** Each glyph is the bitmap of the bundled
  face nearest the run's size in device pixels (`gdi::match_face`). It
  is placed at the run's pen positions in device pixels and blended with
  the brush. A drawing effect that is a Direct2D brush paints its range.
  - The aliased text mode thresholds the coverage.
  - The oblique simulation slants the bitmap rows.
  - Underlines and strikethroughs are filled rectangles.
  - `D2D1_DRAW_TEXT_OPTIONS_CLIP` clips to the layout box.

  Glyphs are not scaled. At sizes between the bundled ones, a glyph
  keeps the bitmap of the nearest size, and only its position follows
  the requested size. Scaling or an outline rasterizer can come later.
- **GDI-compatible layouts** are laid out like natural ones: the
  advances of the bundled faces are already whole 1/64 pixels.

## Consequences
- `dwlayout.exe` runs at every desktop boot. It checks:
  - widths against the design metrics, and line metrics;
  - wrapping, emergency breaking and no wrapping;
  - explicit line breaks;
  - alignment;
  - hit testing;
  - clusters;
  - formatting ranges;
  - a program's text renderer;
  - `DrawTextLayout` with a drawing effect, a clipped `DrawText` and
    `DrawGlyphRun`, on a Direct3D 11 texture.
- Text of scripts that need shaping (Arabic, Indic) or reordering
  (Hebrew) is laid out character by character, left to right, until the
  text analyzer comes.
- Interface facts come from Microsoft's DirectWrite and Direct2D
  documentation and the MinGW-w64 headers (d2d1.h is public domain;
  dwrite.h and d3d11.h are generated from Wine IDL files under
  LGPL-2.1-or-later and are used only for interface declarations: vtable
  order, structure layouts and constants). No code from
  another implementation was used.
