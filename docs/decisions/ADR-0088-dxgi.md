# ADR-0088: DXGI, a software adapter, and the start of Direct3D 11

- Status: accepted (2026-12-21)

## Context
Day 31 of the Windows plan (ADR-0040, the second 30 days). Chromium,
Electron and with them Claude Desktop draw through ANGLE on Direct3D 11,
and present through DXGI swap chains. FoddiOS has no GPU driver that
Windows programs can use, so everything has to be drawn by the CPU. A
DXGI swap chain also cannot exist without a Direct3D device: the device
is a parameter of every `CreateSwapChain*` call. Day 32 is planned for the
Direct3D 11 resources, day 33 for drawing.

## Decision
- **dxgi.dll** in winrun (`api/dxgi.rs`), from Microsoft's public
  documentation. It has the factory (`IDXGIFactory` to `IDXGIFactory6`,
  made by `CreateDXGIFactory`, `1` and `2`), one adapter (`IDXGIAdapter`
  to `4`), one output (`IDXGIOutput` to `6`), and swap chains on windows
  (`IDXGISwapChain` to `4`), made with `CreateSwapChain` and
  `CreateSwapChainForHwnd`.
- **One software adapter.** It is named "FoddiOS Software Renderer" and
  has the `DXGI_ADAPTER_FLAG_SOFTWARE` flag. Its vendor and device IDs are
  0, because there is no PCI device behind it: we do not borrow another
  vendor's IDs. It reports 512 MiB of shared memory and no dedicated
  memory. Its one output is the screen, at 60 Hz, in 8-bit RGBA and BGRA
  formats. Windows' WARP adapter has no outputs, but this adapter does,
  because it is the one that shows the desktop.
- **Swap chains present through GDI.** The buffers are 32-bit pixels.
  `Present` draws buffer 0 into the window's client area, stretched or
  not as `DXGI_SCALING` asks, with the window's GDI device context, then
  shows the window. The flip models need at least 2 buffers. After each
  present the buffers' pixels rotate, so buffer 0 is always the next one
  to draw into, as with Direct3D 11's buffer renaming. The blit models
  (`DISCARD`, `SEQUENTIAL`) have one buffer. `ResizeBuffers` refuses while
  the program still holds a buffer, as DXGI documents. A sync interval
  waits for that many 60 Hz frame boundaries.
- **Not provided**, with the errors DXGI documents for each:
  - full-screen modes: `SetFullscreenState(TRUE)` answers
    `DXGI_ERROR_NOT_CURRENTLY_AVAILABLE`, and a swap chain made
    full-screen stays windowed;
  - gamma control, output duplication, stereo, HDR metadata and tearing;
  - composition and CoreWindow swap chains: these come with
    DirectComposition, in a later day;
  - multisampled back buffers;
  - the DXGI debug layer.
- **d3d11.dll, first part** (`api/d3d11.rs`). This part has:
  - `D3D11CreateDevice` and `D3D11CreateDeviceAndSwapChain`. The highest
    feature level is 11_1. When the program names no levels, it gets 11_0,
    as on Windows. The debug flag answers
    `DXGI_ERROR_SDK_COMPONENT_MISSING`, as on a machine without the SDK.
  - the device, with `IDXGIDevice1`;
  - the immediate context;
  - 2D textures with one mip level, one slice and four 8-bit channels,
    which include the swap chain buffers. Their DXGI side is
    `IDXGISurface1`, with `GetDC` for GDI-compatible buffers, and
    `IDXGIResource`;
  - render target views;
  - `OMSetRenderTargets` and `ClearRenderTargetView`, with sRGB encoding
    for sRGB formats.

  Every other device and context method is in its vtable as a reported
  missing method (ADR-0087), with its interface and name, for example
  `ID3D11DeviceContext::Draw`. A program that calls one gets the
  missing-function dialog and the log line, and ends. Days 32 to 34 fill
  them in.
- **Objects with several interfaces** (`dxgi::Obj`): a texture is an
  `ID3D11Texture2D`, an `IDXGISurface1` and an `IDXGIResource` at once.
  It has one vtable pointer for each, 8 bytes apart, and one count for all
  of them. The methods are generic over the type and the interface's
  index. `SetPrivateData` and `SetPrivateDataInterface` work on every
  object. Programs use them to name objects for debugging.
- **Test**: `dxgi.exe` (MinGW, `userland/win/fixtures/mingw/dxgi.c`)
  runs in the first boot of the desktop test. It checks:
  - the adapter and the output;
  - a flip swap chain that it clears twice and presents;
  - the frame before last in buffer 0, drawn on with GDI through
    `GetDC`;
  - the refused and the allowed `ResizeBuffers`, and stretching;
  - a blit RGBA swap chain from `D3D11CreateDeviceAndSwapChain`.

  Each check reads the window's pixels back.

## Consequences
- Programs can find an adapter and an output and make a device and a swap
  chain. Programs that only clear and present work now. Programs that draw
  get a clear report of the first Direct3D method they need.
- Everything is drawn by the CPU: there will be no hardware acceleration
  for Windows programs until FoddiOS has a GPU driver they can use. The
  swap chain path (GDI into the window surface) costs one copy of each
  frame.
- Programs that test vendor IDs to pick a code path will see no vendor.
