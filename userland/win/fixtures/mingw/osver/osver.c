/*
 * Test program for versions and the native API in the FoddiOS Windows
 * subsystem: its own version resource (GetFileVersionInfo, VerQueryValue,
 * also of a copy of itself that is not loaded), the Windows version
 * through RtlGetVersion, GetVersionEx, GetVersion, VerifyVersionInfo and
 * the registry (its manifest declares Windows 10, so all must say
 * 10.0.19045), and ntdll functions: status codes, process, system and
 * object queries, counted strings.
 * Built by MinGW-w64 GCC; runs unmodified on Windows (where the build
 * number may differ). The boot test checks its output and its exit code
 * (58).
 */
#include <stdio.h>
#include <string.h>
#include <wchar.h>
#include <windows.h>
#include <winternl.h>
#include <versionhelpers.h>

static int ok = 1;
static void check(int cond, const char *what) {
    if (!cond) {
        printf("FAILED: %s (error %lu)\n", what, GetLastError());
        ok = 0;
    }
}

NTSTATUS NTAPI RtlGetVersion(PRTL_OSVERSIONINFOW info);
ULONG NTAPI RtlNtStatusToDosError(NTSTATUS status);
NTSTATUS NTAPI RtlUnicodeStringToAnsiString(PANSI_STRING dst, PCUNICODE_STRING src, BOOLEAN allocate);
VOID NTAPI RtlFreeAnsiString(PANSI_STRING s);
LONG NTAPI RtlCompareUnicodeString(PCUNICODE_STRING a, PCUNICODE_STRING b, BOOLEAN ignore_case);

static void version_resource(const char *label, const WCHAR *path) {
    DWORD handle = 1;
    DWORD size = GetFileVersionInfoSizeW(path, &handle);
    check(size > 0 && handle == 0, "GetFileVersionInfoSize");
    static char block[8192];
    check(size <= sizeof block && GetFileVersionInfoW(path, 0, sizeof block, block), "GetFileVersionInfo");
    VS_FIXEDFILEINFO *fixed = NULL;
    UINT len = 0;
    check(VerQueryValueW(block, L"\\", (void **)&fixed, &len) && len == sizeof *fixed, "VerQueryValue \\");
    if (!fixed)
        return;
    check(fixed->dwSignature == 0xFEEF04BD, "VS_FIXEDFILEINFO signature");
    WORD *translation = NULL;
    check(VerQueryValueW(block, L"\\VarFileInfo\\Translation", (void **)&translation, &len) && len == 4,
          "the translation table");
    WCHAR *product = NULL;
    check(VerQueryValueW(block, L"\\StringFileInfo\\040904b0\\ProductName", (void **)&product, &len),
          "ProductName");
    char *ansi = NULL;
    check(VerQueryValueA(block, "\\StringFileInfo\\040904B0\\FileDescription", (void **)&ansi, &len),
          "FileDescription (ANSI)");
    check(!VerQueryValueW(block, L"\\StringFileInfo\\040904b0\\NoSuchValue", (void **)&product, &len),
          "a value that is not there");
    VerQueryValueW(block, L"\\StringFileInfo\\040904b0\\ProductName", (void **)&product, &len);
    printf("%s: file version %u.%u.%u.%u, language %04x/%u, %ls, %s\n", label,
           HIWORD(fixed->dwFileVersionMS), LOWORD(fixed->dwFileVersionMS), HIWORD(fixed->dwFileVersionLS),
           LOWORD(fixed->dwFileVersionLS), translation ? translation[0] : 0, translation ? translation[1] : 0,
           product ? product : L"?", ansi ? ansi : "?");
}

static void os_version(void) {
    RTL_OSVERSIONINFOW rtl = {sizeof rtl};
    check(RtlGetVersion(&rtl) == 0, "RtlGetVersion");
    printf("RtlGetVersion: %lu.%lu.%lu\n", rtl.dwMajorVersion, rtl.dwMinorVersion, rtl.dwBuildNumber);

    OSVERSIONINFOEXW ex = {sizeof ex};
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wdeprecated-declarations"
    check(GetVersionExW((OSVERSIONINFOW *)&ex), "GetVersionEx");
    DWORD v = GetVersion();
#pragma GCC diagnostic pop
    printf("GetVersionEx: %lu.%lu.%lu, workstation %d\n", ex.dwMajorVersion, ex.dwMinorVersion,
           ex.dwBuildNumber, ex.wProductType == VER_NT_WORKSTATION);
    printf("GetVersion: %lu.%lu.%lu\n", v & 0xff, (v >> 8) & 0xff, v >> 16);

    DWORD major = 0, build_size = 0;
    char build[16] = {0};
    DWORD size = sizeof major;
    const char *cv = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
    RegGetValueA(HKEY_LOCAL_MACHINE, cv, "CurrentMajorVersionNumber", RRF_RT_REG_DWORD, NULL, &major, &size);
    build_size = sizeof build;
    RegGetValueA(HKEY_LOCAL_MACHINE, cv, "CurrentBuildNumber", RRF_RT_REG_SZ, NULL, build, &build_size);
    printf("registry: %lu.0.%s\n", major, build);
    check(rtl.dwMajorVersion == ex.dwMajorVersion && rtl.dwBuildNumber == ex.dwBuildNumber &&
              rtl.dwMajorVersion == (v & 0xff) && rtl.dwBuildNumber == (v >> 16) && major == rtl.dwMajorVersion &&
              (DWORD)atoi(build) == rtl.dwBuildNumber,
          "every way of asking gives the same version");

    printf("IsWindows10OrGreater: %s, IsWindowsServer: %s\n", IsWindows10OrGreater() ? "yes" : "no",
           IsWindowsServer() ? "yes" : "no");
    OSVERSIONINFOEXW want = {sizeof want};
    want.dwMajorVersion = 11;
    DWORDLONG mask = VerSetConditionMask(0, VER_MAJORVERSION, VER_GREATER_EQUAL);
    check(!VerifyVersionInfoW(&want, VER_MAJORVERSION, mask) && GetLastError() == ERROR_OLD_WIN_VERSION,
          "not Windows 11");
    want.dwMajorVersion = 10;
    want.dwBuildNumber = 19041;
    mask = VerSetConditionMask(mask, VER_BUILDNUMBER, VER_GREATER_EQUAL);
    check(VerifyVersionInfoW(&want, VER_MAJORVERSION | VER_BUILDNUMBER, mask), "build 19041 or later");
    char marker[64] = {0};
    size = sizeof marker;
    check(RegGetValueA(HKEY_LOCAL_MACHINE, cv, "FoddiOS", RRF_RT_REG_SZ, NULL, marker, &size) == 0 ||
              rtl.dwBuildNumber != 19045,
          "the FoddiOS marker in the registry");
}

