/*
 * Test program for the registry in the FoddiOS Windows subsystem: keys
 * under HKEY_CURRENT_USER created, opened, enumerated and deleted; values
 * of several types written and read with the ANSI and Unicode functions;
 * RegGetValue; built-in system values under HKEY_LOCAL_MACHINE; and a
 * value written by this process and read by a child process (the registry
 * is shared through its files). Built by MinGW-w64 GCC; runs unmodified
 * on Windows. The boot test checks its output and its exit code (41).
 */
#include <stdio.h>
#include <string.h>
#include <wchar.h>
#include <windows.h>

static int ok = 1;
static void check(int cond, const char *what) {
    if (!cond) {
        printf("FAILED: %s\n", what);
        ok = 0;
    }
}

#define TEST_KEY "Software\\FoddiOS Test"

/* Run as "registry.exe child": reads what the parent wrote. */
static int child(void) {
    DWORD value = 0, size = sizeof value;
    LSTATUS r = RegGetValueA(HKEY_CURRENT_USER, TEST_KEY, "Shared", RRF_RT_REG_DWORD, NULL, &value, &size);
    printf("child read Shared = %lu\n", value);
    return r == ERROR_SUCCESS ? (int)value : 1;
}

int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "child") == 0) return child();

    RegDeleteTreeA(HKEY_CURRENT_USER, TEST_KEY);

    /* 1. Create a key and write values of several types. */
    HKEY key;
    DWORD disposition = 0;
    check(RegCreateKeyExA(HKEY_CURRENT_USER, TEST_KEY, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &key, &disposition) ==
                  ERROR_SUCCESS &&
              disposition == REG_CREATED_NEW_KEY,
          "RegCreateKeyEx (new)");
    DWORD dword = 0x12345678;
    ULONGLONG qword = 0x1122334455667788ULL;
    const char *text = "Ciao, registro!";
    const wchar_t *wide = L"Città";
    const BYTE binary[5] = {1, 2, 3, 250, 0};
    const char multi[] = "uno\0due\0";
    check(RegSetValueExA(key, "Number", 0, REG_DWORD, (const BYTE *)&dword, sizeof dword) == ERROR_SUCCESS,
          "set REG_DWORD");
    check(RegSetValueExA(key, "Big", 0, REG_QWORD, (const BYTE *)&qword, sizeof qword) == ERROR_SUCCESS,
          "set REG_QWORD");
    check(RegSetValueExA(key, "Text", 0, REG_SZ, (const BYTE *)text, (DWORD)strlen(text) + 1) == ERROR_SUCCESS,
          "set REG_SZ (A)");
    check(RegSetValueExW(key, L"Wide", 0, REG_SZ, (const BYTE *)wide, (DWORD)(wcslen(wide) + 1) * 2) ==
              ERROR_SUCCESS,
          "set REG_SZ (W)");
    check(RegSetValueExA(key, "Bytes", 0, REG_BINARY, binary, sizeof binary) == ERROR_SUCCESS, "set REG_BINARY");
    check(RegSetValueExA(key, "List", 0, REG_MULTI_SZ, (const BYTE *)multi, sizeof multi) == ERROR_SUCCESS,
          "set REG_MULTI_SZ");
    HKEY sub;
    check(RegCreateKeyA(key, "Sub\\Deeper", &sub) == ERROR_SUCCESS, "RegCreateKey of a path");
    RegCloseKey(sub);
    RegCloseKey(key);

    /* 2. Read them back. */
    check(RegOpenKeyExA(HKEY_CURRENT_USER, TEST_KEY, 0, KEY_READ, &key) == ERROR_SUCCESS, "RegOpenKeyEx");
    DWORD type = 0, size = 0;
    check(RegQueryValueExA(key, "Number", NULL, &type, NULL, &size) == ERROR_SUCCESS && type == REG_DWORD &&
              size == 4,
          "size of REG_DWORD");
    DWORD got = 0;
    size = sizeof got;
    check(RegQueryValueExA(key, "number", NULL, NULL, (BYTE *)&got, &size) == ERROR_SUCCESS && got == dword,
          "REG_DWORD (any case)");
    char buf[64];
    size = 4;
    check(RegQueryValueExA(key, "Text", NULL, NULL, (BYTE *)buf, &size) == ERROR_MORE_DATA &&
              size == strlen(text) + 1,
          "ERROR_MORE_DATA");
    size = sizeof buf;
    check(RegQueryValueExA(key, "Text", NULL, &type, (BYTE *)buf, &size) == ERROR_SUCCESS && type == REG_SZ &&
              strcmp(buf, text) == 0,
          "REG_SZ (A)");
    printf("Text = %s\n", buf);
    wchar_t wbuf[64];
    size = sizeof wbuf;
    check(RegQueryValueExW(key, L"Text", NULL, NULL, (BYTE *)wbuf, &size) == ERROR_SUCCESS &&
              wcscmp(wbuf, L"Ciao, registro!") == 0,
          "REG_SZ written with A, read with W");
    size = sizeof buf;
    check(RegQueryValueExA(key, "Wide", NULL, NULL, (BYTE *)buf, &size) == ERROR_SUCCESS &&
              strcmp(buf, "Citt\xc3\xa0") == 0,
          "REG_SZ written with W, read with A");
    BYTE bytes[8];
    size = sizeof bytes;
    check(RegQueryValueExA(key, "Bytes", NULL, &type, bytes, &size) == ERROR_SUCCESS && type == REG_BINARY &&
              size == 5 && memcmp(bytes, binary, 5) == 0,
          "REG_BINARY");
    ULONGLONG q = 0;
    size = sizeof q;
    check(RegGetValueA(key, NULL, "Big", RRF_RT_REG_QWORD, &type, &q, &size) == ERROR_SUCCESS && q == qword,
          "RegGetValue REG_QWORD");
    size = sizeof q;
    check(RegGetValueA(key, NULL, "Big", RRF_RT_REG_SZ, NULL, &q, &size) == ERROR_UNSUPPORTED_TYPE,
          "RegGetValue type filter");
    size = sizeof buf;
    check(RegQueryValueExA(key, "List", NULL, &type, (BYTE *)buf, &size) == ERROR_SUCCESS &&
              type == REG_MULTI_SZ && size == sizeof multi && memcmp(buf, multi, sizeof multi) == 0,
          "REG_MULTI_SZ");
    check(RegQueryValueExA(key, "Absent", NULL, NULL, NULL, NULL) == ERROR_FILE_NOT_FOUND, "missing value");

    /* 3. Enumerate values and subkeys. */
    DWORD subkeys = 0, values = 0, longest = 0;
    check(RegQueryInfoKeyA(key, NULL, NULL, NULL, &subkeys, NULL, NULL, &values, &longest, NULL, NULL, NULL) ==
                  ERROR_SUCCESS &&
              subkeys == 1 && values == 6 && longest == 6,
          "RegQueryInfoKey");
    char names[128] = "";
    for (DWORD i = 0;; i++) {
        char name[32];
        DWORD n = sizeof name;
        if (RegEnumValueA(key, i, name, &n, NULL, NULL, NULL, NULL) != ERROR_SUCCESS) break;
        strcat(names, name);
        strcat(names, " ");
    }
    printf("values: %s\n", names);
    check(strcmp(names, "Number Big Text Wide Bytes List ") == 0, "RegEnumValue");
    char name[32];
    DWORD n = sizeof name;
    check(RegEnumKeyExA(key, 0, name, &n, NULL, NULL, NULL, NULL) == ERROR_SUCCESS && strcmp(name, "Sub") == 0,
          "RegEnumKeyEx");
    n = sizeof name;
    check(RegEnumKeyExA(key, 1, name, &n, NULL, NULL, NULL, NULL) == ERROR_NO_MORE_ITEMS, "end of subkeys");

    /* 4. Delete a value and keys. */
    check(RegDeleteValueA(key, "Bytes") == ERROR_SUCCESS, "RegDeleteValue");
    check(RegQueryValueExA(key, "Bytes", NULL, NULL, NULL, NULL) == ERROR_FILE_NOT_FOUND, "value deleted");
    check(RegDeleteKeyA(key, "Sub") != ERROR_SUCCESS, "a key with subkeys stays");
    check(RegDeleteKeyA(key, "Sub\\Deeper") == ERROR_SUCCESS && RegDeleteKeyA(key, "Sub") == ERROR_SUCCESS,
          "RegDeleteKey");
    RegCloseKey(key);
    check(RegOpenKeyExA(HKEY_CURRENT_USER, TEST_KEY "\\Sub", 0, KEY_READ, &key) == ERROR_FILE_NOT_FOUND,
          "deleted key");

    /* 5. Built-in system values. */
    wchar_t product[64];
    size = sizeof product;
    check(RegGetValueW(HKEY_LOCAL_MACHINE, L"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion", L"ProductName",
                       RRF_RT_REG_SZ, NULL, product, &size) == ERROR_SUCCESS,
          "ProductName");
    printf("ProductName = %ls\n", product);
    check(RegOpenKeyExA(HKEY_LOCAL_MACHINE, "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion", 0, KEY_ALL_ACCESS,
                        &key) == ERROR_SUCCESS &&
              RegSetValueExA(key, "ProductName", 0, REG_SZ, (const BYTE *)"x", 2) == ERROR_ACCESS_DENIED,
          "built-in values are read-only");
    RegCloseKey(key);

    /* 6. Another process sees what this one wrote. */
    check(RegCreateKeyA(HKEY_CURRENT_USER, TEST_KEY, &key) == ERROR_SUCCESS, "RegCreateKey (existing)");
    DWORD shared = 17;
    RegSetValueExA(key, "Shared", 0, REG_DWORD, (const BYTE *)&shared, sizeof shared);
    RegCloseKey(key);
    STARTUPINFOA si;
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    PROCESS_INFORMATION pi;
    char line[] = "registry.exe child";
    DWORD code = 0;
    check(CreateProcessA(NULL, line, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi) &&
              WaitForSingleObject(pi.hProcess, 120000) == WAIT_OBJECT_0 && GetExitCodeProcess(pi.hProcess, &code) &&
              code == 17,
          "a child process reads the value");
    RegDeleteTreeA(HKEY_CURRENT_USER, TEST_KEY);

    puts(ok ? "All registry checks passed" : "FAILED");
    return ok ? 41 : 1;
}
