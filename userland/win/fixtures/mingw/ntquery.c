/* ntdll, part 1 (ADR-0098): the information classes of
 * NtQueryInformationProcess, NtQueryInformationThread,
 * NtQuerySystemInformation and NtQueryObject that runtimes and browsers
 * ask for, each queried with a buffer of the right size, and a few with
 * one too small.
 *
 * Exit code 82 when every check passes.
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <winternl.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

static int failures;
static int checks;

#define CHECK(cond, what)                                   \
    do {                                                    \
        checks++;                                           \
        if (!(cond)) {                                      \
            printf("ntquery.exe: FAILED: %s\n", what);      \
            failures++;                                     \
        }                                                   \
    } while (0)

#define STATUS_INFO_LENGTH_MISMATCH ((NTSTATUS)0xC0000004L)
#define STATUS_INVALID_INFO_CLASS ((NTSTATUS)0xC0000003L)
#define STATUS_PORT_NOT_SET ((NTSTATUS)0xC0000353L)

/* Classes and structures the SDK headers do not name. */
#define PROCESS_SUBSYSTEM_INFORMATION 75
#define SYSTEM_KERNEL_DEBUGGER_INFORMATION 35
#define SYSTEM_RANGE_START_INFORMATION 50
#define SYSTEM_LOGICAL_PROCESSOR_INFORMATION 73
#define OBJECT_HANDLE_FLAG_INFORMATION 4

typedef struct {
    NTSTATUS ExitStatus;
    PVOID TebBaseAddress;
    CLIENT_ID ClientId;
    ULONG_PTR AffinityMask;
    LONG Priority;
    LONG BasePriority;
} THREAD_BASIC;

typedef struct {
    UNICODE_STRING Name;
} NAME_INFO;

/* The TEB and PEB through GS, as NtCurrentTeb does (written out here:
 * GCC warns about the header's version). */
static void *teb(void)
{
    void *t;
    __asm__("movq %%gs:0x30, %0" : "=r"(t));
    return t;
}

static void *peb(void)
{
    void *p;
    __asm__("movq %%gs:0x60, %0" : "=r"(p));
    return p;
}

static NTSTATUS process_query(int class, void *buf, ULONG len, ULONG *ret)
{
    return NtQueryInformationProcess(GetCurrentProcess(), (PROCESSINFOCLASS)class, buf, len, ret);
}

static int ends_with(const UNICODE_STRING *s, const wchar_t *tail)
{
    size_t n = wcslen(tail);
    size_t have = s->Length / 2;
    return s->Buffer && have >= n && _wcsnicmp(s->Buffer + have - n, tail, n) == 0;
}

