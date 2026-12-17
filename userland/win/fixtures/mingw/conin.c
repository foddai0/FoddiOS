/*
 * Test program for console input in the FoddiOS Windows subsystem, built
 * with MinGW-w64 GCC. It puts key records into its own input buffer with
 * WriteConsoleInput and reads them back every way a console program can:
 * ReadConsoleInput and PeekConsoleInput, character and line input modes of
 * ReadConsole, and the C runtime's _getch and _kbhit. It also sends itself
 * Ctrl+C with GenerateConsoleCtrlEvent and checks that its handler runs on
 * a thread of its own. It needs no window, and runs unchanged on Windows.
 * The boot test checks its report and its exit code (54).
 */

#include <conio.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>

static HANDLE in;
static int failures;
static char report[4096];
static volatile LONG handled;
static volatile DWORD handler_thread;

static void check(int ok, const char *what) {
    if (!ok) {
        failures++;
        strcat(report, "FAILED: ");
        strcat(report, what);
        strcat(report, "\n");
    }
}

static INPUT_RECORD key(BOOL down, WORD vk, WORD scan, WCHAR ch, DWORD state) {
    INPUT_RECORD r;
    memset(&r, 0, sizeof r);
    r.EventType = KEY_EVENT;
    r.Event.KeyEvent.bKeyDown = down;
    r.Event.KeyEvent.wRepeatCount = 1;
    r.Event.KeyEvent.wVirtualKeyCode = vk;
    r.Event.KeyEvent.wVirtualScanCode = scan;
    r.Event.KeyEvent.uChar.UnicodeChar = ch;
    r.Event.KeyEvent.dwControlKeyState = state;
    return r;
}

/* Types a string as key-down and key-up pairs. */
static void type(const wchar_t *s) {
    DWORD n;
    for (; *s; s++) {
        WORD vk = (*s >= L'a' && *s <= L'z') ? (WORD)(*s - 32) : (WORD)*s;
        if (*s == L'\r') vk = VK_RETURN;
        if (*s == L'\b') vk = VK_BACK;
        INPUT_RECORD r[2] = {key(TRUE, vk, 0, *s, 0), key(FALSE, vk, 0, *s, 0)};
        WriteConsoleInputW(in, r, 2, &n);
    }
}

static BOOL WINAPI on_control(DWORD event) {
    if (event != CTRL_C_EVENT) return FALSE;
    handler_thread = GetCurrentThreadId();
    InterlockedIncrement(&handled);
    return TRUE;
}

static BOOL WINAPI refuse(DWORD event) {
    (void)event;
    return FALSE;
}

