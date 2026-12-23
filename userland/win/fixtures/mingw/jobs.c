/* Job objects and completion ports (ADR-0100): a parent puts copies of
 * itself in a job with a memory limit, clipboard restrictions, an active
 * process limit of one and kill on job close, and follows them through
 * the events the job posts to its completion port.
 *
 * Exit code 84 when every check passes (the limited child's own code is
 * 51).
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdio.h>
#include <string.h>

static int failures;

#define CHECK(cond, what)                               \
    do {                                                \
        if (!(cond)) {                                  \
            printf("jobs.exe: FAILED: %s\n", what);     \
            failures++;                                 \
        }                                               \
    } while (0)

#define MEMORY_LIMIT (32u << 20)
#define JOB_KEY ((ULONG_PTR)0x4a4f42)

/* The child in the job: it sees its limits and cannot pass them. */
static int limited(void)
{
    int bad = 0;
    BOOL in = FALSE;
    if (!IsProcessInJob(GetCurrentProcess(), NULL, &in) || !in) {
        printf("jobs.exe: FAILED: child: IsProcessInJob\n");
        bad++;
    }
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION ext;
    memset(&ext, 0, sizeof ext);
    if (!QueryInformationJobObject(NULL, JobObjectExtendedLimitInformation, &ext, sizeof ext, NULL)
        || ext.ProcessMemoryLimit != MEMORY_LIMIT) {
        printf("jobs.exe: FAILED: child: its job's memory limit\n");
        bad++;
    }
    void *big = VirtualAlloc(NULL, 64u << 20, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    if (big || GetLastError() != ERROR_COMMITMENT_LIMIT) {
        printf("jobs.exe: FAILED: child: 64 MiB past the limit was refused\n");
        bad++;
    }
    void *small = VirtualAlloc(NULL, 4u << 20, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    if (!small) {
        printf("jobs.exe: FAILED: child: 4 MiB within the limit\n");
        bad++;
    }
    if (OpenClipboard(NULL)) {
        if (GetClipboardData(CF_TEXT) || GetLastError() != ERROR_ACCESS_DENIED) {
            printf("jobs.exe: FAILED: child: the clipboard is not readable\n");
            bad++;
        }
        CloseClipboard();
    }
    return bad ? 1 : 51;
}

/* Starts a suspended copy of this program in `mode`. */
static BOOL start(const char *mode, PROCESS_INFORMATION *pi)
{
    char self[MAX_PATH], line[MAX_PATH + 32];
    GetModuleFileNameA(NULL, self, MAX_PATH);
    snprintf(line, sizeof line, "\"%s\" %s", self, mode);
    STARTUPINFOA si;
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    return CreateProcessA(NULL, line, NULL, NULL, FALSE, CREATE_SUSPENDED, NULL, NULL, &si, pi);
}

/* The next packet on `port` is job event `msg` about process `pid`. */
static void expect(HANDLE port, DWORD msg, DWORD pid, const char *what)
{
    DWORD bytes = 0;
    ULONG_PTR key = 0;
    LPOVERLAPPED ov = NULL;
    BOOL got = GetQueuedCompletionStatus(port, &bytes, &key, &ov, 5000);
    if (!got || bytes != msg || key != JOB_KEY || (pid && (DWORD)(ULONG_PTR)ov != pid)) {
        printf("jobs.exe: FAILED: %s (got %d: message %lu, process %lu)\n", what, got, bytes,
               (unsigned long)(ULONG_PTR)ov);
        failures++;
    }
}

/* A child in the job: started suspended, assigned, then let run. */
static BOOL join(HANDLE job, const char *mode, PROCESS_INFORMATION *pi)
{
    if (!start(mode, pi))
        return FALSE;
    BOOL ok = AssignProcessToJobObject(job, pi->hProcess);
    ResumeThread(pi->hThread);
    return ok;
}

int main(int argc, char **argv)
{
    if (argc == 2 && strcmp(argv[1], "limited") == 0)
        return limited();
    if (argc == 2 && strcmp(argv[1], "sleep") == 0) {
        Sleep(60000);
        return 0;
    }
    if (argc == 2 && strcmp(argv[1], "crash") == 0)
        ExitProcess(0xC0000005);

    /* A completion port on its own. */
    HANDLE port = CreateIoCompletionPort(INVALID_HANDLE_VALUE, NULL, 0, 1);
    CHECK(port, "CreateIoCompletionPort");
    CHECK(PostQueuedCompletionStatus(port, 5, 77, (LPOVERLAPPED)0x1234), "PostQueuedCompletionStatus");
    DWORD bytes = 0;
    ULONG_PTR key = 0;
    LPOVERLAPPED ov = NULL;
    CHECK(GetQueuedCompletionStatus(port, &bytes, &key, &ov, 0) && bytes == 5 && key == 77
              && ov == (LPOVERLAPPED)0x1234,
          "GetQueuedCompletionStatus returns the posted packet");
    ov = (LPOVERLAPPED)1;
    CHECK(!GetQueuedCompletionStatus(port, &bytes, &key, &ov, 0) && GetLastError() == WAIT_TIMEOUT && !ov,
          "an empty port times out");
    PostQueuedCompletionStatus(port, 1, 2, NULL);
    PostQueuedCompletionStatus(port, 3, 4, NULL);
    OVERLAPPED_ENTRY entries[4];
    ULONG removed = 0;
    CHECK(GetQueuedCompletionStatusEx(port, entries, 4, &removed, 0, FALSE) && removed == 2
              && entries[0].dwNumberOfBytesTransferred == 1 && entries[1].lpCompletionKey == 4,
          "GetQueuedCompletionStatusEx takes both packets");
    printf("jobs.exe: completion ports work\n");

    /* The job and its limits. */
    HANDLE job = CreateJobObjectW(NULL, NULL);
    CHECK(job, "CreateJobObject");
    JOBOBJECT_ASSOCIATE_COMPLETION_PORT assoc = { (PVOID)JOB_KEY, port };
    CHECK(SetInformationJobObject(job, JobObjectAssociateCompletionPortInformation, &assoc, sizeof assoc),
          "associating the port");
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION ext;
    memset(&ext, 0, sizeof ext);
    ext.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
    ext.BasicLimitInformation.ActiveProcessLimit = 1;
    ext.ProcessMemoryLimit = MEMORY_LIMIT;
    CHECK(SetInformationJobObject(job, JobObjectExtendedLimitInformation, &ext, sizeof ext), "extended limits");
    JOBOBJECT_BASIC_UI_RESTRICTIONS ui = { JOB_OBJECT_UILIMIT_READCLIPBOARD | JOB_OBJECT_UILIMIT_WRITECLIPBOARD };
    CHECK(SetInformationJobObject(job, JobObjectBasicUIRestrictions, &ui, sizeof ui), "UI restrictions");
    memset(&ext, 0, sizeof ext);
    DWORD len = 0;
    CHECK(QueryInformationJobObject(job, JobObjectExtendedLimitInformation, &ext, sizeof ext, &len)
              && len == sizeof ext && ext.ProcessMemoryLimit == MEMORY_LIMIT
              && ext.BasicLimitInformation.ActiveProcessLimit == 1
              && (ext.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE),
          "the limits read back");

    /* The limited child. */
    PROCESS_INFORMATION a;
    CHECK(join(job, "limited", &a), "AssignProcessToJobObject");
    BOOL in = FALSE;
    CHECK(IsProcessInJob(a.hProcess, job, &in) && in, "IsProcessInJob");
    CHECK(WaitForSingleObject(a.hProcess, 20000) == WAIT_OBJECT_0, "the limited child ends");
    DWORD code = 0;
    GetExitCodeProcess(a.hProcess, &code);
    CHECK(code == 51, "the limited child saw its limits (exit code 51)");
    expect(port, JOB_OBJECT_MSG_NEW_PROCESS, a.dwProcessId, "a new process message");
    expect(port, JOB_OBJECT_MSG_EXIT_PROCESS, a.dwProcessId, "an exit message");
    expect(port, JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO, 0, "no active process left");
    printf("jobs.exe: the limited child could not pass its memory limit and ended\n");

    /* The active process limit. */
    PROCESS_INFORMATION b, c;
    CHECK(join(job, "sleep", &b), "a sleeping child joins");
    expect(port, JOB_OBJECT_MSG_NEW_PROCESS, b.dwProcessId, "the sleeping child's message");
    struct {
        JOBOBJECT_BASIC_PROCESS_ID_LIST list;
        ULONG_PTR more[3];
    } ids;
    CHECK(QueryInformationJobObject(job, JobObjectBasicProcessIdList, &ids, sizeof ids, NULL)
              && ids.list.NumberOfProcessIdsInList == 1 && ids.list.ProcessIdList[0] == b.dwProcessId,
          "the job lists its one process");
    CHECK(start("sleep", &c), "a second sleeping child starts");
    CHECK(!AssignProcessToJobObject(job, c.hProcess) && GetLastError() == ERROR_NOT_ENOUGH_QUOTA,
          "the second one is refused");
    expect(port, JOB_OBJECT_MSG_ACTIVE_PROCESS_LIMIT, 0, "an active process limit message");
    TerminateProcess(c.hProcess, 1);
    printf("jobs.exe: the active process limit held\n");

    /* TerminateJobObject. */
    CHECK(TerminateJobObject(job, 9), "TerminateJobObject");
    CHECK(WaitForSingleObject(b.hProcess, 5000) == WAIT_OBJECT_0, "the sleeping child ended");
    GetExitCodeProcess(b.hProcess, &code);
    CHECK(code == 9, "with the job's exit code");
    expect(port, JOB_OBJECT_MSG_EXIT_PROCESS, b.dwProcessId, "its exit message");
    expect(port, JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO, 0, "no active process left again");
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION acc;
    CHECK(QueryInformationJobObject(job, JobObjectBasicAccountingInformation, &acc, sizeof acc, NULL)
              && acc.TotalProcesses == 2 && acc.ActiveProcesses == 0 && acc.TotalTerminatedProcesses == 1,
          "the accounting counts two processes, one terminated");
    printf("jobs.exe: TerminateJobObject ended the job's child\n");

    /* A crash. */
    PROCESS_INFORMATION d;
    CHECK(join(job, "crash", &d), "a crashing child joins");
    WaitForSingleObject(d.hProcess, 20000);
    expect(port, JOB_OBJECT_MSG_NEW_PROCESS, d.dwProcessId, "the crashing child's message");
    expect(port, JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS, d.dwProcessId, "an abnormal exit message");
    expect(port, JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO, 0, "no active process after the crash");
    printf("jobs.exe: a crash was reported as an abnormal exit\n");

    /* Kill on job close. */
    PROCESS_INFORMATION e;
    CHECK(join(job, "sleep", &e), "a last sleeping child joins");
    CloseHandle(job);
    CHECK(WaitForSingleObject(e.hProcess, 10000) == WAIT_OBJECT_0, "closing the job ends its child");
    printf("jobs.exe: closing the job ended its child\n");

    HANDLE all[] = { a.hProcess, a.hThread, b.hProcess, b.hThread, c.hProcess, c.hThread,
                     d.hProcess, d.hThread, e.hProcess, e.hThread, port };
    for (unsigned i = 0; i < sizeof all / sizeof all[0]; i++)
        CloseHandle(all[i]);
    if (failures) {
        printf("jobs.exe: %d checks failed\n", failures);
        return 1;
    }
    printf("jobs.exe: All job object checks passed\n");
    return 84;
}
