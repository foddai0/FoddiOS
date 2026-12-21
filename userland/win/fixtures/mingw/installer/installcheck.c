/* The boot test of installers: runs the test installer (fnsetup.exe, made
 * by tools/winpack.py from setup.c and a cabinet), checks what it left
 * where Windows programs look for it (Program Files, the registry's
 * Uninstall keys, the Start menu), runs the installed program, then runs
 * the uninstaller the registry names and checks that everything is gone. */
#include <windows.h>
#include <shlobj.h>
#include <shobjidl.h>
#include <stdio.h>
#include <wchar.h>

#define KEY L"Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall"

static int failures;

static void check(int ok, const char *what) {
    if (!ok) {
        printf("installcheck.exe: FAILED: %s\n", what);
        failures++;
    }
}

/* Runs `command` and returns its exit code (-1 if it did not start). */
static long run(wchar_t *command) {
    STARTUPINFOW si = {sizeof si};
    PROCESS_INFORMATION pi;
    if (!CreateProcessW(NULL, command, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi))
        return -1;
    WaitForSingleObject(pi.hProcess, INFINITE);
    DWORD code = 0;
    GetExitCodeProcess(pi.hProcess, &code);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    return (long)code;
}

static int get_string(HKEY k, const wchar_t *name, wchar_t *out) {
    DWORD size = MAX_PATH * sizeof(wchar_t), type = 0;
    return RegQueryValueExW(k, name, NULL, &type, (BYTE *)out, &size) == 0 && type == REG_SZ;
}

/* The programs the Uninstall keys list, as Settings shows them. */
static int list_programs(void) {
    HKEY k;
    int n = 0;
    if (RegOpenKeyExW(HKEY_LOCAL_MACHINE, KEY, 0, KEY_READ, &k))
        return 0;
    wchar_t sub[256];
    for (DWORD i = 0;; i++) {
        DWORD len = 256;
        if (RegEnumKeyExW(k, i, sub, &len, NULL, NULL, NULL, NULL))
            break;
        HKEY app;
        wchar_t name[MAX_PATH];
        if (!RegOpenKeyExW(k, sub, 0, KEY_READ, &app)) {
            if (get_string(app, L"DisplayName", name)) {
                printf("installcheck.exe: installed program '%ls' (%ls)\n", name, sub);
                n++;
            }
            RegCloseKey(app);
        }
    }
    RegCloseKey(k);
    return n;
}

int main(void) {
    wchar_t setup[] = L"Z:\\boot\\fnsetup.exe";
    /* Folders the installer makes that were not there before are removed
     * at the end (when empty), so the other tests see the disk as it was. */
    int had_program_files = GetFileAttributesW(L"C:\\Program Files") != INVALID_FILE_ATTRIBUTES;
    int had_program_data = GetFileAttributesW(L"C:\\ProgramData") != INVALID_FILE_ATTRIBUTES;
    long code = run(setup);
    printf("installcheck.exe: the installer returned %ld\n", code);
    check(code == 0, "installer");

    HKEY k;
    wchar_t location[MAX_PATH] = L"", uninstall[MAX_PATH] = L"", name[MAX_PATH] = L"";
    check(!RegOpenKeyExW(HKEY_LOCAL_MACHINE, KEY L"\\FoddiNotes", 0, KEY_READ, &k), "Uninstall key");
    get_string(k, L"DisplayName", name);
    get_string(k, L"InstallLocation", location);
    get_string(k, L"UninstallString", uninstall);
    RegCloseKey(k);
    printf("installcheck.exe: '%ls' in %ls\n", name, location);
    check(list_programs() >= 1, "listed in the Uninstall keys");

    wchar_t programs[MAX_PATH], link[MAX_PATH], target[MAX_PATH] = L"";
    SHGetFolderPathW(NULL, CSIDL_COMMON_PROGRAMS, NULL, 0, programs);
    swprintf(link, MAX_PATH, L"%ls\\Foddi Notes.lnk", programs);
    CoInitialize(NULL);
    IShellLinkW *sl;
    IPersistFile *pf;
    if (CoCreateInstance(&CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER, &IID_IShellLinkW,
                         (void **)&sl) == S_OK) {
        if (sl->lpVtbl->QueryInterface(sl, &IID_IPersistFile, (void **)&pf) == S_OK) {
            if (pf->lpVtbl->Load(pf, link, STGM_READ) == S_OK)
                sl->lpVtbl->GetPath(sl, target, MAX_PATH, NULL, 0);
            pf->lpVtbl->Release(pf);
        }
        sl->lpVtbl->Release(sl);
    }
    printf("installcheck.exe: Start menu shortcut to %ls\n", target);
    check(target[0] != 0, "Start menu shortcut");

    wchar_t program[MAX_PATH + 2];
    swprintf(program, MAX_PATH + 2, L"\"%ls\"", target);
    code = run(program);
    printf("installcheck.exe: the installed program returned %ld\n", code);
    check(code == 7, "installed program");

    code = run(uninstall);
    printf("installcheck.exe: the uninstaller returned %ld\n", code);
    check(code == 0, "uninstaller");
    check(GetFileAttributesW(location) == INVALID_FILE_ATTRIBUTES, "folder removed");
    check(GetFileAttributesW(link) == INVALID_FILE_ATTRIBUTES, "shortcut removed");
    check(RegOpenKeyExW(HKEY_LOCAL_MACHINE, KEY L"\\FoddiNotes", 0, KEY_READ, &k) != 0,
          "Uninstall key removed");
    if (!had_program_files)
        RemoveDirectoryW(L"C:\\Program Files");
    if (!had_program_data) {
        static const wchar_t *const chain[] = {
            L"C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs",
            L"C:\\ProgramData\\Microsoft\\Windows\\Start Menu",
            L"C:\\ProgramData\\Microsoft\\Windows",
            L"C:\\ProgramData\\Microsoft",
            L"C:\\ProgramData",
        };
        for (int i = 0; i < 5; i++)
            RemoveDirectoryW(chain[i]);
    }
    check(had_program_files || GetFileAttributesW(L"C:\\Program Files") == INVALID_FILE_ATTRIBUTES,
          "Program Files left behind");
    check(had_program_data || GetFileAttributesW(L"C:\\ProgramData") == INVALID_FILE_ATTRIBUTES,
          "ProgramData left behind");
    if (!failures)
        printf("installcheck.exe: installed, run and uninstalled cleanly\n");
    /* The apps desktop test (with this file on its disk; C:\FoddiOS is
     * closed to Windows programs) uses the program in
     * the Start menu and uninstalls it from Settings. */
    if (!failures && GetFileAttributesW(L"C:\\fnotes-keep.txt") != INVALID_FILE_ATTRIBUTES) {
        code = run(setup);
        printf("installcheck.exe: installed again for the desktop test (%ld)\n", code);
    }
    fflush(stdout);
    return failures ? 1 : 72;
}
