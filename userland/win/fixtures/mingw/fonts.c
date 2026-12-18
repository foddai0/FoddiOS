/*
 * Fonts and the remaining common dialogs for winrun: font enumeration,
 * character widths and text extents that agree with each other, glyph
 * indices, character sets, private fonts, the colour, font and print
 * dialogs, and the Common Item Dialog (IFileOpenDialog, IFileSaveDialog),
 * all answered without a display. Prints its results and exits with
 * code 66.
 */
#define COBJMACROS
#include <windows.h>
#include <shobjidl.h>
#include <commdlg.h>
#include <cderr.h>
#include <stdio.h>
#include <string.h>

static int failures;

#define CHECK(cond, what)                              \
    do {                                               \
        if (!(cond)) {                                 \
            printf("fonts.exe: FAILED: %s\n", what);   \
            failures++;                                \
        }                                              \
    } while (0)

struct seen {
    int families;
    int geist;
    int mono;
    int mono_fixed;
    int styles;
};

static int CALLBACK family_cb(const LOGFONTW *lf, const TEXTMETRICW *tm, DWORD type, LPARAM p)
{
    struct seen *s = (struct seen *)p;
    (void)type;
    s->families++;
    if (wcscmp(lf->lfFaceName, L"Geist") == 0)
        s->geist = 1;
    if (wcscmp(lf->lfFaceName, L"Geist Mono") == 0) {
        s->mono = 1;
        s->mono_fixed = (lf->lfPitchAndFamily & 3) == FIXED_PITCH && tm->tmAveCharWidth > 0;
    }
    return 1;
}

static int CALLBACK style_cb(const LOGFONTW *lf, const TEXTMETRICW *tm, DWORD type, LPARAM p)
{
    struct seen *s = (struct seen *)p;
    const ENUMLOGFONTEXW *e = (const ENUMLOGFONTEXW *)lf;
    (void)tm;
    (void)type;
    if (wcscmp(lf->lfFaceName, L"Geist") == 0 && e->elfStyle[0] != 0)
        s->styles++;
    return 1;
}

static int CALLBACK stop_cb(const LOGFONTA *lf, const TEXTMETRICA *tm, DWORD type, LPARAM p)
{
    (void)lf;
    (void)tm;
    (void)type;
    (*(int *)p)++;
    return 0;
}

static void enumeration(HDC dc)
{
    struct seen s = {0};
    LOGFONTW lf = {0};
    lf.lfCharSet = DEFAULT_CHARSET;
    EnumFontFamiliesExW(dc, &lf, (FONTENUMPROCW)family_cb, (LPARAM)&s, 0);
    CHECK(s.geist && s.mono, "Geist and Geist Mono listed");
    CHECK(s.mono_fixed, "Geist Mono is fixed pitch");
    wcscpy(lf.lfFaceName, L"Geist");
    EnumFontFamiliesExW(dc, &lf, (FONTENUMPROCW)style_cb, (LPARAM)&s, 0);
    CHECK(s.styles == 3, "three Geist styles");
    int calls = 0;
    int r = EnumFontFamiliesA(dc, NULL, (FONTENUMPROCA)stop_cb, (LPARAM)&calls);
    CHECK(calls == 1 && r == 0, "enumeration stops when the callback returns 0");
    struct seen none = {0};
    lf.lfCharSet = SHIFTJIS_CHARSET;
    lf.lfFaceName[0] = 0;
    EnumFontFamiliesExW(dc, &lf, (FONTENUMPROCW)family_cb, (LPARAM)&none, 0);
    CHECK(none.families == 0, "no Japanese fonts");
    printf("fonts.exe: %d families, Geist in %d styles, Geist Mono fixed pitch\n", s.families,
           s.styles);
}

