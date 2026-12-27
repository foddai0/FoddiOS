/* The functions a 32-bit installer calls whose structures or out
 * parameters change size between 32 and 64 bits (ADR-0142): system
 * information under WOW64, out handles and pointers, the SLIST, a file
 * mapping, overlapped reads, tokens and SIDs, the registry and
 * NtQueryInformationProcess. Built for x86 only.
 *
 * Exit code 34 when every check passes.
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <winternl.h>
#include <psapi.h>
#include <sddl.h>
#include <shellapi.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

static int failures;

#define CHECK(cond, what)                                        \
    do {                                                         \
        if (!(cond)) {                                           \
            printf("FAILED: %s (error %lu)\n", what, GetLastError()); \
            failures++;                                          \
        }                                                        \
    } while (0)

static void system_info(void)
{
    SYSTEM_INFO si, native;
    GetSystemInfo(&si);
    GetNativeSystemInfo(&native);
    BOOL wow = FALSE;
    CHECK(IsWow64Process(GetCurrentProcess(), &wow) && wow, "IsWow64Process");
    CHECK(si.wProcessorArchitecture == PROCESSOR_ARCHITECTURE_INTEL, "GetSystemInfo: x86");
    CHECK(native.wProcessorArchitecture == PROCESSOR_ARCHITECTURE_AMD64,
          "GetNativeSystemInfo: x64");
    CHECK(si.dwPageSize == 4096 && si.dwAllocationGranularity == 65536 &&
              si.dwNumberOfProcessors >= 1,
          "SYSTEM_INFO sizes");
    STARTUPINFOW st;
    memset(&st, 0xcc, sizeof st);
    GetStartupInfoW(&st);
    CHECK(st.cb == sizeof st, "GetStartupInfoW");
    printf("x86 on x64 under WOW64, %lu processor(s)\n", si.dwNumberOfProcessors);
}

static void numbers(void)
{
    CHECK(MulDiv(10, 3, 2) == 15 && MulDiv(-5, 3, 2) == -8 && MulDiv(7, 1, 0) == -1, "MulDiv");
    int x = 5;
    PVOID e = EncodePointer(&x);
    CHECK(DecodePointer(e) == &x, "EncodePointer");
    static SLIST_HEADER head __attribute__((aligned(8)));
    static SLIST_ENTRY a __attribute__((aligned(8))), b __attribute__((aligned(8)));
    InitializeSListHead(&head);
    InterlockedPushEntrySList(&head, &a);
    PSLIST_ENTRY first = InterlockedPushEntrySList(&head, &b);
    CHECK(first == &a && head.Next.Next == &b && b.Next == &a && head.Depth == 2,
          "InterlockedPushEntrySList");
    printf("MulDiv, pointers and the SLIST work\n");
}

static void out_parameters(void)
{
    LPWSTR text = NULL;
    DWORD n = FormatMessageW(FORMAT_MESSAGE_ALLOCATE_BUFFER | FORMAT_MESSAGE_FROM_SYSTEM |
                                 FORMAT_MESSAGE_IGNORE_INSERTS,
                             NULL, ERROR_FILE_NOT_FOUND, 0, (LPWSTR)&text, 0, NULL);
    CHECK(n > 0 && text && text[0], "FormatMessageW with an allocated buffer");
    LocalFree(text);
    int argc = 0;
    LPWSTR *argv = CommandLineToArgvW(L"setup.exe \"two words\" --x", &argc);
    CHECK(argv && argc == 3 && wcscmp(argv[1], L"two words") == 0 && argv[3] == NULL,
          "CommandLineToArgvW");
    LocalFree(argv);
    HANDLE r = NULL, w = NULL, w2 = NULL;
    CHECK(CreatePipe(&r, &w, NULL, 0), "CreatePipe");
    CHECK(DuplicateHandle(GetCurrentProcess(), w, GetCurrentProcess(), &w2, 0, FALSE,
                          DUPLICATE_SAME_ACCESS),
          "DuplicateHandle");
    DWORD done = 0;
    char buf[8] = {0};
    CHECK(WriteFile(w2, "pipe", 4, &done, NULL) && done == 4, "writing the pipe");
    CHECK(ReadFile(r, buf, 4, &done, NULL) && done == 4 && memcmp(buf, "pipe", 4) == 0,
          "reading the pipe");
    CloseHandle(w2);
    CloseHandle(w);
    CloseHandle(r);
    HMODULE self = NULL;
    CHECK(GetModuleHandleExW(0, NULL, &self) && self == GetModuleHandleW(NULL),
          "GetModuleHandleExW");
    MODULEINFO mi;
    CHECK(K32GetModuleInformation(GetCurrentProcess(), self, &mi, sizeof mi) &&
              mi.lpBaseOfDll == (void *)self && mi.SizeOfImage > 0,
          "K32GetModuleInformation");
    printf("out handles and pointers come back in 4 bytes\n");
}

static void registry(void)
{
    HKEY key = NULL;
    DWORD disposition = 0;
    LONG e = RegCreateKeyExW(HKEY_CURRENT_USER, L"Software\\FoddiOS\\inst32", 0, NULL, 0,
                             KEY_ALL_ACCESS, NULL, &key, &disposition);
    CHECK(e == ERROR_SUCCESS && key, "RegCreateKeyExW");
    DWORD v = 34;
    CHECK(RegSetValueExW(key, L"version", 0, REG_DWORD, (BYTE *)&v, 4) == ERROR_SUCCESS,
          "RegSetValueExW");
    RegCloseKey(key);
    key = NULL;
    CHECK(RegOpenKeyExW(HKEY_CURRENT_USER, L"Software\\FoddiOS\\inst32", 0, KEY_READ, &key) ==
              ERROR_SUCCESS,
          "RegOpenKeyExW");
    DWORD got = 0, size = 4, kind = 0;
    CHECK(RegQueryValueExW(key, L"version", NULL, &kind, (BYTE *)&got, &size) ==
                  ERROR_SUCCESS &&
              kind == REG_DWORD && got == 34,
          "RegQueryValueExW");
    RegCloseKey(key);
    CHECK(RegDeleteKeyExW(HKEY_CURRENT_USER, L"Software\\FoddiOS\\inst32", 0, 0) ==
              ERROR_SUCCESS,
          "RegDeleteKeyExW");
    printf("registry keys come back as 32-bit handles\n");
}

static void token(void)
{
    HANDLE t = NULL;
    CHECK(OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &t), "OpenProcessToken");
    union {
        TOKEN_USER user;
        BYTE room[128];
    } u;
    DWORD n = 0;
    CHECK(GetTokenInformation(t, TokenUser, &u, sizeof u, &n) && n <= sizeof u,
          "GetTokenInformation(TokenUser)");
    LPWSTR text = NULL;
    CHECK(IsValidSid(u.user.User.Sid) && ConvertSidToStringSidW(u.user.User.Sid, &text) &&
              wcsncmp(text, L"S-1-", 4) == 0,
          "the user's SID");
    LocalFree(text);
    CloseHandle(t);
    printf("the token's user SID reads in 32-bit layout\n");
}

static void files(void)
{
    HANDLE m = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 65536, NULL);
    CHECK(m != NULL, "CreateFileMappingW");
    char *view = MapViewOfFile(m, FILE_MAP_WRITE, 0, 0, 0);
    CHECK(view != NULL, "MapViewOfFile");
    if (view) {
        strcpy(view + 4096, "mapped");
        CHECK(strcmp(view + 4096, "mapped") == 0, "writing the view");
        UnmapViewOfFile(view);
    }
    CloseHandle(m);
    WCHAR dir[MAX_PATH], path[MAX_PATH];
    GetTempPathW(MAX_PATH, dir);
    swprintf(path, MAX_PATH, L"%lsinst32.txt", dir);
    HANDLE f = CreateFileW(path, GENERIC_READ | GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                           FILE_FLAG_OVERLAPPED, NULL);
    CHECK(f != INVALID_HANDLE_VALUE, "CreateFileW");
    OVERLAPPED ow = {0};
    DWORD n = 0;
    BOOL ok = WriteFile(f, "0123456789", 10, NULL, &ow);
    CHECK((ok || GetLastError() == ERROR_IO_PENDING) && GetOverlappedResult(f, &ow, &n, TRUE) &&
              n == 10,
          "an overlapped write");
    OVERLAPPED orx = {0};
    orx.Offset = 4;
    orx.hEvent = CreateEventW(NULL, TRUE, FALSE, NULL);
    char buf[4] = {0};
    ok = ReadFile(f, buf, 3, NULL, &orx);
    CHECK((ok || GetLastError() == ERROR_IO_PENDING) && GetOverlappedResult(f, &orx, &n, TRUE) &&
              n == 3 && memcmp(buf, "456", 3) == 0 && orx.InternalHigh == 3 &&
              WaitForSingleObject(orx.hEvent, 0) == WAIT_OBJECT_0,
          "an overlapped read at an offset");
    CloseHandle(orx.hEvent);
    CloseHandle(f);
    DeleteFileW(path);
    printf("a file view and overlapped reads at an offset work\n");
}

static void process_information(void)
{
    typedef NTSTATUS(NTAPI * Query)(HANDLE, PROCESSINFOCLASS, PVOID, ULONG, PULONG);
    Query q = (Query)GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "NtQueryInformationProcess");
    CHECK(q != NULL, "NtQueryInformationProcess");
    if (!q)
        return;
    PROCESS_BASIC_INFORMATION pbi;
    ULONG n = 0;
    NTSTATUS s = q(GetCurrentProcess(), ProcessBasicInformation, &pbi, sizeof pbi, &n);
    void *peb;
    __asm__("movl %%fs:0x30, %0" : "=r"(peb));
    CHECK(s == 0 && n == sizeof pbi && pbi.UniqueProcessId == (ULONG_PTR)GetCurrentProcessId() &&
              pbi.PebBaseAddress == peb,
          "ProcessBasicInformation");
    printf("NtQueryInformationProcess answers in 32-bit layout\n");
}

int main(void)
{
    system_info();
    numbers();
    out_parameters();
    registry();
    token();
    files();
    process_information();
    if (failures) {
        printf("%d check(s) failed\n", failures);
        return 1;
    }
    printf("All 32-bit installer checks passed\n");
    return 34;
}
