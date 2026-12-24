/* ntdll, part 2 (ADR-0129): a parent starts a copy of itself suspended,
 * passes it two inheritable handles through a handle list (a section and
 * a file; a third inheritable section stays out of the list), maps a
 * section into it with NtMapViewOfSection, duplicates the section into
 * it, then lets it run. The child finds everything at the values and
 * addresses its parent told it, and answers through the section.
 *
 * Exit code 83 when every check passes (the child's own code is 50).
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <winternl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int failures;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("sections.exe: FAILED: %s\n", what);     \
            failures++;                                     \
        }                                                   \
    } while (0)

/* Not declared by the SDK headers. */
NTSTATUS NTAPI NtCreateSection(PHANDLE, ACCESS_MASK, POBJECT_ATTRIBUTES, PLARGE_INTEGER, ULONG, ULONG, HANDLE);
NTSTATUS NTAPI NtMapViewOfSection(HANDLE, HANDLE, PVOID *, ULONG_PTR, SIZE_T, PLARGE_INTEGER, PSIZE_T, DWORD, ULONG, ULONG);
NTSTATUS NTAPI NtUnmapViewOfSection(HANDLE, PVOID);
NTSTATUS NTAPI NtDuplicateObject(HANDLE, HANDLE, HANDLE, PHANDLE, ACCESS_MASK, ULONG, ULONG);

#define SECTION_SIZE 65536
#define TEST_DIR L"C:\\SecTest"
#define FILE_PATH L"C:\\SecTest\\sections-test.txt"
#define FILE_TEXT "text from the parent's file"

static const char greeting[] = "hello from the parent";
static const char answer[] = "the child saw it";

/* What the parent writes in the inherited section for the child. */
struct note {
    char text[32];
    ULONGLONG child_view;
    ULONGLONG duplicate;
};

static int child(HANDLE inherited, HANDLE file, HANDLE outside)
{
    int bad = 0;
    struct note *n = MapViewOfFile(inherited, FILE_MAP_READ, 0, 0, 0);
    if (!n || strcmp(n->text, "inherited") != 0) {
        printf("sections.exe: FAILED: child: the inherited section\n");
        return 1;
    }
    char *view = (char *)(ULONG_PTR)n->child_view;
    if (strcmp(view, greeting) != 0) {
        printf("sections.exe: FAILED: child: the view its parent mapped\n");
        bad++;
    }
    char *dup = MapViewOfFile((HANDLE)(ULONG_PTR)n->duplicate, FILE_MAP_WRITE, 0, 0, 0);
    if (!dup || strcmp(dup, greeting) != 0) {
        printf("sections.exe: FAILED: child: the duplicated section\n");
        bad++;
    }
    DWORD flags = 0;
    if (!GetHandleInformation(inherited, &flags) || !(flags & HANDLE_FLAG_INHERIT)) {
        printf("sections.exe: FAILED: child: an inherited handle is inheritable\n");
        bad++;
    }
    char text[64] = { 0 };
    DWORD got = 0;
    if (!ReadFile(file, text, sizeof text - 1, &got, NULL) || strcmp(text, FILE_TEXT) != 0) {
        printf("sections.exe: FAILED: child: the inherited file\n");
        bad++;
    }
    if ((ULONGLONG)(ULONG_PTR)outside != n->duplicate && MapViewOfFile(outside, FILE_MAP_READ, 0, 0, 0)) {
        printf("sections.exe: FAILED: child: a handle outside the list was inherited\n");
        bad++;
    }
    /* The answer goes through the view the parent mapped. */
    memcpy(view + 256, answer, sizeof answer);
    if (dup)
        UnmapViewOfFile(dup);
    return bad ? 1 : 50;
}

