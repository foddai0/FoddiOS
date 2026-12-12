/*
 * Test program for threads in the FoddiOS Windows subsystem: CreateThread,
 * critical sections, events, mutexes, semaphores, condition variables,
 * slim reader/writer locks, one-time initialization, waits with timeouts,
 * WaitOnAddress, _beginthreadex and thread-local storage. Built by MinGW-w64 GCC; runs unmodified on
 * Windows. The boot test checks its output and its exit code (23).
 */
#include <process.h>
#include <stdio.h>
#include <windows.h>

#define WORKERS 4
#define ROUNDS 5000

static int ok = 1;
static void check(int cond, const char *what) {
    if (!cond) {
        printf("FAILED: %s\n", what);
        ok = 0;
    }
}

static CRITICAL_SECTION section;
static long counter;            /* protected by the critical section */
static volatile LONG atomic;    /* interlocked */
static __thread int tls_value = 7;
static DWORD tls_slot;
static HANDLE go;               /* manual-reset event: start counting */

static volatile LONG64 flag64;  /* WaitOnAddress, 8 bytes */
static volatile short flag16;   /* WaitOnAddress, 2 bytes */

static unsigned __stdcall address_thread(void *param) {
    (void)param;
    LONG64 zero = 0;
    /* Waits until the main thread sets flag64, then answers in flag16. */
    while (flag64 == 0) WaitOnAddress(&flag64, &zero, sizeof flag64, INFINITE);
    Sleep(10);
    flag16 = 2;
    WakeByAddressSingle((void *)&flag16);
    return (unsigned)flag64;
}

static DWORD WINAPI count_thread(void *param) {
    int index = (int)(INT_PTR)param;
    /* Every thread starts with its own copy of the TLS template. */
    if (tls_value != 7 || TlsGetValue(tls_slot) != NULL) return 1000;
    tls_value = index;
    TlsSetValue(tls_slot, (void *)(INT_PTR)(index + 100));
    WaitForSingleObject(go, INFINITE);
    for (int i = 0; i < ROUNDS; i++) {
        EnterCriticalSection(&section);
        EnterCriticalSection(&section); /* recursive */
        counter++;
        LeaveCriticalSection(&section);
        LeaveCriticalSection(&section);
        InterlockedIncrement(&atomic);
    }
    if (tls_value != index || TlsGetValue(tls_slot) != (void *)(INT_PTR)(index + 100)) return 1001;
    return 40 + index;
}

/* A bounded queue (first in, first out) with a condition variable and an
 * SRW lock. */
static SRWLOCK queue_lock = SRWLOCK_INIT;
static CONDITION_VARIABLE queue_ready = CONDITION_VARIABLE_INIT;
static int queue[8], queue_head, queue_count, produced_sum, consumed_sum;

static DWORD WINAPI consumer_thread(void *param) {
    (void)param;
    for (;;) {
        AcquireSRWLockExclusive(&queue_lock);
        while (queue_count == 0) SleepConditionVariableSRW(&queue_ready, &queue_lock, INFINITE, 0);
        int v = queue[queue_head];
        queue_head = (queue_head + 1) % 8;
        queue_count--;
        ReleaseSRWLockExclusive(&queue_lock);
        WakeAllConditionVariable(&queue_ready);
        if (v < 0) return 0;
        consumed_sum += v;
    }
}

static HANDLE semaphore, mutex;
static volatile LONG inside, most_inside;

static DWORD WINAPI semaphore_thread(void *param) {
    (void)param;
    for (int i = 0; i < 20; i++) {
        WaitForSingleObject(semaphore, INFINITE);
        LONG now = InterlockedIncrement(&inside);
        WaitForSingleObject(mutex, INFINITE);
        if (now > most_inside) most_inside = now;
        ReleaseMutex(mutex);
        Sleep(0);
        InterlockedDecrement(&inside);
        ReleaseSemaphore(semaphore, 1, NULL);
    }
    return 0;
}

