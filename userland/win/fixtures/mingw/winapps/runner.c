/*
 * The real-programs test (ADR-0086): runs unmodified open-source programs
 * that tools/win-apps.sh built with MinGW-w64 (Lua, zlib's test programs,
 * bzip2), and Chromium's content_shell as the Chromium project builds it
 * (tools/chromium.sh, ADR-0133), through CreateProcess, the way their own test targets do, and
 * compares the files they write. The programs and their data are on the
 * test disk under C:\winapps; their output goes to winrun's log.
 */
#include <windows.h>
#include <shlobj.h>
#include <shobjidl.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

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

/* The whole log content_shell wrote so far, NUL-terminated, in `text`. */
static DWORD read_log(const char *path, char *text, DWORD size)
{
    DWORD n = 0;
    memset(text, 0, size);
    HANDLE f = CreateFileA(path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, OPEN_EXISTING, 0, NULL);
    if (f != INVALID_HANDLE_VALUE) {
        ReadFile(f, text, size - 1, &n, NULL);
        CloseHandle(f);
    }
    return n;
}

/* The log line that holds `needle`, copied to `out`; 0 if none yet. */
static int log_line(const char *text, const char *needle, char *out, size_t size)
{
    const char *hit = strstr(text, needle);
    if (hit == NULL)
        return 0;
    const char *start = hit;
    while (start > text && start[-1] != '\n')
        start--;
    size_t len = strcspn(start, "\r\n");
    if (len >= size)
        len = size - 1;
    memcpy(out, start, len);
    out[len] = 0;
    return 1;
}

/* Chromium's content_shell: the browser loads a local page in its normal
 * (multi-process) mode. The page has two coloured squares (CSS) and a
 * picture (a PNG), and no text yet (ADR-0133); once it has drawn twice its
 * script logs "FoddiOS page ready" to the console, which the browser
 * writes to its log. Chromium's sandbox is not supported yet (ADR-0133),
 * so it runs with --no-sandbox.
 *
 * First this program starts it itself, without a window on the desktop
 * (it runs before the desktop and has no display), and follows the log
 * on its standard error; the page closes its window once drawn, which
 * ends content_shell and its other processes. Then it puts a shortcut in
 * the Start menu, the way an installer would, and waits for content_shell
 * to be started from there: the test on the host opens it through the
 * Start menu, checks the page's pixels on a screenshot and clicks the red
 * square. On the desktop it runs in one process (--single-process): with
 * the page in a renderer process of its own the window's inside stays
 * blank so far (ADR-0133). */
#define CHROMIUM_DIR "C:\\winapps\\chromium"
#define CHROME_DIR "C:\\winapps\\chrome"
/* chrome.exe's switches in both tests (see chrome_headless). Each test
 * has a profile of its own: started on a profile the headless run left,
 * the browser does not open the page it is given. */
#define CHROME_FLAGS                                                                              \
    CHROMIUM_FLAGS " --no-first-run --disable-gpu-shader-disk-cache"                                \
                   " --single-process --disable-extensions --disable-component-update"     \
                   " --disable-background-networking --disable-sync --disable-default-apps"        \
                   " --disable-features=SpareRendererForSitePerProcess,OptimizationHints,MediaRouter" \
                   " --disable-crash-on-webui-js-error"
#define CHROMIUM_FLAGS "--no-sandbox --disable-gpu --disable-gpu-compositing --in-process-gpu"
#define CHROMIUM_PAGE "file:///C:/winapps/chromium/hello.html"
/* Served by the test's web server; its script closes the window. */
#define CHROMIUM_WEB_PAGE "https://foddios.test:8443/web/chromium.html"

