/* DirectWrite, part 2 (ADR-0094): text layouts. Widths against the
 * design metrics, line breaking, explicit line breaks, alignment, hit
 * testing, clusters, formatting ranges, a program's own text renderer
 * receiving the glyph runs and decorations, and text drawn through
 * Direct2D (DrawTextLayout, DrawText with clipping, DrawGlyphRun) on a
 * Direct3D 11 texture.
 *
 * C++ for the same reason as d2d.cpp: the C declarations of MinGW's
 * headers return structures the wrong way.
 *
 * Exit code 79 when every check passes.
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d11.h>
#include <d2d1.h>
#include <dwrite.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>
#include <math.h>

static int failures;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("dwlayout.exe: FAILED: %s\n", what);     \
            failures++;                                     \
        }                                                   \
    } while (0)

#define OK(call) CHECK(SUCCEEDED(call), #call)

static IDWriteFactory *factory;
static IDWriteTextFormat *format; /* Geist 16, en-us */
static IDWriteFontFace *face;     /* Geist Regular */
static DWRITE_FONT_METRICS fm;

static int close_to(float a, float b)
{
    return fabsf(a - b) < 0.01f;
}

/* The width of `text` from the design advances of Geist Regular at 16. */
static float design_width(const WCHAR *text)
{
    UINT32 cps[64];
    UINT16 idx[64];
    DWRITE_GLYPH_METRICS gm[64];
    UINT32 n = wcslen(text);
    for (UINT32 i = 0; i < n; i++)
        cps[i] = text[i];
    OK(face->GetGlyphIndices(cps, n, idx));
    OK(face->GetDesignGlyphMetrics(idx, n, gm, FALSE));
    float w = 0;
    for (UINT32 i = 0; i < n; i++)
        w += gm[i].advanceWidth * 16.0f / fm.designUnitsPerEm;
    return w;
}

static IDWriteTextLayout *layout(const WCHAR *text, float w, float h)
{
    IDWriteTextLayout *l = NULL;
    OK(factory->CreateTextLayout(text, wcslen(text), format, w, h, &l));
    return l;
}

static DWRITE_TEXT_METRICS metrics(IDWriteTextLayout *l)
{
    DWRITE_TEXT_METRICS m;
    memset(&m, 0, sizeof m);
    OK(l->GetMetrics(&m));
    return m;
}

static DWRITE_TEXT_RANGE range(UINT32 start, UINT32 length)
{
    DWRITE_TEXT_RANGE r = {start, length};
    return r;
}

static float line_height(void)
{
    return (fm.ascent + fm.descent + fm.lineGap) * 16.0f / fm.designUnitsPerEm;
}

static void width_checks(void)
{
    IDWriteTextLayout *l = layout(L"Hello world", 1000, 100);
    DWRITE_TEXT_METRICS m = metrics(l);
    float want = design_width(L"Hello world");
    CHECK(m.lineCount == 1, "one line");
    CHECK(close_to(m.width, want), "the width is the sum of the design advances");
    CHECK(close_to(m.height, line_height()), "the height is one line of the font");
    CHECK(m.layoutWidth == 1000 && m.layoutHeight == 100, "the layout box");
    CHECK(l->GetMaxWidth() == 1000, "GetMaxWidth");
    OK(l->SetMaxWidth(500));
    CHECK(l->GetMaxWidth() == 500, "SetMaxWidth");
    DWRITE_LINE_METRICS lm[2];
    UINT32 n = 0;
    OK(l->GetLineMetrics(lm, 2, &n));
    CHECK(n == 1 && lm[0].length == 11 && lm[0].trailingWhitespaceLength == 0, "line metrics");
    CHECK(close_to(lm[0].baseline, fm.ascent * 16.0f / fm.designUnitsPerEm), "the baseline is the ascent");
    CHECK(l->GetLineMetrics(lm, 0, &n) == HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER) && n == 1,
          "GetLineMetrics with no room");
    l->Release();
    printf("dwlayout.exe: one line: width %.2f matches the design metrics, height %.2f\n", want, line_height());
}

