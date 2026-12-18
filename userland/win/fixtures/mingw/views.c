/*
 * Common controls, part 2, test program for winrun: a list view in
 * report view (columns, sub-items, callback texts, sorting, selection by
 * mouse and keyboard, hit tests, column clicks, check boxes, deletion),
 * an owner-data list view, a tree view (sorted insertion, expansion,
 * selection, hit tests, sorting, deletion) and a tab control.
 * Prints its results and exits with code 63.
 */
#define UNICODE
#define _UNICODE
#include <windows.h>
#include <commctrl.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

static int failures;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("views.exe: FAILED: %s\n", what);        \
            failures++;                                     \
        }                                                   \
    } while (0)

enum { ID_LIST = 10, ID_DATA, ID_TREE, ID_TAB };

static HWND list, data, tree, tab;
static int changed, last_changed = -1, clicked = -2, column_clicked = -1, deleted, activated;
static int dispinfo_asked, data_asked;
static int expanding, expanded, sel_changed, sel_action = -1, tree_deleted, veto_tab;
static int tab_changing, tab_changed;
static HTREEITEM sel_new;

static LRESULT CALLBACK proc(HWND h, UINT msg, WPARAM wp, LPARAM lp)
{
    if (msg != WM_NOTIFY)
        return DefWindowProcW(h, msg, wp, lp);
    NMHDR *n = (NMHDR *)lp;
    if (n->hwndFrom == list) {
        NMLISTVIEW *v = (NMLISTVIEW *)lp;
        switch (n->code) {
        case LVN_ITEMCHANGED:
            if ((v->uNewState ^ v->uOldState) & LVIS_SELECTED) {
                changed++;
                if (v->uNewState & LVIS_SELECTED)
                    last_changed = v->iItem;
            }
            break;
        case NM_CLICK:
            clicked = ((NMITEMACTIVATE *)lp)->iItem;
            break;
        case LVN_COLUMNCLICK:
            column_clicked = v->iSubItem;
            break;
        case LVN_DELETEITEM:
            deleted++;
            break;
        case LVN_ITEMACTIVATE:
            activated++;
            break;
        case LVN_GETDISPINFOW: {
            NMLVDISPINFOW *d = (NMLVDISPINFOW *)lp;
            dispinfo_asked++;
            if (d->item.mask & LVIF_TEXT)
                wcsncpy(d->item.pszText, L"Late", d->item.cchTextMax);
            break;
        }
        }
    }
    if (n->hwndFrom == data && n->code == LVN_GETDISPINFOW) {
        NMLVDISPINFOW *d = (NMLVDISPINFOW *)lp;
        data_asked++;
        if (d->item.mask & LVIF_TEXT)
            swprintf(d->item.pszText, d->item.cchTextMax, L"Row %d.%d", d->item.iItem, d->item.iSubItem);
    }
    if (n->hwndFrom == tree) {
        NMTREEVIEWW *t = (NMTREEVIEWW *)lp;
        switch (n->code) {
        case TVN_ITEMEXPANDINGW:
            expanding++;
            break;
        case TVN_ITEMEXPANDEDW:
            expanded++;
            break;
        case TVN_SELCHANGEDW:
            sel_changed++;
            sel_action = t->action;
            sel_new = t->itemNew.hItem;
            break;
        case TVN_DELETEITEMW:
            tree_deleted++;
            break;
        case TVN_GETDISPINFOW: {
            NMTVDISPINFOW *d = (NMTVDISPINFOW *)lp;
            if (d->item.mask & TVIF_CHILDREN)
                d->item.cChildren = 1;
            break;
        }
        }
    }
    if (n->hwndFrom == tab) {
        if (n->code == TCN_SELCHANGING) {
            tab_changing++;
            return veto_tab;
        }
        if (n->code == TCN_SELCHANGE)
            tab_changed++;
    }
    return 0;
}

static void click(HWND h, int x, int y)
{
    SendMessageW(h, WM_LBUTTONDOWN, MK_LBUTTON, MAKELPARAM(x, y));
    SendMessageW(h, WM_LBUTTONUP, 0, MAKELPARAM(x, y));
}

