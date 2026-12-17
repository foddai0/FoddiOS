/*
 * Test program for the console screen buffer of the FoddiOS Windows
 * subsystem, built with MinGW-w64 GCC. It writes with text attributes and
 * virtual terminal sequences, fills, copies and scrolls cells, and reads
 * the buffer back cell by cell with the console functions of kernel32, so
 * it checks the buffer itself, with or without a console window. It runs
 * unchanged on a Windows console whose buffer is 80 x 25.
 * The boot test checks its report and its exit code (53).
 */

#include <stdio.h>
#include <string.h>
#include <windows.h>

static HANDLE out;
static int failures;
static char report[4096];

static void check(int ok, const char *what) {
    if (!ok) {
        failures++;
        strcat(report, "FAILED: ");
        strcat(report, what);
        strcat(report, "\n");
    }
}

static void put(const char *s) {
    DWORD n;
    WriteConsoleA(out, s, (DWORD)strlen(s), &n, NULL);
}

static COORD at(SHORT x, SHORT y) {
    COORD c = {x, y};
    return c;
}

static char char_at(SHORT x, SHORT y) {
    char c = 0;
    DWORD n = 0;
    ReadConsoleOutputCharacterA(out, &c, 1, at(x, y), &n);
    return n == 1 ? c : 0;
}

static WORD attr_at(SHORT x, SHORT y) {
    WORD a = 0xffff;
    DWORD n = 0;
    ReadConsoleOutputAttribute(out, &a, 1, at(x, y), &n);
    return a;
}

static COORD cursor(void) {
    CONSOLE_SCREEN_BUFFER_INFO info;
    GetConsoleScreenBufferInfo(out, &info);
    return info.dwCursorPosition;
}

static void clear(void) {
    DWORD n;
    FillConsoleOutputCharacterA(out, ' ', 80 * 25, at(0, 0), &n);
    FillConsoleOutputAttribute(out, 0x07, 80 * 25, at(0, 0), &n);
    SetConsoleCursorPosition(out, at(0, 0));
}

