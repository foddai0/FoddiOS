/*
 * Test program for C++ exceptions of Visual C++ programs in the FoddiOS
 * Windows subsystem. Built by clang for the MSVC target, it uses the same
 * exception tables and vcruntime140.dll functions (__CxxFrameHandler3,
 * _CxxThrowException) as programs built by Visual C++, without its C++
 * library. It runs unmodified on Windows.
 * The boot test checks its output and its exit code (37).
 *
 * Built with -DFH4 it becomes vcxx4.exe: tools/fh4conv.py then rewrites its
 * exception tables into the compressed format of Visual C++ 2019 and later
 * (__CxxFrameHandler4 from vcruntime140_1.dll), which clang does not
 * write, in the space reserved below. It ends with __fastfail, the way a
 * failed /GS stack cookie check ends a program.
 */

typedef unsigned long DWORD;
typedef void *HANDLE;

extern "C" {
__declspec(dllimport) void __stdcall ExitProcess(unsigned int code);
__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD which);
__declspec(dllimport) int __stdcall IsProcessorFeaturePresent(DWORD feature);
/* What Visual C++ calls for setjmp (its intrinsic passes the frame) and
 * longjmp, and the exception state the C++ library reads. */
struct alignas(16) JumpBuffer { unsigned long long words[32]; };
__attribute__((returns_twice)) int __intrinsic_setjmp(JumpBuffer *buf, void *frame);
[[noreturn]] void longjmp(JumpBuffer *buf, int value);
int __uncaught_exceptions(void);
void **__current_exception(void);
__declspec(dllimport) int __stdcall WriteConsoleA(HANDLE h, const void *text, DWORD n, DWORD *written,
                                                  void *r);
}

/* No C++ library: the deleting destructors of classes with virtual
 * destructors still name operator delete. */
void operator delete(void *, unsigned long long) noexcept {}
void operator delete(void *) noexcept {}

/* The type_info vtable that RTTI type descriptors point at; the Visual C++
 * build gets it from its static runtime library. Exceptions only compare
 * type names, so an empty table does. */
__asm__(".section .rdata,\"dr\"\n"
        ".globl \"??_7type_info@@6B@\"\n"
        "\"??_7type_info@@6B@\":\n"
        ".quad 0\n"
        ".text\n");

static void print(const char *s) {
    DWORD n = 0, w;
    while (s[n]) n++;
    WriteConsoleA(GetStdHandle((DWORD)-11), s, n, &w, 0);
}

static void print_num(const char *label, int v) {
    char buf[64];
    int i = 0;
    while (label[i]) { buf[i] = label[i]; i++; }
    if (v < 0) { buf[i++] = '-'; v = -v; }
    char digits[12];
    int d = 0;
    do { digits[d++] = (char)('0' + v % 10); v /= 10; } while (v);
    while (d) buf[i++] = digits[--d];
    buf[i++] = '\n';
    buf[i] = 0;
    print(buf);
}

#ifdef FH4
/* The space tools/fh4conv.py fills with the FuncInfo4 tables, found by its
 * signature, and a reference to the handler so that the linker creates its
 * import thunk. */
extern "C" void __CxxFrameHandler4(void);
extern "C" __attribute__((used)) const unsigned char fh4_space[16384] = "FH4SPACE";
extern "C" __attribute__((used)) void (*volatile fh4_handler)(void) = __CxxFrameHandler4;
#endif

static int ok = 1;
static void check(bool cond, const char *what) {
    if (!cond) {
        print("FAILED: ");
        print(what);
        print("\n");
        ok = 0;
    }
}

/* Counts constructions and destructions to check that every object is
 * destroyed exactly once. */
static int alive;
static int destroyed;

struct Tracked {
    int id;
    explicit Tracked(int i) : id(i) { alive++; }
    Tracked(const Tracked &o) : id(o.id) { alive++; }
    ~Tracked() { alive--; destroyed++; }
};

struct Error {
    int code;
    Tracked t;
    explicit Error(int c) : code(c), t(c) {}
    virtual ~Error() {}
    virtual const char *what() const { return "Error"; }
};

struct FileError : Error {
    const char *path;
    FileError(int c, const char *p) : Error(c), path(p) {}
    const char *what() const override { return "FileError"; }
};

/* Multiple inheritance: catching a pointer to the second base adjusts it. */
struct A { int a = 1; virtual int get() { return a; } };
struct B { int b = 2; virtual int get() { return b; } };
struct C : A, B { int c = 3; };
static C the_c;

__declspec(noinline) static void deep(int level, int code) {
    Tracked here(100 + level);
    if (level == 0) throw FileError(code, "nota.txt");
    deep(level - 1, code);
}