static void key(HWND h, UINT vk)
{
    SendMessageW(h, WM_KEYDOWN, vk, 0);
    SendMessageW(h, WM_KEYUP, vk, 0);
}

static void text_of(int item, int sub, WCHAR *buf, int cap)
{
    buf[0] = 0;
    ListView_GetItemText(list, item, sub, buf, cap);
}

static int CALLBACK by_param_down(LPARAM a, LPARAM b, LPARAM sort)
{
    (void)sort;
    return (int)(b - a);
}

/* Compares by the text of column `sort`, reading it back from the list
 * view while it sorts (as many programs do). */
static int CALLBACK by_text(LPARAM a, LPARAM b, LPARAM sort)
{
    WCHAR x[64], y[64];
    text_of((int)a, (int)sort, x, 64);
    text_of((int)b, (int)sort, y, 64);
    return wcscmp(x, y);
}

static int CALLBACK tree_down(LPARAM a, LPARAM b, LPARAM sort)
{
    (void)sort;
    return (int)(b - a);
}

static HTREEITEM add(HTREEITEM parent, HTREEITEM after, const WCHAR *text, LPARAM param)
{
    TVINSERTSTRUCTW is = {0};
    is.hParent = parent;
    is.hInsertAfter = after;
    is.item.mask = TVIF_TEXT | TVIF_PARAM;
    is.item.pszText = (WCHAR *)text;
    is.item.lParam = param;
    return (HTREEITEM)SendMessageW(tree, TVM_INSERTITEMW, 0, (LPARAM)&is);
}

static void tree_text(HTREEITEM item, WCHAR *buf, int cap)
{
    TVITEMW it = {0};
    it.mask = TVIF_TEXT;
    it.hItem = item;
    it.pszText = buf;
    it.cchTextMax = cap;
    buf[0] = 0;
    SendMessageW(tree, TVM_GETITEMW, 0, (LPARAM)&it);
}