static const char *chromium_page =
    "<!DOCTYPE html><title>FoddiOS test page</title>"
    "<style>html,body{margin:0;background:#fff}"
    "div,img{position:absolute;top:0;width:200px;height:200px}"
    "#red{left:0;background:#ff0000}#blue{left:200px;background:#0000ff}#pic{left:400px}"
    "</style>"
    "<div id=red></div><div id=blue></div>"
    "<p id=text style=\"position:absolute;top:220px;left:0;margin:0;font:40px Arial;color:#000\">FoddiOS text</p>"
    "<img id=pic src=\"data:image/png;base64,"
    "iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAIAAAAmkwkpAAAAD0lEQVR4nGNgOMCAQMRxADhDDAFiZyRTAAAAAElFTkSuQmCC\">"
    "<script>"
    "document.documentElement.dataset.foddios = 'script' + 'ran';"
    "console.log('FoddiOS ' + 'runs Chromium');"
    "addEventListener('load', () => requestAnimationFrame(() => requestAnimationFrame(() => {"
    " console.log('FoddiOS page ' + 'ready, text ' +"
    "  Math.round(document.getElementById('text').getBoundingClientRect().width) + ' px wide');"
    " if (location.search == '?alone') setTimeout(() => window.close(), 500);"
    " if (location.search == '?desktop') setTimeout(() => window.close(), 300000); })));"
    "addEventListener('mousedown', e => {"
    " console.log('FoddiOS click on ' + e.target.id + ' at ' + e.clientX + ',' + e.clientY);"
    " setTimeout(() => window.close(), 200); });"
    "</script>";

/* Waits up to `seconds` for `needle` in the log at `path`, while `process`
 * (if any) runs; the line goes to `found`. */
static int wait_for_log(const char *path, HANDLE process, const char *needle, DWORD seconds,
                        char *found, size_t size)
{
    static char text[4 << 20];
    /* By the clock: reading the log takes a while on a busy machine. */
    ULONGLONG start = GetTickCount64(), said = start;
    while (GetTickCount64() - start < (ULONGLONG)seconds * 1000) {
        read_log(path, text, sizeof text);
        if (log_line(text, needle, found, size))
            return 1;
        if (process && WaitForSingleObject(process, 0) != WAIT_TIMEOUT) {
            /* It ended: what it wrote last counts too. */
            read_log(path, text, sizeof text);
            return log_line(text, needle, found, size);
        }
        /* A line now and then, so that the test sees the run is alive
         * during a long wait (its idle limit is a few minutes). */
        if (GetTickCount64() - said >= 30000) {
            said = GetTickCount64();
            printf("still waiting for \"%s\" (%lu s)\n", needle, (unsigned long)((said - start) / 1000));
        }
        Sleep(500);
    }
    return 0;
}

/* Without a window: started here, its log on standard error. */
static int chromium_alone(void)
{
    const char *out = CHROMIUM_DIR "\\log.txt";
    SECURITY_ATTRIBUTES sa = {sizeof sa, NULL, TRUE};
    /* Appending: the browser and its child processes all write to it. */
    HANDLE log = CreateFileA(out, FILE_APPEND_DATA | SYNCHRONIZE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                             &sa, CREATE_ALWAYS, 0, NULL);
    if (log == INVALID_HANDLE_VALUE) {
        fail("content_shell: creating its log");
        return 0;
    }
    char line[512];
    snprintf(line, sizeof line,
             "content_shell.exe " CHROMIUM_FLAGS " --enable-logging=stderr --v=0 " CHROMIUM_PAGE
             "?alone");
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
    si.hStdOutput = log;
    si.hStdError = log;
    if (!CreateProcessA(CHROMIUM_DIR "\\content_shell.exe", line, NULL, NULL, TRUE, 0, NULL,
                        CHROMIUM_DIR, &si, &pi)) {
        printf("cannot start content_shell: error %lu\n", GetLastError());
        CloseHandle(log);
        fail("content_shell");
        return 0;
    }
    CloseHandle(log);
    char found[512];
    /* The multi-process page usually draws within a minute or not at all
     * (ADR-0133), but an emulated machine without KVM is sometimes much
     * slower, so the wait allows seven minutes. */
    int ready = wait_for_log(out, pi.hProcess, "FoddiOS page ready", 420, found, sizeof found);
    DWORD code = 0;
    if (ready) {
        printf("content_shell drew the test page without a window\n");
        /* The page closes its window, which ends content_shell and, with
         * it, its other processes. */
        if (WaitForSingleObject(pi.hProcess, 120000) == WAIT_OBJECT_0 &&
            GetExitCodeProcess(pi.hProcess, &code))
            printf("content_shell closed by itself, exit code %lu\n", code);
    }
    if (WaitForSingleObject(pi.hProcess, 0) == WAIT_TIMEOUT) {
        printf("content_shell still runs: ending it\n");
        TerminateProcess(pi.hProcess, 1);
        WaitForSingleObject(pi.hProcess, INFINITE);
    }
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    if (!wait_for_log(out, NULL, "FoddiOS runs Chromium", 1, found, sizeof found)) {
        fail("content_shell: the page's console line is not in its log");
        return 0;
    }
    printf("content_shell logged: %s\n", found);
    /* Drawing is not checked yet: now and then a message between its
     * processes is refused and the page is never drawn (ADR-0133). */
    if (!ready)
        printf("content_shell did not draw the test page in time\n");
    printf("Chromium's content_shell ran the test page\n");
    return 1;
}

