/*
 * Test program for locales in the FoddiOS Windows subsystem: locale
 * information, date, time, number and currency formats in English (United
 * States) and Italian (Italy), string comparison and case mapping, the
 * single-byte code pages (1252, 437, 850) and the C runtime's setlocale
 * and localeconv.
 * Built by MinGW-w64 GCC; runs unmodified on Windows. The boot test checks
 * its output and its exit code (59).
 */
#include <locale.h>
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

/* `text` as UTF-8, in a static buffer. */
static const char *utf8(const wchar_t *text) {
    static char buf[8][256];
    static int next;
    char *b = buf[next++ & 7];
    if (!WideCharToMultiByte(CP_UTF8, 0, text, -1, b, 256, NULL, NULL)) b[0] = 0;
    return b;
}

static const SYSTEMTIME when = {2026, 12, 4, 17, 14, 5, 9, 0};

static void dates(const wchar_t *locale) {
    wchar_t info[80], date[80], longdate[80], time[80], num[80], neg[80], money[80];
    check(GetLocaleInfoEx(locale, LOCALE_SSHORTDATE, info, 80) > 0, "GetLocaleInfoEx short date");
    check(GetDateFormatEx(locale, DATE_SHORTDATE, &when, NULL, date, 80, NULL) > 0, "GetDateFormatEx");
    check(GetDateFormatEx(locale, 0, &when, L"ddd d MMMM yyyy", longdate, 80, NULL) > 0,
          "GetDateFormatEx with a picture");
    check(GetTimeFormatEx(locale, 0, &when, NULL, time, 80) > 0, "GetTimeFormatEx");
    check(GetNumberFormatEx(locale, 0, L"1234567.891", NULL, num, 80) > 0, "GetNumberFormatEx");
    check(GetNumberFormatEx(locale, 0, L"-1234.5", NULL, neg, 80) > 0, "GetNumberFormatEx negative");
    check(GetCurrencyFormatEx(locale, 0, L"1234.5", NULL, money, 80) > 0, "GetCurrencyFormatEx");
    printf("%s: short date %s = %s, %s, %s\n", utf8(locale), utf8(info), utf8(date),
           utf8(longdate), utf8(time));
    /* The currency symbol may be outside ASCII; the log shows it as UTF-8. */
    printf("%s: numbers %s and %s\n", utf8(locale), utf8(num), utf8(neg));
    if (wcscmp(locale, L"it-IT") == 0)
        check(wcscmp(money, L"1.234,50 \x20ac") == 0, "Italian currency format");
    else
        check(wcscmp(money, L"$1,234.50") == 0, "English currency format");
}

static void comparisons(void) {
    check(CompareStringEx(L"en-US", 0, L"apple", -1, L"Banana", -1, NULL, NULL, 0) == CSTR_LESS_THAN,
          "linguistic comparison ignores case order");
    check(CompareStringOrdinal(L"apple", -1, L"Banana", -1, FALSE) == CSTR_GREATER_THAN,
          "ordinal comparison");
    check(CompareStringOrdinal(L"HELLO", -1, L"hello", -1, TRUE) == CSTR_EQUAL,
          "ordinal comparison ignoring case");
    check(CompareStringEx(L"it-IT", NORM_IGNORECASE, L"Citt\x00e0", -1, L"CITT\x00c0", -1, NULL, NULL, 0) ==
              CSTR_EQUAL,
          "comparison ignoring case of accented letters");
    check(CompareStringEx(L"it-IT", 0, L"cote", -1, L"cot\x00e9", -1, NULL, NULL, 0) == CSTR_LESS_THAN,
          "accents sort after the plain letter");
    check(CompareStringEx(L"it-IT", 0, L"cot\x00e9", -1, L"coter", -1, NULL, NULL, 0) == CSTR_LESS_THAN,
          "accents count less than letters");
    check(lstrcmpiA("Zebra", "apple") > 0 && lstrcmpA("abc", "abd") < 0, "lstrcmp and lstrcmpi");
    wchar_t up[32];
    check(LCMapStringEx(L"it-IT", LCMAP_UPPERCASE, L"citt\x00e0", -1, up, 32, NULL, NULL, 0) > 0 &&
              wcscmp(up, L"CITT\x00c0") == 0,
          "LCMapStringEx upper case");
    printf("comparisons and case mapping work\n");
}

