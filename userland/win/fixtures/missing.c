/*
 * Test program for the FoddiOS Windows subsystem: it calls a function that
 * FoddiOS does not provide yet (USER32.dll!MessageBoxA). winrun must start
 * it, run it up to that call, then stop it with a clear message and the
 * exit code STATUS_ENTRYPOINT_NOT_FOUND (0xC0000139).
 */

typedef unsigned long DWORD;
typedef void *HANDLE;

#define WINAPI __stdcall
#define IMPORT __declspec(dllimport)
#define STD_OUTPUT_HANDLE ((DWORD)-11)

IMPORT void WINAPI ExitProcess(unsigned int code);
IMPORT HANDLE WINAPI GetStdHandle(DWORD which);
IMPORT int WINAPI WriteFile(HANDLE file, const void *data, DWORD size, DWORD *written,
                            void *overlapped);
IMPORT int WINAPI MessageBoxA(HANDLE owner, const char *text, const char *caption,
                              unsigned type);

void start(void) {
    static const char text[] = "Before the missing function\n";
    DWORD written;
    WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), text, sizeof text - 1, &written, 0);
    MessageBoxA(0, "Hello", "FoddiOS", 0);
    ExitProcess(0);
}
