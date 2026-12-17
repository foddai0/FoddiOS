/*
 * Test program for the FoddiOS Windows subsystem: an ordinary C program
 * built with MinGW-w64 GCC, so it uses the MinGW start-up code, msvcrt.dll,
 * thread-local storage and SSE floating point. It runs unchanged on
 * Windows. The boot test checks its output and its exit code (7).
 */

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <ctype.h>
#include <setjmp.h>

static __thread int counter = 41;
static int exit_ran;

static void at_exit(void) {
    printf("atexit handler ran\n");
}

static jmp_buf jump;
static volatile int depth_reached;

static void __attribute__((noinline)) jump_from(int depth) {
    depth_reached = depth;
    if (depth < 0)
        return;
    if (depth == 0)
        longjmp(jump, 5);
    else
        jump_from(depth - 1);
    depth_reached = -1;
}

static int compare(const void *a, const void *b) {
    return *(const int *)a - *(const int *)b;
}

int main(int argc, char **argv) {
    printf("Hello from MinGW: %d argument(s), argv[0] = %s\n", argc, argv[0]);
    printf("Numbers: [%5d] [%-5d] [%05d] [%+d] [%x] [%#X] [%o] [%lld] [%u]\n", 42, 42, 42, 42, 255,
           255, 8, -1234567890123LL, 3000000000u);
    printf("Floats: %.3f %e %g %g\n", 3.14159265, 12345.678, 0.0001, 1e20);
    double x = 0;
    for (int i = 1; i <= 100; i++) x += 1.0 / (i * (double)i);
    printf("Sum of 1/n^2 for n <= 100: %.6f\n", x);

    char *s = malloc(64);
    strcpy(s, "FoddiOS");
    strcat(s, " runs Windows programs");
    for (char *p = s; *p; p++) *p = (char)toupper((unsigned char)*p);
    puts(s);
    free(s);

    int values[] = {5, 3, 9, 1, 7};
    qsort(values, 5, sizeof values[0], compare);
    printf("Sorted: %d %d %d %d %d\n", values[0], values[1], values[2], values[3], values[4]);

    char buf[32];
    int n = snprintf(buf, sizeof buf, "%s-%04d", "build", 18);
    printf("snprintf: %s (%d)\n", buf, n);
    printf("strtol: %ld, atoi: %d\n", strtol("0x7f", NULL, 16), atoi("  -15"));

    counter++;
    printf("Thread-local counter: %d\n", counter);

    int jumped = setjmp(jump);
    if (jumped == 0) {
        jump_from(3);
        printf("longjmp: FAILED, jump_from returned\n");
    } else {
        printf("longjmp: back with %d from depth %d\n", jumped, depth_reached);
    }

    fprintf(stderr, "This line goes to stderr\n");
    atexit(at_exit);
    (void)exit_ran;
    return 7;
}
