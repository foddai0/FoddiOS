/*
 * Test program for the FoddiOS Windows subsystem: files on drive C: (the
 * FoddiOS disk) through both the Win32 API and the C runtime. Built with
 * MinGW-w64 GCC; runs unchanged on Windows. It leaves C:\WinTest\nota.txt
 * behind for the boot test to check from the host.
 */

#include <windows.h>
#include <stdio.h>
#include <string.h>

static int failures;

static void check(int ok, const char *what) {
    if (!ok) {
        printf("FAILED: %s (error %lu)\n", what, GetLastError());
        failures++;
    }
}

int main(void) {
    /* Start from a clean folder (a second boot finds the old one). */
    DeleteFileA("C:\\WinTest\\nota.txt");
    DeleteFileA("C:\\WinTest\\copia.txt");
    DeleteFileA("C:\\WinTest\\temp.txt");
    RemoveDirectoryA("C:\\WinTest");

    check(CreateDirectoryA("C:\\WinTest", NULL), "CreateDirectoryA");
    check(!CreateDirectoryA("C:\\WinTest", NULL) && GetLastError() == ERROR_ALREADY_EXISTS,
          "CreateDirectoryA (exists)");
    check(SetCurrentDirectoryA("C:\\WinTest"), "SetCurrentDirectoryA");
    char cwd[MAX_PATH];
    GetCurrentDirectoryA(sizeof cwd, cwd);
    printf("Current directory: %s\n", cwd);

    /* Win32 API: write, seek, read back. */
    HANDLE h = CreateFileA("temp.txt", GENERIC_READ | GENERIC_WRITE, 0, NULL, CREATE_NEW,
                           FILE_ATTRIBUTE_NORMAL, NULL);
    check(h != INVALID_HANDLE_VALUE, "CreateFileA");
    DWORD n = 0;
    const char text[] = "Written by WriteFile on FoddiOS";
    check(WriteFile(h, text, sizeof text - 1, &n, NULL) && n == sizeof text - 1, "WriteFile");
    check(GetFileSize(h, NULL) == sizeof text - 1, "GetFileSize");
    check(SetFilePointer(h, 11, NULL, FILE_BEGIN) == 11, "SetFilePointer");
    char buf[64] = {0};
    check(ReadFile(h, buf, 9, &n, NULL) && n == 9, "ReadFile");
    printf("Read back: %s\n", buf);
    CloseHandle(h);

    /* C runtime: fopen, fprintf, fgets. */
    FILE *f = fopen("C:/WinTest/nota.txt", "w");
    check(f != NULL, "fopen (w)");
    fprintf(f, "Ciao da un programma Windows!\nRiga %d\n", 2);
    fclose(f);
    f = fopen("nota.txt", "r");
    check(f != NULL, "fopen (r)");
    char line[64];
    while (f && fgets(line, sizeof line, f)) printf("nota.txt: %s", line);
    if (f) fclose(f);

    check(CopyFileA("nota.txt", "copia.txt", TRUE), "CopyFileA");
    check(MoveFileA("temp.txt", "..\\WinTest\\renamed.txt"), "MoveFileA");
    check(GetFileAttributesA("renamed.txt") != INVALID_FILE_ATTRIBUTES, "GetFileAttributesA");
    check(DeleteFileA("renamed.txt"), "DeleteFileA");
    check(GetFileAttributesA("renamed.txt") == INVALID_FILE_ATTRIBUTES &&
              GetLastError() == ERROR_FILE_NOT_FOUND,
          "GetFileAttributesA (deleted)");

    WIN32_FIND_DATAA fd;
    HANDLE find = FindFirstFileA("C:\\WinTest\\*.txt", &fd);
    check(find != INVALID_HANDLE_VALUE, "FindFirstFileA");
    int count = 0;
    if (find != INVALID_HANDLE_VALUE) {
        do {
            printf("Found: %s (%lu bytes)\n", fd.cFileName, fd.nFileSizeLow);
            count++;
        } while (FindNextFileA(find, &fd));
        FindClose(find);
    }
    check(count == 2, "two files found");

    /* The system drive is read-only. */
    DWORD attr = GetFileAttributesA("Z:\\boot\\files.exe");
    check(attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_READONLY), "Z: attributes");
    check(CreateFileA("Z:\\boot\\x.txt", GENERIC_WRITE, 0, NULL, CREATE_NEW, 0, NULL) ==
              INVALID_HANDLE_VALUE,
          "Z: is read-only");

    /* The system folder keeps its name and its place. */
    check(!MoveFileA("C:\\FoddiOS", "C:\\WinTest\\moved") && GetLastError() == ERROR_ACCESS_DENIED,
          "the system folder cannot be moved");
    check(!RemoveDirectoryA("C:\\foddios") && GetLastError() == ERROR_ACCESS_DENIED,
          "the system folder cannot be removed");
    check(!CreateDirectoryA("C:\\FoddiOS", NULL) && GetLastError() == ERROR_ALREADY_EXISTS,
          "the system folder is there");

    /* FoddiOS's own system files (the API key, password hashes, keys) are
       out of reach; only the registry hives are visible. */
    check(CreateFileA("C:\\FoddiOS\\claude-key", GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL) ==
                  INVALID_HANDLE_VALUE &&
              GetLastError() == ERROR_ACCESS_DENIED,
          "system folder is private");

    if (failures) return 1;
    printf("All file checks passed\n");
    return 0;
}