static void code_pages(void) {
    wchar_t w[8];
    check(MultiByteToWideChar(1252, 0, "\x80\xe8", 2, w, 8) == 2 && w[0] == 0x20ac && w[1] == 0xe8,
          "1252 to UTF-16");
    check(MultiByteToWideChar(437, 0, "\x82\xc4", 2, w, 8) == 2 && w[0] == 0xe9 && w[1] == 0x2500,
          "437 to UTF-16");
    check(MultiByteToWideChar(850, 0, "\xd5\x9c", 2, w, 8) == 2 && w[0] == 0x131 && w[1] == 0xa3,
          "850 to UTF-16");
    char b[8];
    BOOL used = FALSE;
    check(WideCharToMultiByte(1252, 0, L"caff\x00e8 \x20ac", -1, b, 8, NULL, &used) == 8 &&
              strcmp(b, "caff\xe8 \x80") == 0 && !used,
          "UTF-16 to 1252");
    check(WideCharToMultiByte(437, 0, L"\x20ac\x00e9", 2, b, 8, "#", &used) == 2 && b[0] == '#' &&
              (unsigned char)b[1] == 0x82 && used,
          "UTF-16 to 437 with a default character");
    CPINFOEXW info;
    check(GetCPInfoExW(850, 0, &info) && info.MaxCharSize == 1, "GetCPInfoExW");
    check(IsValidCodePage(1252) && IsValidCodePage(65001), "IsValidCodePage");
    printf("code page 850 is %s\n", utf8(info.CodePageName));
}

static void c_runtime(void) {
    const char *name = setlocale(LC_ALL, "it-IT");
    check(name != NULL, "setlocale Italian");
    char text[32];
    sprintf(text, "%.2f", 3.5);
    struct lconv *lc = localeconv();
    printf("C locale %s prints %s, decimal point %s, thousands %s\n", name ? name : "?", text,
           lc->decimal_point, lc->thousands_sep);
    name = setlocale(LC_NUMERIC, "C");
    check(name != NULL && strcmp(setlocale(LC_NUMERIC, NULL), "C") == 0, "setlocale LC_NUMERIC");
    sprintf(text, "%.2f", 3.5);
    check(strcmp(text, "3.50") == 0, "printf in the C numeric locale");
    check(strstr(setlocale(LC_ALL, NULL), "LC_NUMERIC=C") != NULL, "setlocale with mixed categories");
    check(setlocale(LC_ALL, "Klingon") == NULL, "setlocale with an unknown locale");
    setlocale(LC_ALL, "C");
    sprintf(text, "%.1f", 2.5);
    printf("back in the C locale: %s\n", text);
}

int main(void) {
    wchar_t name[LOCALE_NAME_MAX_LENGTH];
    check(GetUserDefaultLocaleName(name, LOCALE_NAME_MAX_LENGTH) > 0, "GetUserDefaultLocaleName");
    check(IsValidLocaleName(name) && IsValidLocaleName(L"it-IT"), "IsValidLocaleName");
    check(LocaleNameToLCID(L"it-IT", 0) == 0x0410, "LocaleNameToLCID");
    wchar_t lang[80];
    check(GetLocaleInfoEx(L"it-IT", LOCALE_SLOCALIZEDLANGUAGENAME, lang, 80) > 0, "language name");
    printf("it-IT is %s\n", utf8(lang));
    dates(L"en-US");
    dates(L"it-IT");
    comparisons();
    code_pages();
    c_runtime();
    if (ok) printf("All locale checks passed\n");
    return ok ? 59 : 1;
}
