/* Direct3D 11 resources (ADR-0089): buffers and 2D textures (mip levels,
 * array slices, float, depth and block-compressed formats), their views,
 * the copies between them, UpdateSubresource, Map, clears, and the input
 * assembler's and the rasterizer's state. Every check reads the contents
 * back through a staging resource.
 *
 * Exit code 74 when every check passes.
 */
#define COBJMACROS
#define INITGUID
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d11.h>
#include <stdio.h>
#include <string.h>

static int failures;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("d3d11res.exe: FAILED: %s\n", what);     \
            failures++;                                     \
        }                                                   \
    } while (0)

#define OK(call) CHECK(SUCCEEDED(call), #call)

/* D3D11CalcSubresource, which is C++ only in the headers. */
static UINT sub(UINT mip, UINT slice, UINT mips)
{
    return mip + slice * mips;
}

static ID3D11Device *dev;
static ID3D11DeviceContext *ctx;

static ID3D11Buffer *make_buffer(UINT size, D3D11_USAGE usage, UINT bind, UINT cpu, const void *first)
{
    D3D11_BUFFER_DESC d = {size, usage, bind, cpu, 0, 0};
    D3D11_SUBRESOURCE_DATA init = {first, 0, 0};
    ID3D11Buffer *b = NULL;
    OK(ID3D11Device_CreateBuffer(dev, &d, first ? &init : NULL, &b));
    return b;
}

static ID3D11Texture2D *make_texture(UINT w, UINT h, UINT mips, UINT array, DXGI_FORMAT f, D3D11_USAGE usage, UINT bind,
                                     UINT cpu, const D3D11_SUBRESOURCE_DATA *init)
{
    D3D11_TEXTURE2D_DESC d = {w, h, mips, array, f, {1, 0}, usage, bind, cpu, 0};
    ID3D11Texture2D *t = NULL;
    OK(ID3D11Device_CreateTexture2D(dev, &d, init, &t));
    return t;
}

/* A staging copy of `t` for reading. */
static ID3D11Texture2D *staging_of(ID3D11Texture2D *t)
{
    D3D11_TEXTURE2D_DESC d;
    ID3D11Texture2D_GetDesc(t, &d);
    d.Usage = D3D11_USAGE_STAGING;
    d.BindFlags = 0;
    d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    ID3D11Texture2D *s = NULL;
    OK(ID3D11Device_CreateTexture2D(dev, &d, NULL, &s));
    if (s)
        ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)s, (ID3D11Resource *)t);
    return s;
}