static void list_view(HINSTANCE inst, HWND h)
{
    list = CreateWindowExW(0, WC_LISTVIEWW, NULL, WS_CHILD | WS_VISIBLE | LVS_REPORT | LVS_SHOWSELALWAYS, 10, 10,
                           400, 200, h, (HMENU)ID_LIST, inst, NULL);
    CHECK(list != NULL, "list view");
    const WCHAR *titles[] = {L"Name", L"Size", L"Kind"};
    for (int c = 0; c < 3; c++) {
        LVCOLUMNW col = {0};
        col.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_SUBITEM | LVCF_FMT;
        col.pszText = (WCHAR *)titles[c];
        col.cx = 120;
        col.iSubItem = c;
        col.fmt = c == 1 ? LVCFMT_RIGHT : LVCFMT_LEFT;
        CHECK(ListView_InsertColumn(list, c, &col) == c, "insert column");
    }
    const WCHAR *names[] = {L"Alpha", L"Bravo", L"Charlie", L"Delta", L"Echo"};
    const WCHAR *sizes[] = {L"10", L"200", L"30", L"4000", L"5"};
    for (int i = 0; i < 5; i++) {
        LVITEMW it = {0};
        it.mask = LVIF_TEXT | LVIF_PARAM;
        it.iItem = i;
        it.pszText = (WCHAR *)names[i];
        it.lParam = i;
        CHECK(ListView_InsertItem(list, &it) == i, "insert item");
        ListView_SetItemText(list, i, 1, (WCHAR *)sizes[i]);
        ListView_SetItemText(list, i, 2, i == 3 ? LPSTR_TEXTCALLBACKW : L"File");
    }
    WCHAR buf[64];
    text_of(1, 1, buf, 64);
    CHECK(wcscmp(buf, L"200") == 0, "sub-item text");
    text_of(3, 2, buf, 64);
    CHECK(wcscmp(buf, L"Late") == 0 && dispinfo_asked > 0, "callback text");
    int columns = Header_GetItemCount(ListView_GetHeader(list));
    printf("views.exe: report view: %d items, %d columns, callback text '%ls'\n", ListView_GetItemCount(list), columns,
           buf);

    /* Sorting. */
    CHECK(ListView_SortItems(list, by_param_down, 0), "sort by lParam");
    text_of(0, 0, buf, 64);
    CHECK(wcscmp(buf, L"Echo") == 0, "sorted by lParam");
    CHECK(ListView_SortItemsEx(list, by_text, 0), "sort by text");
    text_of(0, 0, buf, 64);
    WCHAR last[64];
    text_of(4, 0, last, 64);
    CHECK(wcscmp(buf, L"Alpha") == 0 && wcscmp(last, L"Echo") == 0, "sorted by text");
    printf("views.exe: sorted by lParam and by text through the callback\n");

    /* Selection by mouse, keyboard and typing. */
    RECT r = {0};
    r.left = LVIR_LABEL;
    CHECK(SendMessageW(list, LVM_GETITEMRECT, 2, (LPARAM)&r), "item rect");
    SetFocus(list);
    click(list, r.left + 5, (r.top + r.bottom) / 2);
    int first = ListView_GetNextItem(list, -1, LVNI_SELECTED);
    CHECK(first == 2 && clicked == 2 && last_changed == 2, "click selects");
    key(list, VK_DOWN);
    int second = ListView_GetNextItem(list, -1, LVNI_SELECTED);
    CHECK(ListView_GetSelectedCount(list) == 1, "one selected");
    key(list, VK_END);
    int third = ListView_GetNextItem(list, -1, LVNI_FOCUSED);
    SendMessageW(list, WM_CHAR, 'd', 0);
    int typed = ListView_GetNextItem(list, -1, LVNI_SELECTED);
    text_of(typed, 0, buf, 64);
    key(list, VK_RETURN);
    CHECK(activated == 1, "Enter activates");
    printf("views.exe: mouse and keyboard selection: %d, then %d, then %d, then '%ls' typed\n", first, second, third,
           buf);

    /* Hit tests, column clicks and check boxes. */
    LVHITTESTINFO hit = {0};
    hit.pt.x = 240 + 10;
    hit.pt.y = (r.top + r.bottom) / 2;
    ListView_SubItemHitTest(list, &hit);
    CHECK(hit.iItem == 2, "sub-item hit row");
    HWND header = ListView_GetHeader(list);
    RECT hr;
    CHECK(Header_GetItemRect(header, 1, &hr), "header rect");
    click(header, (hr.left + hr.right) / 2, (hr.top + hr.bottom) / 2);
    ListView_SetExtendedListViewStyle(list, LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT);
    CHECK(!ListView_GetCheckState(list, typed), "unchecked");
    key(list, VK_SPACE);
    int checked = ListView_GetCheckState(list, typed);
    printf("views.exe: column click %d, sub-item hit %d, check box %s\n", column_clicked, hit.iSubItem,
           checked ? "toggled" : "unchanged");

    /* Deletion. */
    CHECK(ListView_DeleteItem(list, 0), "delete item");
    CHECK(ListView_GetItemCount(list) == 4 && deleted == 1, "one deleted");
    ListView_DeleteAllItems(list);
    printf("views.exe: deleted 1 item then all, %d deletions told\n", deleted);

    /* Owner data. */
    data = CreateWindowExW(0, WC_LISTVIEWW, NULL, WS_CHILD | WS_VISIBLE | LVS_REPORT | LVS_OWNERDATA, 10, 220, 400,
                           100, h, (HMENU)ID_DATA, inst, NULL);
    LVCOLUMNW col = {0};
    col.mask = LVCF_TEXT | LVCF_WIDTH;
    col.pszText = L"Row";
    col.cx = 150;
    ListView_InsertColumn(data, 0, &col);
    ListView_SetItemCountEx(data, 1000, 0);
    ListView_EnsureVisible(data, 500, FALSE);
    int top = ListView_GetTopIndex(data);
    WCHAR row[64];
    ListView_GetItemText(data, 500, 0, row, 64);
    CHECK(top > 0 && top <= 500 && 500 < top + ListView_GetCountPerPage(data), "ensure visible");
    ListView_SetItemState(data, 700, LVIS_SELECTED, LVIS_SELECTED);
    CHECK(ListView_GetSelectedCount(data) == 1 && ListView_GetNextItem(data, -1, LVNI_SELECTED) == 700,
          "owner data selection");
    printf("views.exe: owner data: %d items, item 500 visible, '%ls'\n", ListView_GetItemCount(data), row);
}

