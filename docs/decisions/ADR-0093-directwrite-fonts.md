# ADR-0093: DirectWrite over the bundled bitmap faces

- Status: accepted (2026-12-22)

## Context
Day 36 of the Windows plan (ADR-0040). DirectWrite is the text API of
modern Windows programs, and Chromium uses it for its fonts. Its first
part covers:
- the factory;
- the system font collection, with its families, fonts and faces;
- font and glyph metrics;
- font files;
- text formats.

Text layout and drawing follow on day 37.

FoddiOS has no outline fonts at run time. Its faces are bitmaps that
`tools/fontgen/gen_ffnt.py` renders at build time (FFNT, `foddi_gfx::font`):
- Geist Regular at 14 and 16 pixels;
- Geist Medium at 14 to 44 pixels;
- Geist SemiBold at 16 and 18 pixels;
- Geist Mono Regular at 14 pixels.

GDI already draws every font with the nearest of them (`gdi::match_face`).

## Decision
- **Two families, four fonts.** The system collection holds:
  - Geist: Regular 400, Medium 500 and SemiBold 600;
  - Geist Mono: Regular 400.

  All are of normal width and style, and their names are in `en-us`.
  `GetInformationalStrings` answers the family, subfamily, full and
  PostScript names, and the copyright notice and licence (SIL Open Font
  License 1.1) as `assets/fonts/OFL.txt` gives them. It answers nothing
  else, so no other strings are invented.
- **Design units of 1/64 pixel.** Each font is described by its largest
  bundled size, and its em is 64 units for each pixel of that size.
  - FFNT stores advances in 1/64 pixel, so the design advances are the
    bitmaps' own, exactly.
  - Bearings, cap height and x-height come from the glyph boxes of `H`
    and `x`.
  - Underline and strikethrough are placed by simple rules: half the
    descent below the baseline, and half the x-height above it. Both are
    1/16 em thick.
  - GDI-compatible metrics round to whole pixels at the requested size.
- **Glyph indices.** Glyph `i + 1` is the FFNT face's glyph `i`, in
  code-point order. Glyph 0 is the missing glyph, half an em wide.
- **Matching** follows the documented order of weights:
  - above 500, heavier fonts come first;
  - below 400, lighter fonts come first;
  - between 400 and 500, the next weights up to 500 come first, then
    lighter ones, then heavier ones.

  Italic and oblique requests get the oblique simulation.
- **Font files.**
  - A bundled font's file is a bitmap font file, with face type
    `DWRITE_FONT_FACE_TYPE_BITMAP`. FoddiOS's loader streams its FFNT
    bytes.
  - Files by path go through a local file loader whose keys are UTF-16
    paths.
  - Files of a program's own registered loader are read through the
    program's stream.

  `Analyze` reads the OpenType file headers (TrueType, CFF, collections)
  as the OpenType specification describes them.
- **Outline fonts are recognized, not drawn.** `CreateFontFace` makes
  faces of the bundled files only. For any other file it answers
  `DWRITE_E_FILEFORMAT`, with a line in the log. An outline rasterizer
  is a separate decision, made when a program needs its own font files.
- **Rendering parameters** default to grayscale, symmetric natural
  rendering: the bitmaps are anti-aliased, with no ClearType. Custom
  parameters are kept and checked as DirectWrite documents.
- **Text formats** keep every property of `IDWriteTextFormat`, with the
  documented checks. The default tab stop is four times the font size.
- **Not yet provided, reported by name when called (ADR-0087):**
  - custom font collections and their loaders;
  - text layouts (day 37);
  - the text analyzer (day 38);
  - typography, number substitution, the GDI interop, glyph run
    analysis and ellipsis trimming signs;
  - glyph outlines.

  Only `IDWriteFactory` is provided. Its later versions are later work.
- **The ABI** is handled as for Direct2D (ADR-0092). Stubs move `FLOAT`
  arguments out of the XMM registers and `FLOAT` results into XMM0.

## Consequences
- `dwrite.exe` runs at every desktop boot. It checks:
  - the families and their fonts, and matching;
  - the metrics of Geist Regular and the glyph metrics of `A`, design
    and GDI-compatible;
  - glyph indices and missing characters;
  - a monospaced Geist Mono;
  - a bundled file, an OpenType CFF file by path and a TrueType file
    through the program's own loader;
  - rendering parameters and a text format.
- Programs that ship their own fonts can find out what the fonts are,
  but they draw with the bundled faces.
- Interface facts come from Microsoft's documentation and the MinGW-w64
  headers (dwrite.h is generated from a Wine IDL file under
  LGPL-2.1-or-later and is used only for interface declarations: vtable
  order, structure layouts and constants). File headers come from the OpenType
  specification. No code from another implementation was used.
