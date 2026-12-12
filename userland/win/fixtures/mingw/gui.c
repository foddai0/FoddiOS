/*
 * Test program for windows and drawing in the FoddiOS Windows subsystem: a
 * graphical (GUI subsystem) program with a window class, a main window and
 * a child window, a message loop, painting with GDI (rectangles, an
 * ellipse, a line, text, a DIB section blitted from a memory DC and a
 * stretched 24-bit DIB), timers, posted and sent messages (also from a
 * second thread) and window data. It checks what it drew by reading the
 * pixels back. Without a display it draws into memory, so the boot test
 * runs it like any other program. Built by MinGW-w64 GCC; runs unmodified
 * on Windows. The boot test checks its output and its exit code (43).
 */
#include <stdio.h>
#include <string.h>
#include <wchar.h>
#include <windows.h>

static int ok = 1;
static void check(int cond, const char *what) {
    if (!cond) {
        printf("FAILED: %s\n", what);
        ok = 0;
    }
}

#define WM_STEP (WM_USER + 1)
#define WM_FROM_THREAD (WM_USER + 2)
#define WM_ADD (WM_USER + 3)
#define WM_THREAD_ONLY (WM_USER + 9)

static HWND main_window, panel;
static int creates, paints, timers, sizes, panel_paints;
static int client_w, client_h;
static int thread_message;

static void paint(HDC dc) {
    HBRUSH red = CreateSolidBrush(RGB(255, 0, 0));
    RECT r = {20, 80, 120, 130};
    FillRect(dc, &r, red);
    DeleteObject(red);

    HBRUSH green = CreateSolidBrush(RGB(0, 128, 0));
    HGDIOBJ old_brush = SelectObject(dc, green);
    Rectangle(dc, 150, 80, 250, 130);
    HBRUSH blue = CreateSolidBrush(RGB(0, 0, 255));
    SelectObject(dc, blue);
    Ellipse(dc, 20, 140, 120, 200);
    SelectObject(dc, old_brush);
    DeleteObject(green);
    DeleteObject(blue);

    HPEN pen = CreatePen(PS_SOLID, 1, RGB(0, 0, 255));
    HGDIOBJ old_pen = SelectObject(dc, pen);
    MoveToEx(dc, 150, 150, NULL);
    LineTo(dc, 250, 150);
    SelectObject(dc, old_pen);
    DeleteObject(pen);

    SetTextColor(dc, RGB(0, 0, 0));
    SetBkMode(dc, TRANSPARENT);
    TextOutW(dc, 150, 170, L"FoddiOS", 7);
    RECT box = {20, 20, 240, 60};
    DrawTextW(dc, L"Ciao, finestre!", -1, &box, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
}

static LRESULT CALLBACK panel_proc(HWND w, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_PAINT) {
        panel_paints++;
        PAINTSTRUCT ps;
        HDC dc = BeginPaint(w, &ps);
        RECT r;
        GetClientRect(w, &r);
        FillRect(dc, &r, (HBRUSH)GetStockObject(GRAY_BRUSH));
        EndPaint(w, &ps);
        return 0;
    }
    return DefWindowProcW(w, msg, wp, lp);
}

static DWORD WINAPI helper(void *arg) {
    (void)arg;
    /* Sent across threads: runs on the window's thread, which answers. */
    LRESULT sum = SendMessageW(main_window, WM_ADD, 20, 22);
    PostMessageW(main_window, WM_FROM_THREAD, (WPARAM)sum, 0);
    return 0;
}

