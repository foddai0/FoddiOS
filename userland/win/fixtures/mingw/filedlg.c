/*
 * Common dialogs test program for winrun: GetSaveFileName and
 * GetOpenFileName answered without a display (the proposed name is
 * accepted when usable), OPENFILENAME's outputs, a buffer too small, and
 * GetFileTitle. Prints its results and exits with code 48.
 */
#include <windows.h>
#include <commdlg.h>
#include <stdio.h>
#include <string.h>

static int failures;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("filedlg.exe: FAILED: %s\n", what);      \
            failures++;                                     \
        }                                                   \
    } while (0)

int WINAPI WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show)
{
    (void)inst;
    (void)prev;
    (void)cmd;
    (void)show;
    /* A folder of its own: files.exe, which runs at the same time, empties C:\WinTest;
       it is removed at the end. */
    CreateDirectoryW(L"C:\\DlgTest", NULL);
    DeleteFileW(L"C:\\DlgTest\\dialogo.txt");

    /* Save As: the name proposed, with the default extension. */
    WCHAR file[MAX_PATH] = L"dialogo";
    WCHAR title[64];
    OPENFILENAMEW ofn = {0};
    ofn.lStructSize = sizeof ofn;
    ofn.lpstrFilter = L"Testo\0*.txt\0Tutti i file\0*.*\0";
    ofn.nFilterIndex = 1;
    ofn.lpstrFile = file;
    ofn.nMaxFile = MAX_PATH;
    ofn.lpstrFileTitle = title;
    ofn.nMaxFileTitle = 64;
    ofn.lpstrInitialDir = L"C:\\DlgTest";
    ofn.lpstrDefExt = L"txt";
    ofn.Flags = OFN_OVERWRITEPROMPT;
    CHECK(GetSaveFileNameW(&ofn), "GetSaveFileName");
    CHECK(wcscmp(file, L"C:\\DlgTest\\dialogo.txt") == 0, "saved path");
    CHECK(ofn.nFileOffset == 11 && ofn.nFileExtension == 19, "offsets");
    CHECK(wcscmp(title, L"dialogo.txt") == 0, "file title");
    printf("filedlg.exe: save as: %ls (name at %d, extension at %d)\n", file, ofn.nFileOffset,
           ofn.nFileExtension);

    /* Open: cancelled while the file does not exist, accepted once it does. */
    char name[MAX_PATH] = "C:\\DlgTest\\dialogo.txt";
    OPENFILENAMEA oa = {0};
    oa.lStructSize = sizeof oa;
    oa.lpstrFile = name;
    oa.nMaxFile = sizeof name;
    oa.Flags = OFN_FILEMUSTEXIST;
    CHECK(!GetOpenFileNameA(&oa) && CommDlgExtendedError() == 0, "open cancelled");
    HANDLE f = CreateFileW(file, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD put;
    WriteFile(f, "ciao", 4, &put, NULL);
    CloseHandle(f);
    CHECK(GetOpenFileNameA(&oa) && strcmp(name, "C:\\DlgTest\\dialogo.txt") == 0, "open accepted");

    /* A buffer too small: the size needed is in its first two bytes. */
    char tiny[8] = "x";
    oa.lpstrFile = tiny;
    oa.nMaxFile = sizeof tiny;
    strcpy(tiny, "C:\\a.b");
    oa.Flags = 0;
    oa.lpstrInitialDir = NULL;
    SetCurrentDirectoryA("C:\\DlgTest");
    strcpy(tiny, "dialogo");
    oa.lpstrDefExt = "txt";
    CHECK(!GetOpenFileNameA(&oa) && CommDlgExtendedError() == FNERR_BUFFERTOOSMALL &&
              *(WORD *)tiny == 23,
          "buffer too small");

    char t[32];
    CHECK(GetFileTitleA("C:\\DlgTest\\dialogo.txt", t, sizeof t) == 0 && strcmp(t, "dialogo.txt") == 0,
          "GetFileTitle");
    DeleteFileW(file);
    SetCurrentDirectoryA("C:\\");
    CHECK(RemoveDirectoryW(L"C:\\DlgTest"), "RemoveDirectory");
    if (failures == 0)
        printf("filedlg.exe: All file dialog checks passed\n");
    fflush(stdout);
    return failures ? 1 : 48;
}
