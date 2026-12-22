/*
 * Test program for time, system information and user folders in the
 * FoddiOS Windows subsystem: the time zone and conversions between UTC
 * and local time (kernel32 and the C runtime), strftime, processors and
 * caches, memory, the computer's names, the Windows directories and the
 * known folders of the user profile.
 * Built by MinGW-w64 GCC; runs unmodified on Windows (in the Central
 * European time zone). The boot test checks its output and its exit code
 * (60).
 */
#include <locale.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <wchar.h>
#include <windows.h>
#include <knownfolders.h>
#include <shlobj.h>
#include <userenv.h>

static int ok = 1;
static void check(int cond, const char *what) {
    if (!cond) {
        printf("FAILED: %s (error %lu)\n", what, GetLastError());
        ok = 0;
    }
}

static SYSTEMTIME st(WORD y, WORD mo, WORD d, WORD h, WORD mi) {
    SYSTEMTIME s = {y, mo, 0, d, h, mi, 0, 0};
    return s;
}

static void times(void) {
    TIME_ZONE_INFORMATION tz;
    DWORD id = GetTimeZoneInformation(&tz);
    check(id == TIME_ZONE_ID_STANDARD || id == TIME_ZONE_ID_DAYLIGHT, "GetTimeZoneInformation");
    check(tz.Bias == -60 && tz.DaylightBias == -60 && tz.StandardDate.wMonth == 10 && tz.DaylightDate.wMonth == 3,
          "Central European rules");
    DYNAMIC_TIME_ZONE_INFORMATION dz;
    check(GetDynamicTimeZoneInformation(&dz) == id, "GetDynamicTimeZoneInformation");
    char key[64];
    WideCharToMultiByte(CP_UTF8, 0, dz.TimeZoneKeyName, -1, key, sizeof key, NULL, NULL);
    printf("time zone %s, bias %ld\n", key, tz.Bias);

    SYSTEMTIME utc = st(2026, 7, 1, 10, 0), local, back;
    check(SystemTimeToTzSpecificLocalTime(NULL, &utc, &local) && local.wHour == 12, "summer time");
    check(TzSpecificLocalTimeToSystemTime(NULL, &local, &back) && back.wHour == 10, "summer time back");
    utc = st(2026, 12, 17, 13, 5);
    check(SystemTimeToTzSpecificLocalTime(&tz, &utc, &local) && local.wHour == 14 && local.wDayOfWeek == 4,
          "winter time");
    /* The changes in 2026: 29 March and 25 October at 01:00 UTC. */
    utc = st(2026, 3, 29, 0, 59);
    SystemTimeToTzSpecificLocalTime(NULL, &utc, &local);
    check(local.wHour == 1 && local.wMinute == 59, "before the spring change");
    utc = st(2026, 3, 29, 1, 0);
    SystemTimeToTzSpecificLocalTime(NULL, &utc, &local);
    check(local.wHour == 3, "after the spring change");
    utc = st(2026, 10, 25, 1, 0);
    SystemTimeToTzSpecificLocalTime(NULL, &utc, &local);
    check(local.wHour == 2, "after the autumn change");

    FILETIME ft, ft2;
    utc = st(2026, 12, 17, 13, 5);
    check(SystemTimeToFileTime(&utc, &ft), "SystemTimeToFileTime");
    check(FileTimeToSystemTime(&ft, &back) && back.wDay == 17 && back.wDayOfWeek == 4 && back.wMinute == 5,
          "FileTimeToSystemTime");
    WORD dd, dt;
    check(FileTimeToDosDateTime(&ft, &dd, &dt) && DosDateTimeToFileTime(dd, dt, &ft2) && CompareFileTime(&ft, &ft2) == 0,
          "DOS date and time");
    SYSTEMTIME bad = st(2026, 2, 30, 0, 0);
    check(!SystemTimeToFileTime(&bad, &ft2), "30 February is refused");

    SYSTEMTIME now_utc, now_local;
    GetSystemTime(&now_utc);
    GetLocalTime(&now_local);
    int diff = ((now_local.wHour - now_utc.wHour + 24) % 24);
    check(diff == 1 || diff == 2, "GetLocalTime is one or two hours ahead");
    printf("UTC and local time conversions work\n");
}