static void processes(void)
{
    ULONG ret = 0;
    NTSTATUS s;
    PROCESS_BASIC_INFORMATION basic;
    s = process_query(ProcessBasicInformation, &basic, sizeof basic, &ret);
    CHECK(s == 0 && ret == sizeof basic, "ProcessBasicInformation");
    CHECK(basic.UniqueProcessId == GetCurrentProcessId(), "basic: process id");
    CHECK(basic.PebBaseAddress == peb(), "basic: PEB");
    CHECK(basic.ExitStatus == STILL_ACTIVE, "basic: still running");
    CHECK(basic.AffinityMask != 0, "basic: affinity");
    s = process_query(ProcessBasicInformation, &basic, 8, &ret);
    CHECK(s == STATUS_INFO_LENGTH_MISMATCH && ret == sizeof basic, "basic: too small a buffer");

    IO_COUNTERS io;
    s = process_query(ProcessIoCounters, &io, sizeof io, &ret);
    CHECK(s == 0 && ret == sizeof io, "ProcessIoCounters");

    VM_COUNTERS vm;
    s = process_query(ProcessVmCounters, &vm, sizeof vm, &ret);
    CHECK(s == 0 && ret == sizeof vm && vm.WorkingSetSize > 0 && vm.VirtualSize >= vm.WorkingSetSize,
          "ProcessVmCounters");

    KERNEL_USER_TIMES times;
    FILETIME now;
    GetSystemTimeAsFileTime(&now);
    s = process_query(ProcessTimes, &times, sizeof times, &ret);
    ULONGLONG created = ((ULONGLONG)times.CreateTime.dwHighDateTime << 32) | times.CreateTime.dwLowDateTime;
    ULONGLONG at = ((ULONGLONG)now.dwHighDateTime << 32) | now.dwLowDateTime;
    CHECK(s == 0 && created != 0 && created <= at && at - created < 600ULL * 10000000ULL,
          "ProcessTimes: created in the last 10 minutes");

    ULONG_PTR port = 1;
    s = process_query(ProcessDebugPort, &port, sizeof port, &ret);
    CHECK(s == 0 && port == 0, "ProcessDebugPort: no debugger");
    HANDLE debug = (HANDLE)1;
    s = process_query(30, &debug, sizeof debug, &ret);
    CHECK(s == STATUS_PORT_NOT_SET && debug == NULL, "ProcessDebugObjectHandle: none");
    ULONG flags = 0;
    s = process_query(31, &flags, sizeof flags, &ret);
    CHECK(s == 0 && flags == 1, "ProcessDebugFlags");
    ULONG_PTR wow = 1;
    s = process_query(ProcessWow64Information, &wow, sizeof wow, &ret);
    CHECK(s == 0 && wow == 0, "ProcessWow64Information: a 64-bit process");

    ULONG handles = 0, more = 0;
    s = process_query(ProcessHandleCount, &handles, sizeof handles, &ret);
    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    NTSTATUS s2 = process_query(ProcessHandleCount, &more, sizeof more, &ret);
    CHECK(s == 0 && s2 == 0 && more == handles + 1, "ProcessHandleCount counts a new handle");
    CloseHandle(ev);

    ULONG session = 0;
    s = process_query(ProcessSessionInformation, &session, sizeof session, &ret);
    DWORD sid = 0;
    ProcessIdToSessionId(GetCurrentProcessId(), &sid);
    CHECK(s == 0 && session == 1 && sid == session, "ProcessSessionInformation: session 1");

    ULONG brk = 1, prio = 0, cookie = 0, cookie2 = 0, sub = 1;
    CHECK(process_query(29, &brk, sizeof brk, &ret) == 0 && brk == 0, "ProcessBreakOnTermination");
    CHECK(process_query(33, &prio, sizeof prio, &ret) == 0 && prio == 2, "ProcessIoPriority: normal");
    process_query(36, &cookie, sizeof cookie, &ret);
    process_query(36, &cookie2, sizeof cookie2, &ret);
    CHECK(cookie != 0 && cookie == cookie2, "ProcessCookie: fixed and not 0");
    CHECK(process_query(PROCESS_SUBSYSTEM_INFORMATION, &sub, sizeof sub, &ret) == 0 && sub == 0,
          "ProcessSubsystemInformation: Win32");

    BYTE buf[600];
    UNICODE_STRING *name = (UNICODE_STRING *)buf;
    s = process_query(ProcessImageFileName, buf, 8, &ret);
    CHECK(s == STATUS_INFO_LENGTH_MISMATCH && ret > sizeof(UNICODE_STRING), "ProcessImageFileName: size first");
    s = process_query(ProcessImageFileName, buf, sizeof buf, &ret);
    CHECK(s == 0 && name->Buffer && wcsncmp(name->Buffer, L"\\Device\\", 8) == 0 && ends_with(name, L"\\ntquery.exe"),
          "ProcessImageFileName: the NT path");
    s = process_query(ProcessImageFileNameWin32, buf, sizeof buf, &ret);
    WCHAR module[MAX_PATH];
    GetModuleFileNameW(NULL, module, MAX_PATH);
    CHECK(s == 0 && name->Buffer && name->Length == wcslen(module) * 2 && _wcsicmp(name->Buffer, module) == 0,
          "ProcessImageFileNameWin32: the module's path");
    CHECK(process_query(99, buf, sizeof buf, &ret) == STATUS_INVALID_INFO_CLASS, "an unknown process class");
    printf("ntquery.exe: process: basic, counters, times, debugging, handles, session, names answered\n");
}

static HANDLE go;

static DWORD WINAPI worker(LPVOID p)
{
    (void)p;
    WaitForSingleObject(go, INFINITE);
    return 7;
}

