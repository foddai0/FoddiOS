/*
 * A DLL for the FoddiOS Windows subsystem's DLL test (dlls.exe): exported
 * functions and data, DllMain notifications, a function that throws a C++
 * exception for its caller to catch (the unwinder crosses from the DLL's
 * frames into the program's), and a call back into the program. Built by
 * MinGW-w64 G++ as mathlib.dll.
 */
#include <stdexcept>
#include <windows.h>

extern "C" {

__declspec(dllexport) int mathlib_attached;  /* DLL_PROCESS_ATTACH calls */
__declspec(dllexport) int mathlib_threads;   /* DLL_THREAD_ATTACH calls */
__declspec(dllexport) extern const char mathlib_name[] = "mathlib";

__declspec(dllexport) int add(int a, int b) { return a + b; }

__declspec(dllexport) long long power(int base, int exponent) {
    long long r = 1;
    while (exponent-- > 0) r *= base;
    return r;
}

/* Calls back into the program, `n` times. */
__declspec(dllexport) int apply(int (*f)(int), int n) {
    int sum = 0;
    for (int i = 1; i <= n; i++) sum += f(i);
    return sum;
}

/* Throws: the program catches it. */
__declspec(dllexport) void fail_with(int code) {
    if (code > 0) throw std::out_of_range("mathlib");
}

BOOL WINAPI DllMain(HINSTANCE instance, DWORD reason, LPVOID reserved) {
    (void)instance;
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) mathlib_attached++;
    if (reason == DLL_THREAD_ATTACH) mathlib_threads++;
    return TRUE;
}
}