static void buffers(void)
{
    unsigned char data[256];
    for (int i = 0; i < 256; i++)
        data[i] = (unsigned char)(i * 7 + 3);
    ID3D11Buffer *vb = make_buffer(256, D3D11_USAGE_DEFAULT, D3D11_BIND_VERTEX_BUFFER, 0, data);
    ID3D11Buffer *st = make_buffer(256, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ, NULL);
    ID3D11Buffer *dyn = make_buffer(64, D3D11_USAGE_DYNAMIC, D3D11_BIND_CONSTANT_BUFFER, D3D11_CPU_ACCESS_WRITE, NULL);
    if (!vb || !st || !dyn)
        return;
    D3D11_MAPPED_SUBRESOURCE m;
    CHECK(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)vb, 0, D3D11_MAP_READ, 0, &m) == E_INVALIDARG,
          "a default buffer cannot be mapped");
    ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)st, (ID3D11Resource *)vb);
    OK(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)st, 0, D3D11_MAP_READ, 0, &m));
    CHECK(memcmp(m.pData, data, 256) == 0, "CopyResource of a buffer");
    ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)st, 0);

    OK(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)dyn, 0, D3D11_MAP_WRITE_DISCARD, 0, &m));
    memset(m.pData, 0x5a, 64);
    ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)dyn, 0);
    D3D11_BOX box = {8, 0, 0, 24, 1, 1};
    ID3D11DeviceContext_CopySubresourceRegion(ctx, (ID3D11Resource *)st, 0, 100, 0, 0, (ID3D11Resource *)dyn, 0, &box);
    D3D11_BOX upd = {200, 0, 0, 204, 1, 1};
    const unsigned char four[4] = {1, 2, 3, 4};
    ID3D11DeviceContext_UpdateSubresource(ctx, (ID3D11Resource *)st, 0, &upd, four, 0, 0);
    OK(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)st, 0, D3D11_MAP_READ, 0, &m));
    const unsigned char *p = m.pData;
    CHECK(p[99] == data[99] && p[100] == 0x5a && p[115] == 0x5a && p[116] == data[116], "a region of a dynamic buffer");
    CHECK(p[200] == 1 && p[203] == 4 && p[204] == data[204], "UpdateSubresource of a buffer");
    ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)st, 0);

    /* The input assembler keeps what it is given. */
    UINT stride = 16, offset = 32;
    ID3D11DeviceContext_IASetVertexBuffers(ctx, 3, 1, &vb, &stride, &offset);
    ID3D11DeviceContext_IASetIndexBuffer(ctx, vb, DXGI_FORMAT_R16_UINT, 8);
    ID3D11DeviceContext_IASetPrimitiveTopology(ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    ID3D11Buffer *got = NULL, *ib = NULL;
    UINT s2 = 0, o2 = 0, io = 0;
    DXGI_FORMAT ifmt = 0;
    D3D11_PRIMITIVE_TOPOLOGY topo = 0;
    ID3D11DeviceContext_IAGetVertexBuffers(ctx, 3, 1, &got, &s2, &o2);
    ID3D11DeviceContext_IAGetIndexBuffer(ctx, &ib, &ifmt, &io);
    ID3D11DeviceContext_IAGetPrimitiveTopology(ctx, &topo);
    CHECK(got == vb && s2 == 16 && o2 == 32 && ib == vb && ifmt == DXGI_FORMAT_R16_UINT && io == 8 &&
              topo == D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
          "the input assembler's state");
    if (got)
        ID3D11Buffer_Release(got);
    if (ib)
        ID3D11Buffer_Release(ib);
    D3D11_VIEWPORT vp[2] = {{0, 0, 640, 480, 0, 1}, {10, 20, 30, 40, 0.25f, 0.75f}};
    ID3D11DeviceContext_RSSetViewports(ctx, 2, vp);
    UINT n = 0;
    ID3D11DeviceContext_RSGetViewports(ctx, &n, NULL);
    D3D11_VIEWPORT back[2] = {0};
    ID3D11DeviceContext_RSGetViewports(ctx, &n, back);
    CHECK(n == 2 && back[1].TopLeftY == 20 && back[1].MaxDepth == 0.75f, "the viewports");
    ID3D11DeviceContext_ClearState(ctx);
    ID3D11DeviceContext_IAGetVertexBuffers(ctx, 3, 1, &got, &s2, &o2);
    CHECK(got == NULL, "ClearState unbinds the buffers");
    printf("d3d11res.exe: buffers: copies, regions, updates, Map and the input assembler checked\n");
    ID3D11Buffer_Release(vb);
    ID3D11Buffer_Release(st);
    ID3D11Buffer_Release(dyn);
}