static void threads(void)
{
    ULONG ret = 0;
    THREAD_BASIC tb;
    NTSTATUS s = NtQueryInformationThread(GetCurrentThread(), ThreadBasicInformation, &tb, sizeof tb, &ret);
    CHECK(s == 0 && ret == sizeof tb, "ThreadBasicInformation");
    CHECK(tb.TebBaseAddress == teb(), "thread: TEB");
    CHECK((DWORD)(ULONG_PTR)tb.ClientId.UniqueThread == GetCurrentThreadId()
              && (DWORD)(ULONG_PTR)tb.ClientId.UniqueProcess == GetCurrentProcessId(),
          "thread: client id");
    CHECK(tb.ExitStatus == STILL_ACTIVE, "thread: still running");

    go = CreateEventW(NULL, TRUE, FALSE, NULL);
    DWORD id = 0;
    HANDLE t = CreateThread(NULL, 0, worker, NULL, 0, &id);
    PVOID start = NULL;
    s = NtQueryInformationThread(t, (THREADINFOCLASS)9, &start, sizeof start, &ret);
    CHECK(s == 0 && start == (PVOID)worker, "ThreadQuerySetWin32StartAddress");
    s = NtQueryInformationThread(t, ThreadBasicInformation, &tb, sizeof tb, &ret);
    CHECK(s == 0 && (DWORD)(ULONG_PTR)tb.ClientId.UniqueThread == id && tb.TebBaseAddress != teb(),
          "thread: another thread's TEB and id");
    ULONG last = 1;
    s = NtQueryInformationThread(GetCurrentThread(), (THREADINFOCLASS)12, &last, sizeof last, &ret);
    CHECK(s == 0 && last == 0, "ThreadAmILastThread: two threads");
    KERNEL_USER_TIMES times;
    s = NtQueryInformationThread(t, ThreadTimes, &times, sizeof times, &ret);
    CHECK(s == 0 && times.CreateTime.dwHighDateTime != 0, "ThreadTimes");
    ULONG pending = 1;
    s = NtQueryInformationThread(t, (THREADINFOCLASS)16, &pending, sizeof pending, &ret);
    CHECK(s == 0 && pending == 0, "ThreadIsIoPending");
    SetEvent(go);
    WaitForSingleObject(t, INFINITE);
    s = NtQueryInformationThread(t, ThreadBasicInformation, &tb, sizeof tb, &ret);
    CHECK(s == 0 && tb.ExitStatus == 7, "thread: the exit code after it ended");
    CloseHandle(t);
    CloseHandle(go);
    printf("ntquery.exe: thread: basic, start address, last thread, times answered\n");
}

static BYTE big[64 * 1024];