static void c_times(void) {
    struct tm tm = {9, 5, 13, 17, 11, 126, 0, 0, 0};
    time_t t = _mkgmtime(&tm);
    check(t == 1797512709, "_mkgmtime");
    check(tm.tm_wday == 4 && tm.tm_yday == 350, "_mkgmtime fills the day fields");
    struct tm *lt = localtime(&t);
    check(lt && lt->tm_hour == 14 && lt->tm_isdst == 0, "localtime in winter");
    char text[128];
    strftime(text, sizeof text, "%Y-%m-%d %H:%M:%S %a %b %j %U %W", lt);
    printf("strftime: %s\n", text);
    printf("asctime: %s", asctime(lt));
    time_t summer = 1782900000;
    lt = localtime(&summer);
    check(lt && lt->tm_hour == 12 && lt->tm_isdst == 1, "localtime in summer");
    struct tm m = {0, 0, 12, 1, 6, 126, 0, 0, -1};
    check(mktime(&m) == summer && m.tm_isdst == 1, "mktime decides daylight time");
    struct tm over = {0, 0, 0, 32, 11, 126, 0, 0, 0};
    _mkgmtime(&over);
    check(over.tm_mon == 0 && over.tm_mday == 1 && over.tm_year == 127, "mktime normalizes fields");
    _tzset();
    check(_timezone == -3600 && _daylight == 1, "_timezone and _daylight");
    check(time(NULL) > 1797000000, "time");

    setlocale(LC_TIME, "it-IT");
    strftime(text, sizeof text, "%A %d %B %Y, %x %X", localtime(&t));
    check(strcmp(text, "gioved\xc3\xac 17 dicembre 2026, 17/12/2026 14:05:09") == 0, "Italian strftime");
    setlocale(LC_TIME, "C");
    check(strftime(text, 5, "%Y-%m-%d", localtime(&t)) == 0, "strftime into a short buffer");
    printf("C runtime time functions work\n");
}

static void system_info(void) {
    SYSTEM_INFO si;
    GetSystemInfo(&si);
    DWORD n = si.dwNumberOfProcessors;
    char env[16];
    GetEnvironmentVariableA("NUMBER_OF_PROCESSORS", env, sizeof env);
    check(n >= 1 && GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) == n && (DWORD)atoi(env) == n,
          "processor counts");

    DWORD len = 0;
    check(!GetLogicalProcessorInformation(NULL, &len) && GetLastError() == ERROR_INSUFFICIENT_BUFFER,
          "size of the processor information");
    SYSTEM_LOGICAL_PROCESSOR_INFORMATION *info = malloc(len);
    check(GetLogicalProcessorInformation(info, &len), "GetLogicalProcessorInformation");
    DWORD cores = 0, l1 = 0, nodes = 0;
    for (DWORD i = 0; i < len / sizeof *info; i++) {
        if (info[i].Relationship == RelationProcessorCore) cores++;
        if (info[i].Relationship == RelationNumaNode) nodes++;
        if (info[i].Relationship == RelationCache && info[i].Cache.Level == 1 && info[i].Cache.Type == CacheData &&
            info[i].Cache.Size >= 4096 && info[i].Cache.LineSize >= 32)
            l1++;
    }
    check(cores == n && nodes == 1 && l1 >= 1, "cores, nodes and caches");
    free(info);

    len = 0;
    GetLogicalProcessorInformationEx(RelationAll, NULL, &len);
    char *ex = malloc(len);
    check(GetLogicalProcessorInformationEx(RelationAll, (void *)ex, &len), "GetLogicalProcessorInformationEx");
    DWORD excores = 0, active = 0;
    for (DWORD at = 0; at < len;) {
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX *e = (void *)(ex + at);
        if (e->Relationship == RelationProcessorCore) excores++;
        if (e->Relationship == RelationGroup) active = e->Group.GroupInfo[0].ActiveProcessorCount;
        if (e->Size == 0) break;
        at += e->Size;
    }
    check(excores == n && active == n, "the Ex list agrees");
    free(ex);

    MEMORYSTATUSEX mem = {sizeof mem};
    check(GlobalMemoryStatusEx(&mem), "GlobalMemoryStatusEx");
    check(mem.ullTotalPhys >= (64ull << 20) && mem.ullAvailPhys <= mem.ullTotalPhys && mem.dwMemoryLoad <= 100 &&
              mem.ullTotalVirtual > (1ull << 40),
          "memory numbers");
    ULONGLONG kb = 0;
    check(GetPhysicallyInstalledSystemMemory(&kb) && kb == mem.ullTotalPhys / 1024, "installed memory");
    MEMORYSTATUSEX wrong = {0};
    check(!GlobalMemoryStatusEx(&wrong), "a MEMORYSTATUSEX without its size is refused");
    printf("processors, caches and memory agree\n");

    wchar_t name[64];
    DWORD size = 0;
    check(!GetComputerNameExW(ComputerNameDnsHostname, NULL, &size) && GetLastError() == ERROR_MORE_DATA &&
              size == 8,
          "size of the host name");
    size = 64;
    check(GetComputerNameExW(ComputerNameDnsHostname, name, &size) && size == 7 && !wcscmp(name, L"foddios"),
          "DNS host name");
    char dir[MAX_PATH];
    check(GetWindowsDirectoryA(dir, MAX_PATH) == 10 && !strcmp(dir, "C:\\Windows"), "GetWindowsDirectory");
    check(GetSystemDirectoryA(dir, MAX_PATH) && !strcmp(dir, "C:\\Windows\\System32"), "GetSystemDirectory");
    printf("host name %ls, Windows in %s\n", name, "C:\\Windows");
}

