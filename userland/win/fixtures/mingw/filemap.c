/*
 * Test program for files, part 2, in the FoddiOS Windows subsystem:
 * sharing modes, byte-range locks, file mappings (views of a file and of
 * memory, named mappings, copy-on-write views, coherence with ReadFile and
 * WriteFile), handle and volume information, delete-on-close and renaming
 * an open file.
 * Built by MinGW-w64 GCC; runs unmodified on Windows. The boot test checks
 * its output and its exit code (56).
 */
#include <stdio.h>
#include <string.h>
#include <wchar.h>
#include <windows.h>

static int ok = 1;
static void check(int cond, const char *what) {
    if (!cond) {
        printf("FAILED: %s (error %lu)\n", what, GetLastError());
        ok = 0;
    }
}

#define DATA "C:\\MapTest\\data.bin"

static HANDLE open_data(DWORD access, DWORD share, DWORD disposition) {
    return CreateFileA(DATA, access, share, NULL, disposition, FILE_ATTRIBUTE_NORMAL, NULL);
}

static void sharing(HANDLE f) {
    HANDLE g = open_data(GENERIC_WRITE, 0, OPEN_EXISTING);
    check(g == INVALID_HANDLE_VALUE, "an exclusive open of a shared file is refused");
    DWORD e = GetLastError();
    printf("a second writer gets error %lu\n", e);
    check(e == ERROR_SHARING_VIOLATION, "the error is ERROR_SHARING_VIOLATION");
    g = open_data(GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, OPEN_EXISTING);
    check(g != INVALID_HANDLE_VALUE, "a reader that shares is let in");
    CloseHandle(g);
    check(!DeleteFileA(DATA) && GetLastError() == ERROR_SHARING_VIOLATION,
          "an open file without FILE_SHARE_DELETE cannot be deleted");
    (void)f;
}

static void locks(HANDLE f) {
    HANDLE g = open_data(GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, OPEN_EXISTING);
    check(g != INVALID_HANDLE_VALUE, "a second handle opens");
    OVERLAPPED ov;
    memset(&ov, 0, sizeof ov);
    check(LockFileEx(f, LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY, 0, 4, 0, &ov),
          "an exclusive lock of bytes 0-3");
    char buf[8];
    DWORD n = 0;
    SetFilePointer(g, 0, NULL, FILE_BEGIN);
    BOOL r = ReadFile(g, buf, 4, &n, NULL);
    DWORD e = GetLastError();
    check(!r && e == ERROR_LOCK_VIOLATION, "another handle cannot read the locked bytes");
    printf("reading locked bytes gets error %lu\n", r ? 0 : e);
    check(!LockFileEx(g, LOCKFILE_FAIL_IMMEDIATELY, 0, 2, 0, &ov) && GetLastError() == ERROR_LOCK_VIOLATION,
          "a shared lock over an exclusive one is refused");
    check(UnlockFileEx(f, 0, 4, 0, &ov), "the lock is released");
    check(!UnlockFile(f, 0, 0, 4, 0) && GetLastError() == ERROR_NOT_LOCKED,
          "releasing it again says ERROR_NOT_LOCKED");
    SetFilePointer(g, 0, NULL, FILE_BEGIN);
    check(ReadFile(g, buf, 4, &n, NULL) && n == 4, "after unlocking the bytes can be read");
    /* Shared locks overlap; they stop writes only. */
    check(LockFile(g, 8, 0, 4, 0), "LockFile");
    check(LockFileEx(f, LOCKFILE_FAIL_IMMEDIATELY, 0, 4, 0, &(OVERLAPPED){.Offset = 100}),
          "an unrelated range locks");
    UnlockFile(g, 8, 0, 4, 0);
    UnlockFileEx(f, 0, 4, 0, &(OVERLAPPED){.Offset = 100});
    CloseHandle(g);
    printf("locks work\n");
}

