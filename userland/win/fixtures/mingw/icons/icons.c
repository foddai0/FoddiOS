/*
 * Icons, cursors and bitmap images, test program for winrun: standard
 * icons and cursors, group resources in three sizes and depths (8-bit,
 * 32-bit with alpha, PNG), a cursor resource with its hot spot, .ico,
 * .cur and .bmp files, icons made from bitmaps and from bits, copies,
 * drawing with DrawIconEx, icons in image lists, the cursor chosen through WM_SETCURSOR, the
 * cursor display counter and window icons.
 * Prints its results and exits with code 65.
 */
#define UNICODE
#define _UNICODE
#include <windows.h>
#include <commctrl.h>
#include <stdio.h>
#include <string.h>
#include "icons.h"

static int failures;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("icons.exe: FAILED: %s\n", what);        \
            failures++;                                     \
        }                                                   \
    } while (0)

static HINSTANCE inst;
static HDC mem;

/* The size of an icon and whether it is one, from GetIconInfo. */
static int icon_size(HICON h, int *w, int *ht, BOOL *is_icon, POINT *hot)
{
    ICONINFO ii;
    BITMAP bm;
    if (!GetIconInfo(h, &ii))
        return 0;
    GetObjectW(ii.hbmColor ? ii.hbmColor : ii.hbmMask, sizeof bm, &bm);
    *w = bm.bmWidth;
    *ht = bm.bmHeight;
    if (is_icon)
        *is_icon = ii.fIcon;
    if (hot) {
        hot->x = ii.xHotspot;
        hot->y = ii.yHotspot;
    }
    DeleteObject(ii.hbmColor);
    DeleteObject(ii.hbmMask);
    return 1;
}

/* Draws h at (0, 0) on white and returns the pixel at (x, y). */
static COLORREF drawn(HICON h, int size, int x, int y)
{
    RECT all = {0, 0, 64, 64};
    FillRect(mem, &all, (HBRUSH)GetStockObject(WHITE_BRUSH));
    DrawIconEx(mem, 0, 0, h, size, size, 0, NULL, DI_NORMAL);
    return GetPixel(mem, x, y);
}

static int close_to(COLORREF c, int r, int g, int b)
{
    return abs(GetRValue(c) - r) <= 3 && abs(GetGValue(c) - g) <= 3 && abs(GetBValue(c) - b) <= 3;
}

static void standard(void)
{
    int f = failures, w = 0, h = 0;
    HICON app = LoadIconW(NULL, IDI_APPLICATION);
    CHECK(app != NULL && app == LoadIconW(NULL, IDI_APPLICATION), "IDI_APPLICATION shared");
    HICON err = LoadIconW(NULL, IDI_ERROR);
    BOOL is_icon = FALSE;
    CHECK(err && icon_size(err, &w, &h, &is_icon, NULL) && w == 32 && h == 32 && is_icon, "IDI_ERROR 32x32");
    CHECK(LoadIconW(NULL, IDI_WARNING) && LoadIconW(NULL, IDI_INFORMATION) && LoadIconW(NULL, IDI_QUESTION),
          "message box icons");
    HCURSOR arrow = LoadCursorW(NULL, IDC_ARROW);
    CHECK(arrow && arrow == LoadCursorW(NULL, IDC_ARROW), "IDC_ARROW shared");
    CHECK(LoadCursorW(NULL, IDC_IBEAM) && LoadCursorW(NULL, IDC_WAIT) && LoadCursorW(NULL, IDC_SIZEALL) &&
              LoadCursorW(NULL, IDC_HAND) && LoadCursorW(NULL, IDC_NO),
          "standard cursors");
    CHECK(LoadIconW(NULL, MAKEINTRESOURCE(1)) == NULL, "no such standard icon");
    CHECK(DestroyIcon(app) && LoadIconW(NULL, IDI_APPLICATION) == app, "shared icons stay");
    if (failures == f)
        printf("icons.exe: standard icons and cursors, shared\n");
}

