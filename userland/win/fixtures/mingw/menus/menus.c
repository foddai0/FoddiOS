/*
 * Menus test program for winrun: a menu bar from the resources, menus
 * changed at run time, MENUITEMINFO, accelerators and the client area a
 * menu bar takes. Prints its results and exits with code 46.
 */
#include <windows.h>
#include <stdio.h>
#include <string.h>
#include "menus.h"

static int failures;
static int commands[8];
static int command_count;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("menus.exe: FAILED: %s\n", what);        \
            failures++;                                     \
        }                                                   \
    } while (0)

static LRESULT CALLBACK proc(HWND h, UINT msg, WPARAM wp, LPARAM lp)
{
    switch (msg) {
    case WM_COMMAND:
        if (command_count < 8)
            commands[command_count++] = LOWORD(wp) | HIWORD(wp) << 16;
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
    wc.lpszClassName = L"MenusTest";
    wc.lpszMenuName = MAKEINTRESOURCEW(IDM_MAIN);
    CHECK(RegisterClassW(&wc) != 0, "RegisterClass");

    /* The class's menu becomes the window's menu bar. */
    HWND h = CreateWindowExW(0, L"MenusTest", L"Menu", WS_OVERLAPPEDWINDOW, 10, 10, 400, 300,
                             NULL, NULL, inst, NULL);
    CHECK(h != NULL, "CreateWindow");
    HMENU bar = GetMenu(h);
    CHECK(bar != NULL && IsMenu(bar), "class menu");
    CHECK(GetMenuItemCount(bar) == 3, "bar items");
    HMENU file = GetSubMenu(bar, 0);
    CHECK(GetMenuItemCount(file) == 5, "File items");
    CHECK(GetMenuItemID(file, 2) == IDM_SAVE, "Save id");
    CHECK(GetMenuItemID(bar, 0) == (UINT)-1, "popup id");
    char text[64];
    GetMenuStringA(bar, IDM_SAVE, text, sizeof text, MF_BYCOMMAND);
    CHECK(strcmp(text, "&Salva\tCtrl+S") == 0, "menu string");
    CHECK(GetMenuState(file, 3, MF_BYPOSITION) & MF_SEPARATOR, "separator");
    CHECK(GetMenuState(bar, IDM_WRAP, MF_BYCOMMAND) & MF_CHECKED, "checked item");
    CHECK(GetMenuState(bar, IDM_BOLD, MF_BYCOMMAND) & MF_GRAYED, "grayed item");
    printf("menus.exe: menu bar: %d menus, File has %d items, '%.6s'\n", GetMenuItemCount(bar),
           GetMenuItemCount(file), text);

    /* Changing items. */
    CHECK(CheckMenuItem(bar, IDM_WRAP, MF_BYCOMMAND | MF_UNCHECKED) == MF_CHECKED, "uncheck");
    CHECK(!(GetMenuState(bar, IDM_WRAP, MF_BYCOMMAND) & MF_CHECKED), "unchecked");
    CHECK(EnableMenuItem(bar, IDM_BOLD, MF_BYCOMMAND | MF_ENABLED) == MF_GRAYED, "enable");
    HMENU help = GetSubMenu(bar, 2);
    CHECK(AppendMenuW(help, MF_SEPARATOR, 0, NULL), "append separator");
    CHECK(AppendMenuW(help, MF_STRING, IDM_EXTRA, L"E&xtra"), "append item");
    CHECK(ModifyMenuW(help, IDM_EXTRA, MF_BYCOMMAND | MF_STRING, IDM_EXTRA, L"Altro"), "modify");
    MENUITEMINFOW mii = {0};
    WCHAR wtext[32];
    mii.cbSize = sizeof mii;
    mii.fMask = MIIM_STRING | MIIM_ID | MIIM_STATE | MIIM_DATA;
    mii.dwTypeData = wtext;
    mii.cch = 32;
    CHECK(GetMenuItemInfoW(help, 2, TRUE, &mii), "GetMenuItemInfo");
    CHECK(mii.wID == IDM_EXTRA && wcscmp(wtext, L"Altro") == 0 && mii.cch == 5, "item info");
    mii.fMask = MIIM_STATE | MIIM_DATA;
    mii.fState = MFS_CHECKED;
    mii.dwItemData = 0x1234;
    CHECK(SetMenuItemInfoW(help, IDM_EXTRA, FALSE, &mii), "SetMenuItemInfo");
    mii.dwItemData = 0;
    mii.fMask = MIIM_DATA | MIIM_STATE;
    GetMenuItemInfoW(help, IDM_EXTRA, FALSE, &mii);
    CHECK(mii.dwItemData == 0x1234 && (mii.fState & MFS_CHECKED), "item data");
    CHECK(DeleteMenu(help, 1, MF_BYPOSITION) && GetMenuItemCount(help) == 2, "delete");

    /* A menu built at run time. */
    HMENU pop = CreatePopupMenu();
    AppendMenuA(pop, MF_STRING, 1, "Uno");
    AppendMenuA(pop, MF_STRING, 2, "Due");
    InsertMenuA(pop, 0, MF_BYPOSITION | MF_STRING, 3, "Zero");
    CHECK(GetMenuItemID(pop, 0) == 3 && GetMenuItemCount(pop) == 3, "insert");
    CHECK(CheckMenuRadioItem(pop, 0, 2, 1, MF_BYPOSITION), "radio");
    CHECK((GetMenuState(pop, 1, MF_BYPOSITION) & MF_CHECKED) &&
              !(GetMenuState(pop, 0, MF_BYPOSITION) & MF_CHECKED),
          "radio state");
    CHECK(DestroyMenu(pop) && !IsMenu(pop), "destroy");

    /* The menu bar takes room from the client area. */
    RECT rc, wr;
    GetClientRect(h, &rc);
    GetWindowRect(h, &wr);
    RECT adj = {0, 0, rc.right, rc.bottom};
    AdjustWindowRect(&adj, WS_OVERLAPPEDWINDOW, TRUE);
    CHECK(adj.right - adj.left == wr.right - wr.left && adj.bottom - adj.top == wr.bottom - wr.top,
          "AdjustWindowRect with a menu");
    int with_menu = rc.bottom;
    CHECK(SetMenu(h, NULL) && GetMenu(h) == NULL, "SetMenu(NULL)");
    GetClientRect(h, &rc);
    int bar_height = rc.bottom - with_menu;
    CHECK(bar_height > 0, "client grows without the menu");
    SetMenu(h, bar);
    GetClientRect(h, &rc);
    CHECK(rc.bottom == with_menu, "client shrinks with the menu");
    printf("menus.exe: menu bar height %d\n", bar_height);

    /* Accelerators: from the resources and built at run time. */
    HACCEL acc = LoadAcceleratorsW(inst, MAKEINTRESOURCEW(IDA_MAIN));
    CHECK(acc != NULL, "LoadAccelerators");
    ACCEL own[1] = {{FVIRTKEY, 'Q', IDM_EXIT}};
    HACCEL acc2 = CreateAcceleratorTableW(own, 1);
    CHECK(acc2 != NULL, "CreateAcceleratorTable");
    PostMessageW(h, WM_KEYDOWN, VK_F5, 1);
    PostMessageW(h, WM_KEYDOWN, 'Q', 1);
    PostMessageW(h, WM_KEYDOWN, 'X', 1);
    PostMessageW(h, WM_USER, 0, 0);
    MSG m;
    int translated = 0;
    while (GetMessageW(&m, NULL, 0, 0) > 0) {
        if (m.message == WM_USER)
            break;
        if (TranslateAcceleratorW(h, acc, &m) || TranslateAcceleratorW(h, acc2, &m)) {
            translated++;
            continue;
        }
        TranslateMessage(&m);
        DispatchMessageW(&m);
    }
    CHECK(translated == 2, "accelerators translated");
    CHECK(command_count == 2 && commands[0] == (IDM_ABOUT | 1 << 16) && commands[1] == (IDM_EXIT | 1 << 16),
          "accelerator commands");
    printf("menus.exe: accelerators: %d commands (%d, %d)\n", command_count, commands[0] & 0xffff,
           commands[1] & 0xffff);
    CHECK(DestroyAcceleratorTable(acc2), "DestroyAcceleratorTable");

    DestroyWindow(h);
    while (GetMessageW(&m, NULL, 0, 0) > 0)
        DispatchMessageW(&m);
    if (failures == 0)
        printf("menus.exe: All menu checks passed\n");
    fflush(stdout);
    return failures ? 1 : 46;
}
