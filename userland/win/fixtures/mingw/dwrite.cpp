/* DirectWrite, part 1 (ADR-0124): the system font collection and its
 * families, fonts, faces and names, font and glyph metrics, glyph
 * indices, font files (bundled, by path and through a program's own
 * loader), rendering parameters and text formats.
 *
 * C++ for the same reason as d2d.cpp: the C declarations of MinGW's
 * headers return structures the wrong way.
 *
 * Exit code 78 when every check passes.
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <dwrite.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

static int failures;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("dwrite.exe: FAILED: %s\n", what);       \
            failures++;                                     \
        }                                                   \
    } while (0)

#define OK(call) CHECK(SUCCEEDED(call), #call)

static IDWriteFactory *factory;
static IDWriteFontCollection *fonts;

/* The first string of a list, as UTF-8 (ASCII here). */
static void first_string(IDWriteLocalizedStrings *s, char *out, int size)
{
    WCHAR w[64] = {0};
    UINT32 len = 0;
    out[0] = 0;
    if (!s)
        return;
    OK(s->GetStringLength(0, &len));
    OK(s->GetString(0, w, 64));
    CHECK(len == wcslen(w), "GetStringLength");
    WideCharToMultiByte(CP_UTF8, 0, w, -1, out, size, NULL, NULL);
}

static void family_name(IDWriteFontFamily *f, char *out)
{
    IDWriteLocalizedStrings *names = NULL;
    OK(f->GetFamilyNames(&names));
    first_string(names, out, 64);
    UINT32 index = 9;
    BOOL exists = FALSE;
    OK(names->FindLocaleName(L"en-US", &index, &exists));
    CHECK(exists && index == 0, "names are in en-us");
    names->Release();
}

static void face_name(IDWriteFont *font, char *out)
{
    IDWriteLocalizedStrings *names = NULL;
    OK(font->GetFaceNames(&names));
    first_string(names, out, 64);
    names->Release();
}