static void resources(void)
{
    int f = failures, w = 0, h = 0;
    HICON big = LoadIconW(inst, MAKEINTRESOURCE(IDI_APP));
    CHECK(big && big == LoadIconW(inst, MAKEINTRESOURCE(IDI_APP)), "LoadIcon shared");
    CHECK(icon_size(big, &w, &h, NULL, NULL) && w == 32 && h == 32, "LoadIcon picks 32x32");
    CHECK(close_to(drawn(big, 32, 16, 16), 0, 0, 255), "32-bit picture drawn");
    CHECK(close_to(drawn(big, 32, 1, 1), 255, 255, 255), "32-bit corner transparent");
    CHECK(close_to(drawn(big, 32, 0, 10), 127, 127, 255), "alpha 128 blended");

    HICON small = LoadImageW(inst, MAKEINTRESOURCE(IDI_APP), IMAGE_ICON, 16, 16, 0);
    CHECK(icon_size(small, &w, &h, NULL, NULL) && w == 16 && h == 16, "16x16 picture");
    CHECK(close_to(drawn(small, 16, 8, 8), 255, 0, 0), "8-bit picture drawn");
    CHECK(close_to(drawn(small, 16, 1, 1), 255, 255, 255), "AND mask transparent");

    HICON png = LoadImageW(inst, MAKEINTRESOURCE(IDI_APP), IMAGE_ICON, 48, 48, 0);
    CHECK(icon_size(png, &w, &h, NULL, NULL) && w == 48 && h == 48, "48x48 PNG picture");
    CHECK(close_to(drawn(png, 48, 24, 24), 0, 160, 0), "PNG picture drawn");
    CHECK(close_to(drawn(png, 48, 1, 1), 255, 255, 255), "PNG corner transparent");

    HICON scaled = LoadImageW(inst, MAKEINTRESOURCE(IDI_APP), IMAGE_ICON, 24, 24, 0);
    CHECK(icon_size(scaled, &w, &h, NULL, NULL) && w == 24 && h == 24, "scaled to 24x24");
    CHECK(close_to(drawn(scaled, 24, 12, 12), 0, 0, 255), "24x24 from the 32x32 picture");
    DestroyIcon(small);
    DestroyIcon(png);
    DestroyIcon(scaled);

    POINT hot = {0, 0};
    BOOL is_icon = TRUE;
    HCURSOR cur = LoadImageW(inst, MAKEINTRESOURCE(IDC_POINT), IMAGE_CURSOR, 0, 0, LR_DEFAULTSIZE);
    CHECK(cur && icon_size(cur, &w, &h, &is_icon, &hot) && !is_icon, "cursor resource");
    CHECK(hot.x == 5 && hot.y == 7, "cursor hot spot 5,7");
    CHECK(close_to(drawn(cur, 32, 6, 8), 0, 0, 0) && close_to(drawn(cur, 32, 0, 0), 255, 255, 255),
          "monochrome cursor drawn");
    DestroyCursor(cur);
    if (failures == f)
        printf("icons.exe: icon group: 16x16 8-bit, 32x32 alpha, 48x48 PNG, scaled 24x24; cursor hot spot 5,7\n");
}

/* A resource's bytes. */
static const BYTE *res(LPCWSTR name, LPCWSTR type, DWORD *size)
{
    HRSRC r = FindResourceW(inst, name, type);
    if (!r)
        return NULL;
    *size = SizeofResource(inst, r);
    return LockResource(LoadResource(inst, r));
}

static void write_file(const wchar_t *path, const void *a, DWORD na, const void *b, DWORD nb)
{
    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD done;
    if (f == INVALID_HANDLE_VALUE)
        return;
    WriteFile(f, a, na, &done, NULL);
    if (b)
        WriteFile(f, b, nb, &done, NULL);
    CloseHandle(f);
}

#pragma pack(push, 2)
typedef struct {
    BYTE w, h, colours, reserved;
    WORD planes, bits;
    DWORD bytes;
    WORD id;
} GroupEntry;
#pragma pack(pop)