static void tree_view(HINSTANCE inst, HWND h)
{
    tree = CreateWindowExW(0, WC_TREEVIEWW, NULL,
                           WS_CHILD | WS_VISIBLE | TVS_HASBUTTONS | TVS_HASLINES | TVS_LINESATROOT |
                               TVS_SHOWSELALWAYS,
                           420, 10, 200, 300, h, (HMENU)ID_TREE, inst, NULL);
    CHECK(tree != NULL, "tree view");
    HTREEITEM fruit = add(TVI_ROOT, TVI_LAST, L"Fruit", 1);
    HTREEITEM cherry = add(fruit, TVI_SORT, L"Cherry", 30);
    HTREEITEM apple = add(fruit, TVI_SORT, L"Apple", 10);
    HTREEITEM banana = add(fruit, TVI_SORT, L"Banana", 20);
    TVINSERTSTRUCTW is = {0};
    is.hParent = TVI_ROOT;
    is.hInsertAfter = TVI_LAST;
    is.item.mask = TVIF_TEXT | TVIF_CHILDREN;
    is.item.pszText = L"Vegetables";
    is.item.cChildren = I_CHILDRENCALLBACK;
    HTREEITEM veg = (HTREEITEM)SendMessageW(tree, TVM_INSERTITEMW, 0, (LPARAM)&is);
    add(veg, TVI_LAST, L"Leek", 40);
    add(veg, TVI_LAST, L"Kale", 50);
    int count = TreeView_GetCount(tree);
    CHECK(TreeView_GetChild(tree, fruit) == apple && TreeView_GetNextSibling(tree, apple) == banana &&
              TreeView_GetNextSibling(tree, banana) == cherry,
          "sorted insertion");
    CHECK(TreeView_Expand(tree, fruit, TVE_EXPAND), "expand");
    CHECK(TreeView_Expand(tree, fruit, TVE_COLLAPSE), "collapse");
    CHECK(TreeView_Expand(tree, fruit, TVE_EXPAND), "expand again");
    CHECK(expanding == 1 && expanded == 1, "TVM_EXPAND notifies once");
    printf("views.exe: tree: %d items, sorted insertion, expansion notified once\n", count);

    /* Selection by keyboard and mouse. */
    SetFocus(tree);
    TreeView_SelectItem(tree, fruit);
    CHECK(sel_action == TVC_UNKNOWN && sel_new == fruit, "select by message");
    key(tree, VK_RIGHT);
    CHECK(TreeView_GetSelection(tree) == apple && sel_action == TVC_BYKEYBOARD, "right goes to the child");
    key(tree, VK_DOWN);
    CHECK(TreeView_GetSelection(tree) == banana, "down");
    RECT r;
    memcpy(&r, &cherry, sizeof cherry);
    CHECK(SendMessageW(tree, TVM_GETITEMRECT, TRUE, (LPARAM)&r), "item rect");
    click(tree, r.left + 4, (r.top + r.bottom) / 2);
    CHECK(TreeView_GetSelection(tree) == cherry && sel_action == TVC_BYMOUSE, "click selects");
    TVHITTESTINFO hit = {0};
    hit.pt.x = r.left + 4;
    hit.pt.y = (r.top + r.bottom) / 2;
    CHECK(TreeView_HitTest(tree, &hit) == cherry && (hit.flags & TVHT_ONITEMLABEL), "hit test");
    /* A click on Fruit's button collapses it, which selects Fruit. */
    memcpy(&r, &fruit, sizeof fruit);
    SendMessageW(tree, TVM_GETITEMRECT, TRUE, (LPARAM)&r);
    click(tree, r.left - 10, (r.top + r.bottom) / 2);
    int collapsed = !(TreeView_GetItemState(tree, fruit, TVIS_EXPANDED) & TVIS_EXPANDED);
    CHECK(collapsed && TreeView_GetSelection(tree) == fruit, "collapse selects the parent");
    WCHAR buf[32];
    tree_text(TreeView_GetSelection(tree), buf, 32);
    printf("views.exe: tree selection by keys and mouse, collapse selected '%ls'\n", buf);

    /* Sorting by callback and deletion. */
    TVSORTCB sort = {fruit, tree_down, 0};
    CHECK(TreeView_SortChildrenCB(tree, &sort, FALSE), "sort children");
    tree_text(TreeView_GetChild(tree, fruit), buf, 32);
    CHECK(wcscmp(buf, L"Cherry") == 0, "sorted by callback");
    CHECK(TreeView_DeleteItem(tree, fruit), "delete");
    CHECK(TreeView_GetCount(tree) == 3 && TreeView_GetRoot(tree) == veg, "deleted");
    printf("views.exe: tree sorted by callback ('%ls' first), %d deletions told\n", buf, tree_deleted);
}

