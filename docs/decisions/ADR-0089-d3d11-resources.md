# ADR-0089: Direct3D 11 resources and the immediate context's state

- Status: accepted (2026-12-21)

## Context
Day 32 of the Windows plan (ADR-0040). Day 31 (ADR-0120) gave winrun a
Direct3D 11 device that can only clear the four-channel 8-bit textures of
swap chains. Drawing (day 33) needs the resources that a draw reads and
writes, the state that says how it reads them, and the copies programs
use to upload data and read results back.

## Decision
- **Resources keep their contents in memory, laid out as a mapped
  subresource is.**
  - Rows of texels (or, for block-compressed formats, rows of 4 x 4
    blocks) are `pitch` bytes apart, with no padding beyond the row.
  - Subresources follow each other in Direct3D's order: mip level
    fastest, then array slice.
  - `Map` hands out a pointer to this memory itself. There is no GPU copy
    to keep in step, so `Unmap` has nothing to do.
- **Buffers** (`CreateBuffer`) of every usage and bind flag.
- **2D textures** (`CreateTexture2D`):
  - mip levels, including the full chain when the program asks for 0,
    and up to 2048 array slices;
  - all uncompressed DXGI formats of 1 to 16 bytes per texel, depth
    formats included;
  - BC1 to BC7, stored and copied as blocks; decoding them comes with
    sampling.
  - Multisampled textures, 1D and 3D textures are not provided yet.
- **Views**: render target, shader resource and depth-stencil views of 2D
  textures and 2D texture arrays (any mip level and slice range), and
  shader resource views of buffers. A view's format must equal the
  resource's, or belong to the typeless group the resource's format names,
  as Direct3D requires.
- **Clears**:
  - `ClearRenderTargetView` packs the float colour into the view's format
    for the formats a render target can have: 8-bit UNORM and sRGB,
    16-bit UNORM, 16- and 32-bit float, and 10:10:10:2.
  - `ClearDepthStencilView` clears depth and stencil, together or apart,
    in D16, D24S8, D32 and D32S8X24.
  - The depth value comes in an SSE register, which winrun's soft-float
    Rust code cannot read. A small assembly entry moves it into a general
    register first.
- **Copies**:
  - `CopyResource` copies between resources of the same shape;
  - `CopySubresourceRegion` copies a box, in blocks for block formats;
  - `UpdateSubresource` copies from the program's memory into a box.
- **State the next days read**:
  - the input layout, vertex buffers, index buffer and primitive
    topology;
  - viewports and scissor rectangles;
  - render targets with their depth-stencil view.

  Each has its `Get` method and `ClearState`. Shaders, input layouts,
  samplers, blend, depth and rasterizer states, and the draws stay
  reported missing methods until day 33.
- **Code layout**: `api/d3d11.rs` keeps device creation and the device,
  `api/d3d11res.rs` the resources and views, `api/d3d11ctx.rs` the
  immediate context.
- **Test**: `d3d11res.exe` (MinGW) runs in the first boot of the desktop
  test. It checks:
  - buffer copies, a region of a dynamic buffer and `UpdateSubresource`;
  - the first contents of a 64 x 64 texture with 7 levels and 2 slices,
    an update of mip 1 of slice 1, and a shader resource view over all
    of it;
  - a half-float clear and a depth-stencil clear;
  - a region copy between BC1 textures;
  - the input assembler's and the viewports' state, and `ClearState`.

  It reads every result back through a staging resource.

## Consequences
- Programs can create their resources, upload data and read it back.
  Their first draw names the missing method in the report.
- Contents live in winrun's heap: big textures use as much memory as on a
  GPU, plus nothing for a second copy.
