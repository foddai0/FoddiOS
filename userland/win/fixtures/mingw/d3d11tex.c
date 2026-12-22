/* Textures in Direct3D 11 shaders (ADR-0091): shader resource views and
 * samplers, point and linear filtering, mip level selection from the
 * pixels' derivatives, address modes and border colours, ld and resinfo,
 * and instanced drawing with per-instance data and SV_InstanceID. The
 * shaders are assembled by tools/dxbcasm.py from d3d11tex.dxasm. Every
 * check reads the render target back through a staging texture.
 *
 * Exit code 76 when every check passes.
 */
#define COBJMACROS
#define INITGUID
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d11.h>
#include <stdio.h>
#include <string.h>

#include "d3d11tex_shaders.h"

static int failures;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("d3d11tex.exe: FAILED: %s\n", what);     \
            failures++;                                     \
        }                                                   \
    } while (0)

#define OK(call) CHECK(SUCCEEDED(call), #call)

#define W 64
#define H 64

static ID3D11Device *dev;
static ID3D11DeviceContext *ctx;
static ID3D11Texture2D *target, *readback;
static ID3D11RenderTargetView *rtv;
static unsigned char pixels[H][W][4];

struct vertex {
    float pos[2];
    float uv[2];
};

static ID3D11Buffer *make_buffer(UINT size, UINT bind, const void *first)
{
    D3D11_BUFFER_DESC d = {size, D3D11_USAGE_DEFAULT, bind, 0, 0, 0};
    D3D11_SUBRESOURCE_DATA init = {first, 0, 0};
    ID3D11Buffer *b = NULL;
    OK(ID3D11Device_CreateBuffer(dev, &d, &init, &b));
    return b;
}

/* A texture of `mips` levels whose texels come from `texels` (level after
 * level, rows packed), with a view on all of it. */
static ID3D11ShaderResourceView *make_texture(UINT w, UINT h, UINT mips, const unsigned int *texels)
{
    D3D11_TEXTURE2D_DESC d = {w, h, mips, 1, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0}, D3D11_USAGE_DEFAULT,
                              D3D11_BIND_SHADER_RESOURCE, 0, 0};
    D3D11_SUBRESOURCE_DATA init[8];
    ID3D11Texture2D *t = NULL;
    ID3D11ShaderResourceView *v = NULL;
    UINT m, at = 0;
    for (m = 0; m < mips; m++) {
        UINT lw = w >> m ? w >> m : 1, lh = h >> m ? h >> m : 1;
        init[m].pSysMem = texels + at;
        init[m].SysMemPitch = lw * 4;
        init[m].SysMemSlicePitch = 0;
        at += lw * lh;
    }
    OK(ID3D11Device_CreateTexture2D(dev, &d, init, &t));
    OK(ID3D11Device_CreateShaderResourceView(dev, (ID3D11Resource *)t, NULL, &v));
    ID3D11Texture2D_Release(t);
    return v;
}

static ID3D11SamplerState *make_sampler(D3D11_FILTER filter, D3D11_TEXTURE_ADDRESS_MODE mode, const float *border)
{
    D3D11_SAMPLER_DESC d;
    ID3D11SamplerState *s = NULL;
    memset(&d, 0, sizeof d);
    d.Filter = filter;
    d.AddressU = d.AddressV = d.AddressW = mode;
    d.MaxAnisotropy = 1;
    d.ComparisonFunc = D3D11_COMPARISON_NEVER;
    if (border)
        memcpy(d.BorderColor, border, sizeof d.BorderColor);
    d.MaxLOD = D3D11_FLOAT32_MAX;
    OK(ID3D11Device_CreateSamplerState(dev, &d, &s));
    return s;
}

static void read_back(void)
{
    D3D11_MAPPED_SUBRESOURCE m;
    int y;
    ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)readback, (ID3D11Resource *)target);
    OK(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)readback, 0, D3D11_MAP_READ, 0, &m));
    for (y = 0; y < H; y++)
        memcpy(pixels[y], (unsigned char *)m.pData + y * m.RowPitch, W * 4);
    ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)readback, 0);
}

static void clear(void)
{
    float c[4] = {0, 0, 0, 1};
    ID3D11DeviceContext_ClearRenderTargetView(ctx, rtv, c);
}

/* A quad from (x0, y0) to (x1, y1) in clip space, texture coordinates from
 * (u0, v0) to (u1, v1), drawn as two triangles. */