static void tab_control(HINSTANCE inst, HWND h)
{
    tab = CreateWindowExW(0, WC_TABCONTROLW, NULL, WS_CHILD | WS_VISIBLE, 10, 330, 400, 100, h, (HMENU)ID_TAB,
                          inst, NULL);
    const WCHAR *names[] = {L"General", L"Details", L"Security"};
    for (int i = 0; i < 3; i++) {
        TCITEMW it = {0};
        it.mask = TCIF_TEXT;
        it.pszText = (WCHAR *)names[i];
        TabCtrl_InsertItem(tab, i, &it);
    }
    CHECK(TabCtrl_GetItemCount(tab) == 3 && TabCtrl_GetCurSel(tab) == 0, "tabs");
    RECT r;
    CHECK(TabCtrl_GetItemRect(tab, 1, &r), "tab rect");
    veto_tab = 1;
    click(tab, (r.left + r.right) / 2, (r.top + r.bottom) / 2);
    CHECK(TabCtrl_GetCurSel(tab) == 0 && tab_changing == 1 && tab_changed == 0, "vetoed");
    veto_tab = 0;
    click(tab, (r.left + r.right) / 2, (r.top + r.bottom) / 2);
    RECT page = {0, 0, 400, 100};
    TabCtrl_AdjustRect(tab, FALSE, &page);
    CHECK(page.top >= r.bottom && page.bottom < 100, "adjust rect");
    printf("views.exe: tab %d picked by mouse after a veto\n", TabCtrl_GetCurSel(tab));
}

int WINAPI WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show)
{
    (void)prev;
    (void)cmd;
    (void)show;
    INITCOMMONCONTROLSEX icc = {sizeof icc, ICC_LISTVIEW_CLASSES | ICC_TREEVIEW_CLASSES | ICC_TAB_CLASSES};
    CHECK(InitCommonControlsEx(&icc), "InitCommonControlsEx");
    WNDCLASSW wc = {0};
    wc.lpfnWndProc = proc;
    wc.hInstance = inst;
    wc.lpszClassName = L"ViewsTest";
    RegisterClassW(&wc);
    HWND h = CreateWindowExW(0, L"ViewsTest", L"Elenchi e alberi", WS_OVERLAPPEDWINDOW, 10, 10, 660, 480, NULL,
                             NULL, inst, NULL);
    CHECK(h != NULL, "CreateWindow");
    ShowWindow(h, SW_SHOW);
    list_view(inst, h);
    tree_view(inst, h);
    tab_control(inst, h);
    DestroyWindow(h);
    if (failures == 0)
        printf("views.exe: All list and tree checks passed\n");
    fflush(stdout);
    return failures ? 1 : 63;
}
