# ADR-0085: GDI+

- Status: accepted (2026-12-21)

## Context
Day 28 of the Windows plan (ADR-0040). Many Windows programs draw with
GDI+ (`gdiplus.dll`): WinForms programs through System.Drawing, C++ programs
through the classes of `gdiplus.h`, and C programs through the flat API
directly. All of them end in the flat functions (`Gdip*`). Programs use
GDI+ for anti-aliased shapes, gradients, pictures in PNG, JPEG and GIF,
and text. winrun had GDI (ADR-0020: `gdi.rs`, `gdi32.rs`) but
no GDI+.

## Decision
- **`gdiplus.dll` in winrun** (`api/gdiplus.rs`), written from Microsoft's
  public documentation of the flat API and of the GDI+ classes. Objects
  (graphics, pens, brushes, paths, images, font families, fonts, string
  formats, matrices, image attributes) live in one table, and programs get
  opaque handles. About 230 functions are covered: start-up, graphics state
  (smoothing, pixel offset, compositing, interpolation, page unit and
  scale, world transform, clip rectangles, save and restore), matrices,
  pens (width, colour, brush, dash styles, caps), brushes (solid, linear
  gradient, hatch, texture), lines, rectangles, ellipses, arcs, pies,
  polygons, Béziers, paths, pictures (load, create, pixels, `LockBits`,
  HBITMAP conversion, drawing with scaling and colour keys or a colour
  matrix), encoders and decoders, saving, fonts, string formats,
  `DrawString` and `MeasureString`.
- **Floats.** winrun is built without SSE, and the flat API passes `REAL`
  arguments in XMM0-XMM3. Every export with float arguments among its
  first four is a small assembly entry (`float_entries!`). It copies those
  XMM registers into the matching integer registers and jumps to the Rust
  function, which takes all arguments as 64-bit integers and reads a
  float from the low 32 bits. Floats passed on the stack arrive the same
  way. Results come back through pointers, so no float is ever returned
  in a register.
- **Rasterizer** (`winrun/src/raster.rs`). Shapes become polygons in device
  pixels:
  - curves are flattened into short lines;
  - strokes become one quadrilateral per segment, plus round joins and
    caps, all wound the same way;
  - polygons are filled with the even-odd or non-zero rule.
  With anti-aliasing, the filler samples each pixel row at four heights
  and covers the spans between edge crossings exactly in x. Without it,
  pixel centres decide. GDI+'s pixel offset rule is kept: with the
  default mode, pixel centres are at whole coordinates, so anti-aliased
  shapes on whole coordinates have soft edges, as on Windows. All of
  this is soft-float arithmetic, with `foddi-math` for square roots and
  angles.
- **Surfaces.** A graphics draws into a GDI device context, through the
  DC's pixels exactly as gdi32 does, marking the damaged part of a
  window. It can also draw into a GDI+ bitmap, which keeps straight ARGB
  pixels, either its own or the program's buffer given to
  `GdipCreateBitmapFromScan0` (32-bit formats stay live; 24-bit ones are
  copied).
- **Pictures.**
  - Loading: PNG, JPEG and GIF through foddi-image, and BMP through gdi's
    DIB reader.
  - Saving: new writers in foddi-image (`encode.rs`). PNG uses filtered
    rows and fixed-Huffman DEFLATE with a hash-chain match finder. BMP is
    24-bit, or 32-bit when a pixel is not opaque.
  - The encoder list names a BMP and a PNG encoder, with Windows' CLSIDs
    so that programs find them by MIME type or by CLSID. The decoder list
    adds JPEG and GIF.
- **Text** uses FoddiOS's bundled faces at the nearest size:
  - layout wraps words, and aligns lines (near, centre, far) both ways;
  - the world transform moves the text, but glyphs are not rotated or
    scaled;
  - `MeasureString` reports the box the same layout covers.
- **The test.** `gdiplus.exe` (MinGW-w64, C, flat API) runs at every boot
  and reads its results back pixel by pixel. It covers:
  - shapes with and without anti-aliasing, a three-pixel line, a gradient
    under a translation, a hatch inside a clip, and a path with a curve;
  - PNG and BMP saved and loaded with identical pixels;
  - a JPEG and a GIF from foddi-image's test pictures, as resources;
  - `LockBits` reading and writing;
  - drawing onto a GDI memory DC (checked with `GetPixel`), and HBITMAP
    conversion both ways;
  - centred text.

## Consequences
- Programs that draw with GDI+ show their drawings, pictures and text.
- Not yet: path gradients, region clips (only rectangles), cardinal
  splines (`DrawCurve`), `GdipAddPathString`, image streams (`IStream`),
  metafiles, animated GIF frames, TIFF, saving JPEG or GIF, the 32-bit
  version, and glyphs that follow rotation or scaling. All are listed in
  backlog GDIP1.
- Path point counts are of the flattened figures, not of Bézier control
  points, so `GdipGetPointCount` can differ from Windows.
- Without SSE, wide anti-aliased fills cost more CPU than on Windows. The
  sampling is bounded by the shape's box and the clip.
