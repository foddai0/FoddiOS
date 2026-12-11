/*
 * Test program for the Universal C Runtime in the FoddiOS Windows
 * subsystem: an ordinary C program built by MinGW-w64 GCC against the
 * UCRT (ucrtbase.dll through the api-ms-win-crt-* API sets), the runtime
 * that programs built with Visual C++ 2015 and later use. It runs
 * unchanged on Windows 10 and later. The boot test checks its output and
 * its exit code (11).
 */

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

static int compare(const void *a, const void *b) {
    return strcmp(*(const char *const *)a, *(const char *const *)b);
}

static void goodbye(void) {
    printf("UCRT atexit handler ran\n");
}

int main(int argc, char **argv) {
    int ok = 1;
    atexit(goodbye);
    printf("Hello from the UCRT: %d argument(s), argv[0] = %s\n", argc, argv[0]);

    /* Truncated on purpose (C99 snprintf returns the full length); the
       volatile value keeps the compiler from computing the result. */
    char buf[16];
    volatile int number = 42;
#pragma GCC diagnostic ignored "-Wformat-truncation"
    int n = snprintf(buf, sizeof buf, "%s-%05d-%x", "build", number, 0xbeef);
    printf("snprintf: \"%s\" wanted %d\n", buf, n);
    if (n != 16 || strcmp(buf, "build-00042-bee") != 0) ok = 0;

    char big[64];
    sprintf(big, "%.3f|%e|%-6s|%+d", 2.0 / 3.0, 12345.678, "ab", 7);
    printf("sprintf: %s\n", big);

    const char *words[] = {"pera", "mela", "uva", "banana"};
    qsort(words, 4, sizeof words[0], compare);
    printf("sorted: %s %s %s %s\n", words[0], words[1], words[2], words[3]);

    wprintf(L"wide: %s and %S, %d%%\n", L"città", "narrow", 100);
    fprintf(stderr, "to stderr through __acrt_iob_func\n");

    char *copy = malloc(32);
    strcpy(copy, "heap ok");
    copy = realloc(copy, 4096);
    printf("%s, environment %s\n", copy, getenv("NO_SUCH_VARIABLE") ? "wrong" : "empty");
    free(copy);

    printf(ok ? "All UCRT checks passed\n" : "FAILED\n");
    return ok ? 11 : 1;
}