static void system_classes(void)
{
    ULONG ret = 0;
    NTSTATUS s;
    SYSTEM_INFO si;
    GetSystemInfo(&si);

    SYSTEM_BASIC_INFORMATION basic;
    s = NtQuerySystemInformation(SystemBasicInformation, &basic, sizeof basic, &ret);
    CHECK(s == 0 && ret == sizeof basic && basic.NumberOfProcessors == (CCHAR)si.dwNumberOfProcessors,
          "SystemBasicInformation");

    SYSTEM_PERFORMANCE_INFORMATION perf;
    CHECK(sizeof perf == 312, "SYSTEM_PERFORMANCE_INFORMATION is 312 bytes");
    s = NtQuerySystemInformation(SystemPerformanceInformation, &perf, sizeof perf, &ret);
    CHECK(s == 0 && ret == sizeof perf && perf.AvailablePages > 0 && perf.TotalCommitLimit >= perf.AvailablePages,
          "SystemPerformanceInformation");

    SYSTEM_TIMEOFDAY_INFORMATION tod;
    s = NtQuerySystemInformation(SystemTimeOfDayInformation, &tod, sizeof tod, &ret);
    CHECK(s == 0 && tod.BootTime.QuadPart > 0 && tod.BootTime.QuadPart < tod.CurrentTime.QuadPart,
          "SystemTimeOfDayInformation");

    CHECK(sizeof(SYSTEM_PROCESS_INFORMATION) == 256, "SYSTEM_PROCESS_INFORMATION is 256 bytes");
    s = NtQuerySystemInformation(SystemProcessInformation, big, 16, &ret);
    CHECK(s == STATUS_INFO_LENGTH_MISMATCH && ret >= 256, "SystemProcessInformation: size first");
    s = NtQuerySystemInformation(SystemProcessInformation, big, sizeof big, &ret);
    SYSTEM_PROCESS_INFORMATION *p = (SYSTEM_PROCESS_INFORMATION *)big;
    CHECK(s == 0 && p->NextEntryOffset == 0 && (DWORD)(ULONG_PTR)p->UniqueProcessId == GetCurrentProcessId()
              && p->NumberOfThreads >= 1 && ends_with(&p->ImageName, L"ntquery.exe"),
          "SystemProcessInformation: this process and its threads");
    SYSTEM_THREADS *th = (SYSTEM_THREADS *)(p + 1);
    CHECK((DWORD)(ULONG_PTR)th->ClientId.UniqueThread == GetCurrentThreadId(), "process list: the first thread");

    s = NtQuerySystemInformation(SystemProcessorPerformanceInformation, big, sizeof big, &ret);
    CHECK(s == 0 && ret == si.dwNumberOfProcessors * sizeof(SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION),
          "SystemProcessorPerformanceInformation: one entry per processor");
    SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION *cpu = (SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION *)big;
    CHECK(cpu->KernelTime.QuadPart >= cpu->IdleTime.QuadPart, "processor: kernel time counts idle time");

    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE map = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 4096, L"ntquery-map");
    s = NtQuerySystemInformation(SystemHandleInformation, big, sizeof big, &ret);
    SYSTEM_HANDLE_INFORMATION *h = (SYSTEM_HANDLE_INFORMATION *)big;
    int ev_type = -1, map_type = -1;
    for (ULONG i = 0; s == 0 && i < h->Count; i++) {
        if (h->Handle[i].OwnerPid != GetCurrentProcessId())
            continue;
        if ((HANDLE)(ULONG_PTR)h->Handle[i].HandleValue == ev)
            ev_type = h->Handle[i].ObjectType;
        if ((HANDLE)(ULONG_PTR)h->Handle[i].HandleValue == map)
            map_type = h->Handle[i].ObjectType;
    }
    CHECK(s == 0 && ev_type > 0 && map_type > 0 && ev_type != map_type,
          "SystemHandleInformation: the event and the section, with their types");

    BYTE kd[2] = { 1, 0 };
    s = NtQuerySystemInformation(SYSTEM_KERNEL_DEBUGGER_INFORMATION, kd, sizeof kd, &ret);
    CHECK(s == 0 && kd[0] == 0 && kd[1] == 1, "SystemKernelDebuggerInformation: none");
    ULONG_PTR range = 0;
    s = NtQuerySystemInformation(SYSTEM_RANGE_START_INFORMATION, &range, sizeof range, &ret);
    CHECK(s == 0 && range == 0xFFFF800000000000ULL, "SystemRangeStartInformation");
    s = NtQuerySystemInformation(SYSTEM_LOGICAL_PROCESSOR_INFORMATION, big, sizeof big, &ret);
    CHECK(s == 0 && ret > 0 && ret % sizeof(SYSTEM_LOGICAL_PROCESSOR_INFORMATION) == 0,
          "SystemLogicalProcessorInformation");
    SYSTEM_CODEINTEGRITY_INFORMATION ci = { sizeof ci, 0 };
    s = NtQuerySystemInformation(SystemCodeIntegrityInformation, &ci, sizeof ci, &ret);
    CHECK(s == 0 && (ci.CodeIntegrityOptions & CODEINTEGRITY_OPTION_ENABLED), "SystemCodeIntegrityInformation");
    CHECK(NtQuerySystemInformation((SYSTEM_INFORMATION_CLASS)250, big, sizeof big, &ret) == STATUS_INVALID_INFO_CLASS,
          "an unknown system class");
    printf("ntquery.exe: system: basic, performance, time, processes, processors, handles, debugger, code integrity answered\n");

    /* Objects. */
    PUBLIC_OBJECT_BASIC_INFORMATION ob;
    s = NtQueryObject(ev, ObjectBasicInformation, &ob, sizeof ob, &ret);
    CHECK(s == 0 && ob.HandleCount >= 1, "ObjectBasicInformation");
    BYTE buf[512];
    PUBLIC_OBJECT_TYPE_INFORMATION *type = (PUBLIC_OBJECT_TYPE_INFORMATION *)buf;
    s = NtQueryObject(ev, ObjectTypeInformation, buf, sizeof buf, &ret);
    CHECK(s == 0 && type->TypeName.Buffer && wcscmp(type->TypeName.Buffer, L"Event") == 0, "ObjectTypeInformation: Event");
    s = NtQueryObject(map, ObjectTypeInformation, buf, sizeof buf, &ret);
    CHECK(s == 0 && wcscmp(type->TypeName.Buffer, L"Section") == 0, "ObjectTypeInformation: Section");
    s = NtQueryObject(GetCurrentProcess(), ObjectTypeInformation, buf, sizeof buf, &ret);
    CHECK(s == 0 && wcscmp(type->TypeName.Buffer, L"Process") == 0, "ObjectTypeInformation: Process");
    NAME_INFO *name = (NAME_INFO *)buf;
    s = NtQueryObject(map, ObjectNameInformation, buf, sizeof buf, &ret);
    CHECK(s == 0 && ends_with(&name->Name, L"\\BaseNamedObjects\\ntquery-map"), "ObjectNameInformation: a named section");
    s = NtQueryObject(ev, ObjectNameInformation, buf, sizeof buf, &ret);
    CHECK(s == 0 && name->Name.Length == 0, "ObjectNameInformation: an unnamed event");
    BYTE hf[2] = { 1, 1 };
    s = NtQueryObject(ev, (OBJECT_INFORMATION_CLASS)OBJECT_HANDLE_FLAG_INFORMATION, hf, sizeof hf, &ret);
    CHECK(s == 0 && hf[0] == 0 && hf[1] == 0, "ObjectHandleFlagInformation");
    CHECK(NtQueryObject((HANDLE)0x7777, ObjectBasicInformation, &ob, sizeof ob, &ret) != 0, "a handle that is not open");
    CloseHandle(map);
    CloseHandle(ev);
    printf("ntquery.exe: object: basic, type, name, handle flags answered\n");
}

int main(void)
{
    processes();
    threads();
    system_classes();
    if (failures) {
        printf("ntquery.exe: %d of %d checks failed\n", failures, checks);
        return 1;
    }
    printf("ntquery.exe: All %d ntdll query checks passed\n", checks);
    return 82;
}
