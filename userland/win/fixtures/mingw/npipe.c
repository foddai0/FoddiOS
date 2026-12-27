/* Named pipes between processes with overlapped I/O and a completion
 * port (ADR-0132), the way a broker talks to its children: the server
 * makes an overlapped duplex pipe, associates it with a port and waits
 * for a copy of itself to connect; both sides exchange a message, the
 * child's end closing breaks the pipe, and the server takes a second
 * client after DisconnectNamedPipe.
 *
 * Exit code 86 when every check passes (the child's own code is 53).
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdio.h>
#include <string.h>

static int failures;

#define CHECK(cond, what)                                 \
    do {                                                  \
        if (!(cond)) {                                    \
            printf("npipe.exe: FAILED: %s (error %lu)\n", what, GetLastError()); \
            failures++;                                   \
        }                                                 \
    } while (0)

/* The 32-bit build runs at the same time as the 64-bit one in the boot
   test, so each has a pipe name of its own. */
#ifdef _WIN64
#define PIPE_NAME L"\\\\.\\pipe\\foddi_npipe_test"
#else
#define PIPE_NAME L"\\\\.\\pipe\\foddi_npipe_test32"
#endif
#define KEY 0x45
static const char CHILD_SAYS[] = "hello from the child";
static const char BROKER_SAYS[] = "hello from the broker";

static int child(void)
{
    CHECK(WaitNamedPipeW(PIPE_NAME, 5000), "child: WaitNamedPipe");
    HANDLE h = CreateFileW(PIPE_NAME, GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, NULL);
    CHECK(h != INVALID_HANDLE_VALUE, "child: CreateFile of the pipe");
    if (h == INVALID_HANDLE_VALUE)
        return 1;
    DWORD flags = 99;
    CHECK(GetNamedPipeInfo(h, &flags, NULL, NULL, NULL) && (flags & PIPE_SERVER_END) == 0,
          "child: GetNamedPipeInfo says client end");
    CHECK(GetFileType(h) == FILE_TYPE_PIPE, "child: GetFileType");

    OVERLAPPED ow;
    memset(&ow, 0, sizeof ow);
    ow.hEvent = CreateEventW(NULL, TRUE, FALSE, NULL);
    DWORD n = 0;
    BOOL ok = WriteFile(h, CHILD_SAYS, sizeof CHILD_SAYS - 1, NULL, &ow);
    CHECK(ok || GetLastError() == ERROR_IO_PENDING, "child: overlapped WriteFile");
    CHECK(GetOverlappedResult(h, &ow, &n, TRUE) && n == sizeof CHILD_SAYS - 1, "child: the write's result");

    OVERLAPPED orx;
    memset(&orx, 0, sizeof orx);
    orx.hEvent = CreateEventW(NULL, TRUE, FALSE, NULL);
    char buf[64] = {0};
    ok = ReadFile(h, buf, sizeof buf, NULL, &orx);
    CHECK(ok || GetLastError() == ERROR_IO_PENDING, "child: overlapped ReadFile");
    CHECK(WaitForSingleObject(orx.hEvent, 10000) == WAIT_OBJECT_0, "child: the read's event is set");
    n = 0;
    CHECK(GetOverlappedResult(h, &orx, &n, FALSE) && n == sizeof BROKER_SAYS - 1
              && memcmp(buf, BROKER_SAYS, n) == 0,
          "child: read the broker's message");
    CloseHandle(ow.hEvent);
    CloseHandle(orx.hEvent);
    CloseHandle(h);
    return failures ? 1 : 53;
}

/* The next packet of `port`: TRUE or FALSE as GetQueuedCompletionStatus
 * answers, with the overlapped pointer and bytes. */
