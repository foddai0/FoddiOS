/*
 * Test program for the FoddiOS Windows subsystem.
 *
 * A plain Win32 console program without a C runtime: it calls KERNEL32.dll
 * directly and runs unmodified on Windows too. The boot test runs it with
 * winrun and checks its output and exit code (42).
 *
 * Built by the Makefile with clang and lld-link (see WIN_FIXTURES), and
 * for 32-bit x86 with MinGW-w64's i686 compiler as hello32.exe.
 */

typedef unsigned long DWORD;
typedef int BOOL;
typedef void *HANDLE;
typedef unsigned short WCHAR;
typedef __SIZE_TYPE__ SIZE_T;
typedef void *HMODULE;
typedef __INTPTR_TYPE__ (__stdcall *FARPROC)(void);

#define WINAPI __stdcall
#define IMPORT __declspec(dllimport)
#define STD_OUTPUT_HANDLE ((DWORD)-11)
#define HEAP_ZERO_MEMORY 0x8
#define MEM_COMMIT 0x1000
#define MEM_RESERVE 0x2000
#define PAGE_READWRITE 0x04
#define ERROR_MOD_NOT_FOUND 126

IMPORT void WINAPI ExitProcess(unsigned int code);
IMPORT char *WINAPI GetCommandLineA(void);
IMPORT DWORD WINAPI GetLastError(void);
IMPORT HMODULE WINAPI GetModuleHandleA(const char *name);
IMPORT FARPROC WINAPI GetProcAddress(HMODULE module, const char *name);
IMPORT HANDLE WINAPI GetProcessHeap(void);
IMPORT HANDLE WINAPI GetStdHandle(DWORD which);
IMPORT void *WINAPI HeapAlloc(HANDLE heap, DWORD flags, SIZE_T size);
IMPORT BOOL WINAPI HeapFree(HANDLE heap, DWORD flags, void *mem);
IMPORT HMODULE WINAPI LoadLibraryA(const char *name);
IMPORT DWORD WINAPI TlsAlloc(void);
IMPORT void *WINAPI TlsGetValue(DWORD index);
IMPORT BOOL WINAPI TlsSetValue(DWORD index, void *value);
IMPORT void *WINAPI VirtualAlloc(void *addr, SIZE_T size, DWORD type, DWORD protect);
IMPORT BOOL WINAPI WriteConsoleW(HANDLE out, const WCHAR *text, DWORD count, DWORD *written,
                                 void *reserved);
IMPORT BOOL WINAPI WriteFile(HANDLE file, const void *data, DWORD size, DWORD *written,
                             void *overlapped);
IMPORT int WINAPI lstrlenA(const char *text);

/* Without a C runtime the compiler may still emit calls to these. */
void *memset(void *dst, int c, SIZE_T n) {
    volatile unsigned char *d = dst;
    while (n--) *d++ = (unsigned char)c;
    return dst;
}

void *memcpy(void *dst, const void *src, SIZE_T n) {
    volatile unsigned char *d = dst;
    const unsigned char *s = src;
    while (n--) *d++ = *s++;
    return dst;
}

static HANDLE out;

static void print(const char *text) {
    DWORD written;
    WriteFile(out, text, (DWORD)lstrlenA(text), &written, 0);
}

static void print_number(unsigned long long n) {
    char buf[24];
    int i = sizeof buf - 1;
    buf[i] = 0;
    do {
        buf[--i] = (char)('0' + n % 10);
        n /= 10;
    } while (n);
    print(buf + i);
}

/* A table of pointers: the linker emits base relocations for it, so it is
 * only right if the loader applied them. */
static const char *colours[] = {"red", "green", "blue"};
static volatile int colour_count = 3;

static int fail(const char *what) {
    print("FAILED: ");
    print(what);
    print("\n");
    return 1;
}

static int run(void) {
    out = GetStdHandle(STD_OUTPUT_HANDLE);
    print("Hello from a Windows program!\n");

    static const WCHAR unicode[] = L"Unicode text: perché così, città\n";
    DWORD written = 0;
    if (!WriteConsoleW(out, unicode, sizeof unicode / 2 - 1, &written, 0) ||
        written != sizeof unicode / 2 - 1)
        return fail("WriteConsoleW");

    print("Command line: ");
    print(GetCommandLineA());
    print("\n");

    print("Relocated table: ");
    for (int i = 0; i < colour_count; i++) {
        print(colours[i]);
        print(i < colour_count - 1 ? ", " : "\n");
    }

    /* The heap: zeroed memory, then a sum over it. */
    HANDLE heap = GetProcessHeap();
    unsigned *numbers = HeapAlloc(heap, HEAP_ZERO_MEMORY, 1000 * sizeof(unsigned));
    if (!numbers) return fail("HeapAlloc");
    for (int i = 0; i < 1000; i++)
        if (numbers[i] != 0) return fail("HEAP_ZERO_MEMORY");
    unsigned long long sum = 0;
    for (int i = 0; i < 1000; i++) numbers[i] = (unsigned)i + 1;
    for (int i = 0; i < 1000; i++) sum += numbers[i];
    if (!HeapFree(heap, 0, numbers)) return fail("HeapFree");
    print("Heap sum: ");
    print_number(sum);
    print("\n");

    /* Many small blocks, freed in another order. */
    void *blocks[64];
    for (int i = 0; i < 64; i++) {
        blocks[i] = HeapAlloc(heap, 0, (SIZE_T)(i * 37 + 1));
        if (!blocks[i]) return fail("HeapAlloc (small)");
        memset(blocks[i], i, (SIZE_T)(i * 37 + 1));
    }
    for (int i = 0; i < 64; i += 2) HeapFree(heap, 0, blocks[i]);
    for (int i = 1; i < 64; i += 2)
        if (((unsigned char *)blocks[i])[i * 37] != (unsigned char)i) return fail("heap blocks");

    /* Pages from VirtualAlloc. */
    char *pages = VirtualAlloc(0, 1 << 20, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (!pages) return fail("VirtualAlloc");
    pages[0] = 'F';
    pages[(1 << 20) - 1] = 'O';
    print("VirtualAlloc: 1 MiB ok\n");

    /* Thread local storage slots. */
    DWORD slot = TlsAlloc();
    if (!TlsSetValue(slot, pages) || TlsGetValue(slot) != pages) return fail("TLS slots");

    /* Looking up functions at run time. */
    HMODULE kernel32 = LoadLibraryA("kernel32.dll");
    if (!kernel32 || GetModuleHandleA("KERNEL32") != kernel32) return fail("LoadLibraryA");
    FARPROC get_heap = GetProcAddress(kernel32, "GetProcessHeap");
    if (!get_heap || (HANDLE)get_heap() != heap) return fail("GetProcAddress");
    if (GetProcAddress(kernel32, "NoSuchFunction")) return fail("GetProcAddress (missing)");
    print("GetProcAddress: ok\n");

    if (LoadLibraryA("nosuch.dll") || GetLastError() != ERROR_MOD_NOT_FOUND)
        return fail("LoadLibraryA (missing)");
    print("Missing DLL reported: error ");
    print_number(GetLastError());
    print("\n");

    print("All checks passed, exiting with code 42\n");
    return 0;
}

void start(void) {
    if (run()) ExitProcess(1);
    ExitProcess(42);
}
