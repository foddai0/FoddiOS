/* A self-extracting installer, as installers made with common Windows
 * tools work: the program reads a cabinet appended to its own file
 * (tools/winpack.py), unpacks it with cabinet.dll (FDI) into
 * C:\Program Files\Foddi Notes, copies itself there as the uninstaller,
 * writes the registry's Uninstall key and puts a shortcut in the Start
 * menu. Run as "uninstall.exe /uninstall" it removes all of that again.
 * Messages go to the console: the boot test reads them. */
#include <windows.h>
#include <fcntl.h>
#include <fdi.h>
#include <shlobj.h>
#include <shobjidl.h>
#include <stdio.h>
#include <wchar.h>

#define APP L"Foddi Notes"
#define KEY L"Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\FoddiNotes"

static wchar_t dir[MAX_PATH];
static int extracted;

static void fail(const char *what) {
    printf("setup.exe: FAILED: %s (error %lu)\n", what, GetLastError());
    fflush(stdout);
    ExitProcess(1);
}

/* ---- FDI callbacks: memory and files through Win32 ---------------------- */

static void *DIAMONDAPI fdi_alloc(ULONG cb) { return HeapAlloc(GetProcessHeap(), 0, cb); }
static void DIAMONDAPI fdi_free(void *p) { HeapFree(GetProcessHeap(), 0, p); }

static INT_PTR DIAMONDAPI fdi_open(char *name, int oflag, int pmode) {
    (void)pmode;
    BOOL write = (oflag & (_O_WRONLY | _O_RDWR | _O_CREAT)) != 0;
    wchar_t wide[MAX_PATH];
    MultiByteToWideChar(CP_UTF8, 0, name, -1, wide, MAX_PATH);
    HANDLE h = CreateFileW(wide, write ? GENERIC_WRITE : GENERIC_READ, FILE_SHARE_READ, NULL,
                           write ? CREATE_ALWAYS : OPEN_EXISTING, 0, NULL);
    return h == INVALID_HANDLE_VALUE ? -1 : (INT_PTR)h;
}

static UINT DIAMONDAPI fdi_read(INT_PTR hf, void *pv, UINT cb) {
    DWORD got = 0;
    return ReadFile((HANDLE)hf, pv, cb, &got, NULL) ? got : (UINT)-1;
}

static UINT DIAMONDAPI fdi_write(INT_PTR hf, void *pv, UINT cb) {
    DWORD put = 0;
    return WriteFile((HANDLE)hf, pv, cb, &put, NULL) ? put : (UINT)-1;
}

static int DIAMONDAPI fdi_close(INT_PTR hf) { return CloseHandle((HANDLE)hf) ? 0 : -1; }

static long DIAMONDAPI fdi_seek(INT_PTR hf, long dist, int type) {
    return (long)SetFilePointer((HANDLE)hf, dist, NULL, type);
}

/* Makes the folders of `path` (everything before its last backslash). */
static void make_parents(wchar_t *path) {
    for (wchar_t *p = path + 3; *p; p++) {
        if (*p == L'\\') {
            *p = 0;
            CreateDirectoryW(path, NULL);
            *p = L'\\';
        }
    }
}