static BOOL next(HANDLE port, OVERLAPPED **ov, DWORD *n, DWORD ms)
{
    ULONG_PTR key = 0;
    *ov = NULL;
    *n = 0;
    BOOL ok = GetQueuedCompletionStatus(port, n, &key, ov, ms);
    if (*ov && key != KEY) {
        printf("npipe.exe: FAILED: the packet's key\n");
        failures++;
    }
    return ok;
}

int main(int argc, char **argv)
{
    if (argc == 2 && strcmp(argv[1], "child") == 0)
        return child();

    HANDLE pipe = CreateNamedPipeW(PIPE_NAME, PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                                   PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT, 1, 4096, 4096, 0, NULL);
    CHECK(pipe != INVALID_HANDLE_VALUE, "CreateNamedPipe");
    if (pipe == INVALID_HANDLE_VALUE)
        return 1;
    HANDLE again = CreateNamedPipeW(PIPE_NAME, PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_TYPE_BYTE, 1,
                                    4096, 4096, 0, NULL);
    CHECK(again == INVALID_HANDLE_VALUE && GetLastError() == ERROR_ACCESS_DENIED,
          "a second first instance is refused");
    DWORD flags = 0, max = 0;
    CHECK(GetNamedPipeInfo(pipe, &flags, NULL, NULL, &max) && (flags & PIPE_SERVER_END) && max == 1,
          "GetNamedPipeInfo");
    HANDLE port = CreateIoCompletionPort(pipe, NULL, KEY, 0);
    CHECK(port != NULL, "CreateIoCompletionPort with the pipe");

    OVERLAPPED oc;
    memset(&oc, 0, sizeof oc);
    CHECK(!ConnectNamedPipe(pipe, &oc) && GetLastError() == ERROR_IO_PENDING, "ConnectNamedPipe is pending");
    OVERLAPPED *ov;
    DWORD n;
    CHECK(!next(port, &ov, &n, 0) && ov == NULL && GetLastError() == WAIT_TIMEOUT, "nothing on the port yet");
    printf("npipe.exe: the server listens on an overlapped duplex pipe\n");

    WCHAR self[MAX_PATH], line[MAX_PATH + 16];
    GetModuleFileNameW(NULL, self, MAX_PATH);
    swprintf(line, MAX_PATH + 16, L"\"%ls\" child", self);
    STARTUPINFOW si;
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    PROCESS_INFORMATION pi;
    BOOL started = CreateProcessW(NULL, line, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi);
    CHECK(started, "CreateProcess of the child");

    CHECK(next(port, &ov, &n, 10000) && ov == &oc, "the port says the child connected");
    OVERLAPPED orx;
    memset(&orx, 0, sizeof orx);
    char buf[64] = {0};
    BOOL ok = ReadFile(pipe, buf, sizeof buf, NULL, &orx);
    CHECK(ok || GetLastError() == ERROR_IO_PENDING, "overlapped ReadFile");
    CHECK(next(port, &ov, &n, 10000) && ov == &orx && n == sizeof CHILD_SAYS - 1
              && memcmp(buf, CHILD_SAYS, n) == 0,
          "the port brings the child's message");
    OVERLAPPED ow;
    memset(&ow, 0, sizeof ow);
    ok = WriteFile(pipe, BROKER_SAYS, sizeof BROKER_SAYS - 1, NULL, &ow);
    CHECK(ok || GetLastError() == ERROR_IO_PENDING, "overlapped WriteFile");
    CHECK(next(port, &ov, &n, 10000) && ov == &ow && n == sizeof BROKER_SAYS - 1, "the port says the write ended");
    printf("npipe.exe: the server and the child exchanged messages through the port\n");

    OVERLAPPED orx2;
    memset(&orx2, 0, sizeof orx2);
    ok = ReadFile(pipe, buf, sizeof buf, NULL, &orx2);
    if (ok || GetLastError() == ERROR_IO_PENDING)
        CHECK(!next(port, &ov, &n, 10000) && ov == &orx2 && GetLastError() == ERROR_BROKEN_PIPE,
              "the child's end closing breaks the pipe");
    else
        CHECK(GetLastError() == ERROR_BROKEN_PIPE, "the child's end closing breaks the pipe");
    if (started) {
        WaitForSingleObject(pi.hProcess, 20000);
        DWORD code = 0;
        GetExitCodeProcess(pi.hProcess, &code);
        CHECK(code == 53, "the child's checks passed (exit code 53)");
        CloseHandle(pi.hProcess);
        CloseHandle(pi.hThread);
    }
    printf("npipe.exe: the child's end closing broke the pipe\n");

    /* A second client after DisconnectNamedPipe, this time synchronous. */
    CHECK(DisconnectNamedPipe(pipe), "DisconnectNamedPipe");
    HANDLE client = CreateFileW(PIPE_NAME, GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(client != INVALID_HANDLE_VALUE, "a new client after DisconnectNamedPipe");
    HANDLE third = CreateFileW(PIPE_NAME, GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(third == INVALID_HANDLE_VALUE && GetLastError() == ERROR_PIPE_BUSY, "a busy pipe says ERROR_PIPE_BUSY");
    memset(&oc, 0, sizeof oc);
    CHECK(!ConnectNamedPipe(pipe, &oc) && GetLastError() == ERROR_PIPE_CONNECTED, "ERROR_PIPE_CONNECTED");
    DWORD w = 0, avail = 0;
    CHECK(WriteFile(client, "x", 1, &w, NULL) && w == 1, "the client writes");
    CHECK(PeekNamedPipe(pipe, NULL, 0, NULL, &avail, NULL) && avail == 1, "PeekNamedPipe");

    /* An event instead of the port, and what finishes at once posts
     * nothing after FILE_SKIP_COMPLETION_PORT_ON_SUCCESS. */
    CHECK(SetFileCompletionNotificationModes(pipe, FILE_SKIP_COMPLETION_PORT_ON_SUCCESS),
          "SetFileCompletionNotificationModes");
    OVERLAPPED oe;
    memset(&oe, 0, sizeof oe);
    oe.hEvent = CreateEventW(NULL, TRUE, FALSE, NULL);
    ok = ReadFile(pipe, buf, sizeof buf, NULL, &oe);
    CHECK(ok || GetLastError() == ERROR_IO_PENDING, "ReadFile with an event");
    CHECK(GetOverlappedResult(pipe, &oe, &n, TRUE) && n == 1 && buf[0] == 'x', "GetOverlappedResult");
    memset(&oe, 0, sizeof oe);
    oe.hEvent = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(!ReadFile(pipe, buf, sizeof buf, NULL, &oe) && GetLastError() == ERROR_IO_PENDING, "a read that waits");
    CHECK(!GetOverlappedResult(pipe, &oe, &n, FALSE) && GetLastError() == ERROR_IO_INCOMPLETE, "ERROR_IO_INCOMPLETE");
    CHECK(CancelIoEx(pipe, &oe), "CancelIoEx");
    CHECK(!GetOverlappedResult(pipe, &oe, &n, TRUE) && GetLastError() == ERROR_OPERATION_ABORTED,
          "the cancelled read is aborted");
    CHECK(!next(port, &ov, &n, 1000) && ov == &oe && GetLastError() == ERROR_OPERATION_ABORTED,
          "the port gets only the cancelled read");
    printf("npipe.exe: a second client, events, cancelling and skipping the port work\n");

    CHECK(!WaitNamedPipeW(L"\\\\.\\pipe\\foddi_no_such_pipe", 100) && GetLastError() == ERROR_FILE_NOT_FOUND,
          "WaitNamedPipe of a missing pipe");
    CloseHandle(client);
    CloseHandle(pipe);
    CloseHandle(port);
    if (failures) {
        printf("npipe.exe: %d checks failed\n", failures);
        return 1;
    }
    printf("npipe.exe: All named pipe checks passed\n");
    return 86;
}