static void from_bytes(void)
{
    int f = failures, w = 0, h = 0;
    DWORD size = 0;
    const BYTE *dir = res(MAKEINTRESOURCE(IDI_APP), RT_GROUP_ICON, &size);
    CHECK(dir != NULL && ((const WORD *)dir)[2] == 3, "group directory with 3 pictures");
    if (!dir)
        return;
    const GroupEntry *e = (const GroupEntry *)(dir + 6);
    int id16 = 0;
    for (int i = 0; i < 3; i++)
        if (e[i].w == 16)
            id16 = e[i].id;
    CHECK(LookupIconIdFromDirectoryEx((PBYTE)dir, TRUE, 16, 16, 0) == id16, "LookupIconIdFromDirectoryEx");

    DWORD n = 0;
    const BYTE *bits = res(MAKEINTRESOURCE(id16), RT_ICON, &n);
    HICON i16 = bits ? CreateIconFromResourceEx((PBYTE)bits, n, TRUE, 0x30000, 0, 0, 0) : NULL;
    CHECK(icon_size(i16, &w, &h, NULL, NULL) && w == 16, "CreateIconFromResourceEx");
    DestroyIcon(i16);

    /* An .ico file put together from the resources: header, entries
       with file offsets, pictures. */
    BYTE file[16384];
    DWORD at = 6 + 16 * 3;
    memcpy(file, dir, 6);
    for (int i = 0; i < 3; i++) {
        const BYTE *p = res(MAKEINTRESOURCE(e[i].id), RT_ICON, &n);
        if (!p || at + n > sizeof file)
            return;
        memcpy(file + 6 + 16 * i, &e[i], 12);
        memcpy(file + 6 + 16 * i + 12, &at, 4);
        memcpy(file + at, p, n);
        at += n;
    }
    write_file(L"C:\\icons-test.ico", file, at, NULL, 0);
    HICON fromfile = LoadImageW(NULL, L"C:\\icons-test.ico", IMAGE_ICON, 48, 48, LR_LOADFROMFILE);
    CHECK(icon_size(fromfile, &w, &h, NULL, NULL) && w == 48, ".ico file, 48x48");
    CHECK(close_to(drawn(fromfile, 48, 24, 24), 0, 160, 0), ".ico file drawn");
    DestroyIcon(fromfile);

    /* A .cur file: the cursor resource starts with the hot spot. */
    const BYTE *cdir = res(MAKEINTRESOURCE(IDC_POINT), RT_GROUP_CURSOR, &size);
    const BYTE *cbits = cdir ? res(MAKEINTRESOURCE(((const WORD *)(cdir + 6))[6]), RT_CURSOR, &n) : NULL;
    CHECK(cbits != NULL, "cursor resource bytes");
    if (cbits) {
        BYTE head[22] = {0, 0, 2, 0, 1, 0, 32, 32, 2, 0};
        DWORD len = n - 4, off = 22;
        memcpy(head + 10, cbits, 4); /* hot spot x, y */
        memcpy(head + 14, &len, 4);
        memcpy(head + 18, &off, 4);
        write_file(L"C:\\icons-test.cur", head, 22, cbits + 4, len);
        POINT hot = {0, 0};
        HCURSOR c = LoadCursorFromFileW(L"C:\\icons-test.cur");
        CHECK(c && icon_size(c, &w, &h, NULL, &hot) && hot.x == 5 && hot.y == 7, ".cur file hot spot");
        DestroyCursor(c);
    }
    if (failures == f)
        printf("icons.exe: LookupIconIdFromDirectoryEx, CreateIconFromResourceEx, .ico and .cur files\n");
}

static void bitmaps(void)
{
    int f = failures;
    BITMAP bm;
    HBITMAP b = LoadBitmapW(inst, MAKEINTRESOURCE(IDB_PIC));
    CHECK(b && GetObjectW(b, sizeof bm, &bm) && bm.bmWidth == 8 && bm.bmHeight == 4, "LoadBitmap 8x4");
    HDC dc = CreateCompatibleDC(NULL);
    HGDIOBJ old = SelectObject(dc, b);
    CHECK(close_to(GetPixel(dc, 1, 1), 0, 0, 0) && close_to(GetPixel(dc, 6, 2), 255, 255, 0), "bitmap pixels");
    SelectObject(dc, old);
    DeleteObject(b);

    DWORD n = 0;
    const BYTE *bits = res(MAKEINTRESOURCE(IDB_PIC), RT_BITMAP, &n);
    if (bits) {
        BITMAPFILEHEADER fh = {0};
        fh.bfType = 0x4d42;
        fh.bfSize = sizeof fh + n;
        fh.bfOffBits = sizeof fh + 40;
        write_file(L"C:\\icons-test.bmp", &fh, sizeof fh, bits, n);
    }
    HBITMAP fb = LoadImageW(NULL, L"C:\\icons-test.bmp", IMAGE_BITMAP, 0, 0, LR_LOADFROMFILE | LR_CREATEDIBSECTION);
    CHECK(fb && GetObjectW(fb, sizeof bm, &bm) && bm.bmWidth == 8 && bm.bmHeight == 4, ".bmp file");
    old = SelectObject(dc, fb);
    CHECK(close_to(GetPixel(dc, 6, 2), 255, 255, 0), ".bmp file pixels");
    SelectObject(dc, old);
    DeleteObject(fb);
    DeleteDC(dc);
    if (failures == f)
        printf("icons.exe: bitmap resource and .bmp file, 8x4\n");
}

