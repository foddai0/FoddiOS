/*
 * Test program for named objects shared between processes in the FoddiOS
 * Windows subsystem: a single-instance mutex seen by a second instance,
 * a named file mapping and named events between a parent and a child,
 * a named semaphore released by a child, mutexes abandoned by an ended
 * thread and an ended process, and the errors for names that are taken
 * by another kind of object or do not exist.
 * Run with "second", "mapper", "sem" or "owner" it is one of the child
 * processes. Built by MinGW-w64 GCC; runs unmodified on Windows. The boot
 * test checks its output and its exit code (57).
 */
#include <stdio.h>
#include <string.h>
#include <windows.h>

static int ok = 1;
static void check(int cond, const char *what) {
    if (!cond) {
        printf("FAILED: %s (error %lu)\n", what, GetLastError());
        ok = 0;
    }
}

#define SINGLE "Local\\FoddiSingleInstance"
#define SHARED "FoddiShared"
#define DONE "FoddiDone"
#define SEMAPHORE "FoddiSemaphore"
#define OWNER "Global\\FoddiOwner"

/* Starts a copy of this program with `arg`. */
static HANDLE start_child(const char *arg) {
    char self[MAX_PATH], line[MAX_PATH + 32];
    GetModuleFileNameA(NULL, self, sizeof self);
    snprintf(line, sizeof line, "\"%s\" %s", self, arg);
    STARTUPINFOA si;
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    PROCESS_INFORMATION pi;
    if (!CreateProcessA(NULL, line, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) {
        printf("FAILED: CreateProcess %s: error %lu\n", arg, GetLastError());
        ok = 0;
        return NULL;
    }
    CloseHandle(pi.hThread);
    return pi.hProcess;
}

static DWORD finish(HANDLE p) {
    DWORD code = 0;
    if (!p) return 0;
    WaitForSingleObject(p, INFINITE);
    GetExitCodeProcess(p, &code);
    CloseHandle(p);
    return code;
}

/* ---- The children ------------------------------------------------------ */

static int second(void) {
    HANDLE m = CreateMutexA(NULL, TRUE, SINGLE);
    if (!m || GetLastError() != ERROR_ALREADY_EXISTS) return 1;
    /* The first instance holds it. */
    if (WaitForSingleObject(m, 0) != WAIT_TIMEOUT) return 2;
    return 71;
}

static int mapper(void) {
    HANDLE m = OpenFileMappingA(FILE_MAP_ALL_ACCESS, FALSE, SHARED);
    char *v = m ? MapViewOfFile(m, FILE_MAP_ALL_ACCESS, 0, 0, 0) : NULL;
    if (!v) return 1;
    if (strcmp(v, "from the parent") != 0) return 2;
    strcpy(v + 100, "from the child");
    HANDLE done = OpenEventA(EVENT_MODIFY_STATE, FALSE, DONE);
    if (!done || !SetEvent(done)) return 3;
    UnmapViewOfFile(v);
    return 72;
}

static int sem(void) {
    HANDLE s = OpenSemaphoreA(SEMAPHORE_MODIFY_STATE, FALSE, SEMAPHORE);
    LONG before = -1;
    if (!s || !ReleaseSemaphore(s, 2, &before) || before != 0) return 1;
    return 73;
}

static int owner(void) {
    HANDLE m = CreateMutexA(NULL, FALSE, OWNER);
    if (!m || WaitForSingleObject(m, 0) != WAIT_OBJECT_0) return 1;
    /* Ends holding it. */
    return 74;
}

/* ---- The parent -------------------------------------------------------- */

static HANDLE local_mutex;

static DWORD WINAPI holder(void *arg) {
    (void)arg;
    WaitForSingleObject(local_mutex, INFINITE);
    return 0; /* ends holding it */
}

int main(int argc, char **argv) {
    if (argc > 1 && !strcmp(argv[1], "second")) return second();
    if (argc > 1 && !strcmp(argv[1], "mapper")) return mapper();
    if (argc > 1 && !strcmp(argv[1], "sem")) return sem();
    if (argc > 1 && !strcmp(argv[1], "owner")) return owner();

    /* 1. Single instance. */
    HANDLE single = CreateMutexA(NULL, TRUE, SINGLE);
    check(single && GetLastError() == 0, "the first instance creates the mutex");
    DWORD code = finish(start_child("second"));
    printf("the second instance returned %lu\n", code);
    check(code == 71, "the second instance sees ERROR_ALREADY_EXISTS and cannot take the mutex");
    check(ReleaseMutex(single), "ReleaseMutex");

    /* 2. A named mapping and a named event. */
    HANDLE map = CreateFileMappingA(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 65536, SHARED);
    char *view = map ? MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, 0) : NULL;
    check(view != NULL, "a named mapping");
    HANDLE done = CreateEventA(NULL, FALSE, FALSE, DONE);
    check(done != NULL, "a named event");
    if (view) {
        strcpy(view, "from the parent");
        HANDLE child = start_child("mapper");
        DWORD w = WaitForSingleObject(done, 10000);
        check(w == WAIT_OBJECT_0, "the child signals the event");
        printf("the mapping now holds: %s\n", view + 100);
        code = finish(child);
        printf("the mapper returned %lu\n", code);
        check(code == 72 && !strcmp(view + 100, "from the child"), "the child wrote into the mapping");
    }

    /* 3. A named semaphore. */
    HANDLE s = CreateSemaphoreA(NULL, 0, 5, SEMAPHORE);
    check(s != NULL, "a named semaphore");
    code = finish(start_child("sem"));
    int taken = 0;
    while (WaitForSingleObject(s, 0) == WAIT_OBJECT_0) taken++;
    printf("the semaphore was released %d times by the child (code %lu)\n", taken, code);
    check(taken == 2 && code == 73, "the child released the semaphore");

    /* 4. Abandoned mutexes. */
    /* The parent holds a handle, so the mutex outlives the child. */
    HANDLE o = CreateMutexA(NULL, FALSE, OWNER);
    code = finish(start_child("owner"));
    DWORD w = o ? WaitForSingleObject(o, 1000) : WAIT_FAILED;
    printf("a mutex left by an ended process: %s\n", w == WAIT_ABANDONED ? "WAIT_ABANDONED" : "something else");
    check(code == 74 && w == WAIT_ABANDONED, "WAIT_ABANDONED after the owner process ended");
    check(WaitForSingleObject(o, 0) == WAIT_OBJECT_0, "afterwards the mutex is ours");
    ReleaseMutex(o);
    ReleaseMutex(o);
    local_mutex = CreateMutexA(NULL, FALSE, NULL);
    HANDLE t = CreateThread(NULL, 0, holder, NULL, 0, NULL);
    WaitForSingleObject(t, INFINITE);
    w = WaitForSingleObject(local_mutex, 0);
    printf("a mutex left by an ended thread: %s\n", w == WAIT_ABANDONED ? "WAIT_ABANDONED" : "something else");
    check(w == WAIT_ABANDONED, "WAIT_ABANDONED after the owner thread ended");

    /* 5. Names of another kind, names that do not exist. */
    check(CreateEventA(NULL, FALSE, FALSE, SEMAPHORE) == NULL && GetLastError() == ERROR_INVALID_HANDLE,
          "a name taken by another kind of object");
    check(OpenEventA(SYNCHRONIZE, FALSE, "FoddiNoSuchEvent") == NULL && GetLastError() == ERROR_FILE_NOT_FOUND,
          "OpenEvent of an unknown name");
    check(OpenMutexW(SYNCHRONIZE, FALSE, L"foddisingleinstance") == NULL, "names are case-sensitive");
    HANDLE again = OpenMutexW(SYNCHRONIZE, FALSE, L"FoddiSingleInstance");
    check(again != NULL, "Local\\ and no prefix name the same object");

    /* 6. A wait on a local and a named object together. */
    HANDLE local = CreateEventA(NULL, TRUE, FALSE, NULL);
    SetEvent(done);
    HANDLE both[2] = {local, done};
    w = WaitForMultipleObjects(2, both, FALSE, 1000);
    check(w == WAIT_OBJECT_0 + 1, "the named event ends a wait for either");
    SetEvent(local);
    SetEvent(done);
    w = WaitForMultipleObjects(2, both, TRUE, 1000);
    check(w == WAIT_OBJECT_0, "a wait for both");
    check(WaitForSingleObject(done, 0) == WAIT_TIMEOUT, "the wait for both took the automatic event");

    CloseHandle(again);
    CloseHandle(local);
    CloseHandle(local_mutex);
    CloseHandle(t);
    CloseHandle(o);
    CloseHandle(s);
    CloseHandle(done);
    UnmapViewOfFile(view);
    CloseHandle(map);
    CloseHandle(single);
    if (ok)
        printf("All named object checks passed\n");
    return 57;
}