static void wrap_checks(void)
{
    const WCHAR *text = L"The quick brown fox jumps over the lazy dog";
    float w = design_width(L"The quick brown") + 1;
    IDWriteTextLayout *l = layout(text, w, 1000);
    DWRITE_LINE_METRICS lm[8];
    UINT32 n = 0, total = 0;
    OK(l->GetLineMetrics(lm, 8, &n));
    CHECK(n >= 3, "the paragraph wraps");
    CHECK(lm[0].length == 16 && lm[0].trailingWhitespaceLength == 1, "the first line is 'The quick brown '");
    for (UINT32 i = 0; i < n; i++)
        total += lm[i].length;
    CHECK(total == wcslen(text), "the lines cover the text");
    DWRITE_TEXT_METRICS m = metrics(l);
    CHECK(m.lineCount == n && m.width <= w, "no line is wider than the box");
    CHECK(close_to(m.height, n * line_height()), "the lines stack");
    float min = 0;
    OK(l->DetermineMinWidth(&min));
    CHECK(close_to(min, design_width(L"quick")) || close_to(min, design_width(L"brown")) ||
              close_to(min, design_width(L"jumps")),
          "DetermineMinWidth is the widest word");
    l->Release();

    /* A word wider than the box breaks between characters. */
    l = layout(L"Mississippi", design_width(L"Miss") + 0.5f, 1000);
    OK(l->GetLineMetrics(lm, 8, &n));
    CHECK(n == 3 && lm[0].length == 4, "emergency breaking");
    l->Release();

    /* No wrapping keeps one line. */
    l = layout(text, w, 1000);
    OK(l->SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP));
    CHECK(metrics(l).lineCount == 1, "DWRITE_WORD_WRAPPING_NO_WRAP");
    l->Release();
    printf("dwlayout.exe: wrapping: %u lines in %.1f DIPs, first line 'The quick brown '\n", n == 3 ? 3u : n, w);
}

static void newline_checks(void)
{
    IDWriteTextLayout *l = layout(L"a\nb\r\nc\x2029", 1000, 1000);
    DWRITE_LINE_METRICS lm[8];
    UINT32 n = 0;
    OK(l->GetLineMetrics(lm, 8, &n));
    CHECK(n == 4, "three line breaks give four lines");
    CHECK(lm[0].length == 2 && lm[0].newlineLength == 1, "LF");
    CHECK(lm[1].length == 3 && lm[1].newlineLength == 2, "CR LF");
    CHECK(lm[2].length == 2 && lm[2].newlineLength == 1, "paragraph separator");
    CHECK(lm[3].length == 0, "an empty last line");
    l->Release();
    printf("dwlayout.exe: line breaks: LF, CR LF and U+2029 give 4 lines\n");
}

static void alignment_checks(void)
{
    float w = design_width(L"centre");
    IDWriteTextLayout *l = layout(L"centre", 200, 100);
    FLOAT x, y;
    DWRITE_HIT_TEST_METRICS h;
    OK(l->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING));
    OK(l->HitTestTextPosition(0, FALSE, &x, &y, &h));
    CHECK(close_to(x, 200 - w), "trailing alignment");
    OK(l->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER));
    OK(l->HitTestTextPosition(0, FALSE, &x, &y, &h));
    CHECK(close_to(x, (200 - w) / 2), "centred");
    CHECK(close_to(metrics(l).left, (200 - w) / 2), "GetMetrics left");
    OK(l->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_FAR));
    CHECK(close_to(metrics(l).top, 100 - line_height()), "far paragraph alignment");
    OK(l->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER));
    OK(l->HitTestTextPosition(0, FALSE, &x, &y, &h));
    CHECK(close_to(y, (100 - line_height()) / 2), "centred paragraph");
    CHECK(l->GetTextAlignment() == DWRITE_TEXT_ALIGNMENT_CENTER, "GetTextAlignment");
    l->Release();
    printf("dwlayout.exe: alignment: trailing, centre and far paragraphs\n");
}

