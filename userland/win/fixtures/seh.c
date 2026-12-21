/*
 * Test program for structured exception handling in the FoddiOS Windows
 * subsystem: __try/__except and __try/__finally (compiled by clang the way
 * Visual C++ does it: .pdata unwind tables and __C_specific_handler), with
 * RaiseException, and processor exceptions (access violation, division by
 * zero, breakpoint). It needs no C runtime and runs unmodified on Windows.
 * The boot test checks its output and its exit code (51). It is also built
 * for 32-bit x86 (seh32.exe), where clang uses the x86 SEH chain and
 * _except_handler3 from msvcrt.dll.
 */

typedef unsigned long DWORD;
typedef int BOOL;
typedef void *HANDLE;
typedef __UINTPTR_TYPE__ ULONG_PTR;
/* EXCEPTION_RECORD.ExceptionInformation: after four pointer-sized fields. */
#define INFO_OFFSET (sizeof(void *) == 8 ? 0x20 : 0x14)

#define WINAPI __stdcall
#define IMPORT __declspec(dllimport)
#define STD_OUTPUT_HANDLE ((DWORD)-11)
#define EXCEPTION_EXECUTE_HANDLER 1
#define EXCEPTION_CONTINUE_SEARCH 0
#define EXCEPTION_CONTINUE_EXECUTION (-1)

/* As the Windows SDK headers define them: compiler intrinsics. */
struct _EXCEPTION_POINTERS;
unsigned long __cdecl _exception_code(void);
void *__cdecl _exception_info(void);
#define GetExceptionCode _exception_code
#define GetExceptionInformation() ((struct _EXCEPTION_POINTERS *)_exception_info())

IMPORT void WINAPI ExitProcess(unsigned int code);
IMPORT HANDLE WINAPI GetStdHandle(DWORD which);
IMPORT BOOL WINAPI WriteConsoleA(HANDLE h, const void *text, DWORD n, DWORD *written, void *r);
IMPORT void WINAPI RaiseException(DWORD code, DWORD flags, DWORD count, const ULONG_PTR *args);

static void print(const char *s) {
    DWORD n = 0, w;
    while (s[n]) n++;
    WriteConsoleA(GetStdHandle(STD_OUTPUT_HANDLE), s, n, &w, 0);
}

static void print_hex(const char *label, DWORD v) {
    char buf[64];
    int i = 0;
    while (label[i]) { buf[i] = label[i]; i++; }
    buf[i++] = '0';
    buf[i++] = 'x';
    for (int s = 28; s >= 0; s -= 4) buf[i++] = "0123456789ABCDEF"[(v >> s) & 15];
    buf[i++] = '\n';
    buf[i] = 0;
    print(buf);
}

static volatile int finally_count;
static volatile DWORD seen_code;
static volatile ULONG_PTR seen_arg;

/* Raises three calls deep, through a __finally on the way. */
__declspec(noinline) static void level3(void) {
    ULONG_PTR args[2] = {7, 0x1234};
    RaiseException(0xE0000042, 0, 2, args);
    print("FAILED: RaiseException returned\n");
}

__declspec(noinline) static void level2(void) {
    __try {
        level3();
    } __finally {
        finally_count++;
        print("finally block ran during the unwind\n");
    }
}

__declspec(noinline) static void level1(void) {
    level2();
    print("FAILED: level2 returned\n");
}

static int filter(DWORD code, struct _EXCEPTION_POINTERS *p) {
    seen_code = code;
    seen_arg = ((ULONG_PTR *)(((char **)p)[0] + INFO_OFFSET))[1];
    return code == 0xE0000042 ? EXCEPTION_EXECUTE_HANDLER : EXCEPTION_CONTINUE_SEARCH;
}

static volatile int *volatile null_pointer;
static volatile int zero;

/* Clang (like MSVC without /EHa) only expects calls to raise inside a
 * __try, so each faulting instruction lives in a function of its own. */
__declspec(noinline) static void write_null(void) { *null_pointer = 1; }
__declspec(noinline) static int divide(int a) { return a / zero; }
__declspec(noinline) static void breakpoint(void) { __debugbreak(); }

/* Access violation information: [0] is 1 for a write, [1] the address. */
static int av_filter(struct _EXCEPTION_POINTERS *p) {
    ULONG_PTR *info = (ULONG_PTR *)(((char **)p)[0] + INFO_OFFSET);
    seen_arg = (info[0] == 1 && info[1] == 0) ? 1 : 0;
    return EXCEPTION_EXECUTE_HANDLER;
}

static int continue_filter(DWORD code) {
    return code == 0xE0000001 ? EXCEPTION_CONTINUE_EXECUTION : EXCEPTION_CONTINUE_SEARCH;
}

void start(void) {
    int ok = 1;
    __try {
        level1();
    } __except (filter(GetExceptionCode(), GetExceptionInformation())) {
        print_hex("caught exception ", GetExceptionCode());
    }
    if (seen_code != 0xE0000042 || seen_arg != 0x1234 || finally_count != 1) {
        print("FAILED: wrong code, argument or finally count\n");
        ok = 0;
    }

    /* A filter that continues execution after the RaiseException call. */
    volatile int after = 0;
    __try {
        RaiseException(0xE0000001, 0, 0, 0);
        after = 1;
    } __except (continue_filter(GetExceptionCode())) {
        print("FAILED: handler of a continued exception ran\n");
        ok = 0;
    }
    if (after) print("execution continued after RaiseException\n");
    else ok = 0;

    /* An exception the inner __except does not want goes to the outer one. */
    volatile int inner_ran = 0;
    __try {
        __try {
            RaiseException(0xE0000002, 0, 0, 0);
        } __except (GetExceptionCode() == 0xE0000003 ? EXCEPTION_EXECUTE_HANDLER
                                                     : EXCEPTION_CONTINUE_SEARCH) {
            inner_ran = 1;
        }
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        print_hex("outer handler caught ", GetExceptionCode());
    }
    if (inner_ran) ok = 0;

    /* Processor exceptions: a write through a null pointer, an integer
     * division by zero and a breakpoint instruction. */
    __try {
        write_null();
        print("FAILED: null write did not fault\n");
        ok = 0;
    } __except (GetExceptionCode() == 0xC0000005 ? av_filter(GetExceptionInformation())
                                                 : EXCEPTION_CONTINUE_SEARCH) {
        print_hex("caught access violation ", GetExceptionCode());
    }
    if (seen_arg != 1) ok = 0;

    __try {
        seen_code = (DWORD)divide(7);
        print("FAILED: division by zero did not fault\n");
        ok = 0;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        print_hex("caught division by zero ", GetExceptionCode());
        if (GetExceptionCode() != 0xC0000094) ok = 0;
    }

    __try {
        breakpoint();
        print("FAILED: breakpoint did not fault\n");
        ok = 0;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        print_hex("caught breakpoint ", GetExceptionCode());
        if (GetExceptionCode() != 0x80000003) ok = 0;
    }

    print(ok ? "All exception checks passed\n" : "FAILED\n");
    ExitProcess(ok ? 51 : 1);
}
