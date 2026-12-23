/* Drawing with Direct3D 11 (ADR-0121): vertex and pixel shaders in DXBC
 * bytecode (assembled by tools/dxbcasm.py from d3d11draw.dxasm), input
 * layouts, constant buffers, Draw and DrawIndexed, the depth test,
 * blending, culling, the top-left fill rule, discard and perspective-
 * correct interpolation. Every check reads the render target's pixels
 * back through a staging texture.
 *
 * Exit code 75 when every check passes.
 */
#define COBJMACROS
#define INITGUID
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d11.h>
#include <stdio.h>
#include <string.h>

#include "d3d11draw_shaders.h"

static int failures;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("d3d11draw.exe: FAILED: %s\n", what);    \
            failures++;                                     \
        }                                                   \
    } while (0)

#define OK(call) CHECK(SUCCEEDED(call), #call)

#define W 64
#define H 64

static ID3D11Device *dev;
static ID3D11DeviceContext *ctx;
static ID3D11Texture2D *target, *depth, *readback, *depth_readback;
static ID3D11RenderTargetView *rtv;
static ID3D11DepthStencilView *dsv;
static unsigned char pixels[H][W][4];
static UINT depths[H][W];

struct vertex {
    float pos[4];
    float colour[4];
};

static ID3D11Buffer *make_buffer(UINT size, UINT bind, const void *first)
{
    D3D11_BUFFER_DESC d = {size, D3D11_USAGE_DEFAULT, bind, 0, 0, 0};
    D3D11_SUBRESOURCE_DATA init = {first, 0, 0};
    ID3D11Buffer *b = NULL;
    OK(ID3D11Device_CreateBuffer(dev, &d, first ? &init : NULL, &b));
    return b;
}

static ID3D11Texture2D *make_texture(DXGI_FORMAT f, D3D11_USAGE usage, UINT bind, UINT cpu)
{
    D3D11_TEXTURE2D_DESC d = {W, H, 1, 1, f, {1, 0}, usage, bind, cpu, 0};
    ID3D11Texture2D *t = NULL;
    OK(ID3D11Device_CreateTexture2D(dev, &d, NULL, &t));
    return t;
}

/* The render target's pixels and the depth buffer's depths. */
static void read_back(void)
{
    D3D11_MAPPED_SUBRESOURCE m;
    int y;
    ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)readback, (ID3D11Resource *)target);
    OK(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)readback, 0, D3D11_MAP_READ, 0, &m));
    for (y = 0; y < H; y++)
        memcpy(pixels[y], (unsigned char *)m.pData + y * m.RowPitch, W * 4);
    ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)readback, 0);
    ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)depth_readback, (ID3D11Resource *)depth);
    OK(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)depth_readback, 0, D3D11_MAP_READ, 0, &m));
    for (y = 0; y < H; y++)
        memcpy(depths[y], (unsigned char *)m.pData + y * m.RowPitch, W * 4);
    ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)depth_readback, 0);
}

static void clear(float r, float g, float b, float a)
{
    float c[4] = {r, g, b, a};
    ID3D11DeviceContext_ClearRenderTargetView(ctx, rtv, c);
    ID3D11DeviceContext_ClearDepthStencilView(ctx, dsv, D3D11_CLEAR_DEPTH | D3D11_CLEAR_STENCIL, 1.0f, 0);
}

static int close_to(int v, int want, int slack)
{
    return v >= want - slack && v <= want + slack;
}

static ID3D11Buffer *vertices(const struct vertex *v, UINT n)
{
    ID3D11Buffer *b = make_buffer(n * sizeof *v, D3D11_BIND_VERTEX_BUFFER, v);
    UINT stride = sizeof *v, offset = 0;
    ID3D11DeviceContext_IASetVertexBuffers(ctx, 0, 1, &b, &stride, &offset);
    return b;
}

static int count_pixels(int r, int g, int b)
{
    int x, y, n = 0;
    for (y = 0; y < H; y++)
        for (x = 0; x < W; x++)
            if (pixels[y][x][0] == r && pixels[y][x][1] == g && pixels[y][x][2] == b)
                n++;
    return n;
}