__declspec(noinline) static int rethrow_through(void) {
    try {
        deep(2, 7);
    } catch (Error &e) {
        e.code += 1;
        throw;
    }
    return 0;
}

__declspec(noinline) static void throw_int(int v) { throw v; }

/* longjmp through frames with objects: called through a pointer, so that
 * the compiler treats the call as one that may unwind. */
static JumpBuffer jump_buffer;
static void (*volatile jumper)(JumpBuffer *, int) = longjmp;
__declspec(noinline) static void jump_deep(int level) {
    Tracked here(200 + level);
    if (level == 0)
        jumper(&jump_buffer, 7);
    else
        jump_deep(level - 1);
}

/* Destroyed while an exception is on its way to its catch. */
static int uncaught_in_dtor = -1;
struct Witness {
    ~Witness() { uncaught_in_dtor = __uncaught_exceptions(); }
};
__declspec(noinline) static void throw_past_witness(void) {
    Witness w;
    throw_int(11);
}
__declspec(noinline) static void throw_pointer(void) { throw &the_c; }

extern "C" void start(void) {
    /* 1. Catch by reference to a base class, destructors on the way. */
    try {
        deep(3, 42);
        check(false, "deep returned");
    } catch (const Error &e) {
        print_num("caught ", e.code);
        print(e.what());
        print(" by reference to its base\n");
        check(e.code == 42 && alive == 1, "reference catch");
    }
    check(alive == 0, "objects alive after the first catch");

    /* 2. Catch by value: a copy, destroyed with the original. */
    try {
        deep(1, 5);
    } catch (Error e) {
        print_num("caught a copy with code ", e.code);
        check(alive == 2, "copy and original alive");
    }
    check(alive == 0, "objects alive after the copy");

    /* 3. throw; from a catch block, caught one frame up. */
    try {
        rethrow_through();
    } catch (FileError &e) {
        print_num("caught the rethrown exception with code ", e.code);
        check(e.code == 8, "rethrow kept the object");
    }
    check(alive == 0, "objects alive after the rethrow");

    /* 4. A throw inside a catch block, caught inside it. */
    int sum = 0;
    try {
        throw_int(30);
    } catch (int v) {
        sum = v;
        try {
            throw_int(7);
        } catch (int w) {
            sum += w;
        }
        sum += 100;
    }
    print_num("nested catch sum ", sum);
    check(sum == 137, "nested catch");

    /* 5. A pointer to the second base of a class with two. */
    try {
        throw_pointer();
    } catch (B *b) {
        print_num("caught B* with b = ", b->b);
        check(b == static_cast<B *>(&the_c), "pointer adjusted");
    }

    /* 6. catch (...), after clauses that do not match. */
    int which = 0;
    try {
        throw_int(1);
    } catch (Error &) {
        which = 1;
    } catch (const char *) {
        which = 2;
    } catch (...) {
        which = 3;
    }
    check(which == 3, "catch (...)");

    /* 7. A new exception thrown from a catch block replaces the first. */
    try {
        try {
            deep(0, 1);
        } catch (Error &) {
            throw_int(9);
        }
    } catch (int v) {
        print_num("the second exception replaced the first: ", v);
        check(v == 9 && alive == 0, "first exception destroyed");
    }

    /* 8. longjmp unwinds the frames in between and runs their
     * destructors, as Visual C++ programs expect. */
    {
        int before = destroyed;
        int r = __intrinsic_setjmp(&jump_buffer, __builtin_frame_address(0));
        if (r == 0) {
            jump_deep(3);
            check(false, "jump_deep returned");
        } else {
            print_num("longjmp returned ", r);
            check(r == 7 && alive == 0 && destroyed - before == 4, "longjmp unwind");
        }
    }

    /* 9. The exception state the C++ library uses: uncaught exceptions
     * while unwinding, the current exception inside a catch. */
    try {
        throw_past_witness();
    } catch (int v) {
        void *record = *__current_exception();
        check(v == 11 && uncaught_in_dtor == 1 && __uncaught_exceptions() == 0, "uncaught_exceptions");
        check(record && *(unsigned *)record == 0xe06d7363, "current exception");
        print_num("uncaught exceptions while unwinding: ", uncaught_in_dtor);
    }

    print_num("objects destroyed: ", destroyed);
    print(ok ? "All C++ exception checks passed\n" : "FAILED\n");
#ifdef FH4
    check(fh4_space[0] == 'F' && fh4_handler, "FH4 tables linked");
    check(IsProcessorFeaturePresent(23) != 0, "fast fail is available");
    if (ok) {
        print("Ending with a fast fail\n");
        __fastfail(2); /* FAST_FAIL_STACK_COOKIE_CHECK_FAILURE */
    }
#endif
    ExitProcess(ok ? 37 : 1);
}