int main(int argc, char **argv)
{
    if (argc == 5 && strcmp(argv[1], "child") == 0)
        return child((HANDLE)(ULONG_PTR)strtoull(argv[2], NULL, 16), (HANDLE)(ULONG_PTR)strtoull(argv[3], NULL, 16),
                     (HANDLE)(ULONG_PTR)strtoull(argv[4], NULL, 16));

    /* A section made the NT way, not inheritable. */
    HANDLE shared = NULL;
    LARGE_INTEGER size = { .QuadPart = SECTION_SIZE };
    NTSTATUS s = NtCreateSection(&shared, SECTION_ALL_ACCESS, NULL, &size, PAGE_READWRITE, SEC_COMMIT, NULL);
    CHECK(s == 0 && shared, "NtCreateSection");
    PVOID mine = NULL;
    SIZE_T len = 0;
    s = NtMapViewOfSection(shared, GetCurrentProcess(), &mine, 0, 0, NULL, &len, 2, 0, PAGE_READWRITE);
    CHECK(s == 0 && mine && len >= SECTION_SIZE, "NtMapViewOfSection in this process");
    if (!mine)
        return 1;
    strcpy(mine, greeting);
    DWORD flags = 1;
    CHECK(GetHandleInformation(shared, &flags) && flags == 0, "a new section is not inheritable");

    /* Two inheritable sections and an inheritable file. */
    SECURITY_ATTRIBUTES sa = { sizeof sa, NULL, TRUE };
    HANDLE inherited = CreateFileMappingW(INVALID_HANDLE_VALUE, &sa, PAGE_READWRITE, 0, 4096, NULL);
    HANDLE outside = CreateFileMappingW(INVALID_HANDLE_VALUE, &sa, PAGE_READWRITE, 0, 4096, NULL);
    CHECK(inherited && outside, "CreateFileMapping with bInheritHandle");
    CHECK(GetHandleInformation(inherited, &flags) && flags == HANDLE_FLAG_INHERIT, "GetHandleInformation: inheritable");
    struct note *n = MapViewOfFile(inherited, FILE_MAP_WRITE, 0, 0, 0);
    if (!n)
        return 1;
    strcpy(n->text, "inherited");
    CreateDirectoryW(TEST_DIR, NULL);
    HANDLE w = CreateFileW(FILE_PATH, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD put = 0;
    WriteFile(w, FILE_TEXT, sizeof FILE_TEXT - 1, &put, NULL);
    CloseHandle(w);
    HANDLE file = CreateFileW(FILE_PATH, GENERIC_READ, FILE_SHARE_READ, &sa, OPEN_EXISTING, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE, "an inheritable file");

    /* SetHandleInformation and NtDuplicateObject with OBJ_INHERIT. */
    CHECK(SetHandleInformation(shared, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT), "SetHandleInformation");
    CHECK(GetHandleInformation(shared, &flags) && flags == HANDLE_FLAG_INHERIT, "the flag is set");
    SetHandleInformation(shared, HANDLE_FLAG_INHERIT, 0);
    CHECK(GetHandleInformation(shared, &flags) && flags == 0, "the flag is cleared");
    HANDLE copy = NULL;
    s = NtDuplicateObject(GetCurrentProcess(), shared, GetCurrentProcess(), &copy, 0, OBJ_INHERIT, DUPLICATE_SAME_ACCESS);
    CHECK(s == 0 && copy && GetHandleInformation(copy, &flags) && flags == HANDLE_FLAG_INHERIT,
          "NtDuplicateObject with OBJ_INHERIT");
    char *again = MapViewOfFile(copy, FILE_MAP_READ, 0, 0, 0);
    CHECK(again && strcmp(again, greeting) == 0, "the duplicate maps the same memory");
    UnmapViewOfFile(again);
    CloseHandle(copy);
    printf("sections.exe: sections and handle flags in this process work\n");

    /* The child: suspended, with a handle list. */
    SIZE_T need = 0;
    InitializeProcThreadAttributeList(NULL, 1, 0, &need);
    LPPROC_THREAD_ATTRIBUTE_LIST list = HeapAlloc(GetProcessHeap(), 0, need);
    CHECK(InitializeProcThreadAttributeList(list, 1, 0, &need), "InitializeProcThreadAttributeList");
    HANDLE pass[2] = { inherited, file };
    CHECK(UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, pass, sizeof pass, NULL, NULL),
          "UpdateProcThreadAttribute: a handle list");
    STARTUPINFOEXW si;
    memset(&si, 0, sizeof si);
    si.StartupInfo.cb = sizeof si;
    si.lpAttributeList = list;
    WCHAR self[MAX_PATH], line[MAX_PATH + 80];
    GetModuleFileNameW(NULL, self, MAX_PATH);
    swprintf(line, MAX_PATH + 80, L"\"%ls\" child %llx %llx %llx", self, (ULONGLONG)(ULONG_PTR)inherited,
             (ULONGLONG)(ULONG_PTR)file, (ULONGLONG)(ULONG_PTR)outside);
    PROCESS_INFORMATION pi;
    BOOL made = CreateProcessW(NULL, line, NULL, NULL, TRUE, CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT, NULL,
                               NULL, &si.StartupInfo, &pi);
    CHECK(made, "CreateProcess, suspended, with a handle list");
    if (!made) {
        CloseHandle(file);
        DeleteFileW(FILE_PATH);
        RemoveDirectoryW(TEST_DIR);
        return 1;
    }

    /* While it waits: map the section into it and duplicate it there. */
    PVOID theirs = NULL;
    len = 0;
    s = NtMapViewOfSection(shared, pi.hProcess, &theirs, 0, 0, NULL, &len, 2, 0, PAGE_READWRITE);
    CHECK(s == 0 && theirs, "NtMapViewOfSection into the child");
    HANDLE dup = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), shared, pi.hProcess, &dup, 0, FALSE, DUPLICATE_SAME_ACCESS) && dup,
          "DuplicateHandle into the child");
    n->child_view = (ULONGLONG)(ULONG_PTR)theirs;
    n->duplicate = (ULONGLONG)(ULONG_PTR)dup;
    printf("sections.exe: the suspended child has a view and a duplicated handle\n");

    CHECK(ResumeThread(pi.hThread) == 1, "ResumeThread: it was suspended once");
    HANDLE late = NULL;
    /* A running child still takes handles, as on Windows; it may also have
       ended already, which makes the call fail. */
    if (DuplicateHandle(GetCurrentProcess(), shared, pi.hProcess, &late, 0, FALSE, DUPLICATE_SAME_ACCESS))
        CHECK(late != NULL, "a running child takes a handle");
    WaitForSingleObject(pi.hProcess, INFINITE);
    DWORD code = 0;
    GetExitCodeProcess(pi.hProcess, &code);
    CHECK(code == 50, "the child found everything (exit code 50)");
    CHECK(strcmp((char *)mine + 256, answer) == 0, "the child's answer is in the section");
    printf("sections.exe: the child read its inherited, mapped and duplicated handles and answered\n");
    CloseHandle(pi.hProcess);
    CloseHandle(pi.hThread);
    CloseHandle(file);
    DeleteFileW(FILE_PATH);
    RemoveDirectoryW(TEST_DIR);
    DeleteProcThreadAttributeList(list);
    CHECK(NtUnmapViewOfSection(GetCurrentProcess(), mine) == 0, "NtUnmapViewOfSection");

    if (failures) {
        printf("sections.exe: %d checks failed\n", failures);
        return 1;
    }
    printf("sections.exe: All section and handle inheritance checks passed\n");
    return 83;
}
