/*
 * Test program for the FoddiOS console window: an interactive console
 * program built with MinGW-w64 GCC. It asks for a name on standard input
 * (fgets, through msvcrt.dll), then for a word with ReadConsoleW (UTF-16,
 * kernel32.dll), and answers, ending with a line in colours (a text
 * attribute and a virtual terminal sequence). It runs unchanged on
 * Windows. The boot test opens it from Files, types into its window and
 * checks the answers, the colours on the screen and its exit code (5).
 */

#include <conio.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>

static BOOL WINAPI on_control(DWORD event) {
    if (event != CTRL_C_EVENT) return FALSE;
    printf("The program handled the interrupt\n");
    fflush(stdout);
    return TRUE;
}

int main(void) {
    char name[64];
    printf("What is your name? ");
    fflush(stdout);
    if (!fgets(name, sizeof name, stdin)) {
        printf("No input\n");
        return 1;
    }
    name[strcspn(name, "\r\n")] = 0;
    printf("Hello, %s!\n", name);

    HANDLE in = GetStdHandle(STD_INPUT_HANDLE);
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    const wchar_t *prompt = L"Type a word: ";
    DWORD n = 0;
    WriteConsoleW(out, prompt, (DWORD)wcslen(prompt), &n, NULL);
    wchar_t word[64];
    if (!ReadConsoleW(in, word, 63, &n, NULL)) {
        printf("ReadConsoleW failed\n");
        return 2;
    }
    while (n > 0 && (word[n - 1] == L'\n' || word[n - 1] == L'\r')) n--;
    word[n] = 0;
    printf("You typed: %ls (%lu characters)\n", word, (unsigned long)n);

    /* Single keys: an arrow from ReadConsoleInput, a letter from _getch. */
    printf("Press an arrow key\n");
    fflush(stdout);
    DWORD in_mode = 0;
    GetConsoleMode(in, &in_mode);
    SetConsoleMode(in, ENABLE_PROCESSED_INPUT);
    INPUT_RECORD rec;
    for (;;) {
        if (!ReadConsoleInputW(in, &rec, 1, &n) || n == 0) return 3;
        if (rec.EventType == KEY_EVENT && rec.Event.KeyEvent.bKeyDown) break;
    }
    printf("Key: vk 0x%02x scan 0x%02x\n", rec.Event.KeyEvent.wVirtualKeyCode,
           rec.Event.KeyEvent.wVirtualScanCode);
    fflush(stdout);
    int ch = _getch();
    printf("Got: %c\n", ch);

    /* Ctrl+C reaches the handler instead of ending the program. */
    SetConsoleCtrlHandler(on_control, TRUE);
    SetConsoleMode(in, in_mode);
    printf("Press Ctrl+C, then type a word: ");
    fflush(stdout);
    char last[64];
    if (!fgets(last, sizeof last, stdin)) return 4;
    last[strcspn(last, "\r\n")] = 0;
    printf("Last word: %s\n", last);
    fflush(stdout);

    /* Green cells from a text attribute, red ones from a VT sequence. */
    SetConsoleTextAttribute(out, BACKGROUND_GREEN | BACKGROUND_INTENSITY);
    printf("                    ");
    fflush(stdout);
    SetConsoleTextAttribute(out, FOREGROUND_RED | FOREGROUND_GREEN | FOREGROUND_BLUE);
    DWORD mode = 0;
    GetConsoleMode(out, &mode);
    SetConsoleMode(out, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
    printf(" \x1b[41m                    \x1b[0m\n");
    fflush(stdout);
    SetConsoleMode(out, mode);
    return 5;
}