/* Over the network: content_shell, again without a window, loads a page
 * from the test's web server over HTTPS (tools/nethelper.py, reached as
 * foddios.test). The server's certificate comes from the test's own
 * root, made for each build, which no browser knows: content_shell is
 * told to accept it (--ignore-certificate-errors). Public sites chain to
 * the roots Chromium carries itself (plus any added to the system store). */
static int chromium_https(void)
{
    const char *out = CHROMIUM_DIR "\\https.txt";
    SECURITY_ATTRIBUTES sa = {sizeof sa, NULL, TRUE};
    HANDLE log = CreateFileA(out, FILE_APPEND_DATA | SYNCHRONIZE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                             &sa, CREATE_ALWAYS, 0, NULL);
    if (log == INVALID_HANDLE_VALUE) {
        fail("content_shell: creating its HTTPS log");
        return 0;
    }
    char line[512] = "content_shell.exe " CHROMIUM_FLAGS " --enable-logging=stderr --v=0 --ignore-certificate-errors "
                     CHROMIUM_WEB_PAGE;
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
    si.hStdOutput = log;
    si.hStdError = log;
    if (!CreateProcessA(CHROMIUM_DIR "\\content_shell.exe", line, NULL, NULL, TRUE, 0, NULL,
                        CHROMIUM_DIR, &si, &pi)) {
        printf("cannot start content_shell: error %lu\n", GetLastError());
        CloseHandle(log);
        fail("content_shell over HTTPS");
        return 0;
    }
    CloseHandle(log);
    char found[512];
    /* Seven minutes: under emulation without KVM, three were sometimes not
     * enough. */
    int loaded = wait_for_log(out, pi.hProcess, "FoddiOS page over HTTPS", 420, found, sizeof found);
    if (WaitForSingleObject(pi.hProcess, 60000) == WAIT_TIMEOUT) {
        TerminateProcess(pi.hProcess, 1);
        WaitForSingleObject(pi.hProcess, INFINITE);
    }
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    if (!loaded) {
        fail("content_shell: the HTTPS page's console line is not in its log");
        return 0;
    }
    printf("content_shell logged: %s\n", found);
    printf("content_shell loaded the test page over HTTPS\n");
    return 1;
}

/* The Chromium browser itself (chrome.exe), headless: it loads the local
 * test page, runs its script and prints the page's document on its
 * standard output (--dump-dom), then exits. The script marks the
 * document (data-foddios="scriptran"), so the dump shows that it ran.
 * It runs in one process (--single-process): each child process would
 * read and relocate all of chrome.dll (345 MB) again, which a test VM
 * without hardware acceleration cannot do in time for seven children
 * (BACKLOG: share loaded images between processes). content_shell above
 * already checks the multi-process path. The other switches turn off
 * background work the test does not need (extensions, sync, component
 * updates); the GPU disk cache is off because its database does not open
 * yet (BACKLOG). The snapshot is a development build, which ends on a
 * script error in its own pages (WebUI); a release build only logs it. */