static void metrics(HDC dc)
{
    HFONT font = CreateFontW(-16, 0, 0, 0, FW_NORMAL, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0,
                             L"Segoe UI");
    HGDIOBJ old = SelectObject(dc, font);
    const WCHAR *text = L"FoddiOS fonts";
    int n = (int)wcslen(text);
    SIZE whole;
    CHECK(GetTextExtentPoint32W(dc, text, n, &whole) && whole.cx > 0 && whole.cy > 0,
          "GetTextExtentPoint32");

    int widths[32];
    int sum = 0;
    for (int i = 0; i < n; i++) {
        int w = 0;
        GetCharWidth32W(dc, text[i], text[i], &w);
        sum += w;
    }
    CHECK(sum == whole.cx, "character widths add up to the extent");

    int fit = 0;
    SIZE ex;
    CHECK(GetTextExtentExPointW(dc, text, n, whole.cx / 2, &fit, widths, &ex), "GetTextExtentExPoint");
    CHECK(ex.cx == whole.cx && widths[n - 1] == whole.cx, "partial extents end at the extent");
    CHECK(fit > 0 && fit < n && widths[fit - 1] <= whole.cx / 2 && widths[fit] > whole.cx / 2,
          "characters that fit half the width");

    ABC abc;
    int wm = 0;
    GetCharWidth32W(dc, L'm', L'm', &wm);
    CHECK(GetCharABCWidthsW(dc, L'm', L'm', &abc)
              && abc.abcA + (int)abc.abcB + abc.abcC == wm,
          "ABC widths of m");

    WORD glyphs[3];
    CHECK(GetGlyphIndicesW(dc, L"Ab\x4e2d", 3, glyphs, GGI_MARK_NONEXISTING_GLYPHS) == 3
              && glyphs[0] != 0xffff && glyphs[1] != 0xffff && glyphs[2] == 0xffff,
          "glyph indices, a missing one marked");

    FONTSIGNATURE sig;
    CHECK(GetTextCharset(dc) == ANSI_CHARSET && GetTextCharsetInfo(dc, &sig, 0) == ANSI_CHARSET
              && (sig.fsCsb[0] & 1),
          "ANSI character set");
    DWORD size = GetFontUnicodeRanges(dc, NULL);
    GLYPHSET *set = (GLYPHSET *)HeapAlloc(GetProcessHeap(), 0, size);
    CHECK(size >= sizeof(GLYPHSET) && GetFontUnicodeRanges(dc, set) == size && set->cRanges >= 1
              && set->ranges[0].wcLow <= L'A',
          "Unicode ranges");
    HeapFree(GetProcessHeap(), 0, set);

    TEXTMETRICW tm;
    GetTextMetricsW(dc, &tm);
    WCHAR face[LF_FACESIZE];
    GetTextFaceW(dc, LF_FACESIZE, face);
    CHECK(wcscmp(face, L"Geist") == 0, "Segoe UI drawn with Geist");
    printf("fonts.exe: Segoe UI drawn with '%ls', %ld px high: extent %ldx%ld, widths agree, %d of %d fit in half\n",
           face, tm.tmHeight, whole.cx, whole.cy, fit, n);

    HFONT mono = CreateFontW(-16, 0, 0, 0, FW_NORMAL, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0,
                             FIXED_PITCH | FF_MODERN, L"Consolas");
    SelectObject(dc, mono);
    int wi = 0, ww = 0;
    GetCharWidth32W(dc, L'i', L'i', &wi);
    GetCharWidth32W(dc, L'W', L'W', &ww);
    CHECK(wi == ww && wi > 0, "a fixed-pitch font has one width");
    SelectObject(dc, old);
    DeleteObject(mono);
    DeleteObject(font);

    CHECK(AddFontResourceExW(L"C:\\Fonts\\Extra.ttf", FR_PRIVATE, NULL) == 1, "AddFontResourceEx");
    CHECK(RemoveFontResourceExW(L"C:\\Fonts\\Extra.ttf", FR_PRIVATE, NULL), "RemoveFontResourceEx");
}

