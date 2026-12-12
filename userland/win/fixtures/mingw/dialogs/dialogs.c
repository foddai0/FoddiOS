/*
 * Test program for resources, dialogs and the standard controls in the
 * FoddiOS Windows subsystem: strings and raw data from its resources, a
 * modeless dialog from a template (static text, single and multi-line edit
 * controls, a check box, radio buttons, push buttons) driven with the
 * messages a user's typing and clicks produce, the clipboard, keyboard
 * navigation through IsDialogMessage, a modal dialog and a message box.
 * Built by MinGW-w64 GCC; runs unmodified on Windows. The boot test checks
 * its output and its exit code (45).
 */
#include <stdio.h>
#include <string.h>
#include <wchar.h>
#include <windows.h>
#include "dialogs.h"

static int ok = 1;
static void check(int cond, const char *what) {
    if (!cond) {
        printf("FAILED: %s\n", what);
        ok = 0;
    }
}

static int changes, clicks, closed;

static INT_PTR CALLBACK form_proc(HWND d, UINT msg, WPARAM wp, LPARAM lp) {
    (void)lp;
    switch (msg) {
    case WM_INITDIALOG:
        SetDlgItemTextW(d, IDC_NAME, L"Valerio");
        return TRUE;
    case WM_COMMAND:
        if (HIWORD(wp) == EN_CHANGE && LOWORD(wp) == IDC_NAME) changes++;
        if (HIWORD(wp) == BN_CLICKED && (LOWORD(wp) == IDC_CHECK || LOWORD(wp) == IDC_R1 || LOWORD(wp) == IDC_R2))
            clicks++;
        if (LOWORD(wp) == IDCANCEL) {
            closed = 1;
            DestroyWindow(d);
        }
        return TRUE;
    }
    return FALSE;
}

static INT_PTR CALLBACK ask_proc(HWND d, UINT msg, WPARAM wp, LPARAM lp) {
    switch (msg) {
    case WM_INITDIALOG:
        check(lp == 0x77, "DialogBoxParam parameter");
        /* As if the user pressed OK. */
        PostMessageW(d, WM_COMMAND, IDOK, 0);
        return TRUE;
    case WM_COMMAND:
        if (LOWORD(wp) == IDOK) EndDialog(d, 77);
        return TRUE;
    }
    return FALSE;
}

static void type(HWND w, const wchar_t *s) {
    for (; *s; s++) SendMessageW(w, WM_CHAR, *s, 1);
}

static void text_of(HWND w, wchar_t *buf, int n) {
    GetWindowTextW(w, buf, n);
}