static void native(void) {
    check(RtlNtStatusToDosError(0xC0000034) == ERROR_FILE_NOT_FOUND &&
              RtlNtStatusToDosError(0xC0000022) == ERROR_ACCESS_DENIED,
          "RtlNtStatusToDosError");

    ULONG_PTR peb;
    __asm__("mov %%gs:0x60, %0" : "=r"(peb)); /* the TEB's PEB pointer */
    PROCESS_BASIC_INFORMATION pbi;
    ULONG len = 0;
    check(NtQueryInformationProcess(GetCurrentProcess(), ProcessBasicInformation, &pbi, sizeof pbi, &len) == 0 &&
              len == sizeof pbi,
          "NtQueryInformationProcess");
    check((DWORD)(ULONG_PTR)pbi.UniqueProcessId == GetCurrentProcessId() &&
              (ULONG_PTR)pbi.PebBaseAddress == peb,
          "the process id and the PEB");
    ULONG_PTR debug_port = 1;
    check(NtQueryInformationProcess(GetCurrentProcess(), ProcessDebugPort, &debug_port, sizeof debug_port, NULL) ==
                  0 &&
              debug_port == 0,
          "no debugger");

    SYSTEM_BASIC_INFORMATION sbi;
    check(NtQuerySystemInformation(SystemBasicInformation, &sbi, sizeof sbi, &len) == 0, "SystemBasicInformation");
    check(NtQuerySystemInformation(SystemBasicInformation, &sbi, 8, &len) == (NTSTATUS)0xC0000004 &&
              len == sizeof sbi,
          "a buffer too small gets STATUS_INFO_LENGTH_MISMATCH and the size");

    HANDLE e = CreateEventA(NULL, FALSE, FALSE, NULL);
    union {
        PUBLIC_OBJECT_TYPE_INFORMATION info;
        char room[256];
    } type;
    check(NtQueryObject(e, ObjectTypeInformation, &type, sizeof type, &len) == 0, "NtQueryObject");
    printf("an event's type is %.*ls\n", (int)(type.info.TypeName.Length / 2), type.info.TypeName.Buffer);
    CloseHandle(e);

    UNICODE_STRING a, b;
    RtlInitUnicodeString(&a, L"Ciao FoddiOS");
    RtlInitUnicodeString(&b, L"CIAO foddios");
    check(a.Length == 24 && a.MaximumLength == 26, "RtlInitUnicodeString");
    check(RtlCompareUnicodeString(&a, &b, TRUE) == 0 && RtlCompareUnicodeString(&a, &b, FALSE) != 0,
          "RtlCompareUnicodeString");
    ANSI_STRING s;
    check(RtlUnicodeStringToAnsiString(&s, &a, TRUE) == 0 && s.Length == 12 && !memcmp(s.Buffer, "Ciao FoddiOS", 12),
          "RtlUnicodeStringToAnsiString");
    RtlFreeAnsiString(&s);
    printf("native API checks done\n");
}

int main(void) {
    WCHAR self[MAX_PATH];
    GetModuleFileNameW(NULL, self, MAX_PATH);
    version_resource("this program", self);
    /* A copy that is not loaded is read from the file. */
    CreateDirectoryW(L"C:\\OsVer", NULL);
    check(CopyFileW(self, L"C:\\OsVer\\copy.exe", FALSE), "a copy of the program");
    version_resource("its copy", L"C:\\OsVer\\copy.exe");
    DeleteFileW(L"C:\\OsVer\\copy.exe");
    RemoveDirectoryW(L"C:\\OsVer");
    os_version();
    native();
    if (ok)
        printf("All version checks passed\n");
    return 58;
}