static void made(void)
{
    int f = failures, w = 0, h = 0;
    /* CreateIconIndirect from an 8x8 32-bit DIB section with alpha: all
       opaque orange but the top-left pixel. */
    BITMAPINFO bi = {0};
    bi.bmiHeader.biSize = sizeof bi.bmiHeader;
    bi.bmiHeader.biWidth = 8;
    bi.bmiHeader.biHeight = -8;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    DWORD *px = NULL;
    HBITMAP colour = CreateDIBSection(NULL, &bi, DIB_RGB_COLORS, (void **)&px, NULL, 0);
    for (int i = 0; i < 64; i++)
        px[i] = i == 0 ? 0 : 0xffff8000;
    BYTE zeros[16] = {0};
    HBITMAP mask = CreateBitmap(8, 8, 1, 1, zeros);
    ICONINFO ii = {TRUE, 0, 0, mask, colour};
    HICON made = CreateIconIndirect(&ii);
    CHECK(icon_size(made, &w, &h, NULL, NULL) && w == 8 && h == 8, "CreateIconIndirect 8x8");
    CHECK(close_to(drawn(made, 8, 4, 4), 255, 128, 0) && close_to(drawn(made, 8, 0, 0), 255, 255, 255),
          "CreateIconIndirect alpha");

    HICON copy = CopyImage(made, IMAGE_ICON, 64, 64, 0);
    CHECK(icon_size(copy, &w, &h, NULL, NULL) && w == 64 && h == 64, "CopyImage to 64x64");
    HICON same = CopyIcon(made);
    CHECK(icon_size(same, &w, &h, NULL, NULL) && w == 8 && same != made, "CopyIcon");
    CHECK(DestroyIcon(copy) && DestroyIcon(same) && DestroyIcon(made), "DestroyIcon");
    CHECK(!DestroyIcon(made), "destroyed once");
    DeleteObject(colour);
    DeleteObject(mask);

    /* CreateCursor: 32x32 monochrome, all black and opaque. */
    BYTE and_bits[128], xor_bits[128];
    memset(and_bits, 0, sizeof and_bits);
    memset(xor_bits, 0, sizeof xor_bits);
    POINT hot = {0, 0};
    HCURSOR c = CreateCursor(inst, 2, 3, 32, 32, and_bits, xor_bits);
    CHECK(c && icon_size(c, &w, &h, NULL, &hot) && hot.x == 2 && hot.y == 3, "CreateCursor hot spot");
    CHECK(close_to(drawn(c, 32, 20, 20), 0, 0, 0), "CreateCursor drawn");
    DestroyCursor(c);

    /* Icons in an image list. */
    HIMAGELIST il = ImageList_Create(16, 16, ILC_COLOR32 | ILC_MASK, 1, 1);
    CHECK(ImageList_AddIcon(il, LoadIconW(inst, MAKEINTRESOURCE(IDI_APP))) == 0 && ImageList_GetImageCount(il) == 1,
          "ImageList_AddIcon");
    HICON back = ImageList_GetIcon(il, 0, ILD_NORMAL);
    CHECK(icon_size(back, &w, &h, NULL, NULL) && w == 16 && close_to(drawn(back, 16, 8, 8), 0, 0, 255),
          "ImageList_GetIcon");
    DestroyIcon(back);
    ImageList_Destroy(il);
    if (failures == f)
        printf("icons.exe: CreateIconIndirect with alpha, CopyImage 64x64, CopyIcon, CreateCursor, image lists\n");
}

static HWND child;
static HCURSOR cross, hand;

static LRESULT CALLBACK proc(HWND h, UINT msg, WPARAM wp, LPARAM lp)
{
    if (msg == WM_SETCURSOR && (HWND)wp == child && child) {
        SetCursor(cross);
        return TRUE;
    }
    return DefWindowProcW(h, msg, wp, lp);
}

