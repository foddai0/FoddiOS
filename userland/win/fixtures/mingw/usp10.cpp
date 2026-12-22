/* Uniscribe and composed text (ADR-0095): itemizing mixed Latin, Greek,
 * digits and Hebrew, bidirectional levels, shaping with letters and
 * combining marks, placing, carets, breaks, justification, ScriptTextOut
 * and ScriptStringOut against ExtTextOut pixel for pixel, and decomposed
 * Italian text measured alike by GDI, Uniscribe and DirectWrite.
 *
 * Exit code 80 when every check passes.
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <usp10.h>
#include <dwrite.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

static int failures;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("usp10.exe: FAILED: %s\n", what);        \
            failures++;                                     \
        }                                                   \
    } while (0)

#define OK(call) CHECK(SUCCEEDED(call), #call)

#define W 160
#define H 24

static HDC dc;
static SCRIPT_CACHE cache;

/* "perché città" with the accents as combining marks, and composed. */
static const WCHAR *decomposed = L"perche\x0301 citta\x0300";
static const WCHAR *composed = L"perch\x00e9 citt\x00e0";

static const SCRIPT_PROPERTIES **props;
static int nprops;

static void itemize_checks(void)
{
    const WCHAR *text = L"Ciao \x0395\x03bb\x03bb\x03ac\x03b4\x03b1 123 \x05e9\x05dc\x05d5\x05dd!";
    SCRIPT_ITEM items[8];
    int n = 0;
    OK(ScriptItemize(text, wcslen(text), 8, NULL, NULL, items, &n));
    CHECK(n == 4, "four items");
    CHECK(items[0].iCharPos == 0 && items[1].iCharPos == 5 && items[2].iCharPos == 12 && items[3].iCharPos == 16 &&
              items[4].iCharPos == (int)wcslen(text),
          "item positions");
    CHECK(items[0].a.eScript != items[1].a.eScript && items[1].a.eScript != items[3].a.eScript, "different scripts");
    CHECK(!items[0].a.fRTL && items[0].a.s.uBidiLevel == 0, "Latin is left to right");
    CHECK(items[3].a.fRTL && items[3].a.s.uBidiLevel == 1, "Hebrew is right to left");
    OK(ScriptGetProperties(&props, &nprops));
    CHECK(nprops > 4 && props[items[2].a.eScript]->fNumeric, "digits are numeric");
    CHECK(props[items[3].a.eScript]->fComplex && !props[items[0].a.eScript]->fComplex, "Hebrew is complex");
    CHECK(ScriptItemize(text, wcslen(text), 2, NULL, NULL, items, &n) == E_OUTOFMEMORY, "too few items");

    SCRIPT_STATE rtl;
    memset(&rtl, 0, sizeof rtl);
    rtl.uBidiLevel = 1;
    OK(ScriptItemize(text, wcslen(text), 8, NULL, &rtl, items, &n));
    CHECK(items[0].a.s.uBidiLevel == 2 && items[3].a.s.uBidiLevel == 1, "levels in a right-to-left paragraph");

    BYTE levels[4] = {0, 1, 2, 1};
    int v2l[4], l2v[4];
    OK(ScriptLayout(4, levels, v2l, l2v));
    CHECK(v2l[0] == 0 && v2l[1] == 3 && v2l[2] == 2 && v2l[3] == 1 && l2v[3] == 1, "ScriptLayout");

    CHECK(ScriptIsComplex(L"Ciao", 4, SIC_COMPLEX) == S_FALSE, "Latin is not complex");
    CHECK(ScriptIsComplex(L"\x05e9\x05dc", 2, SIC_COMPLEX) == S_OK, "Hebrew needs shaping");
    CHECK(ScriptIsComplex(L"e\x0301", 2, SIC_COMPLEX) == S_OK, "a combining mark needs shaping");
    CHECK(ScriptIsComplex(L"a1", 2, SIC_ASCIIDIGIT) == S_OK, "SIC_ASCIIDIGIT");
    printf("usp10.exe: items: Latin, Greek, digits and Hebrew, levels 0 and 1, then 2 and 1\n");
}