int main(void) {
    in = GetStdHandle(STD_INPUT_HANDLE);
    DWORD n = 0, mode = 0;

    check(GetConsoleMode(in, &mode) && mode == (ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT |
                                               ENABLE_ECHO_INPUT),
          "default input mode");
    check(!SetConsoleMode(in, ENABLE_ECHO_INPUT), "echo without line input refused");

    /* Records in, records out. */
    INPUT_RECORD w[3] = {key(TRUE, VK_DOWN, 0x50, 0, ENHANCED_KEY),
                         key(FALSE, VK_DOWN, 0x50, 0, ENHANCED_KEY),
                         key(TRUE, 'A', 0x1e, L'A', SHIFT_PRESSED)};
    check(WriteConsoleInputW(in, w, 3, &n) && n == 3, "WriteConsoleInputW");
    check(GetNumberOfConsoleInputEvents(in, &n) && n == 3, "three events waiting");
    INPUT_RECORD r[4];
    check(PeekConsoleInputW(in, r, 4, &n) && n == 3, "PeekConsoleInputW");
    check(GetNumberOfConsoleInputEvents(in, &n) && n == 3, "peeking keeps the events");
    check(ReadConsoleInputW(in, r, 2, &n) && n == 2, "ReadConsoleInputW of two");
    check(r[0].EventType == KEY_EVENT && r[0].Event.KeyEvent.bKeyDown &&
              r[0].Event.KeyEvent.wVirtualKeyCode == VK_DOWN &&
              r[0].Event.KeyEvent.wVirtualScanCode == 0x50 &&
              (r[0].Event.KeyEvent.dwControlKeyState & ENHANCED_KEY),
          "the arrow key record");
    check(!r[1].Event.KeyEvent.bKeyDown, "the key-up record");
    check(ReadConsoleInputA(in, r, 4, &n) && n == 1 && r[0].Event.KeyEvent.uChar.AsciiChar == 'A' &&
              (r[0].Event.KeyEvent.dwControlKeyState & SHIFT_PRESSED),
          "ReadConsoleInputA");
    type(L"zz");
    check(FlushConsoleInputBuffer(in) && GetNumberOfConsoleInputEvents(in, &n) && n == 0,
          "FlushConsoleInputBuffer");

    /* _kbhit and _getch, with an extended key. */
    check(!_kbhit(), "_kbhit with nothing typed");
    INPUT_RECORD up[2] = {key(TRUE, VK_UP, 0x48, 0, ENHANCED_KEY), key(FALSE, VK_UP, 0x48, 0, ENHANCED_KEY)};
    WriteConsoleInputW(in, up, 2, &n);
    type(L"q");
    check(_kbhit(), "_kbhit with a key typed");
    int a = _getch(), b = _getch(), c = _getch();
    check(a == 0xe0 && b == 0x48, "_getch: 0xE0 then the scan code of Up");
    check(c == 'q', "_getch: a letter");
    check(_ungetch('k') == 'k' && _getch() == 'k', "_ungetch");

    /* Character input: what was typed, without waiting for Enter. */
    check(SetConsoleMode(in, ENABLE_PROCESSED_INPUT), "character input mode");
    type(L"si");
    char buf[64];
    memset(buf, 0, sizeof buf);
    check(ReadConsoleA(in, buf, sizeof buf, &n, NULL) && n == 2 && memcmp(buf, "si", 2) == 0,
          "ReadConsoleA in character mode");
    wchar_t wbuf[64];
    type(L"\x00e8");
    check(ReadConsoleW(in, wbuf, 64, &n, NULL) && n == 1 && wbuf[0] == 0x00e8,
          "ReadConsoleW in character mode");

    /* Line input: editing with Backspace, the line ends with CR LF. */
    check(SetConsoleMode(in, ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT),
          "line input mode");
    type(L"ciap\bo\r");
    memset(buf, 0, sizeof buf);
    check(ReadConsoleA(in, buf, sizeof buf, &n, NULL) && n == 6 && strcmp(buf, "ciao\r\n") == 0,
          "ReadConsoleA in line mode");
    type(L"riga\r");
    check(fgets(buf, sizeof buf, stdin) && strncmp(buf, "riga", 4) == 0 &&
              (buf[4] == '\n' || buf[4] == '\r'),
          "fgets reads a typed line");

    /* Ctrl+C goes to the handlers, newest first, on a thread of their own. */
    check(SetConsoleCtrlHandler(refuse, TRUE), "first handler");
    check(SetConsoleCtrlHandler(on_control, TRUE), "second handler");
    check(GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0), "GenerateConsoleCtrlEvent");
    check(handled == 1, "the handler ran once");
    check(handler_thread != 0 && handler_thread != GetCurrentThreadId(),
          "the handler ran on a thread of its own");
    check(SetConsoleCtrlHandler(on_control, FALSE), "handler removed");
    check(!SetConsoleCtrlHandler(on_control, FALSE), "removing it twice fails");
    check(SetConsoleCtrlHandler(NULL, TRUE), "ignore Ctrl+C");
    check(GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0), "an ignored Ctrl+C");
    check(handled == 1, "an ignored Ctrl+C runs no handler");

    printf("%s", report);
    if (failures == 0) printf("All console input checks passed\n");
    fflush(stdout);
    return failures == 0 ? 54 : 1;
}
