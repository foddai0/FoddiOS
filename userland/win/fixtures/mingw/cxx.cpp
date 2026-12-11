/*
 * Test program for C++ exceptions in the FoddiOS Windows subsystem: an
 * ordinary C++ program built with MinGW-w64 G++ (libstdc++ and libgcc
 * linked in), whose exceptions use Windows structured exception handling
 * (RaiseException, RtlUnwindEx, RtlVirtualUnwind). It runs unchanged on
 * Windows. The boot test checks its output and its exit code (9).
 */

#include <cstdio>
#include <stdexcept>
#include <string>
#include <vector>

static int destroyed;

struct Guard {
    std::string name;
    explicit Guard(const char *n) : name(n) {}
    ~Guard() {
        destroyed++;
        std::printf("destructor of %s ran\n", name.c_str());
    }
};

struct custom_error : std::runtime_error {
    int value;
    custom_error(const std::string &what, int v) : std::runtime_error(what), value(v) {}
};

__attribute__((noinline)) static int dive(int depth) {
    Guard g(("level " + std::to_string(depth)).c_str());
    if (depth == 0) throw custom_error("bottom reached", 42);
    return dive(depth - 1) + 1;
}

__attribute__((noinline)) static void rethrow() {
    try {
        throw std::out_of_range("index 7");
    } catch (const std::exception &) {
        std::printf("caught once, throwing again\n");
        throw;
    }
}

int main() {
    int ok = 1;
    try {
        dive(3);
        ok = 0;
    } catch (const custom_error &e) {
        std::printf("caught custom_error: %s (%d)\n", e.what(), e.value);
    }
    if (destroyed != 4) ok = 0;

    try {
        rethrow();
        ok = 0;
    } catch (const std::logic_error &e) {
        std::printf("caught logic_error: %s\n", e.what());
    }

    try {
        std::vector<int> v(3);
        (void)v.at(10);
        ok = 0;
    } catch (const std::out_of_range &) {
        std::printf("vector::at threw out_of_range\n");
    }

    try {
        throw 17;
    } catch (int n) {
        std::printf("caught int %d\n", n);
    } catch (...) {
        ok = 0;
    }

    std::printf(ok ? "All C++ exception checks passed\n" : "FAILED\n");
    return ok ? 9 : 1;
}