static int shape(const WCHAR *text, SCRIPT_ANALYSIS *sa, WORD *glyphs, WORD *clusters, SCRIPT_VISATTR *va, int *advances)
{
    int n = 0;
    HRESULT hr = ScriptShape(dc, &cache, text, wcslen(text), 32, sa, glyphs, clusters, va, &n);
    if (FAILED(hr))
        return -1;
    GOFFSET off[32];
    ABC abc;
    OK(ScriptPlace(dc, &cache, glyphs, n, va, sa, advances, off, &abc));
    return n;
}

static SCRIPT_ANALYSIS latin(void)
{
    SCRIPT_ITEM items[4];
    int n = 0;
    OK(ScriptItemize(L"a", 1, 4, NULL, NULL, items, &n));
    return items[0].a;
}

static int sum(const int *v, int n)
{
    int s = 0;
    for (int i = 0; i < n; i++)
        s += v[i];
    return s;
}

static void shape_checks(void)
{
    SCRIPT_ANALYSIS sa = latin();
    WORD g[32], c[32];
    SCRIPT_VISATTR va[32];
    int adv[32];
    int n = shape(decomposed, &sa, g, c, va, adv);
    CHECK(n == 12, "the marks compose: 14 characters, 12 glyphs");
    CHECK(n == 12 && c[5] == 5 && c[6] == 5 && c[7] == 6 && c[13] == 11, "the cluster map");
    WORD e = 0;
    CHECK(ScriptGetCMap(dc, &cache, L"\x00e9", 1, 0, &e) == S_OK && n == 12 && g[5] == e, "the glyph of e acute");
    SIZE size;
    GetTextExtentPoint32W(dc, composed, wcslen(composed), &size);
    CHECK(n == 12 && sum(adv, n) == size.cx, "Uniscribe and GDI agree on the width");
    int dx[32];
    OK(ScriptGetLogicalWidths(&sa, 14, n, adv, c, va, dx));
    CHECK(dx[5] + dx[6] == adv[5], "a cluster's width is shared by its characters");

    /* A mark with no precomposed letter stays a zero-width diacritic. */
    n = shape(L"x\x0301", &sa, g, c, va, adv);
    CHECK(n == 2 && c[0] == 0 && c[1] == 0 && va[1].fDiacritic && va[1].fZeroWidth && !va[1].fClusterStart &&
              adv[1] == 0,
          "a lone combining mark");

    /* Scripts the fonts do not hold. */
    SCRIPT_ITEM items[4];
    int k = 0;
    OK(ScriptItemize(L"\x05e9\x05dc\x05d5\x05dd", 4, 4, NULL, NULL, items, &k));
    CHECK(ScriptShape(dc, &cache, L"\x05e9\x05dc\x05d5\x05dd", 4, 32, &items[0].a, g, c, va, &n) ==
              USP_E_SCRIPT_NOT_IN_FONT,
          "Hebrew is not in the font");

    /* Right to left: glyphs in visual order. */
    SCRIPT_ANALYSIS r = sa;
    r.fRTL = 1;
    r.fLayoutRTL = 1;
    r.s.uBidiLevel = 1;
    n = shape(L"abc", &r, g, c, va, adv);
    WORD abc[3];
    ScriptGetCMap(dc, &cache, L"abc", 3, 0, abc);
    CHECK(n == 3 && g[0] == abc[2] && g[2] == abc[0] && c[0] == 2 && c[2] == 0, "right-to-left glyph order");
    int x = -1;
    OK(ScriptCPtoX(0, FALSE, 3, n, c, va, adv, &r, &x));
    CHECK(x == sum(adv, 3), "the first character of a right-to-left run is on the right");

    /* The cache keeps the font. */
    WORD g2[4];
    CHECK(ScriptShape(NULL, &cache, L"ab", 2, 4, &sa, g2, c, va, &n) == S_OK, "the cache without a DC");
    SCRIPT_CACHE empty = NULL;
    CHECK(ScriptShape(NULL, &empty, L"ab", 2, 4, &sa, g2, c, va, &n) == E_PENDING, "E_PENDING");
    long height = 0;
    TEXTMETRICW tm;
    GetTextMetricsW(dc, &tm);
    OK(ScriptCacheGetHeight(dc, &cache, &height));
    CHECK(height == tm.tmHeight, "ScriptCacheGetHeight");
    SCRIPT_FONTPROPERTIES fp;
    fp.cBytes = sizeof fp;
    OK(ScriptGetFontProperties(dc, &cache, &fp));
    WORD space = 0;
    ScriptGetCMap(dc, &cache, L" ", 1, 0, &space);
    CHECK(fp.wgBlank == space && fp.wgDefault == 0, "font properties");
    printf("usp10.exe: shaping: perche + U+0301 makes the glyph of e acute, %ld px high\n", height);
}