static INT_PTR DIAMONDAPI notify(FDINOTIFICATIONTYPE type, PFDINOTIFICATION n) {
    if (type == fdintCOPY_FILE) {
        wchar_t name[MAX_PATH], target[MAX_PATH];
        MultiByteToWideChar(CP_UTF8, 0, n->psz1, -1, name, MAX_PATH);
        swprintf(target, MAX_PATH, L"%ls\\%ls", dir, name);
        make_parents(target);
        HANDLE h = CreateFileW(target, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
        return h == INVALID_HANDLE_VALUE ? -1 : (INT_PTR)h;
    }
    if (type == fdintCLOSE_FILE_INFO) {
        CloseHandle((HANDLE)n->hf);
        extracted++;
        return TRUE;
    }
    return 0;
}

/* ---- Installing ------------------------------------------------------------ */

/* Copies the cabinet at the end of this program's file to `cab`. */
static void take_payload(const wchar_t *self, const wchar_t *cab) {
    HANDLE f = CreateFileW(self, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    if (f == INVALID_HANDLE_VALUE)
        fail("cannot read its own file");
    LARGE_INTEGER size;
    GetFileSizeEx(f, &size);
    unsigned char trailer[16];
    DWORD got = 0;
    SetFilePointer(f, (LONG)(size.QuadPart - 16), NULL, FILE_BEGIN);
    if (!ReadFile(f, trailer, 16, &got, NULL) || got != 16 || memcmp(trailer, "FODSETUP", 8))
        fail("no payload in its file");
    DWORD at, len;
    memcpy(&at, trailer + 8, 4);
    memcpy(&len, trailer + 12, 4);
    char *buf = HeapAlloc(GetProcessHeap(), 0, len);
    SetFilePointer(f, (LONG)at, NULL, FILE_BEGIN);
    if (!buf || !ReadFile(f, buf, len, &got, NULL) || got != len)
        fail("short payload");
    CloseHandle(f);
    HANDLE out = CreateFileW(cab, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    if (out == INVALID_HANDLE_VALUE || !WriteFile(out, buf, len, &got, NULL))
        fail("cannot write the cabinet");
    CloseHandle(out);
    HeapFree(GetProcessHeap(), 0, buf);
    printf("setup.exe: payload of %lu bytes at offset %lu\n", len, at);
}

static void set_string(HKEY k, const wchar_t *name, const wchar_t *value) {
    RegSetValueExW(k, name, 0, REG_SZ, (const BYTE *)value,
                   (DWORD)((wcslen(value) + 1) * sizeof(wchar_t)));
}

static void shortcut_path(wchar_t *out) {
    wchar_t programs[MAX_PATH];
    if (SHGetFolderPathW(NULL, CSIDL_COMMON_PROGRAMS, NULL, 0, programs) != S_OK)
        fail("no Start menu folder");
    swprintf(out, MAX_PATH, L"%ls\\" APP L".lnk", programs);
}

static int install(const wchar_t *self) {
    wchar_t cab[MAX_PATH], program_files[MAX_PATH];
    if (SHGetFolderPathW(NULL, CSIDL_PROGRAM_FILES, NULL, 0, program_files) != S_OK)
        fail("no Program Files folder");
    swprintf(dir, MAX_PATH, L"%ls\\" APP, program_files);
    CreateDirectoryW(program_files, NULL);
    CreateDirectoryW(dir, NULL);
    /* The cabinet is unpacked from the install folder (not %TEMP%, which
     * would leave a user profile folder on the test disks). */
    swprintf(cab, MAX_PATH, L"%ls\\fnsetup.cab", dir);
    take_payload(self, cab);

    ERF erf = {0};
    HFDI fdi = FDICreate(fdi_alloc, fdi_free, fdi_open, fdi_read, fdi_write, fdi_close, fdi_seek,
                         cpuUNKNOWN, &erf);
    if (!fdi)
        fail("FDICreate");
    char cab_utf8[MAX_PATH], name[MAX_PATH], path[MAX_PATH];
    WideCharToMultiByte(CP_UTF8, 0, cab, -1, cab_utf8, MAX_PATH, NULL, NULL);
    INT_PTR hf = fdi_open(cab_utf8, _O_RDONLY | _O_BINARY, 0);
    FDICABINETINFO info;
    if (hf == -1 || !FDIIsCabinet(fdi, hf, &info))
        fail("not a cabinet");
    fdi_close(hf);
    printf("setup.exe: cabinet of %ld bytes, %u folder(s), %u file(s)\n", info.cbCabinet,
           info.cFolders, info.cFiles);
    char *slash = strrchr(cab_utf8, '\\');
    strcpy(name, slash + 1);
    slash[1] = 0;
    strcpy(path, cab_utf8);
    if (!FDICopy(fdi, name, path, 0, notify, NULL, NULL))
        fail("FDICopy");
    FDIDestroy(fdi);
    DeleteFileW(cab);
    printf("setup.exe: extracted %d file(s) to %ls\n", extracted, dir);

    wchar_t uninstaller[MAX_PATH], command[MAX_PATH + 16], icon[MAX_PATH];
    swprintf(uninstaller, MAX_PATH, L"%ls\\uninstall.exe", dir);
    if (!CopyFileW(self, uninstaller, FALSE))
        fail("cannot copy the uninstaller");
    swprintf(command, MAX_PATH + 16, L"\"%ls\" /uninstall", uninstaller);
    swprintf(icon, MAX_PATH, L"%ls\\fnotes.exe", dir);

    HKEY k;
    if (RegCreateKeyExW(HKEY_LOCAL_MACHINE, KEY, 0, NULL, 0, KEY_WRITE, NULL, &k, NULL))
        fail("cannot write the Uninstall key");
    set_string(k, L"DisplayName", APP);
    set_string(k, L"DisplayVersion", L"1.0");
    set_string(k, L"Publisher", L"FoddiOS test fixtures");
    set_string(k, L"InstallLocation", dir);
    set_string(k, L"UninstallString", command);
    set_string(k, L"DisplayIcon", icon);
    DWORD size_kb = 64, one = 1;
    RegSetValueExW(k, L"EstimatedSize", 0, REG_DWORD, (const BYTE *)&size_kb, 4);
    RegSetValueExW(k, L"NoModify", 0, REG_DWORD, (const BYTE *)&one, 4);
    RegCloseKey(k);
    printf("setup.exe: Uninstall key written\n");

    wchar_t link[MAX_PATH];
    shortcut_path(link);
    IShellLinkW *sl;
    IPersistFile *pf;
    CoInitialize(NULL);
    if (CoCreateInstance(&CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER, &IID_IShellLinkW,
                         (void **)&sl) != S_OK)
        fail("no ShellLink");
    sl->lpVtbl->SetPath(sl, icon);
    sl->lpVtbl->SetWorkingDirectory(sl, dir);
    sl->lpVtbl->SetDescription(sl, L"Foddi Notes, a test program");
    if (sl->lpVtbl->QueryInterface(sl, &IID_IPersistFile, (void **)&pf) != S_OK ||
        pf->lpVtbl->Save(pf, link, TRUE) != S_OK)
        fail("cannot save the shortcut");
    pf->lpVtbl->Release(pf);
    sl->lpVtbl->Release(sl);
    printf("setup.exe: shortcut %ls\n", link);
    printf("setup.exe: Foddi Notes 1.0 installed\n");
    return 0;
}

/* ---- Uninstalling ---------------------------------------------------------- */

/* Deletes folder `path` and everything in it. */
static int remove_tree(const wchar_t *path) {
    wchar_t pattern[MAX_PATH], child[MAX_PATH];
    int n = 0;
    swprintf(pattern, MAX_PATH, L"%ls\\*", path);
    WIN32_FIND_DATAW fd;
    HANDLE h = FindFirstFileW(pattern, &fd);
    if (h != INVALID_HANDLE_VALUE) {
        do {
            if (!wcscmp(fd.cFileName, L".") || !wcscmp(fd.cFileName, L".."))
                continue;
            swprintf(child, MAX_PATH, L"%ls\\%ls", path, fd.cFileName);
            if (fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY)
                n += remove_tree(child);
            else if (DeleteFileW(child))
                n++;
        } while (FindNextFileW(h, &fd));
        FindClose(h);
    }
    RemoveDirectoryW(path);
    return n;
}

static int uninstall(const wchar_t *self) {
    wcscpy(dir, self);
    *wcsrchr(dir, L'\\') = 0;
    int n = remove_tree(dir);
    printf("uninstall.exe: removed %d file(s) and %ls\n", n, dir);
    RegDeleteTreeW(HKEY_LOCAL_MACHINE, KEY);
    RegDeleteKeyW(HKEY_LOCAL_MACHINE, KEY);
    wchar_t link[MAX_PATH];
    shortcut_path(link);
    DeleteFileW(link);
    printf("uninstall.exe: Foddi Notes removed\n");
    return 0;
}

int main(void) {
    wchar_t self[MAX_PATH];
    GetModuleFileNameW(NULL, self, MAX_PATH);
    int r = wcsstr(GetCommandLineW(), L"/uninstall") ? uninstall(self) : install(self);
    fflush(stdout);
    return r;
}
