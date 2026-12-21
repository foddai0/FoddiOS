/* The program the test installer installs: it tells where it runs from
 * and finds the file installed beside it. */
#include <windows.h>
#include <stdio.h>
#include <wchar.h>

int main(void) {
    wchar_t self[MAX_PATH], readme[MAX_PATH];
    GetModuleFileNameW(NULL, self, MAX_PATH);
    wcscpy(readme, self);
    wchar_t *slash = wcsrchr(readme, L'\\');
    if (!slash)
        return 1;
    wcscpy(slash + 1, L"docs\\leggimi.txt");
    HANDLE f = CreateFileW(readme, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    if (f == INVALID_HANDLE_VALUE) {
        printf("fnotes.exe: no docs\\leggimi.txt beside the program\n");
        return 2;
    }
    char text[128] = {0};
    DWORD got = 0;
    ReadFile(f, text, sizeof text - 1, &got, NULL);
    CloseHandle(f);
    text[strcspn(text, "\r\n")] = 0;
    printf("fnotes.exe: running from %ls, readme '%s'\n", self, text);
    return 7;
}