static void quad(float x0, float y0, float x1, float y1, float u0, float v0, float u1, float v1)
{
    struct vertex v[6] = {
        {{x0, y0}, {u0, v0}}, {{x1, y0}, {u1, v0}}, {{x1, y1}, {u1, v1}},
        {{x0, y0}, {u0, v0}}, {{x1, y1}, {u1, v1}}, {{x0, y1}, {u0, v1}},
    };
    ID3D11Buffer *b = make_buffer(sizeof v, D3D11_BIND_VERTEX_BUFFER, v);
    UINT stride = sizeof v[0], offset = 0;
    ID3D11DeviceContext_IASetVertexBuffers(ctx, 0, 1, &b, &stride, &offset);
    ID3D11DeviceContext_Draw(ctx, 6, 0);
    ID3D11Buffer_Release(b);
}

static unsigned int rgba(int r, int g, int b)
{
    return (unsigned)r | (unsigned)g << 8 | (unsigned)b << 16 | 0xffu << 24;
}

static int is(const unsigned char *p, int r, int g, int b)
{
    return p[0] == r && p[1] == g && p[2] == b;
}

static int close_to(int v, int want, int slack)
{
    return v >= want - slack && v <= want + slack;
}

int main(void)
{
    D3D_FEATURE_LEVEL level;
    ID3D11VertexShader *vs, *vs_inst;
    ID3D11PixelShader *ps, *ps_load, *ps_colour;
    ID3D11InputLayout *layout, *layout_inst;
    ID3D11ShaderResourceView *checker, *ramp, *mipped, *corners;
    ID3D11SamplerState *point, *linear, *wrap, *border;
    D3D11_VIEWPORT vp = {0, 0, W, H, 0, 1};
    static unsigned int texels[64 * 64 * 2];
    char line[200];
    int x, y, ok;

    OK(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, NULL, 0, D3D11_SDK_VERSION, &dev, &level, &ctx));
    if (!dev)
        return 1;
    {
        D3D11_TEXTURE2D_DESC d = {W, H, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0}, D3D11_USAGE_DEFAULT,
                                  D3D11_BIND_RENDER_TARGET, 0, 0};
        OK(ID3D11Device_CreateTexture2D(dev, &d, NULL, &target));
        d.Usage = D3D11_USAGE_STAGING;
        d.BindFlags = 0;
        d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
        OK(ID3D11Device_CreateTexture2D(dev, &d, NULL, &readback));
    }
    OK(ID3D11Device_CreateRenderTargetView(dev, (ID3D11Resource *)target, NULL, &rtv));
    ID3D11DeviceContext_OMSetRenderTargets(ctx, 1, &rtv, NULL);
    ID3D11DeviceContext_RSSetViewports(ctx, 1, &vp);
    ID3D11DeviceContext_IASetPrimitiveTopology(ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);

    OK(ID3D11Device_CreateVertexShader(dev, vs_tex_bc, sizeof vs_tex_bc, NULL, &vs));
    OK(ID3D11Device_CreateVertexShader(dev, vs_inst_bc, sizeof vs_inst_bc, NULL, &vs_inst));
    OK(ID3D11Device_CreatePixelShader(dev, ps_tex_bc, sizeof ps_tex_bc, NULL, &ps));
    OK(ID3D11Device_CreatePixelShader(dev, ps_load_bc, sizeof ps_load_bc, NULL, &ps_load));
    OK(ID3D11Device_CreatePixelShader(dev, ps_colour_bc, sizeof ps_colour_bc, NULL, &ps_colour));
    {
        D3D11_INPUT_ELEMENT_DESC e[2] = {
            {"POSITION", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0},
            {"TEXCOORD", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 8, D3D11_INPUT_PER_VERTEX_DATA, 0},
        };
        D3D11_INPUT_ELEMENT_DESC ei[2] = {
            {"POSITION", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0},
            {"OFFSET", 0, DXGI_FORMAT_R32G32_FLOAT, 1, 0, D3D11_INPUT_PER_INSTANCE_DATA, 1},
        };
        OK(ID3D11Device_CreateInputLayout(dev, e, 2, vs_tex_bc, sizeof vs_tex_bc, &layout));
        OK(ID3D11Device_CreateInputLayout(dev, ei, 2, vs_inst_bc, sizeof vs_inst_bc, &layout_inst));
    }

    /* The textures: a 4 x 4 checker, a black-to-white pair, 7 levels of
     * one colour each, and four coloured corners. */
    for (y = 0; y < 4; y++)
        for (x = 0; x < 4; x++)
            texels[y * 4 + x] = (x + y) % 2 ? rgba(255, 255, 255) : rgba(0, 0, 0);
    checker = make_texture(4, 4, 1, texels);
    texels[0] = rgba(0, 0, 0);
    texels[1] = rgba(255, 255, 255);
    ramp = make_texture(2, 1, 1, texels);
    {
        int m, at = 0;
        for (m = 0; m < 7; m++) {
            int n = (64 >> m) * (64 >> m), i;
            for (i = 0; i < n; i++)
                texels[at + i] = rgba(m * 40, 255 - m * 40, 0);
            at += n;
        }
        mipped = make_texture(64, 64, 7, texels);
    }
    texels[0] = rgba(255, 0, 0);
    texels[1] = rgba(0, 255, 0);
    texels[2] = rgba(0, 0, 255);
    texels[3] = rgba(255, 255, 255);
    corners = make_texture(2, 2, 1, texels);
    {
        float magenta[4] = {1, 0, 1, 1};
        point = make_sampler(D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_TEXTURE_ADDRESS_CLAMP, NULL);
        linear = make_sampler(D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_TEXTURE_ADDRESS_CLAMP, NULL);
        wrap = make_sampler(D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_TEXTURE_ADDRESS_WRAP, NULL);
        border = make_sampler(D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_TEXTURE_ADDRESS_BORDER, magenta);
    }
    ID3D11DeviceContext_IASetInputLayout(ctx, layout);
    ID3D11DeviceContext_VSSetShader(ctx, vs, NULL, 0);
    ID3D11DeviceContext_PSSetShader(ctx, ps, NULL, 0);

    /* 1. Point sampling: each checker texel covers 16 x 16 pixels. */
    clear();
    ID3D11DeviceContext_PSSetShaderResources(ctx, 0, 1, &checker);
    ID3D11DeviceContext_PSSetSamplers(ctx, 0, 1, &point);
    quad(-1, 1, 1, -1, 0, 0, 1, 1);
    read_back();
    ok = 1;
    for (y = 0; y < H; y++)
        for (x = 0; x < W; x++) {
            int white = (x / 16 + y / 16) % 2;
            if (!is(pixels[y][x], white * 255, white * 255, white * 255))
                ok = 0;
        }
    CHECK(ok, "point sampling gives the checker exactly");
    printf("d3d11tex.exe: point sampling: 4x4 checker over 64x64 pixels exact\n");

    /* 2. Linear filtering between a black and a white texel. */
    clear();
    ID3D11DeviceContext_PSSetShaderResources(ctx, 0, 1, &ramp);
    ID3D11DeviceContext_PSSetSamplers(ctx, 0, 1, &linear);
    quad(-1, 1, 1, -1, 0, 0, 1, 1);
    read_back();
    ok = pixels[10][0][0] == 0 && pixels[10][63][0] == 255 && close_to(pixels[10][31][0], 124, 1) &&
         close_to(pixels[10][32][0], 131, 1);
    for (x = 1; x < W; x++)
        if (pixels[10][x][0] < pixels[10][x - 1][0])
            ok = 0;
    sprintf(line, "linear filtering (%d %d %d %d)", pixels[10][0][0], pixels[10][31][0], pixels[10][32][0],
            pixels[10][63][0]);
    CHECK(ok, line);
    printf("d3d11tex.exe: linear filtering: %d %d %d %d across the window\n", pixels[10][0][0], pixels[10][31][0],
           pixels[10][32][0], pixels[10][63][0]);

    /* 3. Mip levels from derivatives: the 64 x 64 texture drawn over
     * 64 x 64 pixels uses level 0, over 16 x 16 pixels level 2. */
    clear();
    ID3D11DeviceContext_PSSetShaderResources(ctx, 0, 1, &mipped);
    ID3D11DeviceContext_PSSetSamplers(ctx, 0, 1, &point);
    quad(-1, 1, 1, -1, 0, 0, 1, 1);
    quad(-1, 1, -0.5f, 0.5f, 0, 0, 1, 1);
    read_back();
    sprintf(line, "mip levels (%d,%d,%d at the corner, %d,%d,%d elsewhere)", pixels[4][4][0], pixels[4][4][1],
            pixels[4][4][2], pixels[40][40][0], pixels[40][40][1], pixels[40][40][2]);
    CHECK(is(pixels[4][4], 80, 175, 0) && is(pixels[40][40], 0, 255, 0), line);
    printf("d3d11tex.exe: mip levels chosen by derivatives: level 0 at 1:1, level 2 at 1:4\n");

    /* 4. Address modes: coordinates from -1 to 2 wrap around, or fall on
     * the border colour. */
    clear();
    ID3D11DeviceContext_PSSetShaderResources(ctx, 0, 1, &corners);
    ID3D11DeviceContext_PSSetSamplers(ctx, 0, 1, &wrap);
    quad(-1, 1, 1, 0, -1, -1, 2, 2);
    ID3D11DeviceContext_PSSetSamplers(ctx, 0, 1, &border);
    quad(-1, 0, 1, -1, -1, -1, 2, 2);
    read_back();
    ok = 1;
    for (x = 0; x < W; x++) {
        float u = -1 + 3 * (x + 0.5f) / W;
        /* Pixel row 2 has v = -0.77, which wraps to the first texel row
         * (red, green); the column follows u. */
        int tx = (int)(u * 2 + 4) % 2;
        if (!is(pixels[2][x], tx == 0 ? 255 : 0, tx == 1 ? 255 : 0, 0))
            ok = 0;
    }
    CHECK(ok, "wrapped addresses repeat the texture");
    CHECK(is(pixels[33][2], 255, 0, 255), "addresses outside the texture take the border colour");
    printf("d3d11tex.exe: address modes: wrap repeats, border gives the border colour\n");

    /* 5. resinfo and ld: the bottom-right texel, white. */
    clear();
    ID3D11DeviceContext_PSSetShader(ctx, ps_load, NULL, 0);
    quad(-1, 1, 1, -1, 0, 0, 1, 1);
    read_back();
    CHECK(is(pixels[20][20], 255, 255, 255), "resinfo and ld read the last texel");
    printf("d3d11tex.exe: resinfo and ld: last texel read\n");

    /* 6. Instancing: four instances of one quad, moved by per-instance
     * offsets, red from SV_InstanceID. */
    {
        struct {
            float pos[2];
        } v[6] = {{{-1, 1}}, {{0, 1}}, {{0, 0}}, {{-1, 1}}, {{0, 0}}, {{-1, 0}}};
        float offsets[4][2] = {{0, 0}, {1, 0}, {0, -1}, {1, -1}};
        ID3D11Buffer *vb = make_buffer(sizeof v, D3D11_BIND_VERTEX_BUFFER, v);
        ID3D11Buffer *ob = make_buffer(sizeof offsets, D3D11_BIND_VERTEX_BUFFER, offsets);
        ID3D11Buffer *bufs[2] = {vb, ob};
        UINT strides[2] = {8, 8}, offs[2] = {0, 0};
        clear();
        ID3D11DeviceContext_IASetVertexBuffers(ctx, 0, 2, bufs, strides, offs);
        ID3D11DeviceContext_IASetInputLayout(ctx, layout_inst);
        ID3D11DeviceContext_VSSetShader(ctx, vs_inst, NULL, 0);
        ID3D11DeviceContext_PSSetShader(ctx, ps_colour, NULL, 0);
        ID3D11DeviceContext_DrawInstanced(ctx, 6, 4, 0, 0);
        read_back();
        sprintf(line, "instances (%d %d %d %d)", pixels[16][16][0], pixels[16][48][0], pixels[48][16][0],
                pixels[48][48][0]);
        CHECK(pixels[16][16][0] == 64 && pixels[16][48][0] == 128 && pixels[48][16][0] == 191 &&
                  pixels[48][48][0] == 255,
              line);
        printf("d3d11tex.exe: instancing: four instances, red %d %d %d %d\n", pixels[16][16][0], pixels[16][48][0],
               pixels[48][16][0], pixels[48][48][0]);
        ID3D11Buffer_Release(vb);
        ID3D11Buffer_Release(ob);
    }

    ID3D11DeviceContext_ClearState(ctx);
    ID3D11ShaderResourceView_Release(checker);
    ID3D11ShaderResourceView_Release(ramp);
    ID3D11ShaderResourceView_Release(mipped);
    ID3D11ShaderResourceView_Release(corners);
    ID3D11SamplerState_Release(point);
    ID3D11SamplerState_Release(linear);
    ID3D11SamplerState_Release(wrap);
    ID3D11SamplerState_Release(border);
    ID3D11InputLayout_Release(layout);
    ID3D11InputLayout_Release(layout_inst);
    ID3D11VertexShader_Release(vs);
    ID3D11VertexShader_Release(vs_inst);
    ID3D11PixelShader_Release(ps);
    ID3D11PixelShader_Release(ps_load);
    ID3D11PixelShader_Release(ps_colour);
    ID3D11RenderTargetView_Release(rtv);
    ID3D11Texture2D_Release(target);
    ID3D11Texture2D_Release(readback);
    ID3D11DeviceContext_Release(ctx);
    CHECK(ID3D11Device_Release(dev) == 0, "the device is gone");
    if (failures)
        return 1;
    printf("d3d11tex.exe: All Direct3D 11 texture checks passed\n");
    return 76;
}