static void collection_checks(void)
{
    int before = failures;
    OK(factory->GetSystemFontCollection(&fonts, FALSE));
    IDWriteFontCollection *again = NULL;
    OK(factory->GetSystemFontCollection(&again, TRUE));
    CHECK(again == fonts, "one system collection");
    again->Release();
    CHECK(fonts->GetFontFamilyCount() == 2, "two families");

    char line[256] = "", name[64], face[64];
    for (UINT32 i = 0; i < fonts->GetFontFamilyCount(); i++) {
        IDWriteFontFamily *f = NULL;
        OK(fonts->GetFontFamily(i, &f));
        family_name(f, name);
        char part[128];
        snprintf(part, sizeof part, "%s%s (", i ? ", " : "", name);
        strcat(line, part);
        for (UINT32 k = 0; k < f->GetFontCount(); k++) {
            IDWriteFont *font = NULL;
            OK(f->GetFont(k, &font));
            face_name(font, face);
            snprintf(part, sizeof part, "%s%s %u", k ? ", " : "", face, font->GetWeight());
            strcat(line, part);
            CHECK(font->GetStretch() == DWRITE_FONT_STRETCH_NORMAL && font->GetStyle() == DWRITE_FONT_STYLE_NORMAL,
                  "normal fonts");
            font->Release();
        }
        strcat(line, ")");
        f->Release();
    }
    if (failures == before)
        printf("dwrite.exe: families: %s\n", line);

    before = failures;
    UINT32 index = 0;
    BOOL exists = FALSE;
    OK(fonts->FindFamilyName(L"geist mono", &index, &exists));
    CHECK(exists && index == 1, "FindFamilyName ignores case");
    OK(fonts->FindFamilyName(L"No Such Family", &index, &exists));
    CHECK(!exists && index == UINT_MAX, "an unknown family is not found");
    /* Windows family names answer with the bundled family standing in
     * for them (ADR-0133, day 48c). */
    OK(fonts->FindFamilyName(L"Arial", &index, &exists));
    CHECK(exists && index == 0, "Arial is answered with Geist");
    OK(fonts->FindFamilyName(L"Courier New", &index, &exists));
    CHECK(exists && index == 1, "Courier New is answered with Geist Mono");

    IDWriteFontFamily *geist = NULL;
    OK(fonts->GetFontFamily(0, &geist));
    static const struct {
        DWRITE_FONT_WEIGHT want;
        DWRITE_FONT_STYLE style;
        UINT32 got;
    } cases[] = {{DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_STYLE_NORMAL, 600},
                 {DWRITE_FONT_WEIGHT_LIGHT, DWRITE_FONT_STYLE_NORMAL, 400},
                 {(DWRITE_FONT_WEIGHT)450, DWRITE_FONT_STYLE_NORMAL, 500},
                 {DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_ITALIC, 400}};
    for (unsigned i = 0; i < sizeof cases / sizeof cases[0]; i++) {
        IDWriteFont *f = NULL;
        OK(geist->GetFirstMatchingFont(cases[i].want, DWRITE_FONT_STRETCH_NORMAL, cases[i].style, &f));
        CHECK(f && f->GetWeight() == cases[i].got, "GetFirstMatchingFont weight");
        if (cases[i].style == DWRITE_FONT_STYLE_ITALIC)
            CHECK(f->GetSimulations() == DWRITE_FONT_SIMULATIONS_OBLIQUE && f->GetStyle() == DWRITE_FONT_STYLE_OBLIQUE,
                  "italic is simulated");
        if (f)
            f->Release();
    }
    IDWriteFontList *list = NULL;
    OK(geist->GetMatchingFonts(DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
                               &list));
    IDWriteFont *best = NULL;
    OK(list->GetFont(0, &best));
    CHECK(list->GetFontCount() == 3 && best->GetWeight() == 600, "GetMatchingFonts puts the best first");
    IDWriteLocalizedStrings *full = NULL;
    OK(best->GetInformationalStrings(DWRITE_INFORMATIONAL_STRING_FULL_NAME, &full, &exists));
    first_string(full, name, 64);
    CHECK(exists && strcmp(name, "Geist SemiBold") == 0, "full name");
    full->Release();
    OK(best->GetInformationalStrings(DWRITE_INFORMATIONAL_STRING_LICENSE_DESCRIPTION, &full, &exists));
    first_string(full, name, 64);
    CHECK(exists && strcmp(name, "SIL Open Font License, Version 1.1") == 0, "the licence");
    full->Release();
    OK(best->GetInformationalStrings(DWRITE_INFORMATIONAL_STRING_DESIGNER, &full, &exists));
    CHECK(!exists && full == NULL, "no designer string");
    best->Release();
    list->Release();
    geist->Release();
    if (failures == before)
        printf("dwrite.exe: matching: 700 gives 600, 300 gives 400, 450 gives 500, italic is oblique\n");
}

static IDWriteFontFace *face_of(UINT32 family, DWRITE_FONT_WEIGHT weight, IDWriteFont **font_out)
{
    IDWriteFontFamily *f = NULL;
    IDWriteFont *font = NULL;
    IDWriteFontFace *face = NULL;
    OK(fonts->GetFontFamily(family, &f));
    OK(f->GetFirstMatchingFont(weight, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, &font));
    OK(font->CreateFontFace(&face));
    f->Release();
    if (font_out)
        *font_out = font;
    else
        font->Release();
    return face;
}

