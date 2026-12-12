/*
 * Test program for DLL files in the FoddiOS Windows subsystem: a DLL
 * imported at load time (mathlib.dll), one loaded at run time with
 * LoadLibrary (plugin.dll, which imports mathlib.dll too), exports by name
 * and ordinal, exported data, DllMain notifications for processes and
 * threads, module handles and file names, and a C++ exception thrown in a
 * DLL and caught in the program. Built by MinGW-w64 G++; runs unmodified
 * on Windows. The boot test checks its output and its exit code (39).
 */
#include <stdio.h>
#include <string.h>
#include <windows.h>

#include <stdexcept>

extern "C" {
__declspec(dllimport) int add(int a, int b);
__declspec(dllimport) long long power(int base, int exponent);
__declspec(dllimport) int apply(int (*f)(int), int n);
__declspec(dllimport) void fail_with(int code);
__declspec(dllimport) int mathlib_attached;
__declspec(dllimport) int mathlib_threads;
__declspec(dllimport) extern const char mathlib_name[];
}

static int ok = 1;
static void check(int cond, const char *what) {
    if (!cond) {
        printf("FAILED: %s\n", what);
        ok = 0;
    }
}

static int square(int x) { return x * x; }

static DWORD WINAPI worker(void *param) {
    (void)param;
    return (DWORD)add(1, 2);
}

static int caught(void) {
    try {
        fail_with(7);
    } catch (const std::out_of_range &e) {
        return strcmp(e.what(), "mathlib") == 0;
    }
    return 0;
}

int main(void) {
    /* 1. The DLL imported at load time. */
    check(mathlib_attached == 1, "DllMain(DLL_PROCESS_ATTACH) ran once");
    check(add(2, 3) == 5 && power(2, 40) == (1LL << 40), "functions of the DLL");
    check(strcmp(mathlib_name, "mathlib") == 0, "data exported by the DLL");
    int sum = apply(square, 4);
    printf("mathlib: add 5, power 2^40, callback sum %d\n", sum);
    check(sum == 30, "the DLL calls back into the program");
    check(caught(), "an exception thrown in the DLL is caught in the program");
    printf("exception from the DLL caught\n");

    HMODULE m = GetModuleHandleA("mathlib.dll");
    check(m != NULL && GetModuleHandleA("MATHLIB") == m, "GetModuleHandle of the DLL");
    check(GetProcAddress(m, "add") == (FARPROC)add, "GetProcAddress in the DLL");
    char path[MAX_PATH];
    DWORD n = GetModuleFileNameA(m, path, sizeof path);
    const char *file = strrchr(path, '\\');
    check(n > 0 && file && _stricmp(file + 1, "mathlib.dll") == 0, "GetModuleFileName of the DLL");
    HMODULE from_address = NULL;
    check(GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                             (LPCSTR)(void *)add, &from_address) &&
              from_address == m,
          "GetModuleHandleEx from an address in the DLL");

    /* 2. A thread: DllMain(DLL_THREAD_ATTACH). */
    HANDLE t = CreateThread(NULL, 0, worker, NULL, 0, NULL);
    DWORD code = 0;
    check(WaitForSingleObject(t, 30000) == WAIT_OBJECT_0 && GetExitCodeThread(t, &code) && code == 3,
          "a thread calls the DLL");
    CloseHandle(t);
    check(mathlib_threads == 1, "DllMain(DLL_THREAD_ATTACH)");

    /* 3. A DLL loaded at run time. */
    HMODULE plugin = LoadLibraryA("plugin.dll");
    check(plugin != NULL, "LoadLibrary");
    if (plugin) {
        int (*answer)(void) = (int (*)(void))GetProcAddress(plugin, "plugin_answer");
        int (*by_ordinal)(void) = (int (*)(void))GetProcAddress(plugin, MAKEINTRESOURCEA(1));
        int (*plugin_check)(void) = (int (*)(void))GetProcAddress(plugin, MAKEINTRESOURCEA(7));
        check(answer && answer() == 42, "GetProcAddress by name");
        check(by_ordinal == answer, "GetProcAddress by ordinal");
        check(plugin_check && plugin_check(), "the plugin shares mathlib.dll with the program");
        check(LoadLibraryA("plugin") == plugin, "a second LoadLibrary returns the same module");
        check(GetProcAddress(plugin, "nothing") == NULL && GetLastError() == ERROR_PROC_NOT_FOUND,
              "a missing export");
        printf("plugin answered %d\n", answer ? answer() : -1);
    }
    check(LoadLibraryA("absent.dll") == NULL && GetLastError() == ERROR_MOD_NOT_FOUND, "a missing DLL");
    check(mathlib_attached == 1, "mathlib.dll was loaded once");

    puts(ok ? "All DLL checks passed" : "FAILED");
    return ok ? 39 : 1;
}
