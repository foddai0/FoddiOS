# ADR-0092: Direct2D over the GDI+ rasterizer

- Status: accepted (2026-12-22)

## Context
Day 35 of the Windows plan (ADR-0040). Direct2D is the 2D drawing API of
modern Windows programs. Chromium's Skia does not need it, but Electron
programs, the Windows UI frameworks and many native tools do, often next
to Direct3D 11 on the same DXGI surface. It is also the base that
DirectWrite (days 36 and 37) draws text with.

winrun already has an anti-aliased scan converter: `raster.rs`, written
for GDI+ on day 28 (ADR-0085). Day 31 gave it DXGI surfaces, and day 32
gave it Direct3D 11 textures.

## Decision
- **One rasterizer for GDI+ and Direct2D.** `api/d2d1.rs` turns every
  shape into figures of lines and cubic Bézier curves:
  - rectangles, rounded rectangles and ellipses (four cubics);
  - path geometries: lines, cubic and quadratic curves (raised to
    cubics), and elliptical arcs (converted to cubics through the centre
    parameterization of the SVG specification's implementation notes);
  - transformed geometries.

  The world transform and the DPI scale are applied to the control
  points before the curves are flattened, so scaled shapes stay smooth.
  `raster::fill` gives the coverage; strokes are `raster::stroke`
  polygons (round joins, as in GDI+).
- **Brushes give premultiplied colours per pixel centre.**
  - Solid colour brushes.
  - Linear and radial gradients, with the clamp, wrap and mirror extend
    modes. A radial gradient's origin offset is supported.
  - Brush opacity and brush transforms.
  - An opacity brush in `FillGeometry` scales coverage by the brush's
    alpha.

  Colours are blended source-over into premultiplied pixels. The
  ignore alpha mode keeps the target opaque.
- **Two kinds of render target.**
  - A DXGI surface target draws straight into the Direct3D 11 texture
    behind the surface (B8G8R8A8 or R8G8B8A8, unorm). Direct3D and
    Direct2D drawing on one texture see each other at once.
  - A window target keeps its own pixels. `EndDraw` and `Flush` show
    them in the client area through GDI, as a swap chain's `Present`
    does (ADR-0088).
- **The rest of the target state:**
  - anti-alias modes (per primitive or aliased);
  - transforms and DPI (`GetSize` is in device-independent pixels);
  - axis-aligned clips, rounded to whole pixels;
  - `Clear` inside the clip;
  - bitmaps from memory, drawn with nearest or bilinear sampling;
  - tags and the first error, reported by `EndDraw`:
    - `D2DERR_WRONG_STATE` for drawing outside `BeginDraw`;
    - `D2DERR_POP_CALL_DID_NOT_MATCH_PUSH` for a pop with nothing
      pushed;
    - `D2DERR_PUSH_POP_UNBALANCED` for a clip left pushed at `EndDraw`.
- **Geometry queries.** These are computed on the flattened figures:
  - bounds and widened bounds;
  - fill and stroke hit tests;
  - area and length.
- **Not yet provided, reported by name when called (ADR-0087):**
  - text (`DrawText`, `DrawTextLayout`, `DrawGlyphRun`), which arrives
    with DirectWrite;
  - layers, meshes and opacity masks;
  - bitmap brushes, and bitmaps from WIC;
  - compatible, WIC and DC render targets;
  - geometry groups;
  - `Simplify`, `Tessellate`, `CombineWithGeometry`, `Outline`, `Widen`;
  - saved drawing states.

  The Direct2D 1.1 interfaces (`ID2D1Factory1`, device contexts) are
  later work. `D2D1CreateFactory` answers `E_NOINTERFACE` for them, as
  an older Windows does.
- **Floats and structure results at the ABI.** winrun is built with soft
  floats.
  - Methods with `FLOAT` arguments in the first four slots enter through
    assembly stubs that move the XMM register into the slot's integer
    register (as `gdiplus.rs` does).
  - Methods that return a `FLOAT` leave through a stub that moves EAX
    into XMM0.
  - Methods that return a structure take the result's address after
    `this`, which is how the Microsoft C++ ABI passes it for member
    functions.
- **The fixture is C++.** The C declarations in MinGW's `d2d1.h` return
  structures by value, which disagrees with the ABI that Direct2D has on
  Windows. `d2d.cpp` uses the C++ declarations, which pass the result's
  address.

## Consequences
- `d2d.exe` runs at every desktop boot. It checks, pixel by pixel:
  - a solid rectangle with exact edges;
  - brush opacity;
  - an anti-aliased ellipse (area within 1 % of pi r^2) and an aliased
    one with hard edges;
  - linear (clamp and mirror) and radial gradients;
  - lines, dashes and outlines;
  - both path fill modes;
  - arcs;
  - geometry queries;
  - rotation, clips and 192 DPI;
  - a stretched bitmap;
  - the `EndDraw` errors and tags;
  - a window target read back with `GetPixel`.
- Drawing runs on the CPU in soft floats. That is fast enough for user
  interfaces of modest size, not for animation at full screen.
- Interface facts (vtable orders, structure layouts, constants, GUIDs)
  come from Microsoft's documentation and the MinGW-w64 headers (public
  domain). The identifier of `ID2D1HwndRenderTarget`, which those headers
  omit, was checked against the SharpDX API documentation. The arc
  conversion follows the formulas in the SVG specification's
  implementation notes (W3C). No code from another implementation was
  used.