static void dialogs(void)
{
    COLORREF custom[16];
    for (int i = 0; i < 16; i++)
        custom[i] = RGB(i * 16, 0, 0);
    CHOOSECOLORW cc = {0};
    cc.lStructSize = sizeof cc;
    cc.rgbResult = RGB(0x12, 0x34, 0x56);
    cc.lpCustColors = custom;
    cc.Flags = CC_RGBINIT | CC_FULLOPEN;
    CHECK(ChooseColorW(&cc) && cc.rgbResult == RGB(0x12, 0x34, 0x56), "ChooseColor");
    CHECK(custom[3] == RGB(48, 0, 0), "custom colours kept");

    LOGFONTW lf = {0};
    lf.lfHeight = -16; /* 12 points at 96 DPI */
    lf.lfWeight = FW_SEMIBOLD;
    lf.lfItalic = TRUE;
    wcscpy(lf.lfFaceName, L"Arial");
    CHOOSEFONTW cf = {0};
    cf.lStructSize = sizeof cf;
    cf.lpLogFont = &lf;
    cf.Flags = CF_INITTOLOGFONTSTRUCT | CF_EFFECTS | CF_SCREENFONTS;
    cf.rgbColors = RGB(0, 0, 0x80);
    CHECK(ChooseFontW(&cf), "ChooseFont");
    CHECK(wcscmp(lf.lfFaceName, L"Geist") == 0 && lf.lfWeight == FW_SEMIBOLD && lf.lfItalic
              && lf.lfHeight == -16,
          "LOGFONT mapped to Geist SemiBold italic");
    CHECK(cf.iPointSize == 120 && cf.rgbColors == RGB(0, 0, 0x80), "point size and colour");

    LOGFONTA la = {0};
    la.lfHeight = -13;
    strcpy(la.lfFaceName, "Courier New");
    CHOOSEFONTA ca = {0};
    ca.lStructSize = sizeof ca;
    ca.lpLogFont = &la;
    ca.Flags = CF_INITTOLOGFONTSTRUCT | CF_LIMITSIZE;
    ca.nSizeMin = 12;
    ca.nSizeMax = 24;
    CHECK(ChooseFontA(&ca) && strcmp(la.lfFaceName, "Geist Mono") == 0
              && (la.lfPitchAndFamily & 3) == FIXED_PITCH && ca.iPointSize == 120,
          "Courier New mapped to Geist Mono, size limited");
    printf("fonts.exe: colour #123456 and custom colours, fonts Geist SemiBold 12pt and Geist "
           "Mono 12pt\n");

    PRINTDLGW pd = {0};
    pd.lStructSize = sizeof pd;
    pd.Flags = PD_RETURNDC;
    CHECK(!PrintDlgW(&pd) && CommDlgExtendedError() == PDERR_NODEFAULTPRN, "PrintDlg");
    PAGESETUPDLGW ps = {0};
    ps.lStructSize = sizeof ps;
    CHECK(!PageSetupDlgW(&ps) && CommDlgExtendedError() == PDERR_NODEFAULTPRN, "PageSetupDlg");
    printf("fonts.exe: printing dialogs: no printer\n");
}