int main(void)
{
    D3D_FEATURE_LEVEL level;
    ID3D11VertexShader *vs, *vs_clip;
    ID3D11PixelShader *ps, *ps_right, *ps_quarter, *bad;
    ID3D11InputLayout *layout, *layout4, *bad_layout;
    ID3D11Buffer *cb, *vb, *ib;
    ID3D11BlendState *alpha, *add;
    ID3D11RasterizerState *no_cull;
    ID3D11DepthStencilState *no_depth;
    D3D11_VIEWPORT vp = {0, 0, W, H, 0, 1};
    char line[160];
    int x, y, ok;

    OK(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, NULL, 0, D3D11_SDK_VERSION, &dev, &level, &ctx));
    if (!dev)
        return 1;
    target = make_texture(DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET, 0);
    depth = make_texture(DXGI_FORMAT_D24_UNORM_S8_UINT, D3D11_USAGE_DEFAULT, D3D11_BIND_DEPTH_STENCIL, 0);
    readback = make_texture(DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ);
    depth_readback = make_texture(DXGI_FORMAT_D24_UNORM_S8_UINT, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ);
    OK(ID3D11Device_CreateRenderTargetView(dev, (ID3D11Resource *)target, NULL, &rtv));
    OK(ID3D11Device_CreateDepthStencilView(dev, (ID3D11Resource *)depth, NULL, &dsv));
    ID3D11DeviceContext_OMSetRenderTargets(ctx, 1, &rtv, dsv);
    ID3D11DeviceContext_RSSetViewports(ctx, 1, &vp);

    /* Shaders, a layout and the states. */
    OK(ID3D11Device_CreateVertexShader(dev, vs_colour_bc, sizeof vs_colour_bc, NULL, &vs));
    OK(ID3D11Device_CreateVertexShader(dev, vs_clip_bc, sizeof vs_clip_bc, NULL, &vs_clip));
    OK(ID3D11Device_CreatePixelShader(dev, ps_colour_bc, sizeof ps_colour_bc, NULL, &ps));
    OK(ID3D11Device_CreatePixelShader(dev, ps_right_bc, sizeof ps_right_bc, NULL, &ps_right));
    OK(ID3D11Device_CreatePixelShader(dev, ps_quarter_bc, sizeof ps_quarter_bc, NULL, &ps_quarter));
    CHECK(ID3D11Device_CreatePixelShader(dev, vs_colour_bc, sizeof vs_colour_bc, NULL, &bad) == E_INVALIDARG,
          "a vertex shader is refused as a pixel shader");
    CHECK(ID3D11Device_CreatePixelShader(dev, "nonsense", 8, NULL, &bad) == E_INVALIDARG,
          "bytes that are no shader are refused");
    {
        D3D11_INPUT_ELEMENT_DESC e[2] = {
            {"POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0},
            {"COLOR", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 16, D3D11_INPUT_PER_VERTEX_DATA, 0},
        };
        D3D11_INPUT_ELEMENT_DESC e4[2] = {
            {"POSITION", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0},
            {"COLOR", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, D3D11_APPEND_ALIGNED_ELEMENT,
             D3D11_INPUT_PER_VERTEX_DATA, 0},
        };
        OK(ID3D11Device_CreateInputLayout(dev, e, 2, vs_colour_bc, sizeof vs_colour_bc, &layout));
        OK(ID3D11Device_CreateInputLayout(dev, e4, 2, vs_clip_bc, sizeof vs_clip_bc, &layout4));
        CHECK(ID3D11Device_CreateInputLayout(dev, e, 1, vs_colour_bc, sizeof vs_colour_bc, &bad_layout) == E_INVALIDARG,
              "a layout without the shader's COLOR is refused");
    }
    {
        D3D11_BLEND_DESC b;
        memset(&b, 0, sizeof b);
        b.RenderTarget[0].BlendEnable = TRUE;
        b.RenderTarget[0].SrcBlend = D3D11_BLEND_SRC_ALPHA;
        b.RenderTarget[0].DestBlend = D3D11_BLEND_INV_SRC_ALPHA;
        b.RenderTarget[0].BlendOp = D3D11_BLEND_OP_ADD;
        b.RenderTarget[0].SrcBlendAlpha = D3D11_BLEND_SRC_ALPHA;
        b.RenderTarget[0].DestBlendAlpha = D3D11_BLEND_INV_SRC_ALPHA;
        b.RenderTarget[0].BlendOpAlpha = D3D11_BLEND_OP_ADD;
        b.RenderTarget[0].RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_ALL;
        OK(ID3D11Device_CreateBlendState(dev, &b, &alpha));
        b.RenderTarget[0].SrcBlend = b.RenderTarget[0].DestBlend = D3D11_BLEND_ONE;
        b.RenderTarget[0].SrcBlendAlpha = b.RenderTarget[0].DestBlendAlpha = D3D11_BLEND_ONE;
        b.RenderTarget[0].RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_RED | D3D11_COLOR_WRITE_ENABLE_GREEN;
        OK(ID3D11Device_CreateBlendState(dev, &b, &add));
    }
    {
        D3D11_RASTERIZER_DESC r = {D3D11_FILL_SOLID, D3D11_CULL_NONE, FALSE, 0, 0, 0, TRUE, FALSE, FALSE, FALSE};
        D3D11_DEPTH_STENCIL_DESC d;
        OK(ID3D11Device_CreateRasterizerState(dev, &r, &no_cull));
        memset(&d, 0, sizeof d);
        d.DepthFunc = D3D11_COMPARISON_ALWAYS;
        OK(ID3D11Device_CreateDepthStencilState(dev, &d, &no_depth));
    }
    {
        float k[8] = {1, 1, 1, 0, 0, 0, 0, 0};
        cb = make_buffer(sizeof k, D3D11_BIND_CONSTANT_BUFFER, k);
    }
    ID3D11DeviceContext_IASetPrimitiveTopology(ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ID3D11DeviceContext_IASetInputLayout(ctx, layout);
    ID3D11DeviceContext_VSSetShader(ctx, vs, NULL, 0);
    ID3D11DeviceContext_VSSetConstantBuffers(ctx, 0, 1, &cb);
    ID3D11DeviceContext_PSSetShader(ctx, ps, NULL, 0);

    /* 1. A shaded triangle: red at the top, green at the bottom right,
     * blue at the bottom left, at depth 0.5. */
    {
        struct vertex v[3] = {
            {{0, 0.75f, 0.5f}, {1, 0, 0, 1}},
            {{0.75f, -0.75f, 0.5f}, {0, 1, 0, 1}},
            {{-0.75f, -0.75f, 0.5f}, {0, 0, 1, 1}},
        };
        clear(0, 0, 0, 1);
        vb = vertices(v, 3);
        ID3D11DeviceContext_Draw(ctx, 3, 0);
        read_back();
        CHECK(pixels[2][2][0] == 0 && pixels[2][2][3] == 255, "the clear colour stays outside the triangle");
        CHECK(pixels[9][32][0] > 200 && pixels[9][32][1] < 40, "red at the top vertex");
        CHECK(pixels[55][54][1] > 200 && pixels[55][54][0] < 40, "green at the bottom right");
        CHECK(pixels[55][8][2] > 200 && pixels[55][8][0] < 40, "blue at the bottom left");
        ok = close_to(pixels[40][32][0], 85, 8) && close_to(pixels[40][32][1], 85, 8) && close_to(pixels[40][32][2], 85, 8);
        sprintf(line, "the centre is grey (%d %d %d)", pixels[40][32][0], pixels[40][32][1], pixels[40][32][2]);
        CHECK(ok, line);
        CHECK((depths[40][32] & 0xffffff) == 0x800000, "depth 0.5 is written");
        CHECK((depths[2][2] & 0xffffff) == 0xffffff, "depth outside stays 1.0");
        printf("d3d11draw.exe: triangle shaded: top %d,%d,%d centre %d,%d,%d depth %06x\n", pixels[9][32][0],
               pixels[9][32][1], pixels[9][32][2], pixels[40][32][0], pixels[40][32][1], pixels[40][32][2],
               depths[40][32] & 0xffffff);
        ID3D11Buffer_Release(vb);
    }

    /* 2. A half-transparent blue square behind it, drawn indexed: blended
     * where the triangle is not, hidden where it is. */
    {
        struct vertex v[4] = {
            {{-1, 1, 0.75f}, {0, 0, 1, 0.5f}},
            {{1, 1, 0.75f}, {0, 0, 1, 0.5f}},
            {{1, -1, 0.75f}, {0, 0, 1, 0.5f}},
            {{-1, -1, 0.75f}, {0, 0, 1, 0.5f}},
        };
        WORD idx[6] = {0, 1, 2, 0, 2, 3};
        unsigned char centre[4];
        memcpy(centre, pixels[40][32], 4);
        vb = vertices(v, 4);
        ib = make_buffer(sizeof idx, D3D11_BIND_INDEX_BUFFER, idx);
        ID3D11DeviceContext_IASetIndexBuffer(ctx, ib, DXGI_FORMAT_R16_UINT, 0);
        ID3D11DeviceContext_OMSetBlendState(ctx, alpha, NULL, 0xffffffff);
        ID3D11DeviceContext_DrawIndexed(ctx, 6, 0, 0);
        read_back();
        sprintf(line, "blended outside (%d %d %d %d)", pixels[2][2][0], pixels[2][2][1], pixels[2][2][2],
                pixels[2][2][3]);
        CHECK(pixels[2][2][0] == 0 && pixels[2][2][2] == 128 && pixels[2][2][3] == 191, line);
        CHECK(memcmp(centre, pixels[40][32], 4) == 0, "the triangle in front is untouched");
        printf("d3d11draw.exe: blended behind the triangle: outside %d,%d,%d,%d\n", pixels[2][2][0],
               pixels[2][2][1], pixels[2][2][2], pixels[2][2][3]);
        ID3D11DeviceContext_OMSetBlendState(ctx, NULL, NULL, 0xffffffff);
        ID3D11Buffer_Release(vb);
        ID3D11Buffer_Release(ib);
    }

    /* 3. Culling: a counter-clockwise triangle is a back face. */
    {
        struct vertex v[3] = {
            {{0, 0.75f, 0.5f}, {1, 1, 1, 1}},
            {{-0.75f, -0.75f, 0.5f}, {1, 1, 1, 1}},
            {{0.75f, -0.75f, 0.5f}, {1, 1, 1, 1}},
        };
        int culled, drawn;
        clear(0, 0, 0, 1);
        vb = vertices(v, 3);
        ID3D11DeviceContext_Draw(ctx, 3, 0);
        read_back();
        culled = count_pixels(255, 255, 255);
        ID3D11DeviceContext_RSSetState(ctx, no_cull);
        ID3D11DeviceContext_Draw(ctx, 3, 0);
        read_back();
        drawn = count_pixels(255, 255, 255);
        CHECK(culled == 0, "the back face is culled");
        CHECK(drawn > 1000, "the back face is drawn without culling");
        printf("d3d11draw.exe: back face culled (%d pixels), drawn without culling (%d pixels)\n", culled, drawn);
        ID3D11Buffer_Release(vb);
    }

    /* 4. The fill rule: two triangles sharing a diagonal through pixel
     * centres, added up; every pixel of the rectangle gets exactly one
     * quarter, and only the red and green channels are written. */
    {
        float x0 = 8.5f / 32 - 1, x1 = 40.5f / 32 - 1, y0 = 1 - 4.5f / 32, y1 = 1 - 20.5f / 32;
        struct vertex v[6] = {
            {{x0, y0, 0}, {0}}, {{x1, y0, 0}, {0}}, {{x1, y1, 0}, {0}},
            {{x0, y0, 0}, {0}}, {{x1, y1, 0}, {0}}, {{x0, y1, 0}, {0}},
        };
        int once = 0, twice = 0, outside = 0;
        clear(0, 0, 0, 1);
        vb = vertices(v, 6);
        ID3D11DeviceContext_PSSetShader(ctx, ps_quarter, NULL, 0);
        ID3D11DeviceContext_OMSetBlendState(ctx, add, NULL, 0xffffffff);
        ID3D11DeviceContext_OMSetDepthStencilState(ctx, no_depth, 0);
        ID3D11DeviceContext_Draw(ctx, 6, 0);
        read_back();
        for (y = 0; y < H; y++)
            for (x = 0; x < W; x++) {
                int in = x >= 8 && x < 40 && y >= 4 && y < 20;
                if (pixels[y][x][0] == 64 && pixels[y][x][1] == 64 && pixels[y][x][2] == 0 && in)
                    once++;
                else if (pixels[y][x][0] > 64)
                    twice++;
                else if (!in && pixels[y][x][0] != 0)
                    outside++;
            }
        sprintf(line, "fill rule: %d once, %d twice, %d outside", once, twice, outside);
        CHECK(once == 512 && twice == 0 && outside == 0, line);
        printf("d3d11draw.exe: fill rule: 512 pixels covered once by two triangles\n");
        ID3D11DeviceContext_OMSetBlendState(ctx, NULL, NULL, 0xffffffff);
        ID3D11Buffer_Release(vb);
    }

    /* 5. Discard, by the pixel's SV_Position. */
    {
        struct vertex v[3] = {
            {{-1, 3, 0}, {1, 1, 1, 1}},
            {{3, -1, 0}, {1, 1, 1, 1}},
            {{-1, -1, 0}, {1, 1, 1, 1}},
        };
        clear(0, 0, 0, 1);
        vb = vertices(v, 3);
        ID3D11DeviceContext_PSSetShader(ctx, ps_right, NULL, 0);
        ID3D11DeviceContext_Draw(ctx, 3, 0);
        read_back();
        CHECK(pixels[10][31][0] == 0 && pixels[10][32][0] == 255, "pixels left of x = 32 are discarded");
        CHECK(count_pixels(255, 255, 255) == 32 * 64, "the right half is drawn");
        printf("d3d11draw.exe: discard: left half kept, right half drawn\n");
        ID3D11Buffer_Release(vb);
    }

    /* 6. Perspective: red goes from 0 at the left (w = 1) to 1 at the
     * right (w = 3); halfway across the screen it is 1/4, not 1/2. */
    {
        struct vertex v[4] = {
            {{-1, 1, 0, 1}, {0, 0, 0, 1}},
            {{3, 3, 0, 3}, {1, 0, 0, 1}},
            {{3, -3, 0, 3}, {1, 0, 0, 1}},
            {{-1, -1, 0, 1}, {0, 0, 0, 1}},
        };
        WORD idx[6] = {0, 1, 2, 0, 2, 3};
        int r;
        clear(0, 0, 0, 1);
        vb = vertices(v, 4);
        ib = make_buffer(sizeof idx, D3D11_BIND_INDEX_BUFFER, idx);
        ID3D11DeviceContext_IASetIndexBuffer(ctx, ib, DXGI_FORMAT_R16_UINT, 0);
        ID3D11DeviceContext_IASetInputLayout(ctx, layout4);
        ID3D11DeviceContext_VSSetShader(ctx, vs_clip, NULL, 0);
        ID3D11DeviceContext_PSSetShader(ctx, ps, NULL, 0);
        ID3D11DeviceContext_DrawIndexed(ctx, 6, 0, 0);
        read_back();
        r = pixels[32][32][0];
        sprintf(line, "perspective-correct red halfway is %d", r);
        CHECK(close_to(r, 64, 3), line);
        printf("d3d11draw.exe: perspective-correct interpolation: red %d halfway\n", r);
        ID3D11Buffer_Release(vb);
        ID3D11Buffer_Release(ib);
    }

    ID3D11DeviceContext_ClearState(ctx);
    ID3D11InputLayout_Release(layout);
    ID3D11InputLayout_Release(layout4);
    ID3D11VertexShader_Release(vs);
    ID3D11VertexShader_Release(vs_clip);
    ID3D11PixelShader_Release(ps);
    ID3D11PixelShader_Release(ps_right);
    ID3D11PixelShader_Release(ps_quarter);
    ID3D11BlendState_Release(alpha);
    ID3D11BlendState_Release(add);
    ID3D11RasterizerState_Release(no_cull);
    ID3D11DepthStencilState_Release(no_depth);
    ID3D11Buffer_Release(cb);
    ID3D11RenderTargetView_Release(rtv);
    ID3D11DepthStencilView_Release(dsv);
    ID3D11Texture2D_Release(target);
    ID3D11Texture2D_Release(depth);
    ID3D11Texture2D_Release(readback);
    ID3D11Texture2D_Release(depth_readback);
    ID3D11DeviceContext_Release(ctx);
    CHECK(ID3D11Device_Release(dev) == 0, "the device is gone");
    if (failures)
        return 1;
    printf("d3d11draw.exe: All Direct3D 11 drawing checks passed\n");
    return 75;
}
