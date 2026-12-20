/*
 * Shell functions for winrun: SHGetFileInfo, SHFileOperation (copy,
 * move, rename and delete of files and folders), shell links (.lnk
 * through IShellLink and IPersistFile), ShellExecute(Ex),
 * SHBrowseForFolder with its callback, item ID lists and dropped files
 * (DragQueryFile). Runs without a display. Prints its results and exits
 * with code 67.
 */
#define COBJMACROS
#include <windows.h>
#include <shellapi.h>
#include <shlobj.h>
#include <shobjidl.h>
#include <stdio.h>
#include <string.h>

static int failures;

#define CHECK(cond, what)                              \
    do {                                               \
        if (!(cond)) {                                 \
            printf("shell.exe: FAILED: %s\n", what);   \
            failures++;                                \
        }                                              \
    } while (0)

static void write_file(const WCHAR *path, const char *text)
{
    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD n = 0;
    WriteFile(f, text, (DWORD)strlen(text), &n, NULL);
    CloseHandle(f);
}

static BOOL exists(const WCHAR *path)
{
    return GetFileAttributesW(path) != INVALID_FILE_ATTRIBUTES;
}

static void file_info(void)
{
    SHFILEINFOW fi;
    memset(&fi, 0, sizeof fi);
    CHECK(SHGetFileInfoW(L"C:\\ShellTest", 0, &fi, sizeof fi,
                         SHGFI_DISPLAYNAME | SHGFI_TYPENAME | SHGFI_ATTRIBUTES | SHGFI_ICON),
          "SHGetFileInfo of a folder");
    CHECK(wcscmp(fi.szDisplayName, L"ShellTest") == 0 && (fi.dwAttributes & SFGAO_FOLDER)
              && fi.hIcon,
          "folder name, attributes and icon");
    printf("shell.exe: folder '%ls' is a '%ls'\n", fi.szDisplayName, fi.szTypeName);
    DestroyIcon(fi.hIcon);
    SHFILEINFOA fa;
    memset(&fa, 0, sizeof fa);
    CHECK(SHGetFileInfoA("C:\\ShellTest\\src\\a.txt", 0, &fa, sizeof fa, SHGFI_TYPENAME), "type");
    printf("shell.exe: a.txt is a '%s'\n", fa.szTypeName);
    DWORD_PTR pe = SHGetFileInfoW(L"Z:\\boot\\shell.exe", 0, NULL, 0, SHGFI_EXETYPE);
    CHECK(LOWORD(pe) == 0x4550 && HIWORD(pe) != 0, "a program with windows");
    CHECK(SHGetFileInfoW(L"C:\\ShellTest\\none.txt", 0, &fi, sizeof fi, SHGFI_TYPENAME) == 0,
          "no information for a missing file");
    CHECK(SHGetFileInfoW(L"x.doc", FILE_ATTRIBUTE_NORMAL, &fi, sizeof fi,
                         SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES),
          "SHGFI_USEFILEATTRIBUTES");
}

static int op(UINT func, const WCHAR *from, const WCHAR *to, FILEOP_FLAGS flags)
{
    SHFILEOPSTRUCTW s;
    memset(&s, 0, sizeof s);
    s.wFunc = func;
    s.pFrom = from;
    s.pTo = to;
    s.fFlags = flags | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI;
    return SHFileOperationW(&s);
}