static void caret_checks(void)
{
    SCRIPT_ANALYSIS sa = latin();
    WORD g[32], c[32];
    SCRIPT_VISATTR va[32];
    int adv[32];
    int n = shape(L"Roma", &sa, g, c, va, adv);
    int x = 0, cp = 0, tr = 0;
    OK(ScriptCPtoX(2, TRUE, 4, n, c, va, adv, &sa, &x));
    CHECK(x == adv[0] + adv[1] + adv[2], "ScriptCPtoX");
    OK(ScriptXtoCP(adv[0] + 1, 4, n, c, va, adv, &sa, &cp, &tr));
    CHECK(cp == 1 && tr == 0, "ScriptXtoCP, leading half");
    OK(ScriptXtoCP(adv[0] + adv[1] - 1, 4, n, c, va, adv, &sa, &cp, &tr));
    CHECK(cp == 1 && tr == 1, "ScriptXtoCP, trailing half");
    OK(ScriptXtoCP(-3, 4, n, c, va, adv, &sa, &cp, &tr));
    CHECK(cp == -1 && tr == 1, "ScriptXtoCP before the run");
    OK(ScriptXtoCP(1000, 4, n, c, va, adv, &sa, &cp, &tr));
    CHECK(cp == 4 && tr == 0, "ScriptXtoCP after the run");

    SCRIPT_LOGATTR la[16];
    OK(ScriptBreak(L"uno due-tre", 11, &sa, la));
    CHECK(la[4].fSoftBreak && la[8].fSoftBreak && !la[5].fSoftBreak && !la[0].fSoftBreak, "soft breaks");
    CHECK(la[3].fWhiteSpace && la[0].fWordStop && la[4].fWordStop && la[2].fCharStop, "spaces and stops");

    n = shape(L"a b", &sa, g, c, va, adv);
    int just[4];
    OK(ScriptJustify(va, adv, n, sum(adv, n) + 6, 1, just));
    CHECK(just[0] == adv[0] && just[1] == adv[1] + 6 && just[2] == adv[2], "ScriptJustify widens the blank");
    printf("usp10.exe: carets, breaks and justification\n");
}

/* Two DIB sections to draw on, white, and a comparison. */
static HBITMAP bitmaps[2];
static unsigned *bits[2];

static void make_bitmaps(void)
{
    BITMAPINFO bi;
    memset(&bi, 0, sizeof bi);
    bi.bmiHeader.biSize = sizeof bi.bmiHeader;
    bi.bmiHeader.biWidth = W;
    bi.bmiHeader.biHeight = -H;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    for (int i = 0; i < 2; i++)
        bitmaps[i] = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, (void **)&bits[i], NULL, 0);
}

static void use(int i)
{
    SelectObject(dc, bitmaps[i]);
    PatBlt(dc, 0, 0, W, H, WHITENESS);
}

static int ink(int i)
{
    int n = 0;
    for (int k = 0; k < W * H; k++)
        n += (bits[i][k] & 0xffffff) != 0xffffff;
    return n;
}

static int same(void)
{
    return memcmp(bits[0], bits[1], W * H * 4) == 0;
}

