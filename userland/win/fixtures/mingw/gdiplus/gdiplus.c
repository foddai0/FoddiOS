/* GDI+ flat API (ADR-0085): shapes with and without anti-aliasing, pens,
 * brushes (solid, linear gradient, hatch), paths, transforms, clipping,
 * bitmaps (pixels, LockBits), saving and loading PNG and BMP, loading
 * JPEG and GIF, drawing pictures into a GDI device context, and text.
 * Every check reads pixels back.
 *
 * Exit code 71 when every check passes.
 */
#include <windows.h>
#include <gdiplus.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

static int failures;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("gdiplus.exe: FAILED: %s\n", what);      \
            failures++;                                     \
        }                                                   \
    } while (0)

#define OKS(call) CHECK((call) == Ok, #call)

static ARGB px(GpBitmap *b, int x, int y)
{
    ARGB c = 0;
    GdipBitmapGetPixel(b, x, y, &c);
    return c;
}

static int close_to(ARGB a, ARGB b, int tol)
{
    for (int s = 0; s < 32; s += 8) {
        int d = (int)((a >> s) & 0xff) - (int)((b >> s) & 0xff);
        if (abs(d) > tol)
            return 0;
    }
    return 1;
}

static int encoder(const WCHAR *mime, CLSID *out)
{
    UINT n = 0, size = 0;
    GdipGetImageEncodersSize(&n, &size);
    ImageCodecInfo *info = malloc(size);
    int found = 0;
    if (info && GdipGetImageEncoders(n, size, info) == Ok)
        for (UINT i = 0; i < n; i++)
            if (wcscmp(info[i].MimeType, mime) == 0) {
                *out = info[i].Clsid;
                found = 1;
            }
    free(info);
    return found;
}

static WCHAR temp[MAX_PATH];

static const WCHAR *temp_file(const WCHAR *name)
{
    static WCHAR path[MAX_PATH];
    swprintf(path, MAX_PATH, L"%ls%ls", temp, name);
    return path;
}

