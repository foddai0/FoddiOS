/*
 * Test program for the environment and process details in the FoddiOS
 * Windows subsystem: environment variables (kernel32 and the C runtime),
 * ExpandEnvironmentStrings, environment blocks passed to child processes,
 * a child sharing the parent's console, a child writing to an inherited
 * file, CommandLineToArgvW, temporary files, SearchPath and
 * GetStartupInfo. Run with "child", "only" or "file" it is one of the
 * child processes.
 * Built by MinGW-w64 GCC; runs unmodified on Windows. The boot test checks
 * its output and its exit code (55).
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>
#include <windows.h>
#include <shellapi.h>

static int ok = 1;
static void check(int cond, const char *what) {
    if (!cond) {
        printf("FAILED: %s (error %lu)\n", what, GetLastError());
        ok = 0;
    }
}

/* Starts a copy of this program with `args`; returns its exit code. */
static DWORD run_child(const char *args, void *env, HANDLE out) {
    char self[MAX_PATH], line[MAX_PATH + 32];
    GetModuleFileNameA(NULL, self, sizeof self);
    snprintf(line, sizeof line, "\"%s\" %s", self, args);
    STARTUPINFOA si;
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    si.lpTitle = "Envs child";
    if (out) {
        si.dwFlags = STARTF_USESTDHANDLES;
        si.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
        si.hStdOutput = out;
        si.hStdError = out;
    }
    PROCESS_INFORMATION pi;
    if (!CreateProcessA(NULL, line, NULL, NULL, TRUE, 0, env, NULL, &si, &pi)) {
        printf("FAILED: CreateProcess %s: error %lu\n", args, GetLastError());
        ok = 0;
        return 0;
    }
    WaitForSingleObject(pi.hProcess, INFINITE);
    DWORD code = 0;
    GetExitCodeProcess(pi.hProcess, &code);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    return code;
}

/* Whether the console shows `text` on one of its lines. */
static int console_shows(const char *text) {
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    CONSOLE_SCREEN_BUFFER_INFO info;
    if (!GetConsoleScreenBufferInfo(out, &info)) return 0;
    char row[256];
    for (SHORT y = 0; y < info.dwSize.Y; y++) {
        DWORD n = 0;
        COORD at = {0, y};
        DWORD width = info.dwSize.X < 255 ? info.dwSize.X : 255;
        ReadConsoleOutputCharacterA(out, row, width, at, &n);
        row[n] = 0;
        if (strstr(row, text)) return 1;
    }
    return 0;
}

static int child_main(const char *mode) {
    char value[64];
    if (!strcmp(mode, "child")) {
        DWORD n = GetEnvironmentVariableA("FODDI_TEST", value, sizeof value);
        printf("the child sees FODDI_TEST=%s\n", n ? value : "(none)");
        STARTUPINFOA si;
        GetStartupInfoA(&si);
        int titled = si.lpTitle && !strcmp(si.lpTitle, "Envs child");
        return n && !strcmp(value, "uno") && titled ? 61 : 1;
    }
    if (!strcmp(mode, "only")) {
        DWORD n = GetEnvironmentVariableA("FODDI_ONLY", value, sizeof value);
        int none = GetEnvironmentVariableA("FODDI_TEST", NULL, 0) == 0;
        return n && !strcmp(value, "tre") && none && !getenv("FODDI_TEST") ? 62 : 1;
    }
    if (!strcmp(mode, "file")) {
        printf("written by the child\n");
        fflush(stdout);
        return 63;
    }
    return 1;
}