static void file_operations(void)
{
    /* A whole folder copied, then a copy of a file onto itself renamed. */
    CHECK(op(FO_COPY, L"C:\\ShellTest\\src\0", L"C:\\ShellTest\\dst\0", 0) == 0, "copy a folder");
    CHECK(exists(L"C:\\ShellTest\\dst\\sub\\b.txt") && exists(L"C:\\ShellTest\\dst\\a.txt"),
          "the copied tree");
    CHECK(op(FO_COPY, L"C:\\ShellTest\\dst\\a.txt\0", L"C:\\ShellTest\\dst\0",
             FOF_RENAMEONCOLLISION) == 0
              && exists(L"C:\\ShellTest\\dst\\a - Copy.txt"),
          "a copy beside the original");
    /* Wildcards moved into a new folder, then renamed and deleted. */
    CHECK(op(FO_MOVE, L"C:\\ShellTest\\dst\\*.txt\0", L"C:\\ShellTest\\moved\0", 0) == 0,
          "move with a wildcard");
    CHECK(exists(L"C:\\ShellTest\\moved\\a.txt") && exists(L"C:\\ShellTest\\moved\\a - Copy.txt")
              && !exists(L"C:\\ShellTest\\dst\\a.txt") && exists(L"C:\\ShellTest\\dst\\sub"),
          "files moved, folders left");
    CHECK(op(FO_RENAME, L"C:\\ShellTest\\moved\\a.txt\0", L"renamed.txt\0", 0) == 0
              && exists(L"C:\\ShellTest\\moved\\renamed.txt"),
          "rename");
    {
        /* Without FOF_NOCONFIRMATION a delete asks; with no display to ask
         * on, it is refused and nothing is removed. */
        SHFILEOPSTRUCTW ask;
        memset(&ask, 0, sizeof ask);
        ask.wFunc = FO_DELETE;
        ask.pFrom = L"C:\\ShellTest\\moved\0";
        ask.fFlags = FOF_SILENT | FOF_NOERRORUI;
        CHECK(SHFileOperationW(&ask) != 0 && ask.fAnyOperationsAborted
                  && exists(L"C:\\ShellTest\\moved\\renamed.txt"),
              "an unconfirmed delete is refused");
    }
    CHECK(op(FO_DELETE, L"C:\\ShellTest\\dst\0C:\\ShellTest\\moved\0", NULL, FOF_ALLOWUNDO) == 0
              && !exists(L"C:\\ShellTest\\dst") && !exists(L"C:\\ShellTest\\moved"),
          "delete two trees");
    CHECK(op(FO_COPY, L"C:\\ShellTest\\none\0", L"C:\\ShellTest\\x\0", 0) != 0,
          "a missing source fails");
    CHECK(op(FO_COPY, L"C:\\ShellTest\\src\0", L"C:\\ShellTest\\src\\sub\0", 0) != 0,
          "a folder into itself fails");
    printf("shell.exe: SHFileOperation copied, moved, renamed and deleted\n");
}