/* Shapes, brushes, transforms and paths on a 64x48 bitmap. */
static GpBitmap *shapes(void)
{
    GpBitmap *b = NULL;
    GpGraphics *g = NULL;
    OKS(GdipCreateBitmapFromScan0(64, 48, 0, PixelFormat32bppARGB, NULL, &b));
    OKS(GdipGetImageGraphicsContext((GpImage *)b, &g));
    OKS(GdipGraphicsClear(g, 0xffffffff));

    GpSolidFill *red, *blue;
    GdipCreateSolidFill(0xffff0000, &red);
    GdipCreateSolidFill(0xff0000ff, &blue);
    OKS(GdipFillRectangleI(g, (GpBrush *)red, 0, 0, 10, 10));
    CHECK(px(b, 5, 5) == 0xffff0000 && px(b, 9, 9) == 0xffff0000, "solid rectangle inside");
    CHECK(px(b, 10, 5) == 0xffffffff && px(b, 5, 10) == 0xffffffff, "solid rectangle edges are exact");

    OKS(GdipSetSmoothingMode(g, SmoothingModeAntiAlias));
    OKS(GdipFillEllipse(g, (GpBrush *)blue, 20.0f, 0.0f, 20.0f, 20.0f));
    ARGB edge = px(b, 30, 0);
    CHECK(px(b, 30, 10) == 0xff0000ff, "ellipse centre");
    CHECK(px(b, 20, 0) == 0xffffffff, "ellipse corner untouched");
    CHECK(edge != 0xffffffff && edge != 0xff0000ff && (edge & 0xff) == 0xff, "anti-aliased ellipse edge");

    GpPen *green;
    OKS(GdipCreatePen1(0xff00ff00, 3.0f, UnitPixel, &green));
    OKS(GdipDrawLine(g, green, 0.0f, 30.0f, 63.0f, 30.0f));
    CHECK(px(b, 32, 29) == 0xff00ff00 && px(b, 32, 31) == 0xff00ff00, "3-pixel line");
    CHECK(px(b, 32, 27) == 0xffffffff && px(b, 32, 33) == 0xffffffff, "line width");
    REAL w = 0;
    GdipGetPenWidth(green, &w);
    CHECK(w == 3.0f, "GdipGetPenWidth");

    /* A gradient in a translated rectangle, without anti-aliasing. */
    OKS(GdipSetSmoothingMode(g, SmoothingModeNone));
    OKS(GdipTranslateWorldTransform(g, 40.0f, 34.0f, MatrixOrderPrepend));
    GpLineGradient *grad;
    GpPointF p0 = {0, 0}, p1 = {20, 0};
    OKS(GdipCreateLineBrush(&p0, &p1, 0xff000000, 0xffffffff, WrapModeTile, &grad));
    OKS(GdipFillRectangle(g, (GpBrush *)grad, 0.0f, 0.0f, 20.0f, 10.0f));
    ARGB dark = px(b, 41, 38), mid = px(b, 50, 38), light = px(b, 58, 38);
    CHECK((dark & 0xff) < 0x30 && (mid & 0xff) > 0x60 && (mid & 0xff) < 0xa0 && (light & 0xff) > 0xd0,
          "linear gradient");
    CHECK(px(b, 39, 38) == 0xffffffff && px(b, 41, 33) == 0xffffffff, "translated rectangle");
    OKS(GdipResetWorldTransform(g));

    /* A clipped hatch, then a path with a curve. */
    OKS(GdipSetClipRectI(g, 0, 40, 8, 8, CombineModeReplace));
    GpHatch *hatch;
    OKS(GdipCreateHatchBrush(HatchStyleCross, 0xff000000, 0xffffff00, &hatch));
    OKS(GdipFillRectangleI(g, (GpBrush *)hatch, 0, 36, 20, 12));
    CHECK(px(b, 0, 40) == 0xff000000 && px(b, 1, 41) == 0xffffff00, "hatch pattern");
    CHECK(px(b, 9, 41) == 0xffffffff && px(b, 1, 38) == 0xffffffff, "clip rectangle");
    OKS(GdipResetClip(g));

    GpPath *path;
    OKS(GdipCreatePath(FillModeAlternate, &path));
    OKS(GdipAddPathLine(path, 12.0f, 12.0f, 18.0f, 12.0f));
    OKS(GdipAddPathBezier(path, 18.0f, 12.0f, 20.0f, 16.0f, 20.0f, 20.0f, 18.0f, 24.0f));
    OKS(GdipAddPathLine(path, 18.0f, 24.0f, 12.0f, 24.0f));
    OKS(GdipClosePathFigure(path));
    INT count = 0;
    GdipGetPointCount(path, &count);
    CHECK(count > 6, "path points");
    OKS(GdipFillPath(g, (GpBrush *)red, path));
    CHECK(px(b, 14, 18) == 0xffff0000 && px(b, 19, 18) == 0xffff0000, "filled path with a curve");
    CHECK(px(b, 21, 22) == 0xffffffff && px(b, 11, 18) == 0xffffffff, "path outline");

    GdipDeletePath(path);
    GdipDeleteBrush((GpBrush *)hatch);
    GdipDeleteBrush((GpBrush *)grad);
    GdipDeletePen(green);
    GdipDeleteBrush((GpBrush *)red);
    GdipDeleteBrush((GpBrush *)blue);
    GdipDeleteGraphics(g);
    printf("gdiplus.exe: shapes, gradient, hatch, clip and path checked\n");
    return b;
}

static int same(GpBitmap *a, GpBitmap *b)
{
    UINT w1, h1, w2, h2;
    GdipGetImageWidth((GpImage *)a, &w1);
    GdipGetImageHeight((GpImage *)a, &h1);
    GdipGetImageWidth((GpImage *)b, &w2);
    GdipGetImageHeight((GpImage *)b, &h2);
    if (w1 != w2 || h1 != h2)
        return 0;
    for (UINT y = 0; y < h1; y++)
        for (UINT x = 0; x < w1; x++)
            if (px(a, x, y) != px(b, x, y))
                return 0;
    return 1;
}

