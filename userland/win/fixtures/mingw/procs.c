/*
 * Test program for starting other programs in the FoddiOS Windows
 * subsystem: CreateProcess, waits on process handles, exit codes, command
 * lines and anonymous pipes as standard handles. The program starts copies
 * of itself: run with the arguments "child N" it doubles N and returns it
 * as its exit code; run with "upper" it copies its standard input to its
 * standard output in capital letters.
 * Built by MinGW-w64 GCC; runs unmodified on Windows. The boot test checks
 * its output and its exit code (35).
 */
#include <ctype.h>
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

static int upper(void) {
    char line[128];
    while (fgets(line, sizeof line, stdin)) {
        for (char *c = line; *c; c++) *c = (char)toupper((unsigned char)*c);
        printf("%s", line);
    }
    DWORD n = 0;
    WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), "via WriteFile\n", 14, &n, NULL);
    return 3;
}

/* Runs "procs.exe upper" with pipes as standard input and output. */
static void pipes(void) {
    /* In one process first: what is written can be peeked at and read. */
    HANDLE r, w;
    check(CreatePipe(&r, &w, NULL, 0), "CreatePipe");
    DWORD n = 0, avail = 0;
    char buf[256];
    check(WriteFile(w, "12345", 5, &n, NULL) && n == 5, "WriteFile to a pipe");
    check(PeekNamedPipe(r, NULL, 0, NULL, &avail, NULL) && avail == 5, "PeekNamedPipe");
    check(ReadFile(r, buf, sizeof buf, &n, NULL) && n == 5 && memcmp(buf, "12345", 5) == 0,
          "ReadFile from a pipe");
    CloseHandle(w);
    check(!ReadFile(r, buf, sizeof buf, &n, NULL) && GetLastError() == ERROR_BROKEN_PIPE,
          "end of a pipe without writers");
    CloseHandle(r);

    /* Then to and from a child process. */
    SECURITY_ATTRIBUTES sa = {sizeof sa, NULL, TRUE};
    HANDLE in_r, in_w, out_r, out_w;
    check(CreatePipe(&in_r, &in_w, &sa, 0) && CreatePipe(&out_r, &out_w, &sa, 0), "two pipes");
    STARTUPINFOA si;
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdInput = in_r;
    si.hStdOutput = out_w;
    si.hStdError = out_w;
    PROCESS_INFORMATION pi;
    char line[] = "procs.exe upper";
    check(CreateProcessA(NULL, line, NULL, NULL, TRUE, 0, NULL, NULL, &si, &pi), "CreateProcess with pipes");
    CloseHandle(in_r);
    CloseHandle(out_w);
    const char *text = "hello pipe\nsecond line\n";
    check(WriteFile(in_w, text, (DWORD)strlen(text), &n, NULL) && n == strlen(text), "write to the child");
    CloseHandle(in_w);
    size_t got = 0;
    while (got < sizeof buf - 1 && ReadFile(out_r, buf + got, (DWORD)(sizeof buf - 1 - got), &n, NULL) && n > 0)
        got += n;
    buf[got] = 0;
    check(GetLastError() == ERROR_BROKEN_PIPE || got == sizeof buf - 1, "end of the child's output");
    CloseHandle(out_r);
    check(strcmp(buf, "HELLO PIPE\nSECOND LINE\nvia WriteFile\n") == 0, "the child's output");
    for (char *c = buf; *c; c++)
        if (*c == '\n') *c = '|';
    printf("pipe from the child: %s\n", buf);
    DWORD code = 0;
    check(WaitForSingleObject(pi.hProcess, 30000) == WAIT_OBJECT_0 && GetExitCodeProcess(pi.hProcess, &code) &&
              code == 3,
          "the child's exit code");
    CloseHandle(pi.hProcess);
    CloseHandle(pi.hThread);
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
    if (argc > 1 && strcmp(argv[1], "upper") == 0) return upper();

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

    /* 4. TerminateProcess on a child that would sleep for 100 s. */
    p = start(1, 100000, NULL);
    check(WaitForSingleObject(p, 50) == WAIT_TIMEOUT, "sleeping child");
    check(TerminateProcess(p, 99), "TerminateProcess");
    check(WaitForSingleObject(p, 30000) == WAIT_OBJECT_0 && GetExitCodeProcess(p, &code) && code == 99,
          "terminated child's exit code");
    printf("terminated child returned %lu\n", code);
    CloseHandle(p);

    /* 5. Pipes. */
    pipes();

    puts(ok ? "All process checks passed" : "FAILED");
    return ok ? 35 : 1;
}