/* `a` and `b` name the same folder. */
static int same(const wchar_t *a, const wchar_t *b) {
    return _wcsicmp(a, b) == 0;
}

static void folders(void) {
    wchar_t profile[MAX_PATH], expect[MAX_PATH], path[MAX_PATH], env[MAX_PATH];
    DWORD size = MAX_PATH;
    check(GetUserProfileDirectoryW(GetCurrentProcessToken(), profile, &size), "GetUserProfileDirectory");
    GetEnvironmentVariableW(L"USERPROFILE", env, MAX_PATH);
    check(same(profile, env), "the profile matches USERPROFILE");

    PWSTR docs = NULL;
    check(SHGetKnownFolderPath(&FOLDERID_Documents, 0, NULL, &docs) == S_OK, "SHGetKnownFolderPath");
    swprintf(expect, MAX_PATH, L"%ls\\Documents", profile);
    check(docs && same(docs, expect), "Documents");
    PWSTR down = NULL;
    check(SHGetKnownFolderPath(&FOLDERID_Downloads, 0, NULL, &down) == S_OK, "Downloads");
    DWORD attr = down ? GetFileAttributesW(down) : INVALID_FILE_ATTRIBUTES;
    check(attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_DIRECTORY), "Downloads exists");
    PWSTR none = (PWSTR)1;
    GUID unknown = {0x12345678, 1, 2, {3, 4, 5, 6, 7, 8, 9, 10}};
    check(FAILED(SHGetKnownFolderPath(&unknown, 0, NULL, &none)) && none == NULL, "an unknown folder");

    check(SHGetFolderPathW(NULL, CSIDL_APPDATA, NULL, 0, path) == S_OK, "CSIDL_APPDATA");
    GetEnvironmentVariableW(L"APPDATA", env, MAX_PATH);
    check(same(path, env), "APPDATA");
    check(SHGetFolderPathW(NULL, CSIDL_LOCAL_APPDATA, NULL, 0, path) == S_OK, "CSIDL_LOCAL_APPDATA");
    GetEnvironmentVariableW(L"LOCALAPPDATA", env, MAX_PATH);
    check(same(path, env), "LOCALAPPDATA");
    check(SHGetFolderPathW(NULL, CSIDL_DESKTOPDIRECTORY, NULL, 0, path) == S_OK, "CSIDL_DESKTOPDIRECTORY");
    swprintf(expect, MAX_PATH, L"%ls\\Desktop", profile);
    check(same(path, expect), "Desktop");
    check(SHGetFolderPathW(NULL, 0x7777, NULL, 0, path) == E_INVALIDARG, "an unknown CSIDL");

    /* A file round trip in Documents, and nested folders. */
    swprintf(path, MAX_PATH, L"%ls\\SysTest\\a\\b", docs);
    check(SHCreateDirectoryExW(NULL, path, NULL) == ERROR_SUCCESS, "SHCreateDirectoryEx");
    check(SHCreateDirectoryExW(NULL, path, NULL) == ERROR_ALREADY_EXISTS, "SHCreateDirectoryEx again");
    wchar_t file[MAX_PATH];
    swprintf(file, MAX_PATH, L"%ls\\nota.txt", path);
    HANDLE h = CreateFileW(file, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD done = 0;
    check(h != INVALID_HANDLE_VALUE && WriteFile(h, "in Documents", 12, &done, NULL) && done == 12, "write");
    CloseHandle(h);
    char back[16] = {0};
    h = CreateFileW(file, GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
    check(h != INVALID_HANDLE_VALUE && ReadFile(h, back, 15, &done, NULL) && !strcmp(back, "in Documents"), "read");
    CloseHandle(h);
    DeleteFileW(file);
    RemoveDirectoryW(path);
    swprintf(path, MAX_PATH, L"%ls\\SysTest\\a", docs);
    RemoveDirectoryW(path);
    swprintf(path, MAX_PATH, L"%ls\\SysTest", docs);
    check(RemoveDirectoryW(path), "remove the test folders");
    char shown[MAX_PATH];
    WideCharToMultiByte(CP_UTF8, 0, docs + wcslen(profile), -1, shown, MAX_PATH, NULL, NULL);
    printf("known folders work, documents in <profile>%s\n", shown);
    CoTaskMemFree(docs);
    CoTaskMemFree(down);
}

/* Removes the profile folders this program made, deepest first, so the
   disk looks as before (folders still in use stay). */
static void remove_tree(const wchar_t *dir) {
    wchar_t pattern[MAX_PATH], sub[MAX_PATH];
    swprintf(pattern, MAX_PATH, L"%ls\\*", dir);
    WIN32_FIND_DATAW fd;
    HANDLE f = FindFirstFileW(pattern, &fd);
    if (f != INVALID_HANDLE_VALUE) {
        do {
            if ((fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) && wcscmp(fd.cFileName, L".") &&
                wcscmp(fd.cFileName, L"..")) {
                swprintf(sub, MAX_PATH, L"%ls\\%ls", dir, fd.cFileName);
                remove_tree(sub);
            }
        } while (FindNextFileW(f, &fd));
        FindClose(f);
    }
    RemoveDirectoryW(dir);
}

int main(void) {
    /* envs.exe uses the profile's temporary folder at the same time; the
       two programs take turns. */
    HANDLE turn = CreateMutexA(NULL, FALSE, "FoddiOSTestProfile");
    WaitForSingleObject(turn, INFINITE);
    /* Only the profile of a computer without a user, and the public one:
       the setup may be making the user's own folders in C:\Users right
       now, so C:\Users itself stays. */
    int had_user = GetFileAttributesA("C:\\Users\\User") != INVALID_FILE_ATTRIBUTES;
    int had_public = GetFileAttributesA("C:\\Users\\Public") != INVALID_FILE_ATTRIBUTES;
    int had_data = GetFileAttributesA("C:\\ProgramData") != INVALID_FILE_ATTRIBUTES;
    times();
    c_times();
    system_info();
    folders();
    if (!had_user) remove_tree(L"C:\\Users\\User");
    if (!had_public) remove_tree(L"C:\\Users\\Public");
    if (!had_data) remove_tree(L"C:\\ProgramData");
    ReleaseMutex(turn);
    if (ok) printf("All time, system and folder checks passed\n");
    return ok ? 60 : 1;
}
