# ADR-0091: Direct3D 11 textures in shaders, quads of pixels and instancing

- Status: accepted (2026-12-22)

## Context
Day 34 of the Windows plan (ADR-0040). Day 33 (ADR-0090) gave winrun a
rasterizer and a DXBC interpreter, but shaders could not read textures.
Nearly every real program samples textures, and Chromium's compositor
does little else.

Sampling with an implicit mip level needs the derivatives of the
texture coordinates across neighbouring pixels. Direct3D defines these
on 2 x 2 quads of pixels that run the shader together.

## Decision
- **The interpreter runs lanes together.** `dxbc::run_quad` executes a
  pixel shader for the four pixels of a quad, one instruction at a time,
  with an execution mask.
  - Structured control flow keeps a stack of frames, so lanes can take
    different sides of an `if` or leave a loop at different iterations:
    - an `if` frame records the lanes active before it and those that
      take the `else`;
    - a loop frame records the lanes active before the loop, those that
      left with `break`, and those waiting at `continue`.
  - Lanes that `ret` or `discard` stop for good.
  - Derivatives (`deriv_rtx`, `deriv_rty` and the implicit level of
    `sample`) are the fine differences between neighbouring lanes.
  - Pixels of a quad outside the triangle run as helpers. Their results
    feed the derivatives and are never written.
  - Quads are used only when the program takes derivatives. Other pixel
    shaders and vertex shaders run one lane at a time, as before.
- **Textures are reached through a trait.** The interpreter calls
  `dxbc::Resources`, so `dxbc.rs` knows nothing of Direct3D objects.
  `api/d3d11tex.rs` implements the trait over a stage's shader resource
  views and samplers. It covers:
  - texel formats read as shader values: normalized, float, integer,
    sRGB decoded to linear, and depth;
  - the five address modes and border colours;
  - point and linear filtering, within and between mip levels;
  - the level of detail from the derivatives, the sampler's bias and its
    level range;
  - comparison sampling;
  - `ld`, and `resinfo` with its three return types;
  - immediate texel offsets.

  Anisotropic filters are treated as linear, and say so once.
- **Instancing.** `DrawInstanced` and `DrawIndexedInstanced` run the
  vertex shader per instance.
  - Per-instance elements advance every `InstanceDataStepRate`
    instances, starting at the draw's first instance.
  - `SV_InstanceID` counts from 0.
- **The ANGLE check moves to its own day (34b).** Building ANGLE's sample
  needs ANGLE's build system and a pinned toolchain. That is as large as
  a day of its own. Day 34 is checked by `d3d11tex.exe`:
  - point sampling of a checker, exact pixel by pixel;
  - linear filtering;
  - mip levels chosen by derivatives;
  - wrap and border addressing;
  - `resinfo` with `ld`;
  - four instances with per-instance data.

## Consequences
- Pixel shaders that sample cost about four times as much per quad edge
  pixel, because of the helpers. Interiors cost the same.
- Not yet supported:
  - block-compressed textures in shaders (they read as zero, and say so);
  - buffers as shader resources;
  - 1D, 3D and cube textures;
  - `gather4`;
  - unordered access views.