static void metrics_checks(void)
{
    int before = failures;
    IDWriteFont *font = NULL;
    IDWriteFontFace *face = face_of(0, DWRITE_FONT_WEIGHT_NORMAL, &font);
    DWRITE_FONT_METRICS m, fm;
    face->GetMetrics(&m);
    font->GetMetrics(&fm);
    CHECK(memcmp(&m, &fm, sizeof m) == 0, "font and face metrics agree");
    CHECK(m.capHeight > m.xHeight && m.xHeight > 0 && m.ascent > m.capHeight, "cap height and x-height");
    printf("dwrite.exe: Geist Regular: %u units per em, ascent %u, descent %u, cap height %u, x-height %u\n",
           m.designUnitsPerEm, m.ascent, m.descent, m.capHeight, m.xHeight);

    UINT32 cps[4] = {'A', 0xe8, 0x20ac, 0x4e00};
    UINT16 glyphs[4] = {0};
    OK(face->GetGlyphIndices(cps, 4, glyphs));
    CHECK(glyphs[0] && glyphs[1] && glyphs[2] && glyphs[3] == 0, "glyph indices");
    CHECK(glyphs[0] < face->GetGlyphCount() && face->GetType() == DWRITE_FONT_FACE_TYPE_BITMAP, "glyph count");
    BOOL has = FALSE;
    OK(font->HasCharacter(0xe8, &has));
    CHECK(has, "HasCharacter e grave");
    OK(font->HasCharacter(0x4e00, &has));
    CHECK(!has, "no CJK");

    DWRITE_GLYPH_METRICS gm[4];
    OK(face->GetDesignGlyphMetrics(glyphs, 4, gm, FALSE));
    CHECK(gm[0].advanceWidth > 0 && gm[0].leftSideBearing + (INT32)gm[0].advanceWidth > 0, "glyph metrics of A");
    CHECK(gm[3].advanceWidth == m.designUnitsPerEm / 2u, "the missing glyph is half an em");
    CHECK(gm[0].advanceHeight == (UINT32)(m.ascent + m.descent) && gm[0].verticalOriginY == m.ascent,
          "vertical metrics");
    DWRITE_GLYPH_METRICS gdi[1];
    OK(face->GetGdiCompatibleGlyphMetrics(16, 1, NULL, FALSE, glyphs, 1, gdi, FALSE));
    UINT32 px = (gdi[0].advanceWidth * 16 + m.designUnitsPerEm / 2) / m.designUnitsPerEm;
    CHECK(gdi[0].advanceWidth * 16 % m.designUnitsPerEm == 0, "GDI-compatible advances are whole pixels");
    printf("dwrite.exe: glyph metrics: A advance %u units, %u pixels at 16 px; e grave and euro present, CJK missing\n",
           gm[0].advanceWidth, px);
    face->Release();
    font->Release();

    IDWriteFontFace *mono = face_of(1, DWRITE_FONT_WEIGHT_NORMAL, NULL);
    UINT32 two[2] = {'i', 'W'};
    UINT16 g2[2];
    DWRITE_GLYPH_METRICS m2[2];
    OK(mono->GetGlyphIndices(two, 2, g2));
    OK(mono->GetDesignGlyphMetrics(g2, 2, m2, FALSE));
    CHECK(m2[0].advanceWidth == m2[1].advanceWidth, "Geist Mono is monospaced");
    mono->Release();
    if (failures == before)
        printf("dwrite.exe: Geist Mono: i and W advance alike\n");
}

/* A font file loader of the program: one key, a 12-byte TrueType header. */
static const unsigned char header[12] = {0, 1, 0, 0, 0, 9, 0, 0x80, 0, 3, 0, 0x10};

struct Stream : IDWriteFontFileStream {
    LONG refs = 1;
    virtual ~Stream() {}
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void **out) override
    {
        if (iid == __uuidof(IUnknown) || iid == __uuidof(IDWriteFontFileStream)) {
            *out = this;
            AddRef();
            return S_OK;
        }
        *out = NULL;
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++refs; }
    ULONG STDMETHODCALLTYPE Release() override
    {
        ULONG r = --refs;
        if (!r)
            delete this;
        return r;
    }
    HRESULT STDMETHODCALLTYPE ReadFileFragment(const void **start, UINT64 offset, UINT64 size, void **context) override
    {
        *context = NULL;
        if (offset + size > sizeof header) {
            *start = NULL;
            return E_FAIL;
        }
        *start = header + offset;
        return S_OK;
    }
    void STDMETHODCALLTYPE ReleaseFileFragment(void *) override {}
    HRESULT STDMETHODCALLTYPE GetFileSize(UINT64 *size) override
    {
        *size = sizeof header;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE GetLastWriteTime(UINT64 *t) override
    {
        *t = 0;
        return S_OK;
    }
};

static int streams_made;

struct Loader : IDWriteFontFileLoader {
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void **out) override
    {
        if (iid == __uuidof(IUnknown) || iid == __uuidof(IDWriteFontFileLoader)) {
            *out = this;
            return S_OK;
        }
        *out = NULL;
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return 2; }
    ULONG STDMETHODCALLTYPE Release() override { return 1; }
    HRESULT STDMETHODCALLTYPE CreateStreamFromKey(const void *key, UINT32 size, IDWriteFontFileStream **out) override
    {
        if (size != 4 || memcmp(key, "ttf1", 4) != 0) {
            *out = NULL;
            return E_INVALIDARG;
        }
        streams_made++;
        *out = new Stream;
        return S_OK;
    }
};