static void links(void)
{
    IShellLinkW *link = NULL;
    HRESULT hr = CoCreateInstance(&CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER, &IID_IShellLinkW,
                                  (void **)&link);
    CHECK(SUCCEEDED(hr) && link, "CoCreateInstance(ShellLink)");
    if (!link)
        return;
    IShellLinkW_SetPath(link, L"C:\\ShellTest\\src\\a.txt");
    IShellLinkW_SetArguments(link, L"--view");
    IShellLinkW_SetDescription(link, L"Nota di prova");
    IShellLinkW_SetWorkingDirectory(link, L"C:\\ShellTest");
    IShellLinkW_SetIconLocation(link, L"C:\\ShellTest\\src\\a.txt", 3);
    IPersistFile *file = NULL;
    CHECK(SUCCEEDED(IShellLinkW_QueryInterface(link, &IID_IPersistFile, (void **)&file)),
          "IPersistFile");
    CHECK(file && IPersistFile_IsDirty(file) == S_OK, "a new link is dirty");
    CHECK(file && SUCCEEDED(IPersistFile_Save(file, L"C:\\ShellTest\\a.lnk", TRUE)), "Save");
    if (file)
        IPersistFile_Release(file);
    IShellLinkW_Release(link);

    /* The file starts with the documented header. */
    HANDLE f = CreateFileW(L"C:\\ShellTest\\a.lnk", GENERIC_READ, FILE_SHARE_READ, NULL,
                           OPEN_EXISTING, 0, NULL);
    unsigned char head[20] = {0};
    DWORD n = 0;
    ReadFile(f, head, sizeof head, &n, NULL);
    CloseHandle(f);
    CHECK(n == 20 && head[0] == 0x4c && head[4] == 0x01 && head[5] == 0x14 && head[6] == 0x02,
          "header and class");

    /* Loaded again through the ANSI interface. */
    IShellLinkA *again = NULL;
    CoCreateInstance(&CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER, &IID_IShellLinkA,
                     (void **)&again);
    CHECK(again != NULL, "IShellLinkA");
    if (!again)
        return;
    IShellLinkA_QueryInterface(again, &IID_IPersistFile, (void **)&file);
    CHECK(file && SUCCEEDED(IPersistFile_Load(file, L"C:\\ShellTest\\a.lnk", STGM_READ)), "Load");
    char path[MAX_PATH] = "", args[64] = "", desc[64] = "", dir[MAX_PATH] = "", icon[MAX_PATH] = "";
    int index = 0;
    WIN32_FIND_DATAA fd;
    IShellLinkA_GetPath(again, path, MAX_PATH, &fd, 0);
    IShellLinkA_GetArguments(again, args, sizeof args);
    IShellLinkA_GetDescription(again, desc, sizeof desc);
    IShellLinkA_GetWorkingDirectory(again, dir, sizeof dir);
    IShellLinkA_GetIconLocation(again, icon, sizeof icon, &index);
    CHECK(strcmp(path, "C:\\ShellTest\\src\\a.txt") == 0 && strcmp(fd.cFileName, "a.txt") == 0,
          "target");
    CHECK(strcmp(args, "--view") == 0 && strcmp(desc, "Nota di prova") == 0
              && strcmp(dir, "C:\\ShellTest") == 0 && index == 3,
          "arguments, description, folder and icon");
    CHECK(IShellLinkA_Resolve(again, NULL, SLR_NO_UI) == S_OK, "Resolve");
    printf("shell.exe: shortcut a.lnk -> %s %s\n", path, args);
    if (file)
        IPersistFile_Release(file);
    IShellLinkA_Release(again);
}

static void execute(void)
{
    INT_PTR r = (INT_PTR)ShellExecuteW(NULL, L"open", L"C:\\ShellTest\\none.txt", NULL, NULL,
                                       SW_SHOWNORMAL);
    CHECK(r == SE_ERR_FNF, "a missing file");
    /* Without the desktop there is no app for documents. */
    r = (INT_PTR)ShellExecuteW(NULL, NULL, L"C:\\ShellTest\\src\\a.txt", NULL, NULL, SW_SHOW);
    CHECK(r == SE_ERR_NOASSOC, "no app without the desktop");
    WCHAR exe[MAX_PATH] = L"";
    CHECK((INT_PTR)FindExecutableW(L"Z:\\boot\\hello.exe", NULL, exe) > 32
              && wcscmp(exe, L"Z:\\boot\\hello.exe") == 0,
          "FindExecutable");
    SHELLEXECUTEINFOW sei;
    memset(&sei, 0, sizeof sei);
    sei.cbSize = sizeof sei;
    sei.fMask = SEE_MASK_NOCLOSEPROCESS;
    sei.lpFile = L"hello";
    sei.lpDirectory = L"Z:\\boot";
    sei.nShow = SW_SHOWNORMAL;
    CHECK(ShellExecuteExW(&sei) && sei.hProcess && (INT_PTR)sei.hInstApp > 32, "ShellExecuteEx");
    DWORD code = 0;
    if (sei.hProcess) {
        WaitForSingleObject(sei.hProcess, 30000);
        GetExitCodeProcess(sei.hProcess, &code);
        CloseHandle(sei.hProcess);
    }
    CHECK(code == 42, "the program ran");
    printf("shell.exe: ShellExecuteEx ran hello.exe (exit code %lu)\n", code);
}

static int CALLBACK browse_cb(HWND h, UINT msg, LPARAM lp, LPARAM data)
{
    (void)lp;
    if (msg == BFFM_INITIALIZED) {
        (*(int *)data)++;
        SendMessageW(h, BFFM_SETSELECTIONW, TRUE, (LPARAM)L"C:\\ShellTest\\src");
    }
    return 0;
}

