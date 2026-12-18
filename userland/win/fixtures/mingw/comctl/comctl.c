/*
 * Common controls test program for winrun: image lists, a toolbar with
 * tooltips, a status bar, a progress bar, a trackbar and an up-down
 * control with a buddy edit, window subclassing and TrackMouseEvent.
 * Prints its results and exits with code 62.
 */
#include <windows.h>
#include <commctrl.h>
#include <stdio.h>
#include <string.h>
#include "comctl.h"

static int failures;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("comctl.exe: FAILED: %s\n", what);       \
            failures++;                                     \
        }                                                   \
    } while (0)

enum { ID_TOOLBAR = 10, ID_STATUS, ID_PROGRESS, ID_TRACK, ID_EDIT, ID_UPDOWN, ID_PLAIN };
enum { CMD_OPEN = 101, CMD_COPY, CMD_BOLD, CMD_SAVE };

static HWND toolbar, status;
static int last_command, commands, clicks;
static LPARAM command_from;
static int tip_asked, tip_shown, tip_popped;
static UINT_PTR tip_id;
static int hscrolls[16], last_hscroll = -1, last_hscroll_pos = -1;
static int vscroll_pos = -1, vscroll_ends;
static int deltapos, deltapos_from, deltapos_delta, veto;

static LRESULT CALLBACK proc(HWND h, UINT msg, WPARAM wp, LPARAM lp)
{
    switch (msg) {
    case WM_SIZE:
        if (status)
            SendMessageW(status, WM_SIZE, 0, 0);
        if (toolbar)
            SendMessageW(toolbar, TB_AUTOSIZE, 0, 0);
        return 0;
    case WM_COMMAND:
        if (HIWORD(wp) == 0 && (HWND)lp == toolbar) {
            WCHAR text[32];
            last_command = LOWORD(wp);
            command_from = lp;
            commands++;
            swprintf(text, 32, L"Button %d", last_command);
            SendMessageW(status, SB_SETTEXTW, 1, (LPARAM)text);
        }
        return 0;
    case WM_NOTIFY: {
        NMHDR *n = (NMHDR *)lp;
        if (n->code == NM_CLICK && n->hwndFrom == toolbar)
            clicks++;
        if (n->code == TTN_GETDISPINFOW) {
            NMTTDISPINFOW *d = (NMTTDISPINFOW *)lp;
            tip_asked++;
            tip_id = n->idFrom;
            if (n->idFrom == CMD_OPEN)
                d->lpszText = L"Open a file";
            else if (n->idFrom == CMD_SAVE) {
                d->hinst = GetModuleHandleW(NULL);
                d->lpszText = MAKEINTRESOURCEW(IDS_TIP);
            }
        }
        if (n->code == TTN_SHOW)
            tip_shown++;
        if (n->code == TTN_POP)
            tip_popped++;
        if (n->code == UDN_DELTAPOS) {
            NMUPDOWN *u = (NMUPDOWN *)lp;
            deltapos++;
            deltapos_from = u->iPos;
            deltapos_delta = u->iDelta;
            return veto;
        }
        return 0;
    }
    case WM_HSCROLL:
        if (LOWORD(wp) < 16)
            hscrolls[LOWORD(wp)]++;
        last_hscroll = LOWORD(wp);
        if (LOWORD(wp) == TB_THUMBTRACK || LOWORD(wp) == TB_THUMBPOSITION)
            last_hscroll_pos = HIWORD(wp);
        return 0;
    case WM_VSCROLL:
        if (LOWORD(wp) == SB_THUMBPOSITION)
            vscroll_pos = (short)HIWORD(wp);
        if (LOWORD(wp) == SB_ENDSCROLL)
            vscroll_ends++;
        return 0;
    case WM_DESTROY:
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcW(h, msg, wp, lp);
}

/* Lets queued messages and timers run for `ms` milliseconds. */
static void pump(DWORD ms)
{
    DWORD end = GetTickCount() + ms;
    while ((int)(end - GetTickCount()) > 0) {
        MSG m;
        while (PeekMessageW(&m, NULL, 0, 0, PM_REMOVE)) {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        Sleep(10);
    }
}

static void click(HWND h, int x, int y)
{
    SendMessageW(h, WM_LBUTTONDOWN, MK_LBUTTON, MAKELPARAM(x, y));
    SendMessageW(h, WM_LBUTTONUP, 0, MAKELPARAM(x, y));
}

/* Subclasses that record the order they see WM_SETTEXT in. */
static char order[8];
static int order_len, leaves;

static LRESULT CALLBACK sub(HWND h, UINT msg, WPARAM wp, LPARAM lp, UINT_PTR id, DWORD_PTR data)
{
    if (msg == WM_SETTEXT && order_len < 7)
        order[order_len++] = (char)('0' + id);
    if (msg == WM_MOUSELEAVE)
        leaves += (int)data;
    return DefSubclassProc(h, msg, wp, lp);
}

static void image_lists(HINSTANCE inst, int *masked, int *loaded)
{
    /* Three 16x16 images on magenta, masked by colour. */
    BITMAPINFO bi = {{sizeof(BITMAPINFOHEADER), 48, -16, 1, 32, BI_RGB, 0, 0, 0, 0, 0}, {{0}}};
    DWORD *bits;
    HBITMAP bm = CreateDIBSection(NULL, &bi, DIB_RGB_COLORS, (void **)&bits, NULL, 0);
    CHECK(bm != NULL, "DIB section");
    const DWORD colours[3] = {0xff0000, 0x00ff00, 0x0000ff};
    for (int y = 0; y < 16; y++)
        for (int x = 0; x < 48; x++)
            bits[y * 48 + x] = (x % 16 >= 4 && x % 16 < 12 && y >= 4 && y < 12) ? colours[x / 16] : 0xff00ff;
    HIMAGELIST il = ImageList_Create(16, 16, ILC_COLOR32 | ILC_MASK, 3, 1);
    CHECK(il != NULL, "ImageList_Create");
    CHECK(ImageList_AddMasked(il, bm, RGB(255, 0, 255)) == 0, "AddMasked");
    *masked = ImageList_GetImageCount(il);
    int cx = 0, cy = 0;
    CHECK(ImageList_GetIconSize(il, &cx, &cy) && cx == 16 && cy == 16, "icon size");

    /* Drawn into a white memory bitmap: the middle takes the image, the
       corner stays white. */
    HDC mem = CreateCompatibleDC(NULL);
    HBITMAP target = CreateCompatibleBitmap(mem, 32, 32);
    HGDIOBJ old = SelectObject(mem, target);
    RECT all = {0, 0, 32, 32};
    FillRect(mem, &all, (HBRUSH)GetStockObject(WHITE_BRUSH));
    CHECK(ImageList_Draw(il, 1, mem, 8, 8, ILD_TRANSPARENT), "ImageList_Draw");
    CHECK(GetPixel(mem, 16, 16) == RGB(0, 255, 0), "image drawn");
    CHECK(GetPixel(mem, 9, 9) == RGB(255, 255, 255), "mask kept the background");
    ImageList_SetBkColor(il, RGB(0, 0, 0));
    CHECK(ImageList_Draw(il, 2, mem, 8, 8, ILD_NORMAL), "draw on a background");
    CHECK(GetPixel(mem, 9, 9) == RGB(0, 0, 0) && GetPixel(mem, 16, 16) == RGB(0, 0, 255),
          "background colour");
    SelectObject(mem, old);
    DeleteObject(target);
    DeleteDC(mem);
    CHECK(ImageList_Remove(il, 0) && ImageList_GetImageCount(il) == 2, "ImageList_Remove");
    ImageList_Destroy(il);
    DeleteObject(bm);

    HIMAGELIST res = ImageList_LoadImageW(inst, MAKEINTRESOURCEW(IDB_TOOLBAR), 16, 0, RGB(192, 192, 192),
                                          IMAGE_BITMAP, 0);
    CHECK(res != NULL, "ImageList_LoadImage");
    *loaded = ImageList_GetImageCount(res);
    ImageList_Destroy(res);

}

int WINAPI WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show)
{
    (void)prev;
    (void)cmd;
    (void)show;
    INITCOMMONCONTROLSEX icc = {sizeof icc, ICC_BAR_CLASSES | ICC_PROGRESS_CLASS | ICC_UPDOWN_CLASS};
    CHECK(InitCommonControlsEx(&icc), "InitCommonControlsEx");
    InitCommonControls();

    int masked = 0, loaded = 0, standard = 0;
    image_lists(inst, &masked, &loaded);

    WNDCLASSW wc = {0};
    wc.lpfnWndProc = proc;
    wc.hInstance = inst;
    wc.lpszClassName = L"CommonControlsTest";
    RegisterClassW(&wc);
    HWND h = CreateWindowExW(0, L"CommonControlsTest", L"Controlli comuni", WS_OVERLAPPEDWINDOW, 10, 10,
                             520, 420, NULL, NULL, inst, NULL);
    CHECK(h != NULL, "CreateWindow");
    ShowWindow(h, SW_SHOW);
    RECT client;
    GetClientRect(h, &client);

    /* ---- Toolbar ---- */
    toolbar = CreateWindowExW(0, TOOLBARCLASSNAMEW, NULL, WS_CHILD | WS_VISIBLE | TBSTYLE_FLAT | TBSTYLE_TOOLTIPS,
                              0, 0, 0, 0, h, (HMENU)ID_TOOLBAR, inst, NULL);
    CHECK(toolbar != NULL, "toolbar");
    SendMessageW(toolbar, TB_BUTTONSTRUCTSIZE, sizeof(TBBUTTON), 0);
    HIMAGELIST il = ImageList_LoadImageW(inst, MAKEINTRESOURCEW(IDB_TOOLBAR), 16, 0, RGB(192, 192, 192),
                                         IMAGE_BITMAP, 0);
    SendMessageW(toolbar, TB_SETIMAGELIST, 0, (LPARAM)il);
    TBADDBITMAP std = {HINST_COMMCTRL, IDB_STD_SMALL_COLOR};
    int first_std = (int)SendMessageW(toolbar, TB_ADDBITMAP, 0, (LPARAM)&std);
    CHECK(first_std == 3, "standard images after the program's");
    standard = ImageList_GetImageCount(il) - 3;
    TBBUTTON buttons[5] = {
        {0, CMD_OPEN, TBSTATE_ENABLED, BTNS_BUTTON, {0}, 0, -1},
        {1, CMD_COPY, TBSTATE_ENABLED, BTNS_BUTTON, {0}, 0, -1},
        {0, 0, 0, BTNS_SEP, {0}, 0, -1},
        {2, CMD_BOLD, TBSTATE_ENABLED, BTNS_CHECK, {0}, 0, -1},
        {first_std + STD_FILESAVE, CMD_SAVE, TBSTATE_ENABLED, BTNS_BUTTON, {0}, 0, -1},
    };
    CHECK(SendMessageW(toolbar, TB_ADDBUTTONSW, 5, (LPARAM)buttons), "TB_ADDBUTTONS");
    SendMessageW(toolbar, TB_AUTOSIZE, 0, 0);
    int count = (int)SendMessageW(toolbar, TB_BUTTONCOUNT, 0, 0);
    RECT br[5];
    for (int i = 0; i < 5; i++)
        SendMessageW(toolbar, TB_GETITEMRECT, i, (LPARAM)&br[i]);
    int bw = br[0].right - br[0].left, bh = br[0].bottom - br[0].top;
    CHECK(count == 5 && bw == 23 && bh == 22, "button size");
    CHECK(br[1].left == br[0].right && br[2].right - br[2].left == 8 && br[3].left == br[2].right,
          "buttons in a row with a separator");
    RECT tr;
    GetWindowRect(toolbar, &tr);
    MapWindowPoints(NULL, h, (POINT *)&tr, 2);
    CHECK(tr.top == 0 && tr.right - tr.left == client.right && tr.bottom > br[0].bottom, "toolbar at the top");

    /* ---- Status bar ---- */
    status = CreateStatusWindowW(WS_CHILD | WS_VISIBLE | SBARS_SIZEGRIP, L"Pronto", h, ID_STATUS);
    CHECK(status != NULL, "status bar");
    RECT sr;
    GetWindowRect(status, &sr);
    MapWindowPoints(NULL, h, (POINT *)&sr, 2);
    CHECK(sr.bottom == client.bottom && sr.right - sr.left == client.right, "status bar at the bottom");
    CHECK(sr.bottom - sr.top >= 16 && sr.bottom - sr.top <= 32, "status bar height");
    int edges[3] = {150, 300, -1};
    CHECK(SendMessageW(status, SB_SETPARTS, 3, (LPARAM)edges), "SB_SETPARTS");
    CHECK(SendMessageW(status, SB_GETPARTS, 0, 0) == 3, "SB_GETPARTS");
    CHECK(LOWORD(SendMessageW(status, SB_GETTEXTLENGTHW, 0, 0)) == 6, "first part text");
    SendMessageA(status, SB_SETTEXTA, 2 | SBT_NOBORDERS, (LPARAM)"left\tright");
    char part[32] = "";
    LRESULT got = SendMessageA(status, SB_GETTEXTA, 2, (LPARAM)part);
    CHECK(strcmp(part, "left\tright") == 0 && LOWORD(got) == 10 && HIWORD(got) == SBT_NOBORDERS,
          "SB_GETTEXT");
    RECT pr;
    SendMessageW(status, SB_GETRECT, 1, (LPARAM)&pr);
    CHECK(pr.left == 150 && pr.right == 300, "SB_GETRECT");

    /* ---- Clicks on the toolbar ---- */
    int cx = (br[1].left + br[1].right) / 2, cy = (br[1].top + br[1].bottom) / 2;
    click(toolbar, cx, cy);
    WCHAR said[32] = L"";
    SendMessageW(status, SB_GETTEXTW, 1, (LPARAM)said);
    CHECK(last_command == CMD_COPY && command_from == (LPARAM)toolbar && clicks == 1, "click");
    CHECK(wcscmp(said, L"Button 102") == 0, "status text after the click");
    /* Pressed, then released outside: no command. */
    SendMessageW(toolbar, WM_LBUTTONDOWN, MK_LBUTTON, MAKELPARAM(cx, cy));
    CHECK(SendMessageW(toolbar, WM_MOUSEMOVE, MK_LBUTTON, MAKELPARAM(cx, 200)) == 0, "drag away");
    SendMessageW(toolbar, WM_LBUTTONUP, 0, MAKELPARAM(cx, 200));
    CHECK(commands == 1, "release outside");
    /* A check button. */
    int kx = (br[3].left + br[3].right) / 2;
    click(toolbar, kx, cy);
    CHECK(SendMessageW(toolbar, TB_ISBUTTONCHECKED, CMD_BOLD, 0) && last_command == CMD_BOLD, "checked");
    click(toolbar, kx, cy);
    CHECK(!SendMessageW(toolbar, TB_ISBUTTONCHECKED, CMD_BOLD, 0), "unchecked");
    /* A disabled button does nothing. */
    SendMessageW(toolbar, TB_ENABLEBUTTON, CMD_OPEN, FALSE);
    click(toolbar, (br[0].left + br[0].right) / 2, cy);
    CHECK(commands == 3 && !SendMessageW(toolbar, TB_ISBUTTONENABLED, CMD_OPEN, 0), "disabled");
    SendMessageW(toolbar, TB_ENABLEBUTTON, CMD_OPEN, TRUE);
    CHECK(SendMessageW(toolbar, TB_COMMANDTOINDEX, CMD_BOLD, 0) == 3, "TB_COMMANDTOINDEX");
    printf("comctl.exe: toolbar: %d buttons %dx%d, a click on %d says '%ls' in the status bar\n", count, bw,
           bh, CMD_COPY, said);

    /* ---- Tooltips: the pointer rests on a button. ---- */
    HWND tips = (HWND)SendMessageW(toolbar, TB_GETTOOLTIPS, 0, 0);
    CHECK(tips != NULL, "TB_GETTOOLTIPS");
    CHECK(SendMessageW(tips, TTM_GETTOOLCOUNT, 0, 0) == 4, "a tool for each button");
    PostMessageW(toolbar, WM_MOUSEMOVE, 0, MAKELPARAM((br[0].left + br[0].right) / 2, cy));
    pump(900);
    CHECK(tip_asked >= 1 && tip_id == CMD_OPEN && tip_shown == 1, "tip shown");
    WCHAR tip_text[80] = L"";
    TTTOOLINFOW ti = {sizeof ti};
    ti.hwnd = toolbar;
    ti.uId = CMD_OPEN;
    ti.lpszText = tip_text;
    SendMessageW(tips, TTM_GETTEXTW, 80, (LPARAM)&ti);
    CHECK(wcscmp(tip_text, L"Open a file") == 0, "tip text");
    /* Moving off the buttons hides it; the next one comes from a string
       resource. */
    PostMessageW(toolbar, WM_MOUSEMOVE, 0, MAKELPARAM(br[4].right + 50, cy));
    pump(100);
    CHECK(tip_popped == 1, "tip hidden");
    PostMessageW(toolbar, WM_MOUSEMOVE, 0, MAKELPARAM((br[4].left + br[4].right) / 2, cy));
    pump(900);
    WCHAR save_tip[80] = L"";
    ti.uId = CMD_SAVE;
    ti.lpszText = save_tip;
    SendMessageW(tips, TTM_GETTEXTW, 80, (LPARAM)&ti);
    CHECK(tip_shown == 2 && wcscmp(save_tip, L"Save the file") == 0, "tip from a resource");
    PostMessageW(toolbar, WM_LBUTTONDOWN, MK_LBUTTON, MAKELPARAM(br[4].right + 50, cy));
    PostMessageW(toolbar, WM_LBUTTONUP, 0, MAKELPARAM(br[4].right + 50, cy));
    pump(50);
    printf("comctl.exe: tooltip for %d: '%ls', for %d: '%ls'\n", CMD_OPEN, tip_text, CMD_SAVE, save_tip);

    /* ---- The status bar follows the window's size. ---- */
    SetWindowPos(h, NULL, 0, 0, 620, 420, SWP_NOMOVE | SWP_NOZORDER);
    GetClientRect(h, &client);
    GetWindowRect(status, &sr);
    MapWindowPoints(NULL, h, (POINT *)&sr, 2);
    GetWindowRect(toolbar, &tr);
    CHECK(sr.right - sr.left == client.right && sr.bottom == client.bottom && tr.right - tr.left == client.right,
          "bars resized");
    SendMessageW(status, SB_SIMPLE, TRUE, 0);
    CHECK(SendMessageW(status, SB_ISSIMPLE, 0, 0), "simple mode");
    SendMessageW(status, SB_SIMPLE, FALSE, 0);
    WCHAR first[16] = L"";
    SendMessageW(status, SB_GETTEXTW, 0, (LPARAM)first);
    printf("comctl.exe: status bar: %d parts, '%ls' first\n", (int)SendMessageW(status, SB_GETPARTS, 0, 0),
           first);

    /* ---- Progress bar ---- */
    HWND progress = CreateWindowExW(0, PROGRESS_CLASSW, NULL, WS_CHILD | WS_VISIBLE, 10, 60, 202, 22, h,
                                    (HMENU)ID_PROGRESS, inst, NULL);
    CHECK(progress != NULL, "progress bar");
    SendMessageW(progress, PBM_SETRANGE32, 0, 200);
    CHECK(SendMessageW(progress, PBM_SETPOS, 50, 0) == 0, "PBM_SETPOS");
    SendMessageW(progress, PBM_SETSTEP, 30, 0);
    for (int i = 0; i < 6; i++)
        SendMessageW(progress, PBM_STEPIT, 0, 0);
    int wrapped = (int)SendMessageW(progress, PBM_GETPOS, 0, 0);
    CHECK(wrapped == 30, "PBM_STEPIT wraps");
    CHECK(SendMessageW(progress, PBM_DELTAPOS, (WPARAM)-10, 0) == 30 &&
              SendMessageW(progress, PBM_GETPOS, 0, 0) == 20,
          "PBM_DELTAPOS");
    PBRANGE range;
    CHECK(SendMessageW(progress, PBM_GETRANGE, FALSE, (LPARAM)&range) == 200 && range.iLow == 0, "PBM_GETRANGE");
    SendMessageW(progress, PBM_SETPOS, 100, 0);
    UpdateWindow(progress);
    HDC dc = GetDC(progress);
    if (GetPixel(dc, 50, 10) != RGB(6, 176, 37))
        printf("comctl.exe: bar pixels %06lx %06lx\n", (unsigned long)GetPixel(dc, 50, 10),
               (unsigned long)GetPixel(dc, 150, 10));
    CHECK(GetPixel(dc, 50, 10) == RGB(6, 176, 37), "bar drawn");
    CHECK(GetPixel(dc, 150, 10) == RGB(230, 230, 230), "rest of the bar");
    ReleaseDC(progress, dc);

    /* ---- Trackbar ---- */
    HWND track = CreateWindowExW(0, TRACKBAR_CLASSW, NULL, WS_CHILD | WS_VISIBLE | TBS_AUTOTICKS, 10, 100, 220,
                                 32, h, (HMENU)ID_TRACK, inst, NULL);
    CHECK(track != NULL, "trackbar");
    SendMessageW(track, TBM_SETRANGE, TRUE, MAKELPARAM(0, 10));
    SendMessageW(track, TBM_SETPAGESIZE, 0, 3);
    SendMessageW(track, TBM_SETPOS, TRUE, 2);
    SendMessageW(track, WM_KEYDOWN, VK_RIGHT, 0);
    CHECK(SendMessageW(track, TBM_GETPOS, 0, 0) == 3 && last_hscroll == TB_LINEDOWN, "arrow key");
    SendMessageW(track, WM_KEYDOWN, VK_NEXT, 0);
    CHECK(SendMessageW(track, TBM_GETPOS, 0, 0) == 6 && last_hscroll == TB_PAGEDOWN, "page key");
    SendMessageW(track, WM_KEYDOWN, VK_END, 0);
    SendMessageW(track, WM_KEYUP, VK_END, 0);
    CHECK(SendMessageW(track, TBM_GETPOS, 0, 0) == 10 && hscrolls[TB_BOTTOM] == 1 && last_hscroll == TB_ENDTRACK,
          "end key");
    CHECK(SendMessageW(track, TBM_GETNUMTICS, 0, 0) == 11, "ticks");
    RECT thumb, chan;
    SendMessageW(track, TBM_GETTHUMBRECT, 0, (LPARAM)&thumb);
    SendMessageW(track, TBM_GETCHANNELRECT, 0, (LPARAM)&chan);
    int ty = (thumb.top + thumb.bottom) / 2;
    /* A click on the channel before the thumb: a page back. */
    click(track, chan.left + 5, ty);
    CHECK(SendMessageW(track, TBM_GETPOS, 0, 0) == 7 && hscrolls[TB_PAGEUP] == 1 && last_hscroll == TB_ENDTRACK,
          "channel click");
    /* A drag of the thumb to the start. */
    SendMessageW(track, TBM_GETTHUMBRECT, 0, (LPARAM)&thumb);
    int tx = (thumb.left + thumb.right) / 2;
    SendMessageW(track, WM_LBUTTONDOWN, MK_LBUTTON, MAKELPARAM(tx, ty));
    SendMessageW(track, WM_MOUSEMOVE, MK_LBUTTON, MAKELPARAM(chan.left - 30, ty));
    CHECK(last_hscroll == TB_THUMBTRACK && last_hscroll_pos == 0, "thumb dragged");
    SendMessageW(track, WM_LBUTTONUP, 0, MAKELPARAM(chan.left - 30, ty));
    CHECK(hscrolls[TB_THUMBPOSITION] == 1 && last_hscroll == TB_ENDTRACK, "thumb released");
    int track_pos = (int)SendMessageW(track, TBM_GETPOS, 0, 0);

    /* ---- Up-down control with a buddy edit ---- */
    HWND edit = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", L"0", WS_CHILD | WS_VISIBLE, 10, 150, 80, 24, h,
                                (HMENU)ID_EDIT, inst, NULL);
    HWND ud = CreateWindowExW(0, UPDOWN_CLASSW, NULL,
                              WS_CHILD | WS_VISIBLE | UDS_AUTOBUDDY | UDS_SETBUDDYINT | UDS_ALIGNRIGHT |
                                  UDS_ARROWKEYS,
                              0, 0, 0, 0, h, (HMENU)ID_UPDOWN, inst, NULL);
    CHECK(ud != NULL && (HWND)SendMessageW(ud, UDM_GETBUDDY, 0, 0) == edit, "auto buddy");
    RECT er, ur;
    GetWindowRect(edit, &er);
    GetWindowRect(ud, &ur);
    CHECK(er.right - er.left == 80 - (ur.right - ur.left) && ur.left == er.right && ur.top == er.top,
          "aligned to the right of the buddy");
    SendMessageW(ud, UDM_SETRANGE32, 0, 2000);
    SendMessageW(ud, UDM_SETPOS32, 0, 998);
    char num[16] = "";
    GetWindowTextA(edit, num, sizeof num);
    CHECK(strcmp(num, "998") == 0, "buddy text");
    int uh = ur.bottom - ur.top;
    click(ud, 5, uh / 4);
    CHECK(deltapos == 1 && deltapos_from == 998 && deltapos_delta == 1 && vscroll_pos == 999 && vscroll_ends == 1,
          "up arrow");
    click(ud, 5, uh / 4);
    GetWindowTextA(edit, num, sizeof num);
    CHECK(strlen(num) == 5 && num[0] == '1' && strcmp(num + 2, "000") == 0, "thousands separator");
    SendMessageW(edit, WM_KEYDOWN, VK_DOWN, 0);
    BOOL err = TRUE;
    int ud_pos = (int)SendMessageW(ud, UDM_GETPOS32, 0, (LPARAM)&err);
    CHECK(ud_pos == 999 && !err, "arrow key in the buddy");
    veto = 1;
    click(ud, 5, uh - 3);
    veto = 0;
    CHECK(SendMessageW(ud, UDM_GETPOS32, 0, 0) == 999 && deltapos == 4, "UDN_DELTAPOS veto");
    SetWindowTextA(edit, "12");
    CHECK(LOWORD(SendMessageW(ud, UDM_GETPOS, 0, 0)) == 12, "position from the buddy");
    printf("comctl.exe: progress %d after wrapping, trackbar %d after a drag, up-down %d\n", wrapped, track_pos,
           ud_pos);

    /* ---- Subclasses and TrackMouseEvent ---- */
    HWND plain = CreateWindowExW(0, L"EDIT", NULL, WS_CHILD, 300, 150, 80, 24, h, (HMENU)ID_PLAIN, inst, NULL);
    CHECK(SetWindowSubclass(plain, sub, 1, 0) && SetWindowSubclass(plain, sub, 2, 1), "SetWindowSubclass");
    DWORD_PTR data = 0;
    CHECK(GetWindowSubclass(plain, sub, 2, &data) && data == 1, "GetWindowSubclass");
    SetWindowTextA(plain, "uno");
    char back[8] = "";
    GetWindowTextA(plain, back, sizeof back);
    CHECK(strcmp(order, "21") == 0 && strcmp(back, "uno") == 0, "newest subclass first");
    TRACKMOUSEEVENT tme = {sizeof tme, TME_LEAVE, plain, 0};
    CHECK(TrackMouseEvent(&tme), "TrackMouseEvent");
    PostMessageW(plain, WM_MOUSEMOVE, 0, MAKELPARAM(5, 5));
    PostMessageW(h, WM_MOUSEMOVE, 0, MAKELPARAM(5, 300));
    pump(50);
    CHECK(leaves == 1, "WM_MOUSELEAVE");
    CHECK(RemoveWindowSubclass(plain, sub, 2) && RemoveWindowSubclass(plain, sub, 1), "RemoveWindowSubclass");
    CHECK(!GetWindowSubclass(plain, sub, 1, &data), "removed");
    SetWindowTextA(plain, "due");
    CHECK(order_len == 2, "no subclass after removal");
    printf("comctl.exe: subclasses called newest first (%s), mouse leave seen\n", order);

    printf("comctl.exe: image lists: %d masked images, %d from a bitmap resource, %d standard ones\n", masked,
           loaded, standard);
    DestroyWindow(h);
    MSG m;
    while (GetMessageW(&m, NULL, 0, 0) > 0)
        DispatchMessageW(&m);
    if (failures == 0)
        printf("comctl.exe: All common control checks passed\n");
    fflush(stdout);
    return failures ? 1 : 62;
}
