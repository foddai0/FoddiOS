/*
 * A DLL that dlls.exe loads at run time with LoadLibrary: it imports
 * mathlib.dll itself and exports one function by name and by ordinal
 * (see plugin.def). Built by MinGW-w64 GCC as plugin.dll.
 */
#include <stdio.h>
#include <windows.h>

__declspec(dllimport) int add(int a, int b);
__declspec(dllimport) int mathlib_attached;

static int loaded;

int plugin_answer(void) { return add(40, 2) + loaded * 0; }

int plugin_check(void) { return loaded == 1 && mathlib_attached == 1; }

BOOL WINAPI DllMain(HINSTANCE instance, DWORD reason, LPVOID reserved) {
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) {
        loaded++;
        char path[MAX_PATH];
        GetModuleFileNameA(instance, path, sizeof path);
        printf("plugin loaded from %s\n", path);
    }
    return TRUE;
}
