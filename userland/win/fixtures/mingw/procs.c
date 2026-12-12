/*
 * Test program for starting other programs in the FoddiOS Windows
 * subsystem: CreateProcess, waits on process handles, exit codes and
 * command lines. The program starts copies of itself: run with the
 * arguments "child N" it doubles N and returns it as its exit code.
 * Built by MinGW-w64 GCC; runs unmodified on Windows. The boot test checks
 * its output and its exit code (35).
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>

static int ok = 1;
static void check(int cond, const char *what) {
    if (!cond) {
        printf("FAILED: %s\n", what);
        ok = 0;
    }
}

static int child(int argc, char **argv) {
    char cwd[MAX_PATH];
    GetCurrentDirectoryA(sizeof cwd, cwd);
    printf("child %s started in %s with command line: %s\n", argv[2], cwd, GetCommandLineA());
    if (argc > 3) Sleep(atoi(argv[3]));
    return atoi(argv[2]) * 2;
}

/* Starts "procs.exe child n [sleep]"; returns the process handle. */
static HANDLE start(int n, int sleep_ms, const char *dir) {
    char line[64];
    snprintf(line, sizeof line, "procs.exe child %d %d", n, sleep_ms);
    STARTUPINFOA si;
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    PROCESS_INFORMATION pi;
    if (!CreateProcessA(NULL, line, NULL, NULL, FALSE, 0, NULL, dir, &si, &pi)) {
        printf("CreateProcess failed: error %lu\n", GetLastError());
        return NULL;
    }
    check(pi.dwProcessId != 0 && pi.dwProcessId != GetCurrentProcessId(), "process id");
    check(GetProcessId(pi.hProcess) == pi.dwProcessId, "GetProcessId");
    CloseHandle(pi.hThread);
    return pi.hProcess;
}

int main(int argc, char **argv) {
    if (argc > 2 && strcmp(argv[1], "child") == 0) return child(argc, argv);

    /* 1. One child: wait for it and read its exit code. */
    HANDLE p = start(21, 0, "C:\\");
    check(p != NULL, "CreateProcess");
    DWORD code = 0;
    check(WaitForSingleObject(p, 30000) == WAIT_OBJECT_0, "wait for the child");
    check(GetExitCodeProcess(p, &code) && code == 42, "child exit code");
    printf("child returned %lu\n", code);
    CloseHandle(p);

    /* 2. Two children at once; one still runs while the other ended. */
    HANDLE both[2] = {start(5, 0, NULL), start(8, 300, NULL)};
    check(both[0] && both[1], "two children");
    check(WaitForSingleObject(both[0], 30000) == WAIT_OBJECT_0, "first child");
    check(GetExitCodeProcess(both[1], &code) && code == STILL_ACTIVE, "second child still runs");
    check(WaitForMultipleObjects(2, both, TRUE, 30000) == WAIT_OBJECT_0, "both children");
    DWORD a = 0, b = 0;
    GetExitCodeProcess(both[0], &a);
    GetExitCodeProcess(both[1], &b);
    printf("children returned %lu and %lu\n", a, b);
    check(a == 10 && b == 16, "exit codes of both");
    CloseHandle(both[0]);
    CloseHandle(both[1]);

    /* 3. A program that does not exist. */
    STARTUPINFOA si;
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    PROCESS_INFORMATION pi;
    char missing[] = "nonexistent.exe";
    check(!CreateProcessA(NULL, missing, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi) &&
              GetLastError() == ERROR_FILE_NOT_FOUND,
          "missing program");

    puts(ok ? "All process checks passed" : "FAILED");
    return ok ? 35 : 1;
}