static void file_views(HANDLE f) {
    HANDLE m = CreateFileMappingA(f, NULL, PAGE_READWRITE, 0, 4096, NULL);
    check(m != NULL, "CreateFileMapping of the file");
    char *v = MapViewOfFile(m, FILE_MAP_WRITE, 0, 0, 0);
    check(v != NULL, "MapViewOfFile");
    if (!v)
        return;
    check(GetFileSize(f, NULL) == 4096, "the file grew to the mapping's size");
    check(memcmp(v, "hello world", 11) == 0, "the view shows the file");
    memcpy(v, "HELLO", 5);
    char buf[16] = {0};
    DWORD n;
    SetFilePointer(f, 0, NULL, FILE_BEGIN);
    check(ReadFile(f, buf, 11, &n, NULL) && n == 11, "ReadFile");
    printf("ReadFile after writing the view: %s\n", buf);
    SetFilePointer(f, 6, NULL, FILE_BEGIN);
    check(WriteFile(f, "WORLD", 5, &n, NULL), "WriteFile");
    printf("the view after WriteFile: %.11s\n", v);

    char *v2 = MapViewOfFile(m, FILE_MAP_READ, 0, 0, 16);
    check(v2 && memcmp(v2, "HELLO WORLD", 11) == 0, "a second view sees the same bytes");
    MEMORY_BASIC_INFORMATION mbi;
    check(VirtualQuery(v2, &mbi, sizeof mbi) == sizeof mbi, "VirtualQuery");
    check(mbi.Type == MEM_MAPPED && mbi.State == MEM_COMMIT, "a view is MEM_MAPPED");
    char *c = MapViewOfFile(m, FILE_MAP_COPY, 0, 0, 0);
    check(c != NULL, "a copy-on-write view");
    if (c) {
        c[0] = 'J';
        check(v[0] == 'H' && c[0] == 'J', "a copy-on-write view keeps its changes to itself");
        UnmapViewOfFile(c);
    }
    SetFilePointer(f, 10, NULL, FILE_BEGIN);
    check(!SetEndOfFile(f) && GetLastError() == ERROR_USER_MAPPED_FILE, "a mapped file cannot be cut");
    v[11] = '!';
    check(FlushViewOfFile(v, 0), "FlushViewOfFile");
    check(UnmapViewOfFile(v2) && UnmapViewOfFile(v), "UnmapViewOfFile");
    check(!UnmapViewOfFile(v), "a view goes once");
    CloseHandle(m);
    SetFilePointer(f, 0, NULL, FILE_BEGIN);
    memset(buf, 0, sizeof buf);
    ReadFile(f, buf, 12, &n, NULL);
    printf("the file after the views: %s\n", buf);
    check(strcmp(buf, "HELLO WORLD!") == 0, "the views' changes stayed in the file");
}

static void memory_views(void) {
    HANDLE m = CreateFileMappingA(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 1 << 20, "Local\\FoddiMap");
    check(m != NULL && GetLastError() == 0, "a named mapping of memory");
    int *p = MapViewOfFile(m, FILE_MAP_ALL_ACCESS, 0, 0, 0);
    check(p && p[1000] == 0, "memory mappings start zeroed");
    if (p)
        p[16384 + 10] = 42; /* byte 65576 */
    HANDLE again = CreateFileMappingA(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 1 << 20, "Local\\FoddiMap");
    check(again != NULL && GetLastError() == ERROR_ALREADY_EXISTS, "the name exists already");
    HANDLE o = OpenFileMappingA(FILE_MAP_READ, FALSE, "Local\\FoddiMap");
    int *q = o ? MapViewOfFile(o, FILE_MAP_READ, 0, 65536, 0) : NULL;
    check(q != NULL, "OpenFileMapping and a view at an offset");
    if (q)
        printf("another view of the named mapping reads %d\n", q[10]);
    check(OpenFileMappingA(FILE_MAP_READ, FALSE, "NoSuchMap") == NULL && GetLastError() == ERROR_FILE_NOT_FOUND,
          "OpenFileMapping of an unknown name");
    check(MapViewOfFile(m, FILE_MAP_READ, 0, 100, 0) == NULL, "view offsets are whole granules");
    UnmapViewOfFile(q);
    UnmapViewOfFile(p);
    CloseHandle(o);
    CloseHandle(again);
    CloseHandle(m);
}

