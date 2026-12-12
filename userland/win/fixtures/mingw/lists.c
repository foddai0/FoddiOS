/*
 * List controls test program for winrun: scroll bars (standard ones and
 * the SCROLLBAR control), a multi-line edit that scrolls, LISTBOX and
 * COMBOBOX. Prints its results and exits with code 47.
 */
#include <windows.h>
#include <stdio.h>
#include <string.h>

static int failures;
static int vscrolls, last_vscroll = -1;
static int sizes;
static int selchanges, combo_changes, combo_edits;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("lists.exe: FAILED: %s\n", what);        \
            failures++;                                     \
        }                                                   \
    } while (0)

enum { ID_LIST = 10, ID_MULTI, ID_COMBO, ID_DROP, ID_EDIT, ID_BAR };

static LRESULT CALLBACK proc(HWND h, UINT msg, WPARAM wp, LPARAM lp)
{
    switch (msg) {
    case WM_SIZE:
        sizes++;
        return 0;
    case WM_VSCROLL:
        vscrolls++;
        last_vscroll = LOWORD(wp);
        return 0;
    case WM_COMMAND:
        if (LOWORD(wp) == ID_LIST && HIWORD(wp) == LBN_SELCHANGE)
            selchanges++;
        if (LOWORD(wp) == ID_COMBO && HIWORD(wp) == CBN_SELCHANGE)
            combo_changes++;
        if (LOWORD(wp) == ID_DROP && HIWORD(wp) == CBN_EDITCHANGE)
            combo_edits++;
        return 0;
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
    (void)show;
    WNDCLASSW wc = {0};
    wc.lpfnWndProc = proc;
    wc.hInstance = inst;
    wc.lpszClassName = L"ListsTest";
    RegisterClassW(&wc);
    HWND h = CreateWindowExW(0, L"ListsTest", L"Liste", WS_OVERLAPPEDWINDOW | WS_VSCROLL, 10, 10, 500,
                             400, NULL, NULL, inst, NULL);
    CHECK(h != NULL, "CreateWindow");

    /* Standard scroll bar: it takes room from the client area. */
    RECT rc;
    GetClientRect(h, &rc);
    int with_bar = rc.right;
    SCROLLINFO si = {sizeof si, SIF_RANGE | SIF_PAGE | SIF_POS, 0, 99, 10, 50, 0};
    SetScrollInfo(h, SB_VERT, &si, TRUE);
    si.fMask = SIF_ALL;
    GetScrollInfo(h, SB_VERT, &si);
    CHECK(si.nMin == 0 && si.nMax == 99 && si.nPage == 10 && si.nPos == 50, "scroll info");
    CHECK(SetScrollPos(h, SB_VERT, 95, TRUE) == 50 && GetScrollPos(h, SB_VERT) == 90, "position clamped");
    sizes = 0;
    SetScrollRange(h, SB_VERT, 0, 5, TRUE);
    si.fMask = SIF_PAGE;
    si.nPage = 10;
    SetScrollInfo(h, SB_VERT, &si, TRUE);
    GetClientRect(h, &rc);
    CHECK(rc.right == with_bar + GetSystemMetrics(SM_CXVSCROLL) && sizes > 0, "bar hidden when not needed");
    printf("lists.exe: scroll bar: %d wide, client %d without it\n", GetSystemMetrics(SM_CXVSCROLL),
           (int)rc.right);
    ShowScrollBar(h, SB_VERT, TRUE);
    GetClientRect(h, &rc);
    CHECK(rc.right == with_bar, "ShowScrollBar");

    /* The SCROLLBAR control. */
    HWND bar = CreateWindowExW(0, L"SCROLLBAR", NULL, WS_CHILD | WS_VISIBLE | SBS_VERT, 460, 0, 17, 200, h,
                               (HMENU)ID_BAR, inst, NULL);
    CHECK(bar != NULL, "SCROLLBAR");
    SetScrollRange(bar, SB_CTL, 0, 20, FALSE);
    SetScrollPos(bar, SB_CTL, 7, TRUE);
    CHECK(SendMessageW(bar, SBM_GETPOS, 0, 0) == 7, "SBM_GETPOS");
    int lo = -1, hi = -1;
    GetScrollRange(bar, SB_CTL, &lo, &hi);
    CHECK(lo == 0 && hi == 20, "control range");
    /* A click on the lower arrow: the parent hears SB_LINEDOWN. */
    SendMessageW(bar, WM_LBUTTONDOWN, MK_LBUTTON, MAKELPARAM(8, 195));
    CHECK(vscrolls == 2 && last_vscroll == SB_ENDSCROLL, "arrow click");

    /* A multi-line edit with a scroll bar. */
    HWND edit = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", NULL,
                                WS_CHILD | WS_VISIBLE | WS_VSCROLL | ES_MULTILINE, 0, 0, 200, 100, h,
                                (HMENU)ID_EDIT, inst, NULL);
    char text[2000] = "";
    for (int i = 0; i < 30; i++) {
        char line[32];
        snprintf(line, sizeof line, "Riga %d\r\n", i + 1);
        strcat(text, line);
    }
    SetWindowTextA(edit, text);
    si.fMask = SIF_ALL;
    GetScrollInfo(edit, SB_VERT, &si);
    CHECK(si.nMax == 30 && si.nPage > 0 && si.nPos == 0, "edit scroll range");
    SendMessageW(edit, WM_VSCROLL, SB_PAGEDOWN, 0);
    int first = (int)SendMessageW(edit, EM_GETFIRSTVISIBLELINE, 0, 0);
    CHECK(first == (int)si.nPage, "edit page down");
    SendMessageW(edit, EM_LINESCROLL, 0, 2);
    CHECK(SendMessageW(edit, EM_GETFIRSTVISIBLELINE, 0, 0) == first + 2, "EM_LINESCROLL");
    GetScrollInfo(edit, SB_VERT, &si);
    CHECK(si.nPos == first + 2, "edit scroll position");
    printf("lists.exe: edit: %d lines, %u visible, first %d\n", si.nMax + 1, si.nPage, si.nPos);

    /* Word wrap: without ES_AUTOHSCROLL a long line breaks after a space. */
    const char *para = "Una riga lunga che non entra nella larghezza del controllo e va a capo da sola";
    SetWindowTextA(edit, para);
    int wrapped = (int)SendMessageW(edit, EM_GETLINECOUNT, 0, 0);
    int second = (int)SendMessageW(edit, EM_LINEINDEX, 1, 0);
    CHECK(wrapped > 1 && second > 0 && para[second - 1] == ' ', "word wrap");
    CHECK(SendMessageW(edit, EM_LINEFROMCHAR, second, 0) == 1, "wrapped line from char");
    CHECK(SendMessageW(edit, EM_LINELENGTH, second, 0) > 0, "wrapped line length");
    HWND wide = CreateWindowExW(0, L"EDIT", NULL, WS_CHILD | ES_MULTILINE | ES_AUTOHSCROLL, 0, 0,
                                200, 100, h, NULL, inst, NULL);
    SetWindowTextA(wide, para);
    CHECK(SendMessageW(wide, EM_GETLINECOUNT, 0, 0) == 1, "no wrap with ES_AUTOHSCROLL");
    DestroyWindow(wide);
    printf("lists.exe: wrapped into %d lines, the second at %d\n", wrapped, second);

    /* LISTBOX: sorted, single selection. */
    HWND list = CreateWindowExW(WS_EX_CLIENTEDGE, L"LISTBOX", NULL,
                                WS_CHILD | WS_VISIBLE | WS_VSCROLL | LBS_NOTIFY | LBS_SORT, 220, 0, 150, 90,
                                h, (HMENU)ID_LIST, inst, NULL);
    const char *fruit[] = {"pera", "mela", "uva", "banana", "kiwi", "arancia", "fico", "ciliegia"};
    for (int i = 0; i < 8; i++)
        SendMessageA(list, LB_ADDSTRING, 0, (LPARAM)fruit[i]);
    CHECK(SendMessageW(list, LB_GETCOUNT, 0, 0) == 8, "list count");
    char item[32];
    SendMessageA(list, LB_GETTEXT, 0, (LPARAM)item);
    CHECK(strcmp(item, "arancia") == 0, "sorted first");
    CHECK(SendMessageA(list, LB_GETTEXTLEN, 7, 0) == 3, "text length");
    WCHAR witem[32];
    SendMessageW(list, LB_GETTEXT, 7, (LPARAM)witem);
    CHECK(wcscmp(witem, L"uva") == 0, "wide text");
    CHECK(SendMessageA(list, LB_FINDSTRING, -1, (LPARAM)"KI") == 4, "find prefix");
    CHECK(SendMessageA(list, LB_FINDSTRINGEXACT, -1, (LPARAM)"mela") == 5, "find exact");
    SendMessageW(list, LB_SETITEMDATA, 5, 1234);
    CHECK(SendMessageW(list, LB_GETITEMDATA, 5, 0) == 1234, "item data");
    SendMessageW(list, LB_SETCURSEL, 2, 0);
    CHECK(SendMessageW(list, LB_GETCURSEL, 0, 0) == 2 && selchanges == 0, "set selection");
    SendMessageW(list, WM_KEYDOWN, VK_DOWN, 0);
    CHECK(SendMessageW(list, LB_GETCURSEL, 0, 0) == 3 && selchanges == 1, "arrow key");
    int ih = (int)SendMessageW(list, LB_GETITEMHEIGHT, 0, 0);
    int top = (int)SendMessageW(list, LB_GETTOPINDEX, 0, 0);
    SendMessageW(list, WM_LBUTTONDOWN, MK_LBUTTON, MAKELPARAM(10, ih / 2));
    CHECK(SendMessageW(list, LB_GETCURSEL, 0, 0) == top && selchanges == 2, "click");
    SendMessageW(list, WM_KEYDOWN, VK_END, 0);
    CHECK(SendMessageW(list, LB_GETTOPINDEX, 0, 0) > 0, "scrolled to the end");
    SendMessageW(list, LB_DELETESTRING, 0, 0);
    CHECK(SendMessageW(list, LB_GETCOUNT, 0, 0) == 7 && SendMessageW(list, LB_GETCURSEL, 0, 0) == 6,
          "delete");
    printf("lists.exe: list box: %d items, item height %d, selected '%s'\n",
           (int)SendMessageW(list, LB_GETCOUNT, 0, 0), ih, "uva");

    /* LISTBOX with multiple selection. */
    HWND multi = CreateWindowExW(0, L"ListBox", NULL, WS_CHILD | LBS_MULTIPLESEL, 0, 120, 100, 100, h,
                                 (HMENU)ID_MULTI, inst, NULL);
    for (int i = 0; i < 5; i++)
        SendMessageA(multi, LB_ADDSTRING, 0, (LPARAM)fruit[i]);
    SendMessageW(multi, LB_SETSEL, TRUE, 1);
    SendMessageW(multi, LB_SETSEL, TRUE, 3);
    int sel[8] = {0};
    CHECK(SendMessageW(multi, LB_GETSELCOUNT, 0, 0) == 2, "selection count");
    CHECK(SendMessageW(multi, LB_GETSELITEMS, 8, (LPARAM)sel) == 2 && sel[0] == 1 && sel[1] == 3,
          "selected items");

    /* COMBOBOX: a drop-down list. */
    HWND combo = CreateWindowExW(0, L"COMBOBOX", NULL, WS_CHILD | WS_VISIBLE | CBS_DROPDOWNLIST, 220, 120,
                                 150, 200, h, (HMENU)ID_COMBO, inst, NULL);
    GetWindowRect(combo, &rc);
    CHECK(rc.bottom - rc.top < 40, "combo field height");
    SendMessageA(combo, CB_ADDSTRING, 0, (LPARAM)"Roma");
    SendMessageA(combo, CB_ADDSTRING, 0, (LPARAM)"Milano");
    SendMessageW(combo, CB_ADDSTRING, 0, (LPARAM)L"Città di Castello");
    SendMessageW(combo, CB_SETCURSEL, 1, 0);
    char city[64];
    GetWindowTextA(combo, city, sizeof city);
    CHECK(strcmp(city, "Milano") == 0, "combo text");
    SendMessageW(combo, WM_KEYDOWN, VK_DOWN, 0);
    CHECK(SendMessageW(combo, CB_GETCURSEL, 0, 0) == 2 && combo_changes == 1, "combo arrow key");
    SendMessageA(combo, CB_GETLBTEXT, 2, (LPARAM)city);
    CHECK(strcmp(city, "Città di Castello") == 0, "combo item text");
    CHECK(SendMessageA(combo, CB_GETLBTEXTLEN, 2, 0) == (LRESULT)strlen(city), "combo ANSI length");
    SendMessageW(combo, CB_SHOWDROPDOWN, TRUE, 0);
    CHECK(SendMessageW(combo, CB_GETDROPPEDSTATE, 0, 0) == 1, "dropped down");
    SendMessageW(combo, WM_KEYDOWN, VK_HOME, 0);
    SendMessageW(combo, WM_KEYDOWN, VK_RETURN, 0);
    CHECK(SendMessageW(combo, CB_GETDROPPEDSTATE, 0, 0) == 0, "closed with Enter");
    CHECK(SendMessageW(combo, CB_GETCURSEL, 0, 0) == 0 && combo_changes == 2, "chosen from the list");
    GetWindowTextA(combo, city, sizeof city);
    printf("lists.exe: combo box: %d items, chose '%s'\n", (int)SendMessageW(combo, CB_GETCOUNT, 0, 0),
           city);

    /* COMBOBOX with an edit field. */
    HWND drop = CreateWindowExW(0, L"ComboBox", NULL, WS_CHILD | WS_VISIBLE | CBS_DROPDOWN | CBS_SORT, 220,
                                160, 150, 200, h, (HMENU)ID_DROP, inst, NULL);
    SendMessageA(drop, CB_ADDSTRING, 0, (LPARAM)"zeta");
    SendMessageA(drop, CB_ADDSTRING, 0, (LPARAM)"alfa");
    CHECK(SendMessageA(drop, CB_FINDSTRINGEXACT, -1, (LPARAM)"alfa") == 0, "sorted combo");
    SetWindowTextA(drop, "scritto a mano");
    GetWindowTextA(drop, city, sizeof city);
    CHECK(strcmp(city, "scritto a mano") == 0 && combo_edits == 1, "combo edit");
    SendMessageA(drop, CB_SELECTSTRING, -1, (LPARAM)"ze");
    GetWindowTextA(drop, city, sizeof city);
    CHECK(strcmp(city, "zeta") == 0, "CB_SELECTSTRING");

    DestroyWindow(h);
    MSG m;
    while (GetMessageW(&m, NULL, 0, 0) > 0)
        DispatchMessageW(&m);
    if (failures == 0)
        printf("lists.exe: All list checks passed\n");
    fflush(stdout);
    return failures ? 1 : 47;
}