static void browse_and_lists(void)
{
    int calls = 0;
    WCHAR name[MAX_PATH] = L"";
    BROWSEINFOW bi;
    memset(&bi, 0, sizeof bi);
    bi.pszDisplayName = name;
    bi.lpszTitle = L"Pick the folder";
    bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
    bi.lpfn = browse_cb;
    bi.lParam = (LPARAM)&calls;
    PIDLIST_ABSOLUTE pidl = SHBrowseForFolderW(&bi);
    WCHAR path[MAX_PATH] = L"";
    CHECK(pidl && calls == 1 && SHGetPathFromIDListW(pidl, path)
              && wcscmp(path, L"C:\\ShellTest\\src") == 0 && wcscmp(name, L"src") == 0,
          "SHBrowseForFolder with its callback");
    printf("shell.exe: folder browser chose %ls\n", path);
    ILFree(pidl);

    PIDLIST_ABSOLUTE parsed = NULL;
    CHECK(SUCCEEDED(SHParseDisplayName(L"C:\\ShellTest\\src\\a.txt", NULL, &parsed, 0, NULL))
              && SHGetPathFromIDListW(parsed, path) && wcscmp(path, L"C:\\ShellTest\\src\\a.txt") == 0,
          "SHParseDisplayName");
    PIDLIST_ABSOLUTE copy = ILClone(parsed);
    CHECK(copy && SHGetPathFromIDListW(copy, path), "ILClone");
    ILFree(copy);
    ILFree(parsed);

    /* A drop as Windows hands it over: DROPFILES, then the names. */
    const WCHAR names[] = L"C:\\ShellTest\\src\\a.txt\0C:\\ShellTest\\src\\sub\0";
    HGLOBAL mem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, sizeof(DROPFILES) + sizeof names);
    DROPFILES *df = (DROPFILES *)GlobalLock(mem);
    df->pFiles = sizeof(DROPFILES);
    df->pt.x = 15;
    df->pt.y = 25;
    df->fWide = TRUE;
    memcpy((char *)df + sizeof(DROPFILES), names, sizeof names);
    GlobalUnlock(mem);
    HDROP drop = (HDROP)mem;
    WCHAR got[MAX_PATH];
    POINT pt;
    CHECK(DragQueryFileW(drop, 0xFFFFFFFF, NULL, 0) == 2, "two dropped files");
    CHECK(DragQueryFileW(drop, 1, NULL, 0) == 20 && DragQueryFileW(drop, 1, got, MAX_PATH) == 20
              && wcscmp(got, L"C:\\ShellTest\\src\\sub") == 0,
          "the second name");
    char ansi[MAX_PATH];
    CHECK(DragQueryFileA(drop, 0, ansi, MAX_PATH) && strcmp(ansi, "C:\\ShellTest\\src\\a.txt") == 0,
          "the first name in ANSI");
    CHECK(DragQueryPoint(drop, &pt) && pt.x == 15 && pt.y == 25, "the drop point");
    DragFinish(drop);
    printf("shell.exe: dropped files read\n");
}

int WINAPI WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show)
{
    (void)inst;
    (void)prev;
    (void)cmd;
    (void)show;
    CoInitializeEx(NULL, COINIT_APARTMENTTHREADED);
    op(FO_DELETE, L"C:\\ShellTest\0", NULL, 0);
    CreateDirectoryW(L"C:\\ShellTest", NULL);
    CreateDirectoryW(L"C:\\ShellTest\\src", NULL);
    CreateDirectoryW(L"C:\\ShellTest\\src\\sub", NULL);
    write_file(L"C:\\ShellTest\\src\\a.txt", "alpha\r\n");
    write_file(L"C:\\ShellTest\\src\\sub\\b.txt", "beta\r\n");

    file_info();
    file_operations();
    links();
    execute();
    browse_and_lists();

    op(FO_DELETE, L"C:\\ShellTest\0", NULL, 0);
    CHECK(!exists(L"C:\\ShellTest"), "cleaned up");
    CoUninitialize();
    if (failures == 0)
        printf("shell.exe: All shell checks passed\n");
    fflush(stdout);
    return failures ? 1 : 67;
}