int main(int argc, char **argv) {
    if (argc > 1) return child_main(argv[1]);
    /* sysinfo.exe uses the user profile at the same time; the two
       programs take turns. */
    HANDLE turn = CreateMutexA(NULL, FALSE, "FoddiOSTestProfile");
    WaitForSingleObject(turn, INFINITE);
    char value[MAX_PATH];

    /* 1. The variables of a Windows session. */
    DWORD n = GetEnvironmentVariableA("OS", value, sizeof value);
    check(n == 10 && !strcmp(value, "Windows_NT"), "OS");
    check(GetEnvironmentVariableA("OS", value, 4) == 11, "size needed");
    n = GetEnvironmentVariableA("USERPROFILE", value, sizeof value);
    check(n > 3 && !strncmp(value, "C:\\Users\\", 9), "USERPROFILE");
    check(GetEnvironmentVariableA("SystemRoot", value, sizeof value) && !strcmp(value, "C:\\Windows"),
          "SystemRoot");
    printf("user profile in %s\n", getenv("USERPROFILE") ? "C:\\Users" : "(none)");

    /* 2. Setting, case, the C runtime's view, removing. */
    check(SetEnvironmentVariableA("FODDI_TEST", "uno"), "set");
    check(GetEnvironmentVariableA("foddi_test", value, sizeof value) == 3 && !strcmp(value, "uno"),
          "names ignore case");
    check(_putenv("FODDI_CRT=due") == 0, "_putenv");
    check(GetEnvironmentVariableA("FODDI_CRT", value, sizeof value) == 3 && !strcmp(value, "due"),
          "_putenv reaches the process environment");
    check(getenv("FODDI_CRT") && !strcmp(getenv("FODDI_CRT"), "due"), "getenv");
    check(SetEnvironmentVariableA("FODDI_CRT", NULL), "remove");
    SetLastError(0);
    check(GetEnvironmentVariableA("FODDI_CRT", value, sizeof value) == 0 &&
              GetLastError() == ERROR_ENVVAR_NOT_FOUND,
          "removed");

    /* 3. Expanding. */
    n = ExpandEnvironmentStringsA("%FODDI_TEST%-%NOPE%-%%", value, sizeof value);
    printf("expanded: %s\n", value);
    check(n == strlen(value) + 1 && !strcmp(value, "uno-%NOPE%-%%"), "ExpandEnvironmentStrings");

    /* 4. The environment block. */
    WCHAR *block = GetEnvironmentStringsW();
    int found = 0, count = 0;
    for (WCHAR *s = block; *s; s += wcslen(s) + 1) {
        count++;
        if (!wcscmp(s, L"FODDI_TEST=uno")) found = 1;
    }
    FreeEnvironmentStringsW(block);
    check(found && count > 20, "GetEnvironmentStrings");

    /* 5. Splitting command lines. */
    int argn = 0;
    LPWSTR *args = CommandLineToArgvW(L"prog.exe a \"b c\" d\\\\\"e\" f\\\\g \"h\"\"i\" j\\\"k", &argn);
    check(args && argn == 7, "CommandLineToArgvW count");
    if (args && argn == 7) {
        check(!wcscmp(args[0], L"prog.exe") && !wcscmp(args[1], L"a") && !wcscmp(args[2], L"b c"),
              "plain and quoted arguments");
        check(!wcscmp(args[3], L"d\\e") && !wcscmp(args[4], L"f\\\\g"), "backslashes");
        check(!wcscmp(args[5], L"h\"i") && !wcscmp(args[6], L"j\"k"), "quotes inside arguments");
        printf("argument 3 is %ls, argument 5 is %ls\n", args[3], args[5]);
    }
    LocalFree(args);

    /* 6. Temporary files. */
    char temp[MAX_PATH], name[MAX_PATH];
    n = GetTempPathA(sizeof temp, temp);
    check(n > 3 && temp[n - 1] == '\\', "GetTempPath");
    UINT unique = GetTempFileNameA(temp, "fod", 0, name);
    check(unique != 0 && GetFileAttributesA(name) != INVALID_FILE_ATTRIBUTES, "GetTempFileName");
    const char *file_part = strrchr(name, '\\');
    check(file_part && !strncmp(file_part + 1, "fod", 3) && strstr(name, ".TMP"), "temporary name");
    check(DeleteFileA(name), "temporary file removed");
    printf("temporary file %s created and removed\n", file_part ? file_part + 1 : "?");

    /* 7. Searching. */
    char *part = NULL;
    n = SearchPathA(NULL, "envs", ".exe", sizeof value, value, &part);
    check(n > 0 && part && !strcmp(part, "envs.exe"), "SearchPath");
    check(SearchPathA(NULL, "no-such-file.txt", NULL, sizeof value, value, NULL) == 0 &&
              GetLastError() == ERROR_FILE_NOT_FOUND,
          "SearchPath of a missing file");

    /* 8. Start-up information. */
    STARTUPINFOA si;
    GetStartupInfoA(&si);
    check(si.cb == sizeof si && si.lpTitle, "GetStartupInfo");

    /* 9. A child inherits the environment and shares the console. */
    DWORD code = run_child("child", NULL, NULL);
    printf("child returned %lu\n", code);
    check(code == 61, "inherited environment");
    check(console_shows("the child sees FODDI_TEST=uno"), "the child's output in the console");

    /* 10. A child with an environment block of its own. */
    code = run_child("only", "FODDI_ONLY=tre\0", NULL);
    printf("child with its own environment returned %lu\n", code);
    check(code == 62, "environment block");

    /* 11. A child writing into an inherited file. */
    CreateDirectoryA("C:\\EnvTest", NULL);
    SECURITY_ATTRIBUTES sa = {sizeof sa, NULL, TRUE};
    HANDLE f = CreateFileA("C:\\EnvTest\\child.txt", GENERIC_WRITE | GENERIC_READ, 0, &sa,
                           CREATE_ALWAYS, 0, NULL);
    check(f != INVALID_HANDLE_VALUE, "create the file");
    code = run_child("file", NULL, f);
    CloseHandle(f);
    char text[64] = {0};
    FILE *in = fopen("C:\\EnvTest\\child.txt", "r");
    if (in) {
        if (!fgets(text, sizeof text, in)) text[0] = 0;
        fclose(in);
    }
    text[strcspn(text, "\r\n")] = 0;
    printf("the child wrote: %s\n", text);
    check(code == 63 && !strcmp(text, "written by the child"), "inherited file");

    /* Leave the disk as it was: the desktop test counts its folders. */
    check(DeleteFileA("C:\\EnvTest\\child.txt") && RemoveDirectoryA("C:\\EnvTest"), "clean up");
    for (size_t len = strlen(temp); len > 3; len = strlen(temp)) {
        temp[len - 1] = 0; /* the final backslash, then each name */
        char *cut = strrchr(temp, '\\');
        if (!RemoveDirectoryA(temp) || !cut)
            break;
        cut[1] = 0;
    }

    ReleaseMutex(turn);
    printf(ok ? "All environment checks passed\n" : "FAILED\n");
    return ok ? 55 : 1;
}