int main(void) {
    out = GetStdHandle(STD_OUTPUT_HANDLE);
    char line[160];

    /* The buffer and the attribute of a new console. */
    CONSOLE_SCREEN_BUFFER_INFO info;
    check(GetConsoleScreenBufferInfo(out, &info), "GetConsoleScreenBufferInfo");
    check(info.dwSize.X == 80 && info.dwSize.Y == 25, "buffer size 80 x 25");
    check(info.wAttributes == 0x07, "default attribute");
    check(info.srWindow.Right == 79 && info.srWindow.Bottom == 24, "window rectangle");
    DWORD n = 0;
    check(FillConsoleOutputCharacterA(out, ' ', 80 * 25, at(0, 0), &n) && n == 2000,
          "fill the whole buffer");
    clear();

    /* Attributes follow the text. */
    SetConsoleTextAttribute(out, FOREGROUND_RED | FOREGROUND_INTENSITY);
    put("red");
    SetConsoleTextAttribute(out, 0x07);
    check(char_at(0, 0) == 'r' && char_at(2, 0) == 'd', "text in the cells");
    check(attr_at(0, 0) == 0x0c && attr_at(2, 0) == 0x0c && attr_at(3, 0) == 0x07,
          "attributes in the cells");
    COORD c = cursor();
    check(c.X == 3 && c.Y == 0, "cursor after the text");

    /* The cursor moves where it is told. */
    check(SetConsoleCursorPosition(out, at(10, 2)), "SetConsoleCursorPosition");
    put("X");
    check(char_at(10, 2) == 'X', "text at the new cursor");
    check(!SetConsoleCursorPosition(out, at(80, 0)), "cursor outside the buffer refused");

    /* Filling attributes, writing characters and attributes. */
    check(FillConsoleOutputAttribute(out, BACKGROUND_GREEN | BACKGROUND_INTENSITY, 20, at(0, 3),
                                     &n) && n == 20,
          "FillConsoleOutputAttribute");
    check(attr_at(19, 3) == 0xa0 && attr_at(20, 3) == 0x07, "filled attributes");
    check(WriteConsoleOutputCharacterA(out, "cells", 5, at(78, 4), &n) && n == 5,
          "WriteConsoleOutputCharacterA across a row end");
    check(char_at(79, 4) == 'e' && char_at(0, 5) == 'l' && char_at(2, 5) == 's',
          "characters continue on the next row");
    WORD attrs[3] = {0x1f, 0x2f, 0x4f};
    check(WriteConsoleOutputAttribute(out, attrs, 3, at(0, 6), &n) && n == 3,
          "WriteConsoleOutputAttribute");
    check(attr_at(1, 6) == 0x2f, "written attribute");
    check(FillConsoleOutputCharacterA(out, '#', 50, at(70, 24), &n) && n == 10,
          "filling stops at the end of the buffer");

    /* A block of CHAR_INFO cells in and out. */
    CHAR_INFO block[4];
    const wchar_t *letters = L"ABCD";
    for (int i = 0; i < 4; i++) {
        block[i].Char.UnicodeChar = letters[i];
        block[i].Attributes = (WORD)(0x30 + i);
    }
    SMALL_RECT r = {70, 7, 71, 8};
    check(WriteConsoleOutputW(out, block, at(2, 2), at(0, 0), &r), "WriteConsoleOutputW");
    check(char_at(70, 7) == 'A' && char_at(71, 7) == 'B' && char_at(70, 8) == 'C' &&
              char_at(71, 8) == 'D' && attr_at(71, 8) == 0x33,
          "the block in the buffer");
    CHAR_INFO back[4];
    SMALL_RECT r2 = {70, 7, 71, 8};
    memset(back, 0, sizeof back);
    check(ReadConsoleOutputW(out, back, at(2, 2), at(0, 0), &r2), "ReadConsoleOutputW");
    check(back[3].Char.UnicodeChar == L'D' && back[2].Attributes == 0x32, "the block read back");

    /* Scrolling a region: row 2 moves up to row 1. */
    SMALL_RECT src = {0, 2, 79, 2};
    CHAR_INFO fill;
    fill.Char.AsciiChar = '.';
    fill.Attributes = 0x07;
    check(ScrollConsoleScreenBufferA(out, &src, NULL, at(0, 1), &fill),
          "ScrollConsoleScreenBuffer");
    check(char_at(10, 1) == 'X' && char_at(10, 2) == '.', "scrolled cells and the fill");

    /* The cursor's size and visibility. */
    CONSOLE_CURSOR_INFO ci = {50, FALSE};
    check(SetConsoleCursorInfo(out, &ci), "SetConsoleCursorInfo");
    CONSOLE_CURSOR_INFO ci2 = {0, TRUE};
    GetConsoleCursorInfo(out, &ci2);
    check(ci2.dwSize == 50 && !ci2.bVisible, "cursor info read back");
    ci.dwSize = 0;
    check(!SetConsoleCursorInfo(out, &ci), "cursor size 0 refused");
    ci.dwSize = 25;
    ci.bVisible = TRUE;
    SetConsoleCursorInfo(out, &ci);

    /* Wrapping at the end of a row. */
    clear();
    SetConsoleCursorPosition(out, at(0, 10));
    memset(line, 'w', 82);
    line[82] = 0;
    put(line);
    c = cursor();
    check(c.X == 2 && c.Y == 11, "text wraps to the next row");

    /* Virtual terminal sequences. */
    DWORD mode = 0;
    check(GetConsoleMode(out, &mode) && mode == (ENABLE_PROCESSED_OUTPUT | ENABLE_WRAP_AT_EOL_OUTPUT),
          "default output mode");
    check(SetConsoleMode(out, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING),
          "turn on virtual terminal processing");
    put("\x1b[6;5H\x1b[41;97mVT\x1b[0m");
    check(char_at(4, 5) == 'V' && char_at(5, 5) == 'T', "CSI H moves the cursor");
    check(attr_at(4, 5) == 0x4f, "SGR 41;97: bright white on red");
    c = cursor();
    check(c.X == 6 && c.Y == 5, "cursor after the VT text");
    put("\x1b[3C\x1b[1;32mG\x1b[22m");
    check(char_at(9, 5) == 'G' && attr_at(9, 5) == 0x0a, "CSI C and bold green");
    put("\x1b[38;5;196mR\x1b[48;2;0;55;218mB\x1b[m");
    check(attr_at(10, 5) == 0x04, "256-colour red becomes red");
    check((attr_at(11, 5) & 0xf0) == 0x10, "true-colour blue background");
    put("\x1b[s\x1b[20;1Hsaved\x1b[u!");
    check(char_at(0, 19) == 's' && char_at(12, 5) == '!', "CSI s and CSI u");
    put("\x1b[6;5H\x1b[K");
    check(char_at(4, 5) == ' ' && char_at(9, 5) == ' ', "CSI K erases to the end of the row");
    put("\x1b[7;1Habcdef\x1b[7;2H\x1b[2P");
    check(char_at(1, 6) == 'd' && char_at(3, 6) == 'f' && char_at(4, 6) == ' ', "CSI P deletes");
    put("\x1b[7;1H\x1b[2@");
    check(char_at(2, 6) == 'a', "CSI @ inserts");
    put("\x1b]0;Titolo VT\x07");
    char title[64] = {0};
    GetConsoleTitleA(title, sizeof title);
    check(strcmp(title, "Titolo VT") == 0, "OSC 0 sets the title");
    put("\x1b[?25l");
    GetConsoleCursorInfo(out, &ci2);
    check(!ci2.bVisible, "CSI ?25l hides the cursor");
    put("\x1b[?25h");
    put("\x1b[2J");
    check(char_at(0, 19) == ' ' && char_at(2, 6) == ' ', "CSI 2J clears the screen");
    SetConsoleMode(out, mode);

    /* The title and CONOUT$. */
    check(SetConsoleTitleW(L"console.exe – prova"), "SetConsoleTitleW");
    wchar_t wtitle[64];
    check(GetConsoleTitleW(wtitle, 64) == 19 && wtitle[12] == 0x2013, "GetConsoleTitleW");
    HANDLE conout = CreateFileA("CONOUT$", GENERIC_READ | GENERIC_WRITE,
                                FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, OPEN_EXISTING, 0, NULL);
    check(conout != INVALID_HANDLE_VALUE && GetConsoleScreenBufferInfo(conout, &info),
          "CONOUT$ is the screen buffer");

    /* The report, written where the checks no longer look. */
    clear();
    SetConsoleTextAttribute(out, FOREGROUND_GREEN | FOREGROUND_INTENSITY);
    printf("%s", report);
    if (failures == 0) printf("All console checks passed\n");
    SetConsoleTextAttribute(out, 0x07);
    fflush(stdout);
    return failures == 0 ? 53 : 1;
}