static void hit_checks(void)
{
    IDWriteTextLayout *l = layout(L"Hello world", 1000, 100);
    BOOL trailing, inside;
    DWRITE_HIT_TEST_METRICS h;
    float he = design_width(L"He"), h1 = design_width(L"H");
    OK(l->HitTestPoint(h1 + 0.5f, 5, &trailing, &inside, &h));
    CHECK(h.textPosition == 1 && !trailing && inside, "a point in the left half of e");
    CHECK(close_to(h.left, h1) && close_to(h.width, he - h1), "the hit cluster's box");
    OK(l->HitTestPoint(he - 0.5f, 5, &trailing, &inside, &h));
    CHECK(h.textPosition == 1 && trailing, "a point in the right half of e");
    OK(l->HitTestPoint(5000, 5, &trailing, &inside, &h));
    CHECK(h.textPosition == 10 && trailing && !inside, "a point past the end");
    OK(l->HitTestPoint(-5, 500, &trailing, &inside, &h));
    CHECK(h.textPosition == 0 && !trailing && !inside, "a point before the start, below the text");
    FLOAT x, y;
    OK(l->HitTestTextPosition(5, FALSE, &x, &y, &h));
    CHECK(close_to(x, design_width(L"Hello")) && y == 0, "the caret before the space");
    OK(l->HitTestTextPosition(4, TRUE, &x, &y, &h));
    CHECK(close_to(x, design_width(L"Hello")), "the caret after o");
    l->Release();

    /* A range over two lines gives two boxes. */
    l = layout(L"one two three", design_width(L"one two") + 1, 100);
    DWRITE_HIT_TEST_METRICS r[4];
    UINT32 n = 0;
    OK(l->HitTestTextRange(4, 6, 10, 20, r, 4, &n));
    CHECK(n == 2, "a range over two lines");
    CHECK(n == 2 && close_to(r[0].left, 10 + design_width(L"one ")) && r[0].top == 20, "the first box");
    CHECK(n == 2 && close_to(r[1].left, 10) && close_to(r[1].top, 20 + line_height()) && r[1].length == 2,
          "the second box");
    l->Release();
    printf("dwlayout.exe: hit testing: points, carets and a range over two lines\n");
}

static void cluster_checks(void)
{
    IDWriteTextLayout *l = layout(L"a b\xd83d\xde00\r\n", 1000, 100);
    DWRITE_CLUSTER_METRICS c[8];
    UINT32 n = 0;
    OK(l->GetClusterMetrics(c, 8, &n));
    CHECK(n == 5, "five clusters");
    CHECK(c[1].isWhitespace && c[1].canWrapLineAfter && !c[0].isWhitespace, "a space");
    CHECK(c[3].length == 2, "a surrogate pair is one cluster");
    CHECK(c[4].length == 2 && c[4].isNewline, "CR LF is one cluster");
    CHECK(close_to(c[0].width, design_width(L"a")), "a cluster's width");
    l->Release();
    printf("dwlayout.exe: clusters: whitespace, surrogate pairs and CR LF\n");
}

static void range_checks(void)
{
    IDWriteTextLayout *l = layout(L"Hello world", 1000, 100);
    float before = metrics(l).width;
    OK(l->SetFontSize(32, range(6, 5)));
    OK(l->SetFontWeight(DWRITE_FONT_WEIGHT_SEMI_BOLD, range(0, 5)));
    OK(l->SetUnderline(TRUE, range(0, 5)));
    FLOAT size = 0;
    DWRITE_TEXT_RANGE r = {0, 0};
    OK(l->GetFontSize(7, &size, &r));
    CHECK(size == 32 && r.startPosition == 6 && r.length == 5, "GetFontSize of a range");
    OK(l->GetFontSize(5, &size, &r));
    CHECK(size == 16 && r.startPosition == 5 && r.length == 1, "the space keeps the format's size");
    DWRITE_FONT_WEIGHT wgt;
    OK(l->GetFontWeight(2, &wgt, &r));
    CHECK(wgt == DWRITE_FONT_WEIGHT_SEMI_BOLD && r.length == 5, "GetFontWeight");
    BOOL u = FALSE;
    OK(l->GetUnderline(6, &u, &r));
    CHECK(!u, "the underline stops at the range");
    DWRITE_TEXT_METRICS m = metrics(l);
    CHECK(m.width > before * 1.3f, "a bigger range is wider");
    CHECK(m.height > line_height() * 1.8f, "and the line is taller");
    WCHAR name[32];
    OK(l->GetFontFamilyName(0, name, 32, &r));
    CHECK(wcscmp(name, L"Geist") == 0, "GetFontFamilyName");
    CHECK(l->SetFontSize(-1, range(0, 1)) == E_INVALIDARG, "a negative size");
    l->Release();
    printf("dwlayout.exe: ranges: size 32 and SemiBold on parts of a line\n");
}