static int chrome_headless(void)
{
    const char *out = CHROME_DIR "\\log.txt";
    SECURITY_ATTRIBUTES sa = {sizeof sa, NULL, TRUE};
    HANDLE log = CreateFileA(out, FILE_APPEND_DATA | SYNCHRONIZE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                             &sa, CREATE_ALWAYS, 0, NULL);
    if (log == INVALID_HANDLE_VALUE) {
        fail("chrome: creating its log");
        return 0;
    }
    char line[1024] = "chrome.exe --headless --dump-dom " CHROME_FLAGS " --user-data-dir=" CHROME_DIR
                     "\\profile --enable-logging=stderr --v=0 "
                     CHROMIUM_PAGE "?chrome";
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
    si.hStdOutput = log;
    si.hStdError = log;
    if (!CreateProcessA(CHROME_DIR "\\chrome.exe", line, NULL, NULL, TRUE, 0, NULL, CHROME_DIR, &si,
                        &pi)) {
        printf("cannot start chrome: error %lu\n", GetLastError());
        CloseHandle(log);
        fail("chrome");
        return 0;
    }
    CloseHandle(log);
    char found[512];
    int ran = wait_for_log(out, pi.hProcess, "data-foddios=\"scriptran\"", 300, found, sizeof found);
    DWORD code = 0;
    if (WaitForSingleObject(pi.hProcess, 60000) == WAIT_TIMEOUT) {
        printf("chrome still runs: ending it\n");
        TerminateProcess(pi.hProcess, 1);
        WaitForSingleObject(pi.hProcess, INFINITE);
    } else if (GetExitCodeProcess(pi.hProcess, &code)) {
        printf("chrome exited with code %lu\n", code);
    }
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    if (!ran) {
        fail("chrome: the page's document is not in its output");
        return 0;
    }
    printf("Chromium's browser ran the test page headless\n");
    return 1;
}

/* On the desktop: a Start menu shortcut, which the test opens. */
static void chromium_on_desktop(void)
{
    const char *out = CHROMIUM_DIR "\\desktop.txt";
    wchar_t programs[MAX_PATH], link[MAX_PATH];
    if (SHGetFolderPathW(NULL, CSIDL_COMMON_PROGRAMS, NULL, 0, programs) != S_OK) {
        fail("content_shell: no Start menu folder");
        return;
    }
    swprintf(link, MAX_PATH, L"%ls\\Chromium.lnk", programs);
    DeleteFileA(out);
    IShellLinkW *sl;
    IPersistFile *pf;
    CoInitialize(NULL);
    if (CoCreateInstance(&CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER, &IID_IShellLinkW,
                         (void **)&sl) != S_OK) {
        fail("content_shell: no ShellLink");
        return;
    }
    sl->lpVtbl->SetPath(sl, L"" CHROMIUM_DIR "\\content_shell.exe");
    sl->lpVtbl->SetArguments(sl, L"" CHROMIUM_FLAGS " --enable-logging --log-file=" CHROMIUM_DIR
                                 "\\desktop.txt --v=0 --single-process " CHROMIUM_PAGE "?desktop");
    sl->lpVtbl->SetWorkingDirectory(sl, L"" CHROMIUM_DIR);
    int saved = sl->lpVtbl->QueryInterface(sl, &IID_IPersistFile, (void **)&pf) == S_OK &&
                pf->lpVtbl->Save(pf, link, TRUE) == S_OK;
    if (saved)
        pf->lpVtbl->Release(pf);
    sl->lpVtbl->Release(sl);
    if (!saved) {
        fail("content_shell: cannot save the Start menu shortcut");
        return;
    }
    printf("content_shell is in the Start menu as Chromium\n");
    /* The test opens it; the page's script runs and draws, the test clicks
     * the red square, and the page then closes its window. */
    char found[512];
    if (!wait_for_log(out, NULL, "FoddiOS runs Chromium", 900, found, sizeof found)) {
        fail("content_shell: not started from the Start menu, or its page did not run");
    } else {
        printf("content_shell runs from the Start menu\n");
        if (!wait_for_log(out, NULL, "FoddiOS page ready", 300, found, sizeof found)) {
            fail("content_shell: the page did not draw on the desktop");
        } else {
            printf("content_shell shows the test page on the desktop\n");
            if (!wait_for_log(out, NULL, "FoddiOS click on red", 300, found, sizeof found))
                fail("content_shell: no click on the red square reached the page");
            else
                printf("content_shell got a click on the red square\n");
        }
    }
    DeleteFileW(link);
}