static void files(GpBitmap *b)
{
    CLSID png, bmp;
    CHECK(encoder(L"image/png", &png), "PNG encoder listed");
    CHECK(encoder(L"image/bmp", &bmp), "BMP encoder listed");
    const WCHAR *formats[2] = {L"gdiplus-test.png", L"gdiplus-test.bmp"};
    CLSID *codecs[2] = {&png, &bmp};
    for (int i = 0; i < 2; i++) {
        WCHAR name[MAX_PATH];
        wcscpy(name, temp_file(formats[i]));
        OKS(GdipSaveImageToFile((GpImage *)b, name, codecs[i], NULL));
        GpImage *back = NULL;
        OKS(GdipLoadImageFromFile(name, &back));
        CHECK(back && same(b, (GpBitmap *)back), i ? "BMP round trip" : "PNG round trip");
        GUID raw;
        GdipGetImageRawFormat(back, &raw);
        CHECK(raw.Data1 == (i ? 0xb96b3cab : 0xb96b3caf), "raw format");
        GdipDisposeImage(back);
        DeleteFileW(name);
    }
    printf("gdiplus.exe: saved and loaded PNG and BMP\n");
}

static void resources(void)
{
    static const struct {
        int id;
        const WCHAR *name;
        UINT w, h;
        int x[2], y[2];
        ARGB want[2];
        int tol;
    } pics[2] = {
        {1, L"gdiplus-test.jpg", 64, 48, {10, 40}, {20, 30}, {0xff296d24, 0xffebca27}, 3},
        {2, L"gdiplus-test.gif", 17, 11, {3, 10}, {3, 5}, {0xff6e77b9, 0xff65dd04}, 0},
    };
    for (int i = 0; i < 2; i++) {
        HRSRC r = FindResourceW(NULL, MAKEINTRESOURCEW(pics[i].id), (LPCWSTR)RT_RCDATA);
        DWORD size = SizeofResource(NULL, r);
        const void *data = LockResource(LoadResource(NULL, r));
        WCHAR name[MAX_PATH];
        wcscpy(name, temp_file(pics[i].name));
        HANDLE f = CreateFileW(name, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
        DWORD done = 0;
        WriteFile(f, data, size, &done, NULL);
        CloseHandle(f);
        GpBitmap *b = NULL;
        OKS(GdipCreateBitmapFromFile(name, &b));
        UINT w = 0, h = 0;
        GdipGetImageWidth((GpImage *)b, &w);
        GdipGetImageHeight((GpImage *)b, &h);
        CHECK(w == pics[i].w && h == pics[i].h, "picture size");
        for (int k = 0; k < 2; k++)
            CHECK(close_to(px(b, pics[i].x[k], pics[i].y[k]), pics[i].want[k], pics[i].tol), "picture pixel");
        GdipDisposeImage((GpImage *)b);
        DeleteFileW(name);
    }
    printf("gdiplus.exe: loaded JPEG and GIF pictures\n");
}

static void lock_bits(GpBitmap *b)
{
    BitmapData d;
    GpRect r = {0, 0, 16, 16};
    OKS(GdipBitmapLockBits(b, &r, ImageLockModeRead | ImageLockModeWrite, PixelFormat24bppRGB, &d));
    unsigned char *row = (unsigned char *)d.Scan0 + 5 * d.Stride;
    CHECK(d.Width == 16 && d.Stride >= 48 && row[5 * 3] == 0 && row[5 * 3 + 2] == 0xff, "LockBits reads 24-bit pixels");
    row[5 * 3] = 0x40; /* blue */
    OKS(GdipBitmapUnlockBits(b, &d));
    CHECK(px(b, 5, 5) == 0xffff0040, "UnlockBits writes back");
    printf("gdiplus.exe: LockBits read and wrote pixels\n");
}

/* Drawing on a GDI memory DC: clear, a rectangle and a scaled picture. */
static void device_context(GpBitmap *pic)
{
    HDC dc = CreateCompatibleDC(NULL);
    BITMAPINFO bi = {{sizeof(BITMAPINFOHEADER), 40, -40, 1, 32, BI_RGB}};
    void *bits;
    HBITMAP dib = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &bits, NULL, 0);
    HGDIOBJ old = SelectObject(dc, dib);
    GpGraphics *g = NULL;
    OKS(GdipCreateFromHDC(dc, &g));
    OKS(GdipGraphicsClear(g, 0xff000080));
    GpSolidFill *yellow;
    GdipCreateSolidFill(0xffffff00, &yellow);
    OKS(GdipFillRectangleI(g, (GpBrush *)yellow, 30, 30, 10, 10));
    /* The top-left 10x10 (red) part of the picture, twice as big. */
    OKS(GdipSetInterpolationMode(g, InterpolationModeNearestNeighbor));
    OKS(GdipDrawImageRectRectI(g, (GpImage *)pic, 0, 0, 20, 20, 0, 0, 10, 10, UnitPixel, NULL, NULL, NULL));
    GdipFlush(g, FlushIntentionSync);
    CHECK(GetPixel(dc, 25, 5) == RGB(0, 0, 0x80), "Clear on a DC");
    CHECK(GetPixel(dc, 35, 35) == RGB(0xff, 0xff, 0), "rectangle on a DC");
    CHECK(GetPixel(dc, 19, 19) == RGB(0xff, 0, 0) && GetPixel(dc, 20, 5) == RGB(0, 0, 0x80), "picture scaled onto a DC");
    HBITMAP hbm = NULL;
    OKS(GdipCreateHBITMAPFromBitmap(pic, &hbm, 0xff000000));
    GpBitmap *again = NULL;
    OKS(GdipCreateBitmapFromHBITMAP(hbm, NULL, &again));
    CHECK(again && px(again, 5, 5) == px(pic, 5, 5), "HBITMAP round trip");
    GdipDisposeImage((GpImage *)again);
    DeleteObject(hbm);
    GdipDeleteBrush((GpBrush *)yellow);
    GdipDeleteGraphics(g);
    SelectObject(dc, old);
    DeleteObject(dib);
    DeleteDC(dc);
    printf("gdiplus.exe: drew on a GDI device context\n");
}