/* A text renderer that records what the layout draws. */
struct Recorder : IDWriteTextRenderer {
    int runs, glyphs, underlines, strikes;
    float x, y, size, underline_width, run_width;
    IUnknown *effect;
    void *context;

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID, void **out)
    {
        *out = this;
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() { return 1; }
    ULONG STDMETHODCALLTYPE Release() { return 1; }
    HRESULT STDMETHODCALLTYPE IsPixelSnappingDisabled(void *, BOOL *off)
    {
        *off = FALSE;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE GetCurrentTransform(void *, DWRITE_MATRIX *m)
    {
        DWRITE_MATRIX i = {1, 0, 0, 1, 0, 0};
        *m = i;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE GetPixelsPerDip(void *, FLOAT *p)
    {
        *p = 1;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE DrawGlyphRun(void *ctx, FLOAT bx, FLOAT by, DWRITE_MEASURING_MODE,
                                           const DWRITE_GLYPH_RUN *run, const DWRITE_GLYPH_RUN_DESCRIPTION *d,
                                           IUnknown *e)
    {
        if (runs++ == 0) {
            x = bx;
            y = by;
            size = run->fontEmSize;
            effect = e;
            context = ctx;
            run_width = 0;
            for (UINT32 i = 0; i < run->glyphCount; i++)
                run_width += run->glyphAdvances[i];
            CHECK(d->stringLength == run->glyphCount && d->textPosition == 0, "the run's description");
            CHECK(d->string[0] == 'H' && run->fontFace != NULL, "the run's text and face");
        }
        glyphs += run->glyphCount;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE DrawUnderline(void *, FLOAT, FLOAT, const DWRITE_UNDERLINE *u, IUnknown *)
    {
        underlines++;
        underline_width = u->width;
        CHECK(u->offset > 0 && u->thickness > 0, "the underline is below the baseline");
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE DrawStrikethrough(void *, FLOAT, FLOAT, const DWRITE_STRIKETHROUGH *s, IUnknown *)
    {
        strikes++;
        CHECK(s->offset < 0, "the strikethrough is above the baseline");
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE DrawInlineObject(void *, FLOAT, FLOAT, IDWriteInlineObject *, BOOL, BOOL, IUnknown *)
    {
        return E_NOTIMPL;
    }
};

static void renderer_checks(void)
{
    IDWriteTextLayout *l = layout(L"Hello world", 1000, 100);
    Recorder rec;
    memset((char *)&rec + sizeof(void *), 0, sizeof rec - sizeof(void *));
    IUnknown *marker = (IUnknown *)&rec;
    OK(l->SetUnderline(TRUE, range(0, 5)));
    OK(l->SetStrikethrough(TRUE, range(6, 5)));
    OK(l->SetDrawingEffect(marker, range(0, 5)));
    int ctx = 0;
    OK(l->Draw(&ctx, &rec, 10, 20));
    CHECK(rec.runs == 3 && rec.glyphs == 11, "a run for each formatting range, eleven glyphs");
    CHECK(rec.x == 10 && close_to(rec.y, 20 + fm.ascent * 16.0f / fm.designUnitsPerEm), "the baseline origin");
    CHECK(rec.size == 16 && rec.context == &ctx && rec.effect == marker, "size, context and effect");
    CHECK(rec.underlines == 1 && rec.strikes == 1, "one underline, one strikethrough");
    CHECK(close_to(rec.underline_width, rec.run_width) && close_to(rec.run_width, design_width(L"Hello")),
          "the underline spans the run");
    l->Release();
    printf("dwlayout.exe: text renderer: 3 runs at the baseline, underline and strikethrough\n");
}

/* ---- Drawing through Direct2D ---- */

#define W 128
#define H 48

static ID3D11Device *dev;
static ID3D11DeviceContext *ctx;
static ID3D11Texture2D *texture, *readback;
static ID2D1RenderTarget *rt;
static unsigned char pixels[H][W][4];

static void read_back(void)
{
    D3D11_MAPPED_SUBRESOURCE m;
    ctx->CopyResource(readback, texture);
    OK(ctx->Map(readback, 0, D3D11_MAP_READ, 0, &m));
    for (int y = 0; y < H; y++)
        memcpy(pixels[y], (unsigned char *)m.pData + y * m.RowPitch, W * 4);
    ctx->Unmap(readback, 0);
}

static void begin(void)
{
    D2D1_COLOR_F white = {1, 1, 1, 1};
    rt->BeginDraw();
    rt->Clear(&white);
}

static void end(void)
{
    OK(rt->EndDraw(NULL, NULL));
    read_back();
}

/* Pixels in the box that are not white, and those outside it. */
static void count_ink(int x0, int y0, int x1, int y1, int *in, int *out, int *red)
{
    *in = *out = *red = 0;
    for (int y = 0; y < H; y++)
        for (int x = 0; x < W; x++) {
            unsigned char *p = pixels[y][x];
            if (p[0] == 255 && p[1] == 255 && p[2] == 255)
                continue;
            if (x >= x0 && x < x1 && y >= y0 && y < y1)
                (*in)++;
            else
                (*out)++;
            if (p[2] > 200 && p[1] < 80 && p[0] < 80)
                (*red)++;
        }
}

static int setup_d2d(void)
{
    D3D_FEATURE_LEVEL level;
    OK(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, D3D11_CREATE_DEVICE_BGRA_SUPPORT, NULL, 0,
                         D3D11_SDK_VERSION, &dev, &level, &ctx));
    if (!dev)
        return 0;
    D3D11_TEXTURE2D_DESC d = {W, H, 1, 1, DXGI_FORMAT_B8G8R8A8_UNORM, {1, 0}, D3D11_USAGE_DEFAULT,
                              D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE, 0, 0};
    OK(dev->CreateTexture2D(&d, NULL, &texture));
    d.Usage = D3D11_USAGE_STAGING;
    d.BindFlags = 0;
    d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    OK(dev->CreateTexture2D(&d, NULL, &readback));
    ID2D1Factory *f = NULL;
    OK(D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, __uuidof(ID2D1Factory), NULL, (void **)&f));
    if (!f)
        return 0;
    IDXGISurface *surface = NULL;
    OK(texture->QueryInterface(__uuidof(IDXGISurface), (void **)&surface));
    D2D1_RENDER_TARGET_PROPERTIES props = {D2D1_RENDER_TARGET_TYPE_DEFAULT,
                                           {DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED}, 0, 0,
                                           D2D1_RENDER_TARGET_USAGE_NONE, D2D1_FEATURE_LEVEL_DEFAULT};
    OK(f->CreateDxgiSurfaceRenderTarget(surface, &props, &rt));
    surface->Release();
    f->Release();
    return rt != NULL;
}

static void d2d_checks(void)
{
    if (!setup_d2d())
        return;
    ID2D1SolidColorBrush *black = NULL, *red = NULL;
    D2D1_COLOR_F k = {0, 0, 0, 1}, r = {1, 0, 0, 1};
    OK(rt->CreateSolidColorBrush(&k, NULL, &black));
    OK(rt->CreateSolidColorBrush(&r, NULL, &red));
    int in, out, reds;

    /* A layout with a red range, drawn at (4, 4). */
    IDWriteTextLayout *l = layout(L"Hello world", 120, 40);
    OK(l->SetDrawingEffect(red, range(6, 5)));
    float w = design_width(L"Hello world");
    begin();
    D2D1_POINT_2F at = {4, 4};
    rt->DrawTextLayout(at, l, black, D2D1_DRAW_TEXT_OPTIONS_NONE);
    end();
    count_ink(4, 4, 4 + (int)ceilf(w) + 2, 4 + (int)ceilf(line_height()) + 1, &in, &out, &reds);
    CHECK(in > 60, "DrawTextLayout draws the text");
    CHECK(out == 0, "the text stays inside its lines");
    CHECK(reds > 10, "the drawing effect brush paints its range");
    int dark = 0;
    for (int y = 0; y < H; y++)
        for (int x = 0; x < W / 4; x++)
            dark += pixels[y][x][2] < 100 && pixels[y][x][1] < 100;
    CHECK(dark > 5, "Hello is black");
    l->Release();
    int drawn = in;

    /* DrawText clipped to a narrow box. */
    begin();
    D2D1_RECT_F box = {10, 10, 40, 30};
    rt->DrawText(L"Clipped text", 12, format, &box, black, D2D1_DRAW_TEXT_OPTIONS_CLIP,
                 DWRITE_MEASURING_MODE_NATURAL);
    end();
    count_ink(10, 10, 40, 30, &in, &out, &reds);
    CHECK(in > 20 && out == 0, "DrawText with D2D1_DRAW_TEXT_OPTIONS_CLIP");

    /* A glyph run of the face. */
    UINT32 cps[2] = {'H', 'i'};
    UINT16 idx[2];
    OK(face->GetGlyphIndices(cps, 2, idx));
    DWRITE_GLYPH_RUN run;
    memset(&run, 0, sizeof run);
    run.fontFace = face;
    run.fontEmSize = 16;
    run.glyphCount = 2;
    run.glyphIndices = idx;
    begin();
    D2D1_POINT_2F base = {50, 30};
    rt->DrawGlyphRun(base, &run, black, DWRITE_MEASURING_MODE_NATURAL);
    end();
    count_ink(50, 30 - 16, 50 + 16, 31, &in, &out, &reds);
    CHECK(in > 15 && out == 0, "DrawGlyphRun draws above the baseline");
    printf("dwlayout.exe: Direct2D: %d text pixels, a red range, clipped DrawText, a glyph run\n",
           drawn > 60 ? 60 : drawn);

    black->Release();
    red->Release();
    rt->Release();
    texture->Release();
    readback->Release();
    ctx->Release();
    dev->Release();
}

int main(void)
{
    OK(DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, __uuidof(IDWriteFactory), (IUnknown **)&factory));
    if (!factory)
        return 1;
    OK(factory->CreateTextFormat(L"Geist", NULL, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL,
                                 DWRITE_FONT_STRETCH_NORMAL, 16, L"en-us", &format));
    IDWriteFontCollection *fonts = NULL;
    OK(factory->GetSystemFontCollection(&fonts, FALSE));
    IDWriteFontFamily *family = NULL;
    UINT32 index = 0;
    BOOL exists = FALSE;
    OK(fonts->FindFamilyName(L"Geist", &index, &exists));
    OK(fonts->GetFontFamily(index, &family));
    IDWriteFont *font = NULL;
    OK(family->GetFirstMatchingFont(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STRETCH_NORMAL,
                                    DWRITE_FONT_STYLE_NORMAL, &font));
    OK(font->CreateFontFace(&face));
    if (!format || !face)
        return 1;
    face->GetMetrics(&fm);

    width_checks();
    wrap_checks();
    newline_checks();
    alignment_checks();
    hit_checks();
    cluster_checks();
    range_checks();
    renderer_checks();
    d2d_checks();

    font->Release();
    family->Release();
    fonts->Release();
    face->Release();
    format->Release();
    factory->Release();
    if (failures) {
        printf("dwlayout.exe: %d check(s) FAILED\n", failures);
        return 1;
    }
    printf("dwlayout.exe: All text layout checks passed\n");
    return 79;
}