static void textures(void)
{
    /* A 64x64 RGBA texture with a full mip chain in two slices. */
    static unsigned pixels[64 * 64];
    for (int i = 0; i < 64 * 64; i++)
        pixels[i] = 0xff000000u | (unsigned)i;
    D3D11_SUBRESOURCE_DATA init[14] = {{0}};
    static unsigned zeros[64 * 64];
    for (int i = 0; i < 14; i++) {
        init[i].pSysMem = i == 0 ? (const void *)pixels : (const void *)zeros;
        init[i].SysMemPitch = (64 >> (i % 7)) * 4;
    }
    ID3D11Texture2D *t = make_texture(64, 64, 0, 2, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE,
                                      0, init);
    if (!t)
        return;
    D3D11_TEXTURE2D_DESC d;
    ID3D11Texture2D_GetDesc(t, &d);
    CHECK(d.MipLevels == 7 && d.ArraySize == 2, "a full mip chain");
    unsigned patch[4] = {0x11111111, 0x22222222, 0x33333333, 0x44444444};
    D3D11_BOX box = {3, 5, 0, 5, 7, 1};
    /* Mip 1 of slice 1 is subresource 1 + 1 * 7. */
    ID3D11DeviceContext_UpdateSubresource(ctx, (ID3D11Resource *)t, sub(1, 1, 7), &box, patch, 8, 0);
    ID3D11Texture2D *s = staging_of(t);
    D3D11_MAPPED_SUBRESOURCE m;
    if (s) {
        OK(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)s, 0, D3D11_MAP_READ, 0, &m));
        const unsigned *row = (const unsigned *)((const char *)m.pData + 10 * m.RowPitch);
        CHECK(m.RowPitch == 256 && row[9] == (0xff000000u | (10 * 64 + 9)), "the first contents of mip 0");
        ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)s, 0);
        OK(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)s, sub(1, 1, 7), D3D11_MAP_READ, 0, &m));
        const unsigned *r5 = (const unsigned *)((const char *)m.pData + 5 * m.RowPitch);
        const unsigned *r6 = (const unsigned *)((const char *)m.pData + 6 * m.RowPitch);
        CHECK(m.RowPitch == 128 && r5[3] == 0x11111111 && r5[4] == 0x22222222 && r6[3] == 0x33333333 && r6[5] == 0,
              "UpdateSubresource of mip 1, slice 1");
        ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)s, sub(1, 1, 7));
        ID3D11Texture2D_Release(s);
    }
    ID3D11ShaderResourceView *srv = NULL;
    OK(ID3D11Device_CreateShaderResourceView(dev, (ID3D11Resource *)t, NULL, &srv));
    if (srv) {
        D3D11_SHADER_RESOURCE_VIEW_DESC sd;
        ID3D11ShaderResourceView_GetDesc(srv, &sd);
        CHECK(sd.ViewDimension == D3D11_SRV_DIMENSION_TEXTURE2DARRAY && sd.Texture2DArray.MipLevels == 7 &&
                  sd.Texture2DArray.ArraySize == 2,
              "a shader resource view of the whole texture");
        ID3D11ShaderResourceView_Release(srv);
    }
    ID3D11Texture2D_Release(t);
    printf("d3d11res.exe: 64x64 RGBA texture, 7 levels, 2 slices: first contents, updates and views checked\n");
}

