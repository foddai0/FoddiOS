/*
 * xnote: a small text editor written for FoddiOS's tests, an ordinary
 * Windows GUI program: a main window with a menu bar and keyboard
 * shortcuts, a multi-line EDIT control filling it, and a text file it
 * loads and saves (C:\xnote.txt at first; Open and Save As choose another
 * through the common dialogs). The desktop test opens it from Files,
 * types, saves with Ctrl+S, picks a font and a text colour with the
 * common dialogs (Ctrl+Shift+F, Ctrl+Shift+K), opens the file in FoddiOS's
 * viewer through ShellExecute (Ctrl+Shift+V), saves a copy with Save As,
 * and quits through the File menu.
 */
#include <windows.h>
#include <commdlg.h>
#include <shellapi.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "xnote.h"

static char path[MAX_PATH] = "C:\\xnote.txt";
static HWND edit;
static BOOL dirty;
static HFONT font;
static COLORREF text_colour;
static COLORREF custom_colours[16];

/* Font: the edit control is drawn with the font chosen. */
static void choose_font(HWND h)
{
    LOGFONTW lf = {0};
    if (font)
        GetObjectW(font, sizeof lf, &lf);
    else
        SystemParametersInfoW(SPI_GETICONTITLELOGFONT, sizeof lf, &lf, 0);
    CHOOSEFONTW cf = {0};
    cf.lStructSize = sizeof cf;
    cf.hwndOwner = h;
    cf.lpLogFont = &lf;
    cf.Flags = CF_INITTOLOGFONTSTRUCT | CF_SCREENFONTS;
    if (!ChooseFontW(&cf))
        return;
    HFONT chosen = CreateFontIndirectW(&lf);
    SendMessageW(edit, WM_SETFONT, (WPARAM)chosen, TRUE);
    if (font)
        DeleteObject(font);
    font = chosen;
    printf("xnote.exe: font %ls %d pt\n", lf.lfFaceName, cf.iPointSize / 10);
    fflush(stdout);
}

/* Colour: the text of the edit control. */
static void choose_colour(HWND h)
{
    CHOOSECOLORW cc = {0};
    cc.lStructSize = sizeof cc;
    cc.hwndOwner = h;
    cc.rgbResult = text_colour;
    cc.lpCustColors = custom_colours;
    cc.Flags = CC_RGBINIT;
    if (!ChooseColorW(&cc))
        return;
    text_colour = cc.rgbResult;
    InvalidateRect(edit, NULL, TRUE);
    printf("xnote.exe: text colour %06lx\n", (unsigned long)text_colour);
    fflush(stdout);
}

static void set_title(HWND h)
{
    char title[MAX_PATH + 16];
    const char *name = strrchr(path, '\\') ? strrchr(path, '\\') + 1 : path;
    snprintf(title, sizeof title, "%s%s - xnote", dirty ? "*" : "", name);
    SetWindowTextA(h, title);
}

/* Asks for a file name with the Open or Save As dialog. */
static BOOL choose(HWND h, BOOL save)
{
    char name[MAX_PATH];
    strcpy(name, path);
    OPENFILENAMEA ofn = {0};
    ofn.lStructSize = sizeof ofn;
    ofn.hwndOwner = h;
    ofn.lpstrFilter = "Text files (*.txt)\0*.txt\0All files\0*.*\0";
    ofn.nFilterIndex = 1;
    ofn.lpstrFile = name;
    ofn.nMaxFile = sizeof name;
    ofn.lpstrDefExt = "txt";
    ofn.Flags = save ? OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST : OFN_FILEMUSTEXIST;
    BOOL ok = save ? GetSaveFileNameA(&ofn) : GetOpenFileNameA(&ofn);
    if (ok)
        strcpy(path, name);
    return ok;
}

