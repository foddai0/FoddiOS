/* DXGI and the first part of Direct3D 11 (ADR-0120): the factory, the
 * software adapter and its output, a Direct3D 11 device, and swap chains
 * on a window: a flip-model one made with CreateSwapChainForHwnd and a
 * blit-model one made with D3D11CreateDeviceAndSwapChain. Each swap
 * chain is cleared with ClearRenderTargetView (and drawn on through GDI
 * with IDXGISurface1::GetDC) and presented; every check reads the
 * window's pixels back with GetPixel.
 *
 * Exit code 73 when every check passes.
 */
#define COBJMACROS
#define INITGUID
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d11.h>
#include <dxgi1_6.h>
#include <stdio.h>

static int failures;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("dxgi.exe: FAILED: %s\n", what);         \
            failures++;                                     \
        }                                                   \
    } while (0)

#define OK(call) CHECK(SUCCEEDED(call), #call)

static HWND window;

/* The colour of the window's client pixel (x, y) as 0xRRGGBB. */
static unsigned pixel(int x, int y)
{
    HDC dc = GetDC(window);
    COLORREF c = GetPixel(dc, x, y);
    ReleaseDC(window, dc);
    return (GetRValue(c) << 16) | (GetGValue(c) << 8) | GetBValue(c);
}

static void clear(ID3D11DeviceContext *ctx, ID3D11RenderTargetView *rtv, float r, float g, float b)
{
    const float colour[4] = {r, g, b, 1.0f};
    ID3D11DeviceContext_ClearRenderTargetView(ctx, rtv, colour);
}