static void clears(void)
{
    UINT support = 0;
    OK(ID3D11Device_CheckFormatSupport(dev, DXGI_FORMAT_R16G16B16A16_FLOAT, &support));
    CHECK((support & D3D11_FORMAT_SUPPORT_TEXTURE2D) && (support & D3D11_FORMAT_SUPPORT_RENDER_TARGET), "float formats");
    ID3D11Texture2D *t =
        make_texture(8, 8, 1, 1, DXGI_FORMAT_R16G16B16A16_FLOAT, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET, 0, NULL);
    ID3D11RenderTargetView *rtv = NULL;
    if (t)
        OK(ID3D11Device_CreateRenderTargetView(dev, (ID3D11Resource *)t, NULL, &rtv));
    if (rtv) {
        const float colour[4] = {1.0f, 0.5f, -2.0f, 0.25f};
        ID3D11DeviceContext_ClearRenderTargetView(ctx, rtv, colour);
        ID3D11Texture2D *s = staging_of(t);
        D3D11_MAPPED_SUBRESOURCE m;
        if (s && SUCCEEDED(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)s, 0, D3D11_MAP_READ, 0, &m))) {
            const unsigned short *h = (const unsigned short *)((const char *)m.pData + 7 * m.RowPitch) + 7 * 4;
            CHECK(h[0] == 0x3c00 && h[1] == 0x3800 && h[2] == 0xc000 && h[3] == 0x3400, "a half-float clear");
            ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)s, 0);
        }
        if (s)
            ID3D11Texture2D_Release(s);
        ID3D11RenderTargetView_Release(rtv);
    }
    if (t)
        ID3D11Texture2D_Release(t);

    ID3D11Texture2D *z =
        make_texture(16, 16, 1, 1, DXGI_FORMAT_D24_UNORM_S8_UINT, D3D11_USAGE_DEFAULT, D3D11_BIND_DEPTH_STENCIL, 0, NULL);
    ID3D11DepthStencilView *dsv = NULL;
    if (z)
        OK(ID3D11Device_CreateDepthStencilView(dev, (ID3D11Resource *)z, NULL, &dsv));
    if (dsv) {
        ID3D11DeviceContext_ClearDepthStencilView(ctx, dsv, D3D11_CLEAR_DEPTH | D3D11_CLEAR_STENCIL, 0.5f, 7);
        ID3D11DeviceContext_ClearDepthStencilView(ctx, dsv, D3D11_CLEAR_STENCIL, 0.0f, 9);
        ID3D11Texture2D *s = staging_of(z);
        D3D11_MAPPED_SUBRESOURCE m;
        if (s && SUCCEEDED(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)s, 0, D3D11_MAP_READ, 0, &m))) {
            unsigned v = ((const unsigned *)m.pData)[17];
            CHECK(v == 0x09800000, "a depth and stencil clear");
            printf("d3d11res.exe: clears: half floats 3c00 3800 c000 3400, depth-stencil %08x\n", v);
            ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)s, 0);
        }
        if (s)
            ID3D11Texture2D_Release(s);
        ID3D11DepthStencilView_Release(dsv);
    }
    if (z)
        ID3D11Texture2D_Release(z);
}

static void blocks(void)
{
    /* BC1: 8 bytes for each 4x4 block; a 16x16 texture has 4 x 4 blocks. */
    static unsigned char bc[16 * 8];
    for (int i = 0; i < (int)sizeof bc; i++)
        bc[i] = (unsigned char)i;
    D3D11_SUBRESOURCE_DATA init = {bc, 4 * 8, 0};
    ID3D11Texture2D *a = make_texture(16, 16, 1, 1, DXGI_FORMAT_BC1_UNORM, D3D11_USAGE_IMMUTABLE, D3D11_BIND_SHADER_RESOURCE, 0,
                                      &init);
    ID3D11Texture2D *b = make_texture(16, 16, 1, 1, DXGI_FORMAT_BC1_UNORM, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ, NULL);
    if (!a || !b)
        return;
    D3D11_BOX box = {4, 8, 0, 12, 12, 1};
    ID3D11DeviceContext_CopySubresourceRegion(ctx, (ID3D11Resource *)b, 0, 0, 4, 0, (ID3D11Resource *)a, 0, &box);
    D3D11_MAPPED_SUBRESOURCE m;
    if (SUCCEEDED(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)b, 0, D3D11_MAP_READ, 0, &m))) {
        const unsigned char *row1 = (const unsigned char *)m.pData + m.RowPitch;
        /* Block (1, 2) of the source (bytes 2*32 + 8) went to block (0, 1). */
        CHECK(m.RowPitch == 32 && row1[0] == 72 && row1[8] == 80 && row1[16] == 0, "a region of a BC1 texture");
        ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)b, 0);
    }
    printf("d3d11res.exe: BC1 texture: blocks copied by region\n");
    ID3D11Texture2D_Release(a);
    ID3D11Texture2D_Release(b);
}

int main(void)
{
    D3D_FEATURE_LEVEL level;
    OK(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, NULL, 0, D3D11_SDK_VERSION, &dev, &level, &ctx));
    if (!dev || !ctx)
        return 1;
    buffers();
    textures();
    clears();
    blocks();
    ID3D11DeviceContext_Release(ctx);
    ID3D11Device_Release(dev);
    if (failures) {
        printf("d3d11res.exe: %d check(s) FAILED\n", failures);
        return 1;
    }
    printf("d3d11res.exe: All Direct3D 11 resource checks passed\n");
    return 74;
}