static void file_checks(void)
{
    int before = failures;
    IDWriteFontFace *face = face_of(0, DWRITE_FONT_WEIGHT_SEMI_BOLD, NULL);
    UINT32 n = 0;
    OK(face->GetFiles(&n, NULL));
    CHECK(n == 1, "one file");
    IDWriteFontFile *file = NULL;
    OK(face->GetFiles(&n, &file));
    BOOL ok = FALSE;
    DWRITE_FONT_FILE_TYPE type;
    DWRITE_FONT_FACE_TYPE face_type;
    UINT32 faces = 0;
    OK(file->Analyze(&ok, &type, &face_type, &faces));
    CHECK(ok && type == DWRITE_FONT_FILE_TYPE_BITMAP && face_type == DWRITE_FONT_FACE_TYPE_BITMAP && faces == 1,
          "a bundled file is a bitmap font");
    IDWriteFontFace *again = NULL;
    OK(factory->CreateFontFace(face_type, 1, &file, 0, DWRITE_FONT_SIMULATIONS_NONE, &again));
    DWRITE_FONT_METRICS a, b;
    face->GetMetrics(&a);
    if (again) {
        again->GetMetrics(&b);
        CHECK(memcmp(&a, &b, sizeof a) == 0, "a face from the file is the same face");
        IDWriteFont *font = NULL;
        OK(fonts->GetFontFromFontFace(again, &font));
        CHECK(font && font->GetWeight() == 600, "GetFontFromFontFace");
        if (font)
            font->Release();
        again->Release();
    }
    file->Release();
    face->Release();

    IDWriteFontFile *missing = NULL;
    CHECK(factory->CreateFontFileReference(L"C:\\no-such-font.ttf", NULL, &missing) == DWRITE_E_FILENOTFOUND,
          "a missing font file");
    static const unsigned char otto[12] = {'O', 'T', 'T', 'O', 0, 9, 0, 0x80, 0, 3, 0, 0x10};
    HANDLE h = CreateFileW(L"C:\\dwtest.otf", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD wrote = 0;
    CHECK(h != INVALID_HANDLE_VALUE && WriteFile(h, otto, sizeof otto, &wrote, NULL), "write a font file");
    CloseHandle(h);
    IDWriteFontFile *otf = NULL;
    OK(factory->CreateFontFileReference(L"C:\\dwtest.otf", NULL, &otf));
    if (otf) {
        OK(otf->Analyze(&ok, &type, &face_type, &faces));
        CHECK(ok && type == DWRITE_FONT_FILE_TYPE_CFF && face_type == DWRITE_FONT_FACE_TYPE_CFF && faces == 1,
              "an OpenType CFF file");
        IDWriteFontFileLoader *loader = NULL;
        IDWriteLocalFontFileLoader *local = NULL;
        OK(otf->GetLoader(&loader));
        OK(loader->QueryInterface(__uuidof(IDWriteLocalFontFileLoader), (void **)&local));
        const void *key = NULL;
        UINT32 size = 0, len = 0;
        OK(otf->GetReferenceKey(&key, &size));
        WCHAR path[64];
        OK(local->GetFilePathLengthFromKey(key, size, &len));
        OK(local->GetFilePathFromKey(key, size, path, 64));
        CHECK(len == 13 && wcscmp(path, L"C:\\dwtest.otf") == 0, "the local loader's path");
        local->Release();
        loader->Release();
        CHECK(factory->CreateFontFace(face_type, 1, &otf, 0, DWRITE_FONT_SIMULATIONS_NONE, &again) ==
                  DWRITE_E_FILEFORMAT,
              "outline fonts cannot be drawn yet");
        otf->Release();
    }
    DeleteFileW(L"C:\\dwtest.otf");

    static Loader mine;
    IDWriteFontFile *custom = NULL;
    CHECK(FAILED(factory->CreateCustomFontFileReference("ttf1", 4, &mine, &custom)), "an unregistered loader");
    OK(factory->RegisterFontFileLoader(&mine));
    CHECK(factory->RegisterFontFileLoader(&mine) == DWRITE_E_ALREADYREGISTERED, "registered twice");
    OK(factory->CreateCustomFontFileReference("ttf1", 4, &mine, &custom));
    if (custom) {
        OK(custom->Analyze(&ok, &type, &face_type, &faces));
        CHECK(ok && type == DWRITE_FONT_FILE_TYPE_TRUETYPE && face_type == DWRITE_FONT_FACE_TYPE_TRUETYPE &&
                  faces == 1 && streams_made == 1,
              "a TrueType file through the program's loader");
        custom->Release();
    }
    OK(factory->UnregisterFontFileLoader(&mine));
    CHECK(FAILED(factory->UnregisterFontFileLoader(&mine)), "unregistered twice");
    if (failures == before)
        printf("dwrite.exe: font files: bundled bitmap, OpenType CFF by path, TrueType through a loader\n");
}

static void format_checks(void)
{
    int before = failures;
    IDWriteRenderingParams *p = NULL;
    OK(factory->CreateRenderingParams(&p));
    CHECK(p->GetRenderingMode() == DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC && p->GetClearTypeLevel() == 0,
          "default rendering parameters");
    p->Release();
    OK(factory->CreateCustomRenderingParams(2.2f, 1, 0.5f, DWRITE_PIXEL_GEOMETRY_RGB, DWRITE_RENDERING_MODE_NATURAL, &p));
    CHECK(p && p->GetGamma() == 2.2f && p->GetEnhancedContrast() == 1 && p->GetClearTypeLevel() == 0.5f &&
              p->GetPixelGeometry() == DWRITE_PIXEL_GEOMETRY_RGB,
          "custom rendering parameters");
    if (p)
        p->Release();
    CHECK(FAILED(factory->CreateCustomRenderingParams(0, 1, 0.5f, DWRITE_PIXEL_GEOMETRY_RGB,
                                                      DWRITE_RENDERING_MODE_NATURAL, &p)),
          "gamma 0");

    IDWriteTextFormat *f = NULL;
    OK(factory->CreateTextFormat(L"Geist", NULL, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_STYLE_NORMAL,
                                 DWRITE_FONT_STRETCH_NORMAL, 14, L"it-it", &f));
    if (!f)
        return;
    WCHAR name[32], locale[32];
    OK(f->GetFontFamilyName(name, 32));
    OK(f->GetLocaleName(locale, 32));
    CHECK(wcscmp(name, L"Geist") == 0 && f->GetFontFamilyNameLength() == 5 && wcscmp(locale, L"it-it") == 0,
          "family and locale");
    CHECK((UINT)f->GetFontFamilyName(name, 5) == 0x8007007a, "a short buffer");
    CHECK(f->GetFontSize() == 14 && f->GetIncrementalTabStop() == 56 && f->GetFontWeight() == 500,
          "size, tab stop, weight");
    OK(f->SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, 20, 16));
    DWRITE_LINE_SPACING_METHOD method;
    FLOAT spacing = 0, baseline = 0;
    OK(f->GetLineSpacing(&method, &spacing, &baseline));
    CHECK(method == DWRITE_LINE_SPACING_METHOD_UNIFORM && spacing == 20 && baseline == 16, "line spacing");
    OK(f->SetIncrementalTabStop(30));
    CHECK(f->GetIncrementalTabStop() == 30, "SetIncrementalTabStop");
    OK(f->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER));
    CHECK(f->SetTextAlignment((DWRITE_TEXT_ALIGNMENT)9) == E_INVALIDARG &&
              f->GetTextAlignment() == DWRITE_TEXT_ALIGNMENT_CENTER,
          "text alignment");
    IDWriteFontCollection *c = NULL;
    OK(f->GetFontCollection(&c));
    CHECK(c == fonts, "the format's collection");
    if (c)
        c->Release();
    IDWriteTextFormat *zero = NULL;
    CHECK(FAILED(factory->CreateTextFormat(L"Geist", NULL, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL,
                                           DWRITE_FONT_STRETCH_NORMAL, 0, L"en-us", &zero)) &&
              zero == NULL,
          "size 0 is refused");
    f->Release();
    if (failures == before)
        printf("dwrite.exe: text format: Geist 14 it-it, tab 56, uniform spacing 20/16, rendering parameters\n");
}

int main(void)
{
    OK(DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, __uuidof(IDWriteFactory), (IUnknown **)&factory));
    if (!factory)
        return 1;
    collection_checks();
    metrics_checks();
    file_checks();
    format_checks();
    fonts->Release();
    CHECK(factory->Release() == 0, "the factory is gone");
    if (failures) {
        printf("dwrite.exe: %d check(s) FAILED\n", failures);
        return 1;
    }
    printf("dwrite.exe: All DirectWrite checks passed\n");
    return 78;
}