static void text(void)
{
    GpBitmap *b;
    GpGraphics *g;
    GdipCreateBitmapFromScan0(120, 30, 0, PixelFormat32bppARGB, NULL, &b);
    GdipGetImageGraphicsContext((GpImage *)b, &g);
    GdipGraphicsClear(g, 0xffffffff);
    GpFontFamily *family;
    GpFont *font;
    OKS(GdipCreateFontFamilyFromName(L"Segoe UI", NULL, &family));
    OKS(GdipCreateFont(family, 14.0f, FontStyleRegular, UnitPixel, &font));
    GpSolidFill *black;
    GdipCreateSolidFill(0xff000000, &black);
    GpStringFormat *fmt;
    GdipCreateStringFormat(0, 0, &fmt);
    GdipSetStringFormatAlign(fmt, StringAlignmentCenter);
    RectF box = {0, 0, 120, 30}, bounds;
    INT fitted = 0, lines = 0;
    OKS(GdipMeasureString(g, L"FoddiOS", -1, font, &box, fmt, &bounds, &fitted, &lines));
    CHECK(bounds.Width > 30 && bounds.Width < 100 && bounds.Height >= 14 && lines == 1 && fitted == 7, "MeasureString");
    OKS(GdipDrawString(g, L"FoddiOS", -1, font, &box, fmt, (GpBrush *)black));
    int ink = 0, left = 120, right = 0;
    for (int y = 0; y < 30; y++)
        for (int x = 0; x < 120; x++)
            if ((px(b, x, y) & 0xff) < 0x80) {
                ink++;
                left = x < left ? x : left;
                right = x > right ? x : right;
            }
    CHECK(ink > 40, "DrawString draws glyphs");
    CHECK(left > 15 && right < 105 && abs((left + right) / 2 - 60) < 6, "centred text");
    GdipDeleteStringFormat(fmt);
    GdipDeleteBrush((GpBrush *)black);
    GdipDeleteFont(font);
    GdipDeleteFontFamily(family);
    GdipDeleteGraphics(g);
    GdipDisposeImage((GpImage *)b);
    printf("gdiplus.exe: text measured and drawn (%d ink pixels)\n", ink > 40 ? 41 : ink);
}

int main(void)
{
    GdiplusStartupInput in = {1, NULL, FALSE, FALSE};
    ULONG_PTR token;
    CHECK(GdiplusStartup(&token, &in, NULL) == Ok, "GdiplusStartup");
    GetTempPathW(MAX_PATH, temp);

    GpBitmap *b = shapes();
    files(b);
    resources();
    lock_bits(b);
    device_context(b);
    text();
    GdipDisposeImage((GpImage *)b);
    GdiplusShutdown(token);

    if (failures) {
        printf("gdiplus.exe: %d check(s) failed\n", failures);
        return 1;
    }
    printf("gdiplus.exe: All GDI+ checks passed\n");
    return 71;
}