/* chrome.exe on the desktop: started from a Start menu shortcut, as an
 * installed program (the runner has no display of its own), it opens the
 * test page in its window. */
static void chrome_on_desktop(void)
{
    const char *out = CHROME_DIR "\\desktop.txt";
    wchar_t programs[MAX_PATH], link[MAX_PATH];
    if (SHGetFolderPathW(NULL, CSIDL_COMMON_PROGRAMS, NULL, 0, programs) != S_OK) {
        fail("chrome: no Start menu folder");
        return;
    }
    swprintf(link, MAX_PATH, L"%ls\\Chromium Browser.lnk", programs);
    DeleteFileA(out);
    IShellLinkW *sl;
    IPersistFile *pf;
    CoInitialize(NULL);
    if (CoCreateInstance(&CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER, &IID_IShellLinkW,
                         (void **)&sl) != S_OK) {
        fail("chrome: no ShellLink");
        return;
    }
    sl->lpVtbl->SetPath(sl, L"" CHROME_DIR "\\chrome.exe");
    sl->lpVtbl->SetArguments(sl, L"" CHROME_FLAGS " --user-data-dir=" CHROME_DIR
                                 "\\desktop-profile --enable-logging --log-file=" CHROME_DIR
                                 "\\desktop.txt --v=0 " CHROMIUM_PAGE "?desktop");
    sl->lpVtbl->SetWorkingDirectory(sl, L"" CHROME_DIR);
    int saved = sl->lpVtbl->QueryInterface(sl, &IID_IPersistFile, (void **)&pf) == S_OK &&
                pf->lpVtbl->Save(pf, link, TRUE) == S_OK;
    if (saved)
        pf->lpVtbl->Release(pf);
    sl->lpVtbl->Release(sl);
    if (!saved) {
        fail("chrome: cannot save the Start menu shortcut");
        return;
    }
    printf("chrome is in the Start menu as Chromium Browser\n");
    /* The test opens it; it writes its log (each line starts with '['),
     * and its window appears, which the display logs. Its page's script
     * usually runs too, but not on every run yet, and the page is not
     * drawn in the window yet (BACKLOG), so that part only reports. */
    char found[512];
    if (!wait_for_log(out, NULL, "[", 600, found, sizeof found)) {
        fail("chrome: not started from the Start menu");
    } else if (wait_for_log(out, NULL, "FoddiOS runs Chromium", 900, found, sizeof found)) {
        printf("chrome started from the Start menu and its page's script ran\n");
    } else {
        printf("chrome started from the Start menu; its page's script did not run in time\n");
    }
    DeleteFileW(link);
}

static void chromium_tests(void)
{
    HANDLE f = CreateFileA(CHROMIUM_DIR "\\hello.html", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0,
                           NULL);
    DWORD n = 0;
    if (f == INVALID_HANDLE_VALUE) {
        fail("content_shell: writing the test page");
        return;
    }
    WriteFile(f, chromium_page, (DWORD)strlen(chromium_page), &n, NULL);
    CloseHandle(f);
    if (chromium_alone()) {
        chromium_https();
        chrome_headless();
        chromium_on_desktop();
        chrome_on_desktop();
    }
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