static void pump(HWND dialog) {
    MSG m;
    while (PeekMessageW(&m, NULL, 0, 0, PM_REMOVE)) {
        if (!IsWindow(dialog) || !IsDialogMessageW(dialog, &m)) {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

int WINAPI WinMain(HINSTANCE instance, HINSTANCE prev, LPSTR cmd, int show) {
    (void)prev;
    (void)cmd;
    (void)show;
    wchar_t buf[256];
    char abuf[256];

    /* 1. Strings and raw data. */
    check(LoadStringW(instance, IDS_HELLO, buf, 256) == 18 && wcscmp(buf, L"Ciao dalle risorse") == 0, "LoadStringW");
    check(LoadStringA(instance, IDS_SECOND, abuf, 256) == 15 && strcmp(abuf, "Seconda stringa") == 0, "LoadStringA");
    const wchar_t *direct = NULL;
    check(LoadStringW(instance, IDS_HELLO, (LPWSTR)&direct, 0) == 18 && direct && wcsncmp(direct, L"Ciao", 4) == 0,
          "LoadStringW pointer");
    check(LoadStringW(instance, 999, buf, 256) == 0, "missing string");
    HRSRC r = FindResourceW(instance, L"DATI", (LPCWSTR)RT_RCDATA);
    const char *data = r ? LockResource(LoadResource(instance, r)) : NULL;
    check(data && SizeofResource(instance, r) >= 15 && strcmp(data, "FODDIOS-RCDATA") == 0, "RCDATA resource");
    printf("resources: %s, %ls\n", data ? data : "(none)", direct ? L"strings ok" : L"no strings");

    /* 2. A modeless dialog from a template. */
    HWND d = CreateDialogParamW(instance, MAKEINTRESOURCEW(IDD_FORM), NULL, form_proc, 0);
    check(d != NULL, "CreateDialogParamW");
    HWND name = GetDlgItem(d, IDC_NAME), notes = GetDlgItem(d, IDC_NOTES);
    check(name && notes && GetDlgItem(d, IDOK) && GetDlgItem(d, IDC_R2), "dialog controls");
    GetDlgItemTextW(d, IDC_LABEL, buf, 256);
    check(wcscmp(buf, L"&Nome:") == 0, "static text");
    text_of(name, buf, 256);
    check(wcscmp(buf, L"Valerio") == 0, "text set in WM_INITDIALOG");
    check(GetFocus() == name, "focus on the first tab stop");
    wchar_t cls[32];
    GetClassNameW(name, cls, 32);
    check(_wcsicmp(cls, L"Edit") == 0, "edit class name");
    ShowWindow(d, SW_SHOW);
    UpdateWindow(d);

    /* Typing into the edit control. */
    SendMessageW(name, EM_SETSEL, 0, -1);
    type(name, L"Roma");
    text_of(name, buf, 256);
    check(wcscmp(buf, L"Roma") == 0, "typing replaces the selection");
    DWORD a = 0, b = 0;
    SendMessageW(name, EM_GETSEL, (WPARAM)&a, (LPARAM)&b);
    check(a == 4 && b == 4, "caret after typing");
    SendMessageW(name, WM_CHAR, 8, 1);
    SendMessageW(name, EM_REPLACESEL, TRUE, (LPARAM)L"a!");
    text_of(name, buf, 256);
    check(wcscmp(buf, L"Roma!") == 0, "backspace and EM_REPLACESEL");
    check(changes >= 6, "EN_CHANGE notifications");
    printf("edit control: %ls (%d changes)\n", buf, changes);

    /* The clipboard: copy from the edit control, paste into the other. */
    SendMessageW(name, EM_SETSEL, 0, 4);
    SendMessageW(name, WM_CHAR, 3, 1); /* Ctrl+C */
    check(OpenClipboard(d), "OpenClipboard");
    HANDLE h = GetClipboardData(CF_UNICODETEXT);
    check(h && wcscmp(GlobalLock(h), L"Roma") == 0, "copied text");
    HANDLE ha = GetClipboardData(CF_TEXT);
    check(ha && strcmp(GlobalLock(ha), "Roma") == 0, "CF_TEXT from CF_UNICODETEXT");
    EmptyClipboard();
    HGLOBAL g = GlobalAlloc(GMEM_MOVEABLE, 16 * sizeof(wchar_t));
    wcscpy(GlobalLock(g), L" incollato");
    GlobalUnlock(g);
    SetClipboardData(CF_UNICODETEXT, g);
    CloseClipboard();

    SetWindowTextW(notes, L"riga uno\r\nriga due");
    check(SendMessageW(notes, EM_GETLINECOUNT, 0, 0) == 2, "EM_GETLINECOUNT");
    check(SendMessageW(notes, EM_LINEINDEX, 1, 0) == 10 && SendMessageW(notes, EM_LINELENGTH, 10, 0) == 8,
          "EM_LINEINDEX and EM_LINELENGTH");
    wchar_t line[32] = {0};
    *(WORD *)line = 31;
    LRESULT n = SendMessageW(notes, EM_GETLINE, 1, (LPARAM)line);
    line[n] = 0;
    check(wcscmp(line, L"riga due") == 0, "EM_GETLINE");
    int len = GetWindowTextLengthW(notes);
    SendMessageW(notes, EM_SETSEL, len, len);
    SendMessageW(notes, WM_CHAR, 22, 1); /* Ctrl+V */
    SendMessageW(notes, WM_CHAR, '\r', 1);
    type(notes, L"tre");
    text_of(notes, buf, 256);
    check(wcscmp(buf, L"riga uno\r\nriga due incollato\r\ntre") == 0, "paste and new line");
    check(SendMessageW(notes, EM_GETLINECOUNT, 0, 0) == 3, "three lines");
    printf("notes: %d lines\n", (int)SendMessageW(notes, EM_GETLINECOUNT, 0, 0));

    /* Buttons. */
    SendDlgItemMessageW(d, IDC_CHECK, BM_CLICK, 0, 0);
    check(IsDlgButtonChecked(d, IDC_CHECK) == BST_CHECKED, "check box checked");
    SendDlgItemMessageW(d, IDC_R1, BM_CLICK, 0, 0);
    SendDlgItemMessageW(d, IDC_R2, BM_CLICK, 0, 0);
    check(IsDlgButtonChecked(d, IDC_R1) == 0 && IsDlgButtonChecked(d, IDC_R2) == 1, "radio buttons");
    check(clicks == 3, "BN_CLICKED notifications");
    SetDlgItemInt(d, IDC_NAME, (UINT)-42, TRUE);
    BOOL good = FALSE;
    check((int)GetDlgItemInt(d, IDC_NAME, &good, TRUE) == -42 && good, "GetDlgItemInt");

    /* Painted: the dialog's face and a push button. */
    UpdateWindow(d);
    HDC dc = GetDC(d);
    check(GetPixel(dc, 2, 2) == GetSysColor(COLOR_BTNFACE), "dialog background");
    RECT br;
    GetWindowRect(GetDlgItem(d, IDCANCEL), &br);
    POINT p = {br.left + 5, br.top + 5};
    ScreenToClient(d, &p);
    check(GetPixel(dc, p.x, p.y) == RGB(225, 225, 225), "push button face");
    ReleaseDC(d, dc);

    /* Keyboard: Tab moves the focus, Escape cancels the dialog. */
    SetFocus(name);
    PostMessageW(name, WM_KEYDOWN, VK_TAB, 1);
    pump(d);
    check(GetFocus() == notes, "Tab moves the focus");
    PostMessageW(notes, WM_KEYDOWN, VK_ESCAPE, 1);
    pump(d);
    check(closed && !IsWindow(d), "Escape cancels the dialog");
    printf("form dialog closed\n");

    /* 3. A modal dialog and a message box. */
    INT_PTR res = DialogBoxParamW(instance, MAKEINTRESOURCEW(IDD_ASK), NULL, ask_proc, 0x77);
    printf("modal dialog returned %d\n", (int)res);
    check(res == 77, "DialogBoxParam result");
    int answer = MessageBoxW(NULL, L"Salvare le modifiche?", L"Domanda", MB_YESNO | MB_ICONQUESTION);
    check(answer == IDYES, "MessageBox answer");

    if (ok) printf("All dialog checks passed\n");
    return ok ? 45 : 1;
}
