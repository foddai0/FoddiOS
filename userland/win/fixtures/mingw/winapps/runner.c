/*
 * The real-programs test (ADR-0086): runs unmodified open-source programs
 * that tools/win-apps.sh built with MinGW-w64 (Lua, zlib's test programs,
 * bzip2), and Chromium's content_shell as the Chromium project builds it
 * (tools/chromium.sh, ADR-0133), through CreateProcess, the way their own test targets do, and
 * compares the files they write. The programs and their data are on the
 * test disk under C:\winapps; their output goes to winrun's log.
 */
#include <windows.h>
#include <stdio.h>
#include <string.h>

static int failures;

static void fail(const char *what)
{
    printf("FAILED: %s\n", what);
    fflush(stdout);
    failures++;
}

/* Opens a file to be a child's standard input (write == 0) or output. */
static HANDLE std_file(const char *path, int write)
{
    SECURITY_ATTRIBUTES sa = { sizeof sa, NULL, TRUE };
    if (!path)
        return GetStdHandle(write ? STD_OUTPUT_HANDLE : STD_INPUT_HANDLE);
    return CreateFileA(path, write ? GENERIC_WRITE : GENERIC_READ, FILE_SHARE_READ, &sa,
                       write ? CREATE_ALWAYS : OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
}

/* Runs a command line in a directory, optionally with standard input and
 * output redirected to files; returns its exit code, or -1. */
static long run(const char *exe, const char *cmdline, const char *dir, const char *in,
                const char *out)
{
    char line[4096];
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    DWORD code = 0;
    HANDLE hin = std_file(in, 0), hout = std_file(out, 1);

    if (hin == INVALID_HANDLE_VALUE || hout == INVALID_HANDLE_VALUE) {
        fail(in && hin == INVALID_HANDLE_VALUE ? in : out);
        return -1;
    }
    snprintf(line, sizeof line, "%s", cmdline);
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdInput = hin;
    si.hStdOutput = hout;
    si.hStdError = GetStdHandle(STD_ERROR_HANDLE);
    if (!CreateProcessA(exe, line, NULL, NULL, TRUE, 0, NULL, dir, &si, &pi)) {
        printf("cannot start %s: error %lu\n", exe, GetLastError());
        fail(exe);
        return -1;
    }
    WaitForSingleObject(pi.hProcess, INFINITE);
    GetExitCodeProcess(pi.hProcess, &code);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    if (in)
        CloseHandle(hin);
    if (out)
        CloseHandle(hout);
    return (long)code;
}

/* Like `cmp`: whether two files hold the same bytes. */
static int same(const char *a, const char *b)
{
    static char ba[65536], bb[65536];
    FILE *fa = fopen(a, "rb"), *fb = fopen(b, "rb");
    int equal = fa && fb;
    while (equal) {
        size_t na = fread(ba, 1, sizeof ba, fa), nb = fread(bb, 1, sizeof bb, fb);
        if (na != nb || memcmp(ba, bb, na) != 0)
            equal = 0;
        if (na == 0)
            break;
    }
    if (fa)
        fclose(fa);
    if (fb)
        fclose(fb);
    return equal;
}

static void check_exit(const char *what, long code, long want)
{
    if (code != want) {
        printf("%s exited with code %ld, wanted %ld\n", what, code, want);
        fail(what);
    }
}

static void lua_tests(void)
{
    /* Lua's own test files that need no C test library, each in its own
     * interpreter (`_soft` keeps them short and `_port` skips the
     * non-portable parts, as Lua's all.lua does). */
    static const char *const tests[] = {
        "bitwise", "calls", "closure", "constructs", "coroutine", "events", "goto",
        "literals", "math", "nextvar", "pm", "sort", "strings", "tpack", "utf8",
        "vararg", "db", "errors", "locals",
    };
    char line[256];
    int passed = 0;
    for (size_t i = 0; i < sizeof tests / sizeof tests[0]; i++) {
        snprintf(line, sizeof line, "lua.exe -e \"_port=true _soft=true\" %s.lua", tests[i]);
        long code = run("C:\\winapps\\lua\\lua.exe", line, "C:\\winapps\\lua", NULL, NULL);
        if (code == 0) {
            passed++;
        } else {
            printf("Lua test %s.lua exited with code %ld\n", tests[i], code);
            fail("Lua test");
        }
    }
    printf("Lua 5.4 passed %d of %d selected test files from its own suite\n", passed,
           (int)(sizeof tests / sizeof tests[0]));
}

static void zlib_tests(void)
{
    int before = failures;
    long code = run("C:\\winapps\\zlib\\example.exe", "example.exe foo.gz", "C:\\winapps\\zlib",
                    NULL, NULL);
    check_exit("example.exe", code, 0);
    code = run("C:\\winapps\\zlib\\minigzip.exe", "minigzip.exe", "C:\\winapps\\zlib",
               "C:\\winapps\\bzip2\\sample2.ref", "C:\\winapps\\zlib\\sample2.gz");
    check_exit("minigzip.exe", code, 0);
    code = run("C:\\winapps\\zlib\\minigzip.exe", "minigzip.exe -d", "C:\\winapps\\zlib",
               "C:\\winapps\\zlib\\sample2.gz", "C:\\winapps\\zlib\\sample2.out");
    check_exit("minigzip.exe -d", code, 0);
    if (!same("C:\\winapps\\zlib\\sample2.out", "C:\\winapps\\bzip2\\sample2.ref"))
        fail("minigzip round trip");
    if (failures == before)
        printf("zlib's example passed and minigzip compressed and restored a file\n");
}

static void bzip2_tests(void)
{
    /* bzip2's own `make test`: three compressions and three
     * decompressions, compared with the reference files. */
    static const char *const steps[][3] = {
        { "bzip2.exe -1", "sample1.ref", "sample1.rb2" },
        { "bzip2.exe -2", "sample2.ref", "sample2.rb2" },
        { "bzip2.exe -3", "sample3.ref", "sample3.rb2" },
        { "bzip2.exe -d", "sample1.bz2", "sample1.tst" },
        { "bzip2.exe -d", "sample2.bz2", "sample2.tst" },
        { "bzip2.exe -ds", "sample3.bz2", "sample3.tst" },
    };
    static const char *const compare[][2] = {
        { "sample1.bz2", "sample1.rb2" }, { "sample2.bz2", "sample2.rb2" },
        { "sample3.bz2", "sample3.rb2" }, { "sample1.tst", "sample1.ref" },
        { "sample2.tst", "sample2.ref" }, { "sample3.tst", "sample3.ref" },
    };
    char in[MAX_PATH], out[MAX_PATH], a[MAX_PATH], b[MAX_PATH];
    int before = failures;
    for (size_t i = 0; i < sizeof steps / sizeof steps[0]; i++) {
        snprintf(in, sizeof in, "C:\\winapps\\bzip2\\%s", steps[i][1]);
        snprintf(out, sizeof out, "C:\\winapps\\bzip2\\%s", steps[i][2]);
        check_exit(steps[i][0],
                   run("C:\\winapps\\bzip2\\bzip2.exe", steps[i][0], "C:\\winapps\\bzip2", in, out),
                   0);
    }
    for (size_t i = 0; i < sizeof compare / sizeof compare[0]; i++) {
        snprintf(a, sizeof a, "C:\\winapps\\bzip2\\%s", compare[i][0]);
        snprintf(b, sizeof b, "C:\\winapps\\bzip2\\%s", compare[i][1]);
        if (!same(a, b)) {
            printf("%s and %s differ\n", compare[i][0], compare[i][1]);
            fail("bzip2 test");
        }
    }
    if (failures == before)
        printf("bzip2's own test passed: 6 files compressed and decompressed\n");
}

/* Chromium's content_shell, part 1: the browser loads a local page in
 * its normal mode; the page's script logs a line to the console, which
 * the browser writes to its log (stderr), and closes the window, which
 * ends content_shell. That line means the browser, its child processes
 * and Blink ran the page. Chromium's sandbox is not supported yet
 * (ADR-0133), so it runs with --no-sandbox. */
static void chromium_tests(void)
{
    const char *page = "C:\\winapps\\chromium\\hello.html";
    const char *out = "C:\\winapps\\chromium\\log.txt";
    const char *html = "<!DOCTYPE html><title>hello</title>"
                       "<script>console.log('FoddiOS ' + 'runs Chromium'); window.close();</script>";
    HANDLE f = CreateFileA(page, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD n = 0;
    if (f == INVALID_HANDLE_VALUE) {
        fail("content_shell: writing the test page");
        return;
    }
    WriteFile(f, html, (DWORD)strlen(html), &n, NULL);
    CloseHandle(f);

    SECURITY_ATTRIBUTES sa = {sizeof sa, NULL, TRUE};
    /* Appending: the browser and its child processes all write to it. */
    HANDLE log = CreateFileA(out, FILE_APPEND_DATA | SYNCHRONIZE, FILE_SHARE_READ | FILE_SHARE_WRITE, &sa,
                             CREATE_ALWAYS, 0, NULL);
    if (log == INVALID_HANDLE_VALUE) {
        fail("content_shell: creating its log");
        return;
    }
    char line[512];
    snprintf(line, sizeof line,
             "content_shell.exe --no-sandbox --single-process --disable-gpu --enable-logging=stderr --v=0 file:///C:/winapps/chromium/hello.html");
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
    si.hStdOutput = log;
    si.hStdError = log;
    if (!CreateProcessA("C:\\winapps\\chromium\\content_shell.exe", line, NULL, NULL, TRUE, 0, NULL,
                        "C:\\winapps\\chromium", &si, &pi)) {
        printf("cannot start content_shell: error %lu\n", GetLastError());
        CloseHandle(log);
        fail("content_shell");
        return;
    }
    CloseHandle(log);
    DWORD code = 0;
    if (WaitForSingleObject(pi.hProcess, 180000) != WAIT_OBJECT_0) {
        printf("content_shell still runs after 180 s: ending it\n");
        TerminateProcess(pi.hProcess, 1);
        WaitForSingleObject(pi.hProcess, INFINITE);
    }
    GetExitCodeProcess(pi.hProcess, &code);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);

    static char text[65536];
    memset(text, 0, sizeof text);
    f = CreateFileA(out, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, OPEN_EXISTING, 0, NULL);
    if (f != INVALID_HANDLE_VALUE) {
        ReadFile(f, text, sizeof text - 1, &n, NULL);
        CloseHandle(f);
    }
    printf("content_shell exited with code %ld after writing %lu bytes of log\n", (long)code, n);
    char *hit = strstr(text, "FoddiOS runs Chromium");
    if (hit == NULL) {
        fail("content_shell: the page's console line is not in its log");
        return;
    }
    char *start = hit;
    while (start > text && start[-1] != '\n')
        start--;
    start[strcspn(start, "\r\n")] = 0;
    printf("content_shell logged: %s\n", start);
    printf("Chromium's content_shell rendered a page\n");
}

int main(void)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    printf("running real programs from C:\\winapps\n");
    lua_tests();
    zlib_tests();
    bzip2_tests();
    chromium_tests();
    if (failures) {
        printf("FAILED: %d check(s)\n", failures);
        return 1;
    }
    printf("All real-program checks passed\n");
    return 72;
}