static void factory_checks(IDXGIAdapter1 **adapter_out)
{
    IDXGIFactory1 *factory = NULL;
    OK(CreateDXGIFactory1(&IID_IDXGIFactory1, (void **)&factory));
    if (!factory)
        return;
    IDXGIFactory6 *f6 = NULL;
    CHECK(SUCCEEDED(IDXGIFactory1_QueryInterface(factory, &IID_IDXGIFactory6, (void **)&f6)), "IDXGIFactory6");
    if (f6)
        IDXGIFactory6_Release(f6);

    IDXGIAdapter1 *adapter = NULL, *none = NULL;
    OK(IDXGIFactory1_EnumAdapters1(factory, 0, &adapter));
    CHECK(IDXGIFactory1_EnumAdapters1(factory, 1, &none) == DXGI_ERROR_NOT_FOUND && !none, "one adapter");
    DXGI_ADAPTER_DESC1 desc;
    OK(IDXGIAdapter1_GetDesc1(adapter, &desc));
    CHECK(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE, "a software adapter");
    printf("dxgi.exe: adapter '%ls', software %d\n", desc.Description, (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0);

    IDXGIOutput *output = NULL, *no_output = NULL;
    OK(IDXGIAdapter1_EnumOutputs(adapter, 0, &output));
    CHECK(IDXGIAdapter1_EnumOutputs(adapter, 1, &no_output) == DXGI_ERROR_NOT_FOUND, "one output");
    if (output) {
        DXGI_OUTPUT_DESC od;
        OK(IDXGIOutput_GetDesc(output, &od));
        RECT r = od.DesktopCoordinates;
        CHECK(od.AttachedToDesktop && r.right == GetSystemMetrics(SM_CXSCREEN) && r.bottom == GetSystemMetrics(SM_CYSCREEN),
              "the output is the screen");
        CHECK(od.Monitor == MonitorFromWindow(window, MONITOR_DEFAULTTOPRIMARY), "the output's monitor");
        UINT n = 0;
        OK(IDXGIOutput_GetDisplayModeList(output, DXGI_FORMAT_B8G8R8A8_UNORM, 0, &n, NULL));
        DXGI_MODE_DESC mode = {0};
        if (n == 1)
            OK(IDXGIOutput_GetDisplayModeList(output, DXGI_FORMAT_B8G8R8A8_UNORM, 0, &n, &mode));
        CHECK(n == 1 && mode.Width == (UINT)r.right && mode.RefreshRate.Numerator == 60, "the screen's mode");
        printf("dxgi.exe: output %ldx%ld, %u mode(s) at %u Hz\n", r.right, r.bottom, n, mode.RefreshRate.Numerator);
        IDXGIOutput_Release(output);
    }
    IDXGIFactory1_Release(factory);
    *adapter_out = adapter;
}

static void flip_checks(IDXGIAdapter1 *adapter)
{
    const D3D_FEATURE_LEVEL levels[] = {D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0};
    ID3D11Device *device = NULL;
    ID3D11DeviceContext *ctx = NULL;
    D3D_FEATURE_LEVEL level = 0;
    CHECK(D3D11CreateDevice((IDXGIAdapter *)adapter, D3D_DRIVER_TYPE_UNKNOWN, NULL, D3D11_CREATE_DEVICE_DEBUG, levels, 2,
                            D3D11_SDK_VERSION, &device, &level, &ctx) == DXGI_ERROR_SDK_COMPONENT_MISSING,
          "no debug layer");
    OK(D3D11CreateDevice((IDXGIAdapter *)adapter, D3D_DRIVER_TYPE_UNKNOWN, NULL, 0, levels, 2, D3D11_SDK_VERSION, &device,
                         &level, &ctx));
    if (!device || !ctx)
        return;
    CHECK(level == D3D_FEATURE_LEVEL_11_1 && ID3D11Device_GetFeatureLevel(device) == level, "feature level 11_1");

    IDXGIDevice1 *dxgi_device = NULL;
    IDXGIAdapter *device_adapter = NULL;
    OK(ID3D11Device_QueryInterface(device, &IID_IDXGIDevice1, (void **)&dxgi_device));
    OK(IDXGIDevice1_GetAdapter(dxgi_device, &device_adapter));
    DXGI_ADAPTER_DESC a1, a2;
    IDXGIAdapter_GetDesc(device_adapter, &a1);
    IDXGIAdapter1_GetDesc(adapter, &a2);
    CHECK(a1.AdapterLuid.LowPart == a2.AdapterLuid.LowPart, "the device's adapter");
    IDXGIFactory2 *factory = NULL;
    OK(IDXGIAdapter_GetParent(device_adapter, &IID_IDXGIFactory2, (void **)&factory));
    IDXGIAdapter_Release(device_adapter);
    IDXGIDevice1_Release(dxgi_device);
    if (!factory)
        return;

    DXGI_SWAP_CHAIN_DESC1 sd = {0};
    sd.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    sd.SampleDesc.Count = 1;
    sd.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    sd.BufferCount = 1;
    sd.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
    sd.Flags = DXGI_SWAP_CHAIN_FLAG_GDI_COMPATIBLE;
    IDXGISwapChain1 *swap = NULL;
    CHECK(IDXGIFactory2_CreateSwapChainForHwnd(factory, (IUnknown *)device, window, &sd, NULL, NULL, &swap) ==
              DXGI_ERROR_INVALID_CALL,
          "a flip model needs two buffers");
    sd.BufferCount = 2;
    OK(IDXGIFactory2_CreateSwapChainForHwnd(factory, (IUnknown *)device, window, &sd, NULL, NULL, &swap));
    if (!swap)
        return;
    RECT client;
    GetClientRect(window, &client);
    DXGI_SWAP_CHAIN_DESC1 got;
    OK(IDXGISwapChain1_GetDesc1(swap, &got));
    CHECK(got.Width == (UINT)client.right && got.Height == (UINT)client.bottom, "the buffers take the client size");

    ID3D11Texture2D *buffer = NULL;
    OK(IDXGISwapChain1_GetBuffer(swap, 0, &IID_ID3D11Texture2D, (void **)&buffer));
    ID3D11RenderTargetView *rtv = NULL;
    OK(ID3D11Device_CreateRenderTargetView(device, (ID3D11Resource *)buffer, NULL, &rtv));
    ID3D11DeviceContext_OMSetRenderTargets(ctx, 1, &rtv, NULL);
    clear(ctx, rtv, 0.2f, 0.4f, 0.8f);
    OK(IDXGISwapChain1_Present(swap, 0, 0));
    int cx = client.right / 2, cy = client.bottom / 2;
    CHECK(pixel(cx, cy) == 0x3366cc, "the cleared buffer is in the window");
    clear(ctx, rtv, 0.0f, 1.0f, 0.0f);
    OK(IDXGISwapChain1_Present(swap, 1, 0));
    CHECK(pixel(cx, cy) == 0x00ff00 && pixel(0, 0) == 0x00ff00, "the second frame is in the window");
    printf("dxgi.exe: flip swap chain %ux%u with %u buffers presented two frames\n", got.Width, got.Height, got.BufferCount);

    /* Buffer renaming: buffer 0 now holds the frame before last; GDI draws
     * on it through the surface's device context. */
    IDXGISurface1 *surface = NULL;
    OK(ID3D11Texture2D_QueryInterface(buffer, &IID_IDXGISurface1, (void **)&surface));
    HDC dc = NULL;
    if (surface)
        OK(IDXGISurface1_GetDC(surface, FALSE, &dc));
    if (dc) {
        CHECK(GetPixel(dc, cx, cy) == RGB(0x33, 0x66, 0xcc), "buffer 0 holds the frame before last");
        HBRUSH yellow = CreateSolidBrush(RGB(255, 255, 0));
        RECT box = {0, 0, 20, 10};
        FillRect(dc, &box, yellow);
        DeleteObject(yellow);
        OK(IDXGISurface1_ReleaseDC(surface, NULL));
        OK(IDXGISwapChain1_Present(swap, 0, 0));
        CHECK(pixel(5, 5) == 0xffff00 && pixel(cx, cy) == 0x3366cc, "GDI drew on the buffer");
        printf("dxgi.exe: GDI drew on a swap chain buffer through IDXGISurface1::GetDC\n");
    }
    if (surface)
        IDXGISurface1_Release(surface);

    CHECK(IDXGISwapChain1_ResizeBuffers(swap, 0, 160, 120, DXGI_FORMAT_UNKNOWN, sd.Flags) == DXGI_ERROR_INVALID_CALL,
          "no resize while the program holds a buffer");
    ID3D11DeviceContext_ClearState(ctx);
    ID3D11RenderTargetView_Release(rtv);
    ID3D11Texture2D_Release(buffer);
    OK(IDXGISwapChain1_ResizeBuffers(swap, 0, 160, 120, DXGI_FORMAT_UNKNOWN, sd.Flags));
    OK(IDXGISwapChain1_GetBuffer(swap, 0, &IID_ID3D11Texture2D, (void **)&buffer));
    rtv = NULL;
    if (buffer) {
        D3D11_TEXTURE2D_DESC td;
        ID3D11Texture2D_GetDesc(buffer, &td);
        CHECK(td.Width == 160 && td.Height == 120 && (td.BindFlags & D3D11_BIND_RENDER_TARGET), "resized buffers");
        OK(ID3D11Device_CreateRenderTargetView(device, (ID3D11Resource *)buffer, NULL, &rtv));
    }
    if (rtv) {
        clear(ctx, rtv, 1.0f, 1.0f, 1.0f);
        OK(IDXGISwapChain1_Present(swap, 0, 0));
        CHECK(pixel(client.right - 1, client.bottom - 1) == 0xffffff, "a smaller buffer is stretched over the window");
        printf("dxgi.exe: resized to 160x120 and stretched over the window\n");
        ID3D11RenderTargetView_Release(rtv);
    }
    if (buffer)
        ID3D11Texture2D_Release(buffer);
    IDXGISwapChain1_Release(swap);
    IDXGIFactory2_Release(factory);
    ID3D11DeviceContext_Release(ctx);
    ULONG left = ID3D11Device_Release(device);
    CHECK(left == 0, "the device is gone");
}

static void blit_checks(void)
{
    DXGI_SWAP_CHAIN_DESC sd = {0};
    sd.BufferDesc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    sd.SampleDesc.Count = 1;
    sd.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    sd.BufferCount = 1;
    sd.OutputWindow = window;
    sd.Windowed = TRUE;
    sd.SwapEffect = DXGI_SWAP_EFFECT_DISCARD;
    IDXGISwapChain *swap = NULL;
    ID3D11Device *device = NULL;
    ID3D11DeviceContext *ctx = NULL;
    D3D_FEATURE_LEVEL level = 0;
    OK(D3D11CreateDeviceAndSwapChain(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, NULL, 0, D3D11_SDK_VERSION, &sd, &swap,
                                     &device, &level, &ctx));
    if (!swap || !device || !ctx)
        return;
    CHECK(level == D3D_FEATURE_LEVEL_11_0, "the default feature level");
    ID3D11Texture2D *buffer = NULL;
    ID3D11RenderTargetView *rtv = NULL;
    OK(IDXGISwapChain_GetBuffer(swap, 0, &IID_ID3D11Texture2D, (void **)&buffer));
    if (buffer)
        OK(ID3D11Device_CreateRenderTargetView(device, (ID3D11Resource *)buffer, NULL, &rtv));
    if (rtv) {
        clear(ctx, rtv, 1.0f, 0.0f, 1.0f);
        OK(IDXGISwapChain_Present(swap, 0, 0));
        CHECK(pixel(30, 30) == 0xff00ff, "an RGBA buffer is shown in the right colours");
        ID3D11RenderTargetView_Release(rtv);
    }
    DXGI_SWAP_CHAIN_DESC got;
    OK(IDXGISwapChain_GetDesc(swap, &got));
    CHECK(got.OutputWindow == window && got.BufferCount == 1, "the blit swap chain's description");
    printf("dxgi.exe: D3D11CreateDeviceAndSwapChain: %ux%u RGBA, presented\n", got.BufferDesc.Width, got.BufferDesc.Height);
    if (buffer)
        ID3D11Texture2D_Release(buffer);
    IDXGISwapChain_Release(swap);
    ID3D11DeviceContext_Release(ctx);
    ID3D11Device_Release(device);
}

int main(void)
{
    WNDCLASSW wc = {0};
    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"FoddiDxgi";
    RegisterClassW(&wc);
    window = CreateWindowExW(0, wc.lpszClassName, L"DXGI", WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT, 360, 260, NULL,
                             NULL, wc.hInstance, NULL);
    CHECK(window != NULL, "CreateWindowEx");
    ShowWindow(window, SW_SHOW);
    UpdateWindow(window);

    IDXGIAdapter1 *adapter = NULL;
    factory_checks(&adapter);
    if (adapter) {
        flip_checks(adapter);
        IDXGIAdapter1_Release(adapter);
    }
    blit_checks();
    DestroyWindow(window);
    if (failures) {
        printf("dxgi.exe: %d check(s) FAILED\n", failures);
        return 1;
    }
    printf("dxgi.exe: All DXGI checks passed\n");
    return 73;
}