static void load(void)
{
    HANDLE f = CreateFileA(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    if (f == INVALID_HANDLE_VALUE)
        return;
    DWORD size = GetFileSize(f, NULL), got = 0;
    char *text = malloc(size + 1);
    if (text && ReadFile(f, text, size, &got, NULL)) {
        text[got] = 0;
        SetWindowTextA(edit, text); /* the ANSI code page is UTF-8 */
        printf("xnote.exe: loaded %lu bytes\n", (unsigned long)got);
    }
    free(text);
    CloseHandle(f);
}

static void save(HWND h)
{
    int n = GetWindowTextLengthA(edit);
    char *text = malloc(n + 1);
    if (!text)
        return;
    GetWindowTextA(edit, text, n + 1);
    HANDLE f = CreateFileA(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD put = 0;
    if (f != INVALID_HANDLE_VALUE && WriteFile(f, text, (DWORD)n, &put, NULL)) {
        dirty = FALSE;
        set_title(h);
        printf("xnote.exe: saved %lu bytes to %s\n", (unsigned long)put, path);
    } else {
        MessageBoxW(h, L"The file could not be saved.", L"xnote", MB_OK | MB_ICONERROR);
    }
    if (f != INVALID_HANDLE_VALUE)
        CloseHandle(f);
    free(text);
    fflush(stdout);
}

static LRESULT CALLBACK proc(HWND h, UINT msg, WPARAM wp, LPARAM lp)
{
    switch (msg) {
    case WM_CREATE:
        edit = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", L"",
                               WS_CHILD | WS_VISIBLE | WS_VSCROLL | ES_MULTILINE | ES_WANTRETURN |
                                   ES_AUTOVSCROLL,
                               0, 0, 0, 0, h, (HMENU)1, ((CREATESTRUCTW *)lp)->hInstance, NULL);
        SendMessageW(edit, WM_SETFONT, (WPARAM)GetStockObject(DEFAULT_GUI_FONT), 0);
        load();
        return 0;
    case WM_SIZE:
        MoveWindow(edit, 0, 0, LOWORD(lp), HIWORD(lp), TRUE);
        return 0;
    case WM_SETFOCUS:
        SetFocus(edit);
        return 0;
    case WM_INITMENUPOPUP: {
        /* Cut and Copy need a selection. */
        DWORD a = 0, b = 0;
        SendMessageW(edit, EM_GETSEL, (WPARAM)&a, (LPARAM)&b);
        UINT state = a != b ? MF_ENABLED : MF_GRAYED;
        EnableMenuItem((HMENU)wp, IDM_CUT, MF_BYCOMMAND | state);
        EnableMenuItem((HMENU)wp, IDM_COPY, MF_BYCOMMAND | state);
        return 0;
    }
    case WM_CTLCOLOREDIT:
        SetTextColor((HDC)wp, text_colour);
        SetBkColor((HDC)wp, GetSysColor(COLOR_WINDOW));
        return (LRESULT)GetSysColorBrush(COLOR_WINDOW);
    case WM_COMMAND:
        if (LOWORD(wp) == 1 && HIWORD(wp) == EN_CHANGE) {
            if (!dirty) {
                dirty = TRUE;
                set_title(h);
            }
            return 0;
        }
        switch (LOWORD(wp)) {
        case IDM_NEW:
            SetWindowTextW(edit, L"");
            dirty = FALSE;
            set_title(h);
            return 0;
        case IDM_SAVE:
            save(h);
            return 0;
        case IDM_SAVEAS:
            if (choose(h, TRUE))
                save(h);
            return 0;
        case IDM_OPEN:
            if (choose(h, FALSE)) {
                SetWindowTextW(edit, L"");
                load();
                dirty = FALSE;
                set_title(h);
            }
            return 0;
        case IDM_EXIT:
            printf("xnote.exe: exit chosen from the menu\n");
            fflush(stdout);
            DestroyWindow(h);
            return 0;
        case IDM_CUT:
            SendMessageW(edit, WM_CUT, 0, 0);
            return 0;
        case IDM_COPY:
            SendMessageW(edit, WM_COPY, 0, 0);
            return 0;
        case IDM_PASTE:
            SendMessageW(edit, WM_PASTE, 0, 0);
            return 0;
        case IDM_SELALL:
            SendMessageW(edit, EM_SETSEL, 0, -1);
            return 0;
        case IDM_FONT:
            choose_font(h);
            return 0;
        case IDM_COLOUR:
            choose_colour(h);
            return 0;
        case IDM_VIEW: {
            INT_PTR r = (INT_PTR)ShellExecuteA(h, "open", path, NULL, NULL, SW_SHOWNORMAL);
            printf("xnote.exe: ShellExecute %s: %s\n", path, r > 32 ? "opened" : "failed");
            fflush(stdout);
            return 0;
        }
        case IDM_ABOUT:
            MessageBoxW(h, L"xnote, a small text editor for testing FoddiOS.", L"About xnote",
                        MB_OK | MB_ICONINFORMATION);
            return 0;
        }
        break;
    case WM_DESTROY:
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcW(h, msg, wp, lp);
}

int WINAPI WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show)
{
    (void)prev;
    (void)cmd;
    WNDCLASSW wc = {0};
    wc.lpfnWndProc = proc;
    wc.hInstance = inst;
    wc.hCursor = LoadCursor(NULL, IDC_IBEAM);
    wc.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    wc.lpszClassName = L"xnote";
    wc.lpszMenuName = MAKEINTRESOURCEW(IDM_MAIN);
    if (!RegisterClassW(&wc))
        return 1;
    HWND h = CreateWindowExW(0, L"xnote", L"", WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT, 640,
                             440, NULL, NULL, inst, NULL);
    if (!h)
        return 2;
    set_title(h);
    ShowWindow(h, show);
    UpdateWindow(h);
    HACCEL acc = LoadAcceleratorsW(inst, MAKEINTRESOURCEW(IDA_MAIN));
    printf("xnote.exe: ready\n");
    fflush(stdout);
    MSG m;
    while (GetMessageW(&m, NULL, 0, 0) > 0) {
        if (TranslateAcceleratorW(h, acc, &m))
            continue;
        TranslateMessage(&m);
        DispatchMessageW(&m);
    }
    return (int)m.wParam;
}