static INIT_ONCE once = INIT_ONCE_STATIC_INIT;
static volatile LONG once_runs;
static BOOL CALLBACK once_function(PINIT_ONCE o, PVOID param, PVOID *context) {
    (void)o; (void)param;
    InterlockedIncrement(&once_runs);
    Sleep(20);
    *context = (PVOID)0x1230;
    return TRUE;
}
static DWORD WINAPI once_thread(void *param) {
    PVOID context = NULL;
    (void)param;
    InitOnceExecuteOnce(&once, once_function, NULL, &context);
    return context == (PVOID)0x1230 ? 0 : 1;
}

static DWORD WINAPI exit_thread(void *param) {
    ExitThread((DWORD)(INT_PTR)param);
}

int main(void) {
    HANDLE threads[WORKERS];
    DWORD ids[WORKERS], code;

    InitializeCriticalSection(&section);
    tls_slot = TlsAlloc();
    go = CreateEventA(NULL, TRUE, FALSE, NULL);
    check(go != NULL && tls_slot != TLS_OUT_OF_INDEXES, "create event / TLS slot");

    /* 1. Threads counting under a critical section, started together. */
    for (int i = 0; i < WORKERS; i++) {
        threads[i] = CreateThread(NULL, 0, count_thread, (void *)(INT_PTR)i, 0, &ids[i]);
        check(threads[i] != NULL && ids[i] != 0 && ids[i] != GetCurrentThreadId(), "CreateThread");
        check(GetThreadId(threads[i]) == ids[i], "GetThreadId");
    }
    check(WaitForMultipleObjects(WORKERS, threads, FALSE, 50) == WAIT_TIMEOUT, "threads wait for the event");
    check(GetExitCodeThread(threads[0], &code) && code == STILL_ACTIVE, "STILL_ACTIVE");
    SetEvent(go);
    check(WaitForMultipleObjects(WORKERS, threads, TRUE, 30000) == WAIT_OBJECT_0, "wait for all threads");
    for (int i = 0; i < WORKERS; i++) {
        check(GetExitCodeThread(threads[i], &code) && code == (DWORD)(40 + i), "thread exit code");
        CloseHandle(threads[i]);
    }
    printf("%d threads counted to %ld (%ld interlocked)\n", WORKERS, counter, (long)atomic);
    check(counter == WORKERS * ROUNDS && atomic == WORKERS * ROUNDS, "lost updates");
    check(tls_value == 7 && TlsGetValue(tls_slot) == NULL, "TLS of the first thread changed");

    /* 2. Producer and consumer with a condition variable and an SRW lock. */
    HANDLE consumer = CreateThread(NULL, 0, consumer_thread, NULL, 0, NULL);
    for (int i = 1; i <= 200; i++) {
        int v = i == 200 ? -1 : i;
        AcquireSRWLockExclusive(&queue_lock);
        while (queue_count == 8) SleepConditionVariableSRW(&queue_ready, &queue_lock, INFINITE, 0);
        queue[(queue_head + queue_count++) % 8] = v;
        if (v > 0) produced_sum += v;
        ReleaseSRWLockExclusive(&queue_lock);
        WakeAllConditionVariable(&queue_ready);
    }
    check(WaitForSingleObject(consumer, 30000) == WAIT_OBJECT_0, "consumer ended");
    CloseHandle(consumer);
    printf("consumer received %d of %d\n", consumed_sum, produced_sum);
    check(consumed_sum == produced_sum && produced_sum == 199 * 200 / 2, "queue sums");

    /* 3. A semaphore lets at most two threads in; a mutex guards the maximum. */
    semaphore = CreateSemaphoreA(NULL, 2, 2, NULL);
    mutex = CreateMutexA(NULL, FALSE, NULL);
    for (int i = 0; i < WORKERS; i++) threads[i] = CreateThread(NULL, 0, semaphore_thread, NULL, 0, NULL);
    check(WaitForMultipleObjects(WORKERS, threads, TRUE, 30000) == WAIT_OBJECT_0, "semaphore threads");
    for (int i = 0; i < WORKERS; i++) CloseHandle(threads[i]);
    printf("at most %ld threads held the semaphore\n", (long)most_inside);
    check(most_inside >= 1 && most_inside <= 2 && inside == 0, "semaphore limit");
    LONG previous = -1;
    check(!ReleaseSemaphore(semaphore, 1, &previous), "semaphore past its maximum");
    check(WaitForSingleObject(mutex, 0) == WAIT_OBJECT_0 && WaitForSingleObject(mutex, 0) == WAIT_OBJECT_0,
          "recursive mutex");
    check(ReleaseMutex(mutex) && ReleaseMutex(mutex) && !ReleaseMutex(mutex), "ReleaseMutex");

    /* 4. Auto-reset event, timeouts. */
    HANDLE event = CreateEventA(NULL, FALSE, TRUE, NULL);
    check(WaitForSingleObject(event, 0) == WAIT_OBJECT_0, "event set");
    DWORD before = GetTickCount();
    check(WaitForSingleObject(event, 60) == WAIT_TIMEOUT, "auto-reset event stays set");
    DWORD waited = GetTickCount() - before;
    check(waited >= 50 && waited < 1000, "timeout length");

    /* 5. One-time initialization from several threads. */
    for (int i = 0; i < WORKERS; i++) threads[i] = CreateThread(NULL, 0, once_thread, NULL, 0, NULL);
    WaitForMultipleObjects(WORKERS, threads, TRUE, 30000);
    for (int i = 0; i < WORKERS; i++) {
        check(GetExitCodeThread(threads[i], &code) && code == 0, "InitOnce context");
        CloseHandle(threads[i]);
    }
    check(once_runs == 1, "InitOnce ran once");

    /* 6. A suspended thread, ExitThread, and many short threads (stacks
     * are reused). */
    HANDLE suspended = CreateThread(NULL, 64 * 1024, exit_thread, (void *)(INT_PTR)77, CREATE_SUSPENDED, NULL);
    check(WaitForSingleObject(suspended, 30) == WAIT_TIMEOUT, "suspended thread ran");
    check(ResumeThread(suspended) == 1, "ResumeThread");
    check(WaitForSingleObject(suspended, 30000) == WAIT_OBJECT_0, "resumed thread");
    check(GetExitCodeThread(suspended, &code) && code == 77, "ExitThread code");
    CloseHandle(suspended);
    int started = 0;
    for (int i = 0; i < 60; i++) {
        HANDLE t = CreateThread(NULL, 0, exit_thread, (void *)(INT_PTR)i, 0, NULL);
        if (t && WaitForSingleObject(t, 30000) == WAIT_OBJECT_0 && GetExitCodeThread(t, &code) && code == (DWORD)i)
            started++;
        CloseHandle(t);
    }
    printf("%d short threads ran\n", started);
    check(started == 60, "short threads");

    /* 7. WaitOnAddress between two threads, started by _beginthreadex. */
    unsigned tid = 0;
    HANDLE waiter = (HANDLE)_beginthreadex(NULL, 0, address_thread, NULL, 0, &tid);
    check(waiter != NULL && tid != 0, "_beginthreadex");
    short one = 1;
    flag16 = 1;
    Sleep(10);
    flag64 = 0x100000000LL + 5;
    WakeByAddressAll((void *)&flag64);
    while (flag16 == 1) WaitOnAddress(&flag16, &one, sizeof flag16, INFINITE);
    check(flag16 == 2, "WaitOnAddress woke up");
    short two = 2;
    before = GetTickCount();
    check(!WaitOnAddress(&flag16, &two, sizeof flag16, 40) && GetLastError() == ERROR_TIMEOUT,
          "WaitOnAddress timeout");
    check(GetTickCount() - before >= 30, "WaitOnAddress timeout length");
    check(WaitForSingleObject(waiter, 30000) == WAIT_OBJECT_0 && GetExitCodeThread(waiter, &code) &&
              code == 5,
          "_beginthreadex exit code");
    CloseHandle(waiter);
    printf("WaitOnAddress and _beginthreadex work\n");

    puts(ok ? "All thread checks passed" : "FAILED");
    return ok ? 23 : 1;
}