static void cursor(void)
{
    int f = failures;
    hand = LoadCursorW(NULL, IDC_HAND);
    cross = LoadCursorW(NULL, IDC_CROSS);
    WNDCLASSW wc = {0};
    wc.lpfnWndProc = proc;
    wc.hInstance = inst;
    wc.hCursor = hand;
    wc.hIcon = LoadIconW(inst, MAKEINTRESOURCE(IDI_APP));
    wc.lpszClassName = L"IconsTest";
    wc.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    RegisterClassW(&wc);
    wc.hCursor = NULL;
    wc.lpszClassName = L"IconsChild";
    RegisterClassW(&wc);
    HWND top = CreateWindowW(L"IconsTest", L"Icons", WS_OVERLAPPEDWINDOW, 80, 90, 320, 200, 0, 0, inst, 0);
    ShowWindow(top, SW_SHOW);
    child = CreateWindowW(L"IconsChild", L"", WS_CHILD | WS_VISIBLE, 10, 10, 50, 50, top, 0, inst, 0);

    LPARAM over = MAKELPARAM(HTCLIENT, WM_MOUSEMOVE);
    CHECK(SendMessageW(top, WM_SETCURSOR, (WPARAM)top, over) == TRUE && GetCursor() == hand,
          "class cursor through WM_SETCURSOR");
    CHECK(SendMessageW(child, WM_SETCURSOR, (WPARAM)child, over) == TRUE && GetCursor() == cross,
          "the parent chose for its child");
    HWND edit = CreateWindowW(L"EDIT", L"text", WS_CHILD | WS_VISIBLE | WS_BORDER, 70, 10, 120, 24, top, 0, inst, 0);
    CHECK(SendMessageW(edit, WM_SETCURSOR, (WPARAM)edit, over) == TRUE && GetCursor() == LoadCursorW(NULL, IDC_IBEAM),
          "the I-beam over an edit control");
    CHECK(SetCursor(cross) == LoadCursorW(NULL, IDC_IBEAM), "SetCursor returns the I-beam");
    CHECK(SetCursor(hand) == cross && GetCursor() == hand, "SetCursor returns the cursor before");
    CHECK(ShowCursor(FALSE) == -1, "ShowCursor hides");
    CURSORINFO ci = {sizeof ci};
    CHECK(GetCursorInfo(&ci) && !(ci.flags & CURSOR_SHOWING) && ci.hCursor == hand, "GetCursorInfo hidden");
    CHECK(ShowCursor(TRUE) == 0, "ShowCursor shows again");

    HICON ic = LoadIconW(inst, MAKEINTRESOURCE(IDI_APP));
    CHECK(SendMessageW(top, WM_SETICON, ICON_BIG, (LPARAM)ic) == 0, "WM_SETICON");
    CHECK((HICON)SendMessageW(top, WM_GETICON, ICON_BIG, 0) == ic, "WM_GETICON big");
    CHECK((HICON)SendMessageW(top, WM_GETICON, ICON_SMALL2, 0) == ic, "WM_GETICON small falls back");
    CHECK(GetClassLongPtrW(top, GCLP_HICON) == (LONG_PTR)ic, "class icon");

    /* Let the display catch up with the pointer shapes. */
    MSG m;
    DWORD until = GetTickCount() + 300;
    while (GetTickCount() < until) {
        while (PeekMessageW(&m, NULL, 0, 0, PM_REMOVE))
            DispatchMessageW(&m);
        Sleep(20);
    }
    DestroyWindow(top);
    if (failures == f)
        printf("icons.exe: WM_SETCURSOR: class cursor, the parent first, the I-beam over an edit; SetCursor, ShowCursor, window icons\n");
}

int WINAPI WinMain(HINSTANCE i, HINSTANCE prev, LPSTR cmd, int show)
{
    (void)prev;
    (void)cmd;
    (void)show;
    inst = i;
    mem = CreateCompatibleDC(NULL);
    HBITMAP canvas = CreateCompatibleBitmap(GetDC(NULL), 64, 64);
    SelectObject(mem, canvas);

    standard();
    resources();
    from_bytes();
    bitmaps();
    made();
    cursor();

    DeleteDC(mem);
    DeleteObject(canvas);
    if (failures) {
        printf("icons.exe: FAILED: %d checks\n", failures);
        return 1;
    }
    printf("icons.exe: All icon and cursor checks passed\n");
    return 65;
}
