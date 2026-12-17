/*
 * Window positions, test program for winrun: SetWindowPos and the
 * WM_WINDOWPOSCHANGING / WM_WINDOWPOSCHANGED / WM_MOVE / WM_SIZE chain,
 * WM_GETMINMAXINFO tracking sizes, minimizing, maximizing and restoring
 * (by ShowWindow and by WM_SYSCOMMAND), window placement, the z order of
 * child and top-level windows, deferred positions, windows under a point,
 * the monitor, DPI awareness and DWM frame bounds.
 * Prints its results and exits with code 64.
 */
#define UNICODE
#define _UNICODE
#include <windows.h>
#include <dwmapi.h>
#include <stdio.h>
#include <string.h>

static int failures;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("winpos.exe: FAILED: %s\n", what);       \
            failures++;                                     \
        }                                                   \
    } while (0)

static HWND main_window;
static int changing, changed, sizes, moves, minmax_asked;
static WPARAM last_size_kind;
static int last_size_w, last_size_h, last_move_x, last_move_y;
static int force_x = -1;

static LRESULT CALLBACK proc(HWND h, UINT msg, WPARAM wp, LPARAM lp)
{
    /* main_window is still 0 while CreateWindow runs for it. */
    if (h == main_window || !main_window) {
        switch (msg) {
        case WM_GETMINMAXINFO: {
            MINMAXINFO *m = (MINMAXINFO *)lp;
            m->ptMinTrackSize.x = 200;
            m->ptMinTrackSize.y = 150;
            m->ptMaxTrackSize.x = 640;
            m->ptMaxTrackSize.y = 480;
            minmax_asked++;
            break;
        }
        case WM_WINDOWPOSCHANGING: {
            WINDOWPOS *p = (WINDOWPOS *)lp;
            changing++;
            if (force_x >= 0 && !(p->flags & SWP_NOMOVE))
                p->x = force_x;
            break;
        }
        case WM_WINDOWPOSCHANGED:
            changed++;
            break;
        case WM_SIZE:
            sizes++;
            last_size_kind = wp;
            last_size_w = LOWORD(lp);
            last_size_h = HIWORD(lp);
            break;
        case WM_MOVE:
            moves++;
            last_move_x = (short)LOWORD(lp);
            last_move_y = (short)HIWORD(lp);
            break;
        }
    }
    return DefWindowProcW(h, msg, wp, lp);
}

static int width(RECT r) { return r.right - r.left; }
static int height(RECT r) { return r.bottom - r.top; }
static int same(RECT a, RECT b) { return memcmp(&a, &b, sizeof a) == 0; }

/* A child's rectangle in its parent's client coordinates. */
static RECT child_rect(HWND c)
{
    RECT r;
    GetWindowRect(c, &r);
    MapWindowPoints(HWND_DESKTOP, GetParent(c), (POINT *)&r, 2);
    return r;
}