static void check_pixels(HWND w) {
    HDC dc = GetDC(w);
    check(GetPixel(dc, 5, 5) == RGB(255, 255, 255), "background is white");
    check(GetPixel(dc, 50, 100) == RGB(255, 0, 0), "FillRect is red");
    check(GetPixel(dc, 150, 80) == RGB(0, 0, 0), "rectangle outline is black");
    check(GetPixel(dc, 200, 100) == RGB(0, 128, 0), "rectangle inside is green");
    check(GetPixel(dc, 70, 170) == RGB(0, 0, 255), "ellipse centre is blue");
    check(GetPixel(dc, 21, 141) == RGB(255, 255, 255), "ellipse corner is outside");
    check(GetPixel(dc, 200, 150) == RGB(0, 0, 255), "line is blue");
    int ink = 0;
    for (int y = 170; y < 192; y++)
        for (int x = 150; x < 220; x++)
            if (GetPixel(dc, x, y) != RGB(255, 255, 255)) ink++;
    check(ink > 30, "text was drawn");
    ink = 0;
    for (int y = 20; y < 60; y++)
        for (int x = 20; x < 240; x++)
            if (GetPixel(dc, x, y) != RGB(255, 255, 255)) ink++;
    check(ink > 30, "DrawText was drawn");
    /* The child window: its border and its gray inside. */
    check(GetPixel(dc, 260, 10) == RGB(100, 100, 100), "child border");
    check(GetPixel(dc, 300, 40) == RGB(128, 128, 128), "child inside is gray");

    SIZE size;
    GetTextExtentPoint32W(dc, L"FoddiOS", 7, &size);
    TEXTMETRICW tm;
    GetTextMetricsW(dc, &tm);
    check(size.cx > 20 && size.cy >= 14 && tm.tmHeight >= 14, "text metrics");
    printf("text extent %ldx%ld, %d ink pixels\n", size.cx, size.cy, ink);

    /* A DIB section in a memory DC, then blitted to the window. */
    BITMAPINFO bi;
    memset(&bi, 0, sizeof bi);
    bi.bmiHeader.biSize = sizeof bi.bmiHeader;
    bi.bmiHeader.biWidth = 32;
    bi.bmiHeader.biHeight = -32; /* top-down */
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    void *bits = NULL;
    HBITMAP dib = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &bits, NULL, 0);
    check(dib != NULL && bits != NULL, "CreateDIBSection");
    DWORD *px = bits;
    for (int i = 0; i < 32 * 32; i++) px[i] = 0x00ffff00; /* yellow */
    HDC mem = CreateCompatibleDC(dc);
    HGDIOBJ old = SelectObject(mem, dib);
    HBRUSH red = CreateSolidBrush(RGB(255, 0, 0));
    RECT corner = {0, 0, 4, 4};
    FillRect(mem, &corner, red);
    check(px[0] == 0x00ff0000 && px[5] == 0x00ffff00, "drawing into the DIB section");
    BitBlt(dc, 20, 210, 32, 32, mem, 0, 0, SRCCOPY);
    check(GetPixel(dc, 30, 220) == RGB(255, 255, 0), "BitBlt from the memory DC");
    check(GetPixel(dc, 21, 211) == RGB(255, 0, 0), "BitBlt keeps the corner");
    SelectObject(mem, old);
    DeleteObject(dib);

    /* A bottom-up DIB section: its first row is the last in memory. */
    bi.bmiHeader.biWidth = 8;
    bi.bmiHeader.biHeight = 8;
    dib = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &bits, NULL, 0);
    SelectObject(mem, dib);
    RECT top_row = {0, 0, 8, 1};
    FillRect(mem, &top_row, red);
    px = bits;
    check(px[7 * 8] == 0x00ff0000 && px[0] != 0x00ff0000, "bottom-up DIB rows");
    SelectObject(mem, old);
    DeleteObject(dib);
    DeleteObject(red);
    DeleteDC(mem);

    /* A 2x2 24-bit bottom-up DIB stretched to 20x20. */
    unsigned char img[16] = {
        0xff, 0x00, 0x00, 0xff, 0xff, 0xff, 0, 0, /* bottom: blue, white */
        0x00, 0x00, 0xff, 0x00, 0xff, 0x00, 0, 0, /* top: red, green */
    };
    bi.bmiHeader.biWidth = 2;
    bi.bmiHeader.biHeight = 2;
    bi.bmiHeader.biBitCount = 24;
    StretchDIBits(dc, 60, 210, 20, 20, 0, 0, 2, 2, img, &bi, DIB_RGB_COLORS, SRCCOPY);
    check(GetPixel(dc, 62, 212) == RGB(255, 0, 0) && GetPixel(dc, 78, 212) == RGB(0, 255, 0) &&
              GetPixel(dc, 62, 228) == RGB(0, 0, 255) && GetPixel(dc, 78, 228) == RGB(255, 255, 255),
          "StretchDIBits");
    ReleaseDC(w, dc);
}

static LRESULT CALLBACK main_proc(HWND w, UINT msg, WPARAM wp, LPARAM lp) {
    switch (msg) {
    case WM_CREATE: {
        CREATESTRUCTW *cs = (CREATESTRUCTW *)lp;
        creates++;
        check(cs->lpCreateParams == (void *)0x1234, "CREATESTRUCT parameter");
        check(wcscmp(cs->lpszName, L"Prova") == 0, "CREATESTRUCT name");
        return 0;
    }
    case WM_SIZE:
        sizes++;
        client_w = LOWORD(lp);
        client_h = HIWORD(lp);
        return 0;
    case WM_PAINT: {
        paints++;
        PAINTSTRUCT ps;
        HDC dc = BeginPaint(w, &ps);
        paint(dc);
        EndPaint(w, &ps);
        return 0;
    }
    case WM_TIMER:
        if (wp == 7 && ++timers == 3) {
            KillTimer(w, 7);
            printf("three timer ticks\n");
            PostMessageW(w, WM_STEP, 5, 0);
        }
        return 0;
    case WM_STEP:
        check(wp == 5, "posted message");
        CloseHandle(CreateThread(NULL, 0, helper, NULL, 0, NULL));
        return 0;
    case WM_ADD:
        check(GetCurrentThreadId() == GetWindowThreadProcessId(w, NULL), "sent message on the window's thread");
        return (LRESULT)(wp + lp);
    case WM_FROM_THREAD:
        printf("the other thread got %d from SendMessage\n", (int)wp);
        check(wp == 42, "SendMessage across threads");
        DestroyWindow(w);
        return 0;
    case WM_DESTROY:
        PostQuitMessage(ok ? 43 : 1);
        return 0;
    }
    return DefWindowProcW(w, msg, wp, lp);
}