static void item_dialogs(void)
{
    CHECK(SUCCEEDED(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED)), "CoInitializeEx");
    CreateDirectoryW(L"C:\\FontTest", NULL);
    DeleteFileW(L"C:\\FontTest\\note.txt");

    /* Save: a folder from a parsing name, a file name and the default extension. */
    IFileSaveDialog *save = NULL;
    HRESULT hr = CoCreateInstance(&CLSID_FileSaveDialog, NULL, CLSCTX_INPROC_SERVER,
                                  &IID_IFileSaveDialog, (void **)&save);
    CHECK(SUCCEEDED(hr) && save, "CoCreateInstance(FileSaveDialog)");
    if (!save)
        return;
    COMDLG_FILTERSPEC types[] = {{L"Text", L"*.txt"}, {L"All files", L"*.*"}};
    IShellItem *folder = NULL;
    CHECK(SUCCEEDED(SHCreateItemFromParsingName(L"C:\\FontTest", NULL, &IID_IShellItem,
                                                (void **)&folder)),
          "SHCreateItemFromParsingName");
    IShellItem *missing = NULL;
    CHECK(SHCreateItemFromParsingName(L"C:\\FontTest\\none.txt", NULL, &IID_IShellItem,
                                      (void **)&missing)
                  == HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)
              && !missing,
          "no item for a missing file");
    IFileSaveDialog_SetFileTypes(save, 2, types);
    IFileSaveDialog_SetFileTypeIndex(save, 1);
    IFileSaveDialog_SetFolder(save, folder);
    IFileSaveDialog_SetFileName(save, L"note");
    IFileSaveDialog_SetDefaultExtension(save, L"txt");
    FILEOPENDIALOGOPTIONS options = 0;
    IFileSaveDialog_GetOptions(save, &options);
    CHECK(options & FOS_OVERWRITEPROMPT, "save dialog options");
    CHECK(SUCCEEDED(IFileSaveDialog_Show(save, NULL)), "IFileSaveDialog::Show");
    IShellItem *result = NULL;
    PWSTR path = NULL;
    CHECK(SUCCEEDED(IFileSaveDialog_GetResult(save, &result)) && result
              && SUCCEEDED(IShellItem_GetDisplayName(result, SIGDN_FILESYSPATH, &path))
              && wcscmp(path, L"C:\\FontTest\\note.txt") == 0,
          "save result");
    printf("fonts.exe: item dialog saved as %ls\n", path ? path : L"(none)");
    CoTaskMemFree(path);
    if (result)
        IShellItem_Release(result);
    if (folder)
        IShellItem_Release(folder);
    IFileSaveDialog_Release(save);

    /* Open: the file now exists; the result as an array of one item. */
    HANDLE f = CreateFileW(L"C:\\FontTest\\note.txt", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0,
                           NULL);
    CloseHandle(f);
    IFileOpenDialog *open = NULL;
    hr = CoCreateInstance(&CLSID_FileOpenDialog, NULL, CLSCTX_INPROC_SERVER, &IID_IFileOpenDialog,
                          (void **)&open);
    CHECK(SUCCEEDED(hr) && open, "CoCreateInstance(FileOpenDialog)");
    if (!open)
        return;
    IFileDialog *base = NULL;
    CHECK(SUCCEEDED(IFileOpenDialog_QueryInterface(open, &IID_IFileDialog, (void **)&base)),
          "IFileDialog from IFileOpenDialog");
    IFileSaveDialog *wrong = NULL;
    CHECK(IFileOpenDialog_QueryInterface(open, &IID_IFileSaveDialog, (void **)&wrong)
              == E_NOINTERFACE,
          "an open dialog is no save dialog");
    IFileDialog_SetFileName(base, L"C:\\FontTest\\note.txt");
    IFileDialog_SetTitle(base, L"Open a note");
    CHECK(SUCCEEDED(IFileOpenDialog_Show(open, NULL)), "IFileOpenDialog::Show");
    IShellItemArray *items = NULL;
    DWORD count = 0;
    IShellItem *item = NULL, *parent = NULL;
    PWSTR name = NULL, parent_path = NULL;
    CHECK(SUCCEEDED(IFileOpenDialog_GetResults(open, &items)) && items
              && SUCCEEDED(IShellItemArray_GetCount(items, &count)) && count == 1
              && SUCCEEDED(IShellItemArray_GetItemAt(items, 0, &item))
              && SUCCEEDED(IShellItem_GetDisplayName(item, SIGDN_NORMALDISPLAY, &name))
              && wcscmp(name, L"note.txt") == 0
              && SUCCEEDED(IShellItem_GetParent(item, &parent))
              && SUCCEEDED(IShellItem_GetDisplayName(parent, SIGDN_FILESYSPATH, &parent_path))
              && wcscmp(parent_path, L"C:\\FontTest") == 0,
          "open results");
    SFGAOF attrs = 0;
    CHECK(item && IShellItem_GetAttributes(item, SFGAO_FILESYSTEM | SFGAO_FOLDER, &attrs) == S_FALSE
              && attrs == SFGAO_FILESYSTEM,
          "a file, not a folder");
    printf("fonts.exe: item dialog opened %ls in %ls\n", name ? name : L"(none)",
           parent_path ? parent_path : L"(none)");
    CoTaskMemFree(name);
    CoTaskMemFree(parent_path);
    if (parent)
        IShellItem_Release(parent);
    if (item)
        IShellItem_Release(item);
    if (items)
        IShellItemArray_Release(items);

    /* A file that does not exist: cancelled. */
    IFileDialog_SetFileName(base, L"C:\\FontTest\\none.txt");
    CHECK(IFileOpenDialog_Show(open, NULL) == HRESULT_FROM_WIN32(ERROR_CANCELLED),
          "cancelled for a missing file");
    IFileDialog_Release(base);
    IFileOpenDialog_Release(open);
    DeleteFileW(L"C:\\FontTest\\note.txt");
    RemoveDirectoryW(L"C:\\FontTest");
    CoUninitialize();
}

int WINAPI WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show)
{
    (void)inst;
    (void)prev;
    (void)cmd;
    (void)show;
    HDC dc = CreateCompatibleDC(NULL);
    enumeration(dc);
    metrics(dc);
    DeleteDC(dc);
    dialogs();
    item_dialogs();
    if (failures == 0)
        printf("fonts.exe: All font and dialog checks passed\n");
    fflush(stdout);
    return failures ? 1 : 66;
}
