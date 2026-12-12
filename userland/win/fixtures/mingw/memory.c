/*
 * Test program for virtual memory in the FoddiOS Windows subsystem:
 * VirtualAlloc (reserve, commit), VirtualFree (decommit, release),
 * VirtualProtect, VirtualQuery, and code generated at run time in
 * writable and executable memory. Built by MinGW-w64 GCC; runs unmodified
 * on Windows. The boot test checks its output and its exit code (29).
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

static MEMORY_BASIC_INFORMATION query(void *p) {
    MEMORY_BASIC_INFORMATION info;
    memset(&info, 0, sizeof info);
    VirtualQuery(p, &info, sizeof info);
    return info;
}

typedef int (*function)(int);

/* mov eax, ecx; add eax, imm32; ret */
static void emit_add(unsigned char *at, int n) {
    unsigned char code[] = {0x89, 0xc8, 0x05, 0, 0, 0, 0, 0xc3};
    memcpy(code + 3, &n, 4);
    memcpy(at, code, sizeof code);
}

int main(void) {
    const SIZE_T page = 4096;

    /* 1. Reserve 1 MiB, commit pages in the middle. */
    char *region = VirtualAlloc(NULL, 1 << 20, MEM_RESERVE, PAGE_NOACCESS);
    check(region != NULL && ((ULONG_PTR)region & 0xffff) == 0, "reserve");
    MEMORY_BASIC_INFORMATION info = query(region);
    check(info.State == MEM_RESERVE && info.AllocationBase == region && info.RegionSize == 1 << 20,
          "reserved region");
    char *middle = VirtualAlloc(region + 5 * page, 3 * page, MEM_COMMIT, PAGE_READWRITE);
    check(middle == region + 5 * page, "commit in the middle");
    info = query(middle);
    check(info.State == MEM_COMMIT && info.Protect == PAGE_READWRITE && info.RegionSize == 3 * page,
          "committed pages");
    check(query(region + 4 * page).State == MEM_RESERVE && query(region + 8 * page).State == MEM_RESERVE,
          "neighbours stay reserved");
    int zero = 1;
    for (SIZE_T i = 0; i < 3 * page; i++) zero &= middle[i] == 0;
    check(zero, "committed memory is zero");
    memset(middle, 0x5a, 3 * page);

    /* 2. Protection changes. */
    DWORD old = 0;
    check(VirtualProtect(middle, page, PAGE_READONLY, &old) && old == PAGE_READWRITE, "make read-only");
    check(query(middle).Protect == PAGE_READONLY && query(middle).RegionSize == page, "read-only page");
    check(middle[10] == 0x5a, "read-only page keeps its contents");
    check(VirtualProtect(middle, page, PAGE_READWRITE, &old) && old == PAGE_READONLY, "make writable again");
    middle[10] = 1;
    check(!VirtualProtect(region, page, PAGE_READWRITE, &old), "protect an uncommitted page");

    /* 3. Decommit one page: it comes back zeroed; the others keep theirs. */
    check(VirtualFree(middle + page, page, MEM_DECOMMIT), "decommit");
    check(query(middle + page).State == MEM_RESERVE, "decommitted page");
    check(VirtualAlloc(middle + page, page, MEM_COMMIT, PAGE_READWRITE) == middle + page, "commit again");
    check(middle[page] == 0 && middle[page + 100] == 0, "recommitted page is zero");
    check(middle[2 * page] == 0x5a && middle[10] == 1, "other pages untouched");

    /* 4. Release; a new reservation can reuse the addresses. */
    check(!VirtualFree(region + page, 0, MEM_RELEASE), "release from the middle");
    check(VirtualFree(region, 0, MEM_RELEASE), "release");
    check(query(region).State == MEM_FREE, "released region");
    char *again = VirtualAlloc(NULL, 1 << 20, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    check(again == region, "addresses reused");
    check(again[0] == 0 && again[5 * page + 10] == 0, "reused memory is zero");
    again[(1 << 20) - 1] = 7;
    check(VirtualFree(again, 0, MEM_RELEASE), "release again");

    /* 5. Many allocations and releases do not run out of memory. */
    int rounds = 0;
    for (int i = 0; i < 300; i++) {
        char *p = VirtualAlloc(NULL, 2 << 20, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        if (!p) break;
        p[0] = 1;
        p[(2 << 20) - 1] = 1;
        if (!VirtualFree(p, 0, MEM_RELEASE)) break;
        rounds++;
    }
    printf("%d allocations of 2 MiB made and released\n", rounds);
    check(rounds == 300, "allocate and release");

    /* 6. Code generated at run time: written, run, rewritten, run. */
    unsigned char *code = VirtualAlloc(NULL, page, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READWRITE);
    check(code != NULL, "executable memory");
    if (code) {
        emit_add(code, 5);
        int first = ((function)code)(10);
        emit_add(code, 100);
        int second = ((function)code)(10);
        printf("generated code returned %d, then %d\n", first, second);
        check(first == 15 && second == 110, "generated code");
        /* Written, then made read-and-execute only, as careful programs do. */
        emit_add(code + 64, 1000);
        check(VirtualProtect(code, page, PAGE_EXECUTE_READ, &old) && old == PAGE_EXECUTE_READWRITE,
              "make code read-only");
        check(((function)(code + 64))(1) == 1001 && code[0] == 0x89, "read-only code runs and reads");
        check(query(code).Protect == PAGE_EXECUTE_READ, "code protection");
    }

    puts(ok ? "All memory checks passed" : "FAILED");
    return ok ? 29 : 1;
}