int WINAPI WinMain(HINSTANCE instance, HINSTANCE prev, LPSTR cmd, int show) {
    (void)prev;
    (void)cmd;
    (void)show;
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof wc);
    wc.cbSize = sizeof wc;
    wc.style = CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS;
    wc.lpfnWndProc = main_proc;
    wc.cbWndExtra = sizeof(LONG_PTR);
    wc.hInstance = instance;
    wc.hCursor = LoadCursor(NULL, IDC_ARROW);
    wc.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    wc.lpszClassName = L"FoddiTestWindow";
    ATOM atom = RegisterClassExW(&wc);
    check(atom != 0, "RegisterClassExW");
    check(RegisterClassExW(&wc) == 0 && GetLastError() == ERROR_CLASS_ALREADY_EXISTS, "class registered twice");

    WNDCLASSW pc;
    memset(&pc, 0, sizeof pc);
    pc.lpfnWndProc = panel_proc;
    pc.hInstance = instance;
    pc.lpszClassName = L"FoddiPanel";
    check(RegisterClassW(&pc) != 0, "RegisterClassW");

    /* A window rectangle that gives a 400x300 client area. */
    RECT r = {0, 0, 400, 300};
    AdjustWindowRect(&r, WS_OVERLAPPEDWINDOW, FALSE);
    main_window = CreateWindowExW(0, L"FoddiTestWindow", L"Prova", WS_OVERLAPPEDWINDOW, CW_USEDEFAULT,
                                  CW_USEDEFAULT, r.right - r.left, r.bottom - r.top, NULL, NULL, instance,
                                  (void *)0x1234);
    check(main_window != NULL, "CreateWindowExW");
    check(creates == 1 && sizes >= 1 && client_w == 400 && client_h == 300, "WM_CREATE and WM_SIZE");
    RECT client;
    GetClientRect(main_window, &client);
    check(client.right == 400 && client.bottom == 300, "GetClientRect");
    printf("window created, client area %ldx%ld\n", client.right, client.bottom);

    panel = CreateWindowExW(0, L"FoddiPanel", NULL, WS_CHILD | WS_VISIBLE | WS_BORDER, 260, 10, 100, 60,
                            main_window, (HMENU)101, instance, NULL);
    check(panel != NULL && GetParent(panel) == main_window && GetDlgItem(main_window, 101) == panel,
          "child window");

    /* Window data and text. */
    SetWindowLongPtrW(main_window, GWLP_USERDATA, 0x5678);
    SetWindowLongPtrW(main_window, 0, 0x9abc);
    check(GetWindowLongPtrW(main_window, GWLP_USERDATA) == 0x5678 && GetWindowLongPtrW(main_window, 0) == 0x9abc,
          "window data");
    SetWindowTextW(main_window, L"Finestra di prova");
    wchar_t title[64];
    char title_a[64];
    GetWindowTextW(main_window, title, 64);
    GetWindowTextA(main_window, title_a, 64);
    check(wcscmp(title, L"Finestra di prova") == 0 && strcmp(title_a, "Finestra di prova") == 0, "window text");
    printf("title: %s\n", title_a);
    wchar_t formatted[32];
    wsprintfW(formatted, L"%s=%d", L"x", 42);
    check(wcscmp(formatted, L"x=42") == 0, "wsprintfW");

    ShowWindow(main_window, SW_SHOW);
    UpdateWindow(main_window);
    check(paints == 1 && panel_paints == 1, "WM_PAINT from UpdateWindow");
    check(IsWindowVisible(main_window) && IsWindowVisible(panel), "visible");
    check_pixels(main_window);
    printf("painted and checked the pixels\n");

    SetTimer(main_window, 7, 20, NULL);
    PostThreadMessageW(GetCurrentThreadId(), WM_THREAD_ONLY, 9, 0);
    MSG m;
    check(PeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE) && m.message == WM_THREAD_ONLY, "PeekMessage");
    while (GetMessageW(&m, NULL, 0, 0) > 0) {
        if (m.hwnd == NULL && m.message == WM_THREAD_ONLY) thread_message = (int)m.wParam;
        TranslateMessage(&m);
        DispatchMessageW(&m);
    }
    check(thread_message == 9, "thread message");
    check(!IsWindow(main_window) && !IsWindow(panel), "windows destroyed");
    printf("message loop ended with %d\n", (int)m.wParam);
    if (ok && m.wParam == 43) printf("All window checks passed\n");
    return (int)m.wParam;
}