static void sizes_and_moves(void)
{
    RECT r, c;
    SetWindowPos(main_window, 0, 0, 0, 100, 50, SWP_NOMOVE | SWP_NOZORDER);
    GetWindowRect(main_window, &r);
    CHECK(width(r) == 200 && height(r) == 150, "smallest tracking size");
    GetClientRect(main_window, &c);
    CHECK(last_size_kind == SIZE_RESTORED && last_size_w == c.right && last_size_h == c.bottom,
          "WM_SIZE after a smaller size");
    SetWindowPos(main_window, 0, 0, 0, 1000, 900, SWP_NOMOVE | SWP_NOZORDER);
    GetWindowRect(main_window, &r);
    CHECK(width(r) == 640 && height(r) == 480, "largest tracking size");
    if (!failures)
        printf("winpos.exe: size kept within 200x150 and 640x480 by WM_GETMINMAXINFO\n");

    int before = changing, before_changed = changed, before_sizes = sizes;
    SetWindowPos(main_window, 0, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    CHECK(changing == before + 1, "WM_WINDOWPOSCHANGING for a call that changes nothing");
    CHECK(changed == before_changed && sizes == before_sizes, "no WM_WINDOWPOSCHANGED for nothing");

    force_x = 77;
    SetWindowPos(main_window, 0, 10, 40, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
    force_x = -1;
    GetWindowRect(main_window, &r);
    POINT o = {0, 0};
    ClientToScreen(main_window, &o);
    CHECK(r.left == 77 && r.top == 40, "position changed by WM_WINDOWPOSCHANGING");
    CHECK(last_move_x == o.x && last_move_y == o.y, "WM_MOVE gives the client area's corner");
    MoveWindow(main_window, 60, 70, 320, 240, TRUE);
    GetWindowRect(main_window, &r);
    CHECK(r.left == 60 && r.top == 70 && width(r) == 320 && height(r) == 240, "MoveWindow");
    int f = failures;
    if (f == 0)
        printf("winpos.exe: WM_WINDOWPOSCHANGING moved the window to x 77, WM_MOVE at the client corner\n");
}

static void states(void)
{
    RECT normal, r, work;
    WINDOWPLACEMENT wp = {sizeof wp};
    int f = failures;
    GetWindowRect(main_window, &normal);

    ShowWindow(main_window, SW_MINIMIZE);
    CHECK(IsIconic(main_window) && !IsZoomed(main_window), "minimized");
    CHECK(last_size_kind == SIZE_MINIMIZED, "WM_SIZE with SIZE_MINIMIZED");
    CHECK(GetWindowLongW(main_window, GWL_STYLE) & WS_MINIMIZE, "WS_MINIMIZE");
    GetWindowPlacement(main_window, &wp);
    CHECK(wp.showCmd == SW_SHOWMINIMIZED && same(wp.rcNormalPosition, normal), "placement when minimized");
    ShowWindow(main_window, SW_RESTORE);
    GetWindowRect(main_window, &r);
    CHECK(!IsIconic(main_window) && same(r, normal), "restored from minimized");
    CHECK(last_size_kind == SIZE_RESTORED, "WM_SIZE with SIZE_RESTORED");
    if (failures == f)
        printf("winpos.exe: minimized and restored, normal rectangle kept\n");

    f = failures;
    SystemParametersInfoW(SPI_GETWORKAREA, 0, &work, 0);
    SendMessageW(main_window, WM_SYSCOMMAND, SC_MAXIMIZE, 0);
    GetWindowRect(main_window, &r);
    int want_w = width(work) < 640 ? width(work) : 640;
    int want_h = height(work) < 480 ? height(work) : 480;
    CHECK(IsZoomed(main_window), "maximized by WM_SYSCOMMAND");
    CHECK(width(r) == want_w && height(r) == want_h && r.left == work.left && r.top == work.top,
          "maximized within the work area and the tracking size");
    CHECK(last_size_kind == SIZE_MAXIMIZED, "WM_SIZE with SIZE_MAXIMIZED");
    GetWindowPlacement(main_window, &wp);
    CHECK(wp.showCmd == SW_SHOWMAXIMIZED && same(wp.rcNormalPosition, normal), "placement when maximized");

    /* Minimized from maximized comes back maximized. */
    ShowWindow(main_window, SW_MINIMIZE);
    GetWindowPlacement(main_window, &wp);
    CHECK(wp.flags & WPF_RESTORETOMAXIMIZED, "WPF_RESTORETOMAXIMIZED");
    ShowWindow(main_window, SW_RESTORE);
    CHECK(IsZoomed(main_window), "restored to maximized");
    SendMessageW(main_window, WM_SYSCOMMAND, SC_RESTORE, 0);
    GetWindowRect(main_window, &r);
    CHECK(!IsZoomed(main_window) && same(r, normal), "restored from maximized");
    if (failures == f)
        printf("winpos.exe: maximized within the work area and the tracking size, minimized, restored twice\n");

    f = failures;
    wp.length = sizeof wp;
    wp.flags = 0;
    wp.showCmd = SW_SHOWNORMAL;
    SetRect(&wp.rcNormalPosition, 30, 80, 380, 330);
    SetWindowPlacement(main_window, &wp);
    GetWindowRect(main_window, &r);
    CHECK(same(r, wp.rcNormalPosition), "SetWindowPlacement");
    if (failures == f)
        printf("winpos.exe: SetWindowPlacement moved the window to 30,80\n");
}

static void z_order(HWND other)
{
    int f = failures;
    HWND a = CreateWindowW(L"STATIC", L"A", WS_CHILD | WS_VISIBLE, 10, 10, 60, 30, main_window, (HMENU)1, 0, 0);
    HWND b = CreateWindowW(L"STATIC", L"B", WS_CHILD | WS_VISIBLE, 90, 10, 60, 30, main_window, (HMENU)2, 0, 0);
    HWND c = CreateWindowW(L"STATIC", L"C", WS_CHILD | WS_VISIBLE, 170, 10, 60, 30, main_window, (HMENU)3, 0, 0);
    CHECK(GetWindow(main_window, GW_CHILD) == a && GetTopWindow(main_window) == a, "first child");
    CHECK(GetWindow(a, GW_HWNDNEXT) == b && GetWindow(b, GW_HWNDNEXT) == c && GetWindow(c, GW_HWNDNEXT) == 0,
          "children in the order they were made");
    CHECK(GetWindow(b, GW_HWNDPREV) == a && GetWindow(a, GW_HWNDLAST) == c, "GW_HWNDPREV and GW_HWNDLAST");
    SetWindowPos(c, a, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    CHECK(GetWindow(a, GW_HWNDNEXT) == c && GetWindow(c, GW_HWNDNEXT) == b, "C placed after A");
    if (failures == f)
        printf("winpos.exe: child order A B C, then C after A\n");

    f = failures;
    CHECK(GetTopWindow(0) == other, "the newest top-level window first");
    SetWindowPos(main_window, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
    CHECK(GetTopWindow(0) == main_window && GetWindow(main_window, GW_HWNDNEXT) == other, "HWND_TOP");
    SetWindowPos(other, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    CHECK(GetWindowLongW(other, GWL_EXSTYLE) & WS_EX_TOPMOST, "WS_EX_TOPMOST set");
    BringWindowToTop(main_window);
    CHECK(GetTopWindow(0) == other, "a topmost window stays above");
    SetWindowPos(other, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    CHECK(!(GetWindowLongW(other, GWL_EXSTYLE) & WS_EX_TOPMOST), "WS_EX_TOPMOST cleared");
    SetWindowPos(other, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    CHECK(GetTopWindow(0) == main_window && GetWindow(other, GW_HWNDNEXT) == 0, "HWND_BOTTOM");
    if (failures == f)
        printf("winpos.exe: top-level order: HWND_TOP, HWND_TOPMOST, HWND_NOTOPMOST, HWND_BOTTOM\n");

    f = failures;
    HDWP d = BeginDeferWindowPos(2);
    CHECK(d != 0, "BeginDeferWindowPos");
    d = DeferWindowPos(d, a, 0, 5, 50, 40, 20, SWP_NOZORDER | SWP_NOACTIVATE);
    d = DeferWindowPos(d, b, 0, 50, 50, 40, 20, SWP_NOZORDER | SWP_NOACTIVATE);
    RECT ra = child_rect(a);
    CHECK(ra.left == 10, "deferred positions wait for EndDeferWindowPos");
    CHECK(EndDeferWindowPos(d), "EndDeferWindowPos");
    ra = child_rect(a);
    RECT rb = child_rect(b);
    CHECK(ra.left == 5 && ra.top == 50 && width(ra) == 40 && rb.left == 50 && height(rb) == 20,
          "deferred positions applied");
    if (failures == f)
        printf("winpos.exe: two children moved together by DeferWindowPos\n");

    f = failures;
    POINT p = {60, 60};
    CHECK(ChildWindowFromPoint(main_window, p) == b, "ChildWindowFromPoint");
    ClientToScreen(main_window, &p);
    CHECK(WindowFromPoint(p) == b, "WindowFromPoint");
    POINT empty = {300, 150};
    CHECK(ChildWindowFromPoint(main_window, empty) == main_window, "no child at a point");
    if (failures == f)
        printf("winpos.exe: the child under a point found\n");
}

static int monitors;

static BOOL CALLBACK count_monitor(HMONITOR m, HDC dc, RECT *r, LPARAM data)
{
    (void)m;
    (void)dc;
    (void)r;
    (void)data;
    monitors++;
    return TRUE;
}

static void screen(void)
{
    int f = failures;
    RECT work;
    MONITORINFO mi = {sizeof mi};
    SystemParametersInfoW(SPI_GETWORKAREA, 0, &work, 0);
    HMONITOR m = MonitorFromWindow(main_window, MONITOR_DEFAULTTONEAREST);
    CHECK(m != 0 && GetMonitorInfoW(m, &mi), "GetMonitorInfo");
    CHECK(same(mi.rcWork, work) && (mi.dwFlags & MONITORINFOF_PRIMARY), "work area and primary monitor");
    CHECK(mi.rcMonitor.right == GetSystemMetrics(SM_CXSCREEN), "monitor width");
    POINT away = {-5000, -5000};
    CHECK(MonitorFromPoint(away, MONITOR_DEFAULTTONULL) == 0, "no monitor far away");
    EnumDisplayMonitors(0, 0, count_monitor, 0);
    CHECK(monitors == 1, "one monitor enumerated");
    if (failures == f)
        printf("winpos.exe: one monitor, its work area matches SPI_GETWORKAREA\n");

    f = failures;
    CHECK(GetDpiForWindow(main_window) == 96, "GetDpiForWindow");
    CHECK(SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2), "SetProcessDpiAwarenessContext");
    DPI_AWARENESS_CONTEXT ctx = GetThreadDpiAwarenessContext();
    CHECK(AreDpiAwarenessContextsEqual(ctx, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2), "thread context");
    CHECK(GetAwarenessFromDpiAwarenessContext(ctx) == DPI_AWARENESS_PER_MONITOR_AWARE, "awareness");
    CHECK(IsProcessDPIAware(), "IsProcessDPIAware");
    if (failures == f)
        printf("winpos.exe: 96 DPI, per-monitor aware v2\n");

    f = failures;
    BOOL on = FALSE;
    RECT frame, r;
    CHECK(DwmIsCompositionEnabled(&on) == S_OK && on, "DwmIsCompositionEnabled");
    CHECK(DwmGetWindowAttribute(main_window, DWMWA_EXTENDED_FRAME_BOUNDS, &frame, sizeof frame) == S_OK,
          "DwmGetWindowAttribute");
    GetWindowRect(main_window, &r);
    CHECK(same(frame, r), "frame bounds");
    if (failures == f)
        printf("winpos.exe: DWM composition on, frame bounds match the window rectangle\n");
}

int WINAPI WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show)
{
    (void)prev;
    (void)cmd;
    (void)show;
    WNDCLASSW wc = {0};
    wc.lpfnWndProc = proc;
    wc.hInstance = inst;
    wc.lpszClassName = L"WinposTest";
    wc.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    RegisterClassW(&wc);

    main_window = CreateWindowW(L"WinposTest", L"Positions", WS_OVERLAPPEDWINDOW, 50, 60, 300, 200, 0, 0, inst, 0);
    CHECK(main_window != 0, "main window");
    ShowWindow(main_window, SW_SHOW);
    CHECK(minmax_asked > 0, "WM_GETMINMAXINFO asked");
    HWND other = CreateWindowW(L"WinposTest", L"Other", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 400, 300, 200, 150, 0, 0,
                               inst, 0);

    sizes_and_moves();
    states();
    z_order(other);
    screen();

    printf("winpos.exe: %d WM_WINDOWPOSCHANGING, %s\n", changing,
           changed > 0 && sizes > 0 && moves > 0 ? "changes, sizes and moves told" : "missing messages");
    DestroyWindow(other);
    DestroyWindow(main_window);
    if (failures) {
        printf("winpos.exe: FAILED: %d checks\n", failures);
        return 1;
    }
    printf("winpos.exe: All window position checks passed\n");
    return 64;
}