static void drawing_checks(void)
{
    make_bitmaps();
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, RGB(0, 0, 0));

    use(0);
    ExtTextOutW(dc, 4, 2, 0, NULL, composed, wcslen(composed), NULL);
    int drawn = ink(0);
    use(1);
    TextOutW(dc, 4, 2, decomposed, wcslen(decomposed));
    CHECK(drawn > 50 && same(), "TextOut draws decomposed text as the composed text");

    SCRIPT_ANALYSIS sa = latin();
    WORD g[32], c[32];
    SCRIPT_VISATTR va[32];
    int adv[32];
    GOFFSET off[32];
    memset(off, 0, sizeof off);
    int n = shape(decomposed, &sa, g, c, va, adv);
    use(1);
    OK(ScriptTextOut(dc, &cache, 4, 2, 0, NULL, &sa, NULL, 0, g, n, adv, NULL, off));
    CHECK(same(), "ScriptTextOut matches ExtTextOut");

    SCRIPT_STRING_ANALYSIS ssa = NULL;
    OK(ScriptStringAnalyse(dc, decomposed, wcslen(decomposed), 64, -1, SSA_GLYPHS, 0, NULL, NULL, NULL, NULL, NULL,
                           &ssa));
    SIZE size;
    GetTextExtentPoint32W(dc, composed, wcslen(composed), &size);
    const SIZE *ps = ScriptString_pSize(ssa);
    CHECK(ps && ps->cx == size.cx, "ScriptString_pSize");
    use(1);
    OK(ScriptStringOut(ssa, 4, 2, 0, NULL, 0, 0, FALSE));
    CHECK(same(), "ScriptStringOut matches ExtTextOut");
    int x = 0, cp = 0, tr = 0;
    OK(ScriptStringCPtoX(ssa, 8, FALSE, &x));
    CHECK(x == sum(adv, 7), "ScriptStringCPtoX");
    OK(ScriptStringXtoCP(ssa, x + 1, &cp, &tr));
    CHECK(cp == 8 && tr == 0, "ScriptStringXtoCP");
    CHECK(*ScriptString_pcOutChars(ssa) == 14, "every character fits");
    const SCRIPT_LOGATTR *la = ScriptString_pLogAttr(ssa);
    CHECK(la && la[8].fSoftBreak && !la[6].fCharStop, "the logical attributes of the string");
    use(1);
    OK(ScriptStringOut(ssa, 4, 2, 0, NULL, 0, 6, FALSE));
    CHECK(!same() && ink(1) > drawn, "a selection is highlighted");
    OK(ScriptStringFree(&ssa));
    CHECK(ssa == NULL, "ScriptStringFree");

    OK(ScriptStringAnalyse(dc, decomposed, wcslen(decomposed), 64, -1, SSA_GLYPHS | SSA_CLIP, 30, NULL, NULL, NULL,
                           NULL, NULL, &ssa));
    int out = *ScriptString_pcOutChars(ssa);
    CHECK(out > 0 && out < 6, "SSA_CLIP keeps the characters that fit");
    OK(ScriptStringFree(&ssa));
    printf("usp10.exe: drawing: TextOut, ScriptTextOut and ScriptStringOut match ExtTextOut (%d pixels)\n",
           drawn > 50 ? 50 : drawn);
}

static void dwrite_checks(void)
{
    IDWriteFactory *f = NULL;
    OK(DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, __uuidof(IDWriteFactory), (IUnknown **)&f));
    if (!f)
        return;
    IDWriteTextFormat *fmt = NULL;
    OK(f->CreateTextFormat(L"Geist", NULL, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL,
                           DWRITE_FONT_STRETCH_NORMAL, 16, L"it-it", &fmt));
    IDWriteTextLayout *a = NULL, *b = NULL;
    OK(f->CreateTextLayout(decomposed, wcslen(decomposed), fmt, 500, 50, &a));
    OK(f->CreateTextLayout(composed, wcslen(composed), fmt, 500, 50, &b));
    DWRITE_TEXT_METRICS ma, mb;
    OK(a->GetMetrics(&ma));
    OK(b->GetMetrics(&mb));
    CHECK(ma.width == mb.width, "DirectWrite measures decomposed text as composed text");
    DWRITE_CLUSTER_METRICS cl[16];
    UINT32 n = 0;
    OK(a->GetClusterMetrics(cl, 16, &n));
    CHECK(n == 12 && cl[5].length == 2, "a letter and its mark are one cluster");
    a->Release();
    b->Release();
    fmt->Release();
    f->Release();
    printf("usp10.exe: DirectWrite: 12 clusters, the same width as the composed text\n");
}

int main(void)
{
    dc = CreateCompatibleDC(NULL);
    if (!dc)
        return 1;
    itemize_checks();
    shape_checks();
    caret_checks();
    drawing_checks();
    dwrite_checks();
    OK(ScriptFreeCache(&cache));
    CHECK(cache == NULL, "ScriptFreeCache");
    DeleteDC(dc);
    if (failures) {
        printf("usp10.exe: %d check(s) FAILED\n", failures);
        return 1;
    }
    printf("usp10.exe: All Uniscribe checks passed\n");
    return 80;
}