static void information(HANDLE f) {
    BY_HANDLE_FILE_INFORMATION info;
    check(GetFileInformationByHandle(f, &info), "GetFileInformationByHandle");
    check(info.nFileSizeLow == 4096 && info.nNumberOfLinks == 1 && info.dwVolumeSerialNumber != 0,
          "the handle's size, links and volume");
    FILE_STANDARD_INFO st;
    check(GetFileInformationByHandleEx(f, FileStandardInfo, &st, sizeof st) && st.EndOfFile.QuadPart == 4096 &&
              !st.Directory,
          "FileStandardInfo");
    WCHAR path[MAX_PATH];
    DWORD len = GetFinalPathNameByHandleW(f, path, MAX_PATH, 0);
    check(len == wcslen(path), "GetFinalPathNameByHandle returns the length");
    printf("final path: %ls\n", path);
    WIN32_FILE_ATTRIBUTE_DATA ad;
    check(GetFileAttributesExA(DATA, GetFileExInfoStandard, &ad) && ad.nFileSizeLow == 4096 &&
              !(ad.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY),
          "GetFileAttributesEx");
    FILETIME t;
    check(GetFileTime(f, NULL, NULL, &t), "GetFileTime");

    ULARGE_INTEGER avail, total, free_bytes;
    check(GetDiskFreeSpaceExW(L"C:\\", &avail, &total, &free_bytes) && total.QuadPart > 0 &&
              free_bytes.QuadPart <= total.QuadPart,
          "GetDiskFreeSpaceEx");
    WCHAR label[32], fs[16];
    DWORD serial, maxlen, flags;
    check(GetVolumeInformationW(L"C:\\", label, 32, &serial, &maxlen, &flags, fs, 16), "GetVolumeInformation");
    printf("drive C: is %ls, names up to %lu characters, drive type %u, Z: type %u\n", fs, maxlen,
           GetDriveTypeA("C:\\"), GetDriveTypeA("Z:\\"));
    check(serial == info.dwVolumeSerialNumber, "the volume serial numbers agree");
    check((GetLogicalDrives() & 0x2000004) == 0x2000004, "drives C: and Z: exist");

    WIN32_FIND_DATAW fd;
    HANDLE s = FindFirstFileExW(L"C:\\MapTest\\*.bin", FindExInfoBasic, &fd, FindExSearchNameMatch, NULL, 0);
    check(s != INVALID_HANDLE_VALUE && wcscmp(fd.cFileName, L"data.bin") == 0, "FindFirstFileEx");
    FindClose(s);
}

static void lifetimes(void) {
    HANDLE t = CreateFileA("C:\\MapTest\\temp.tmp", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                           FILE_FLAG_DELETE_ON_CLOSE, NULL);
    check(t != INVALID_HANDLE_VALUE, "a delete-on-close file");
    DWORD n;
    WriteFile(t, "x", 1, &n, NULL);
    CloseHandle(t);
    check(GetFileAttributesA("C:\\MapTest\\temp.tmp") == INVALID_FILE_ATTRIBUTES, "it is gone after closing");

    HANDLE r = CreateFileA("C:\\MapTest\\old.txt", GENERIC_WRITE | DELETE, FILE_SHARE_READ | FILE_SHARE_DELETE,
                           NULL, CREATE_ALWAYS, 0, NULL);
    check(r != INVALID_HANDLE_VALUE, "a file to rename");
    struct {
        FILE_RENAME_INFO info;
        WCHAR more[MAX_PATH];
    } ren;
    memset(&ren, 0, sizeof ren);
    ren.info.ReplaceIfExists = TRUE;
    wcscpy(ren.info.FileName, L"C:\\MapTest\\new.txt");
    ren.info.FileNameLength = (DWORD)(wcslen(ren.info.FileName) * 2);
    check(SetFileInformationByHandle(r, FileRenameInfo, &ren, sizeof ren), "renaming an open file");
    WriteFile(r, "renamed", 7, &n, NULL);
    FILE_DISPOSITION_INFO del = {TRUE};
    check(SetFileInformationByHandle(r, FileDispositionInfo, &del, sizeof del), "FileDispositionInfo");
    check(GetFileAttributesA("C:\\MapTest\\new.txt") != INVALID_FILE_ATTRIBUTES, "the new name exists");
    CloseHandle(r);
    check(GetFileAttributesA("C:\\MapTest\\new.txt") == INVALID_FILE_ATTRIBUTES &&
              GetFileAttributesA("C:\\MapTest\\old.txt") == INVALID_FILE_ATTRIBUTES,
          "both names are gone after closing");
}

int main(void) {
    CreateDirectoryA("C:\\MapTest", NULL);
    HANDLE f = open_data(GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, CREATE_ALWAYS);
    check(f != INVALID_HANDLE_VALUE, "CreateFile");
    DWORD n;
    check(WriteFile(f, "hello world", 11, &n, NULL), "WriteFile");
    sharing(f);
    locks(f);
    file_views(f);
    memory_views();
    information(f);
    CloseHandle(f);
    check(DeleteFileA(DATA), "the closed file can be deleted");
    lifetimes();
    /* Leave the disk as it was: the desktop test counts its folders. */
    check(RemoveDirectoryA("C:\\MapTest"), "the test folder is removed");
    if (ok)
        printf("All file mapping and sharing checks passed\n");
    return 56;
}
