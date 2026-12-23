# ADR-0121: Direct3D 11 drawing: DXBC shaders and a software rasterizer

- Status: accepted (2026-12-21)

## Context
Day 33 of the Windows plan (ADR-0040). After days 31 and 32 (ADR-0120,
ADR-0089), winrun's Direct3D 11 device has resources, views, copies and
clears, but it cannot draw. Drawing needs three things:
- shaders, which programs hand over as compiled DXBC bytecode;
- the pipeline state objects;
- a rasterizer that turns triangles into pixels the way Direct3D
  specifies.

FoddiOS has no GPU driver that could run shaders (the NVIDIA work of
ADR-0049 is far from that). Everything therefore runs on the CPU. winrun
is built without SSE, so its float arithmetic is done in software.

## Decision
- **DXBC is decoded once and interpreted.**
  - `api/dxbc.rs` reads the container and its signatures (`ISGN`,
    `OSGN` and their later variants).
  - It decodes the Shader Model 4/5 token stream into instructions with
    their jumps resolved. A shader the decoder cannot handle is refused
    at `Create*Shader` with `E_INVALIDARG`, and winrun prints the reason.
  - Registers hold 32-bit patterns. Each instruction reads them as floats
    or as integers, and its source modifiers act accordingly: negation is
    a sign flip for floats and a two's-complement negation for integers.
- **Supported instructions.** Day 33 covers what simple shaders use:
  - arithmetic, comparison, integer, bit and conversion instructions;
  - `if`/`else`, `loop`, `break(c)`, `continue(c)`, `ret(c)`, `discard`;
  - constant buffers, the immediate constant buffer, indexable temporaries
    and relative indices.
  - Sampling, `switch`, subroutines and the geometry, hull, domain and
    compute stages are left for later days. Their opcodes make shader
    creation fail with a message.
- **The container's checksum is not checked.** winrun runs what the
  program gives it, and a check would only refuse shaders.
- **The rasterizer follows the Direct3D 11 rules.**
  - Clipping is done in homogeneous space against w > 0, the x and y
    guard band, and 0 ≤ z ≤ w (when depth clipping is on).
  - Vertices are snapped to 1/256 of a pixel, and edge functions are
    evaluated in 64-bit integers.
  - The top-left rule decides pixel centres that lie on an edge. Two
    triangles that share an edge therefore cover each pixel along it
    exactly once.
  - Attributes are interpolated with perspective correction, except for
    `constant` and `noperspective` inputs.
  - The depth test runs before the pixel shader when the shader can
    neither discard pixels nor write depth, and after it otherwise.
  - Blending covers all blend factors and operations, and the per-channel
    write mask.
  - Front faces are clockwise unless `FrontCounterClockwise` is set.
- **Missing state uses Direct3D's defaults.** Without a blend, depth or
  rasterizer state, the device behaves as Direct3D does: no blending, a
  `LESS` depth test with writes, and solid fill with back faces culled.
- **Test shaders are assembled by `tools/dxbcasm.py`.** The HLSL
  compiler runs only on Windows. `tools/dxbcasm.py` writes the
  bytecode from the assembly syntax Microsoft documents. The test
  program's shaders live as assembly in
  `userland/win/fixtures/mingw/d3d11draw.dxasm`. The tool and the
  interpreter are both written from Microsoft's public description of the
  tokenized program format, and the container and signature layouts are the
  interface facts in Microsoft's open-source DirectXShaderCompiler
  (`DxilContainer.h`); no code was copied. With a zero checksum, the
  assembled blobs are valid on FoddiOS only, not on Windows. Day 34 checks the interpreter against shaders
  that Microsoft's compiler produced (ANGLE's).

## Consequences
- Simple Direct3D 11 programs draw correctly, but slowly. Every pixel
  runs the interpreter in software floating point. A full-window draw at
  desktop sizes takes a noticeable fraction of a second. A shader
  compiler to native code, and SSE in winrun, are the ways to make it
  faster later.
- `d3d11draw.exe` checks the result pixel by pixel at every boot:
  - a shaded triangle and its depth values;
  - blending behind a nearer triangle;
  - culling;
  - the fill rule across a shared diagonal;
  - `discard`;
  - perspective-correct interpolation.
- Not yet supported: stencil tests, wireframe fill, lines and points,
  instancing, multisampling, and sampling textures (day 34). Each is
  reported once when a draw uses it.
