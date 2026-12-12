/*
 * Test program for C++ threads in the FoddiOS Windows subsystem: std::thread,
 * std::mutex, std::condition_variable, std::atomic, std::async with
 * std::future, thread_local objects with destructors, and exceptions thrown
 * and caught inside threads or carried across threads by a future. Built by
 * MinGW-w64 G++ (libstdc++ and winpthreads linked statically); runs
 * unmodified on Windows. The boot test checks its output and its exit code
 * (31).
 */
#include <atomic>
#include <condition_variable>
#include <cstdio>
#include <future>
#include <mutex>
#include <stdexcept>
#include <thread>
#include <vector>

static bool ok = true;
static void check(bool cond, const char *what) {
    if (!cond) {
        std::printf("FAILED: %s\n", what);
        ok = false;
    }
}

static std::atomic<int> destroyed{0};
struct Tracker {
    int value = 3;
    ~Tracker() { destroyed++; }
};
static thread_local Tracker tracker;

int main() {
    std::mutex m;
    std::condition_variable cv;
    bool ready = false;
    std::atomic<int> sum{0};
    long guarded = 0;

    std::vector<std::thread> threads;
    for (int i = 0; i < 4; i++) {
        threads.emplace_back([&, i] {
            std::unique_lock<std::mutex> lock(m);
            cv.wait(lock, [&] { return ready; });
            lock.unlock();
            tracker.value += i;
            for (int k = 0; k < 1000; k++) {
                sum += i;
                std::lock_guard<std::mutex> guard(m);
                guarded++;
            }
        });
    }
    {
        std::lock_guard<std::mutex> guard(m);
        ready = true;
    }
    cv.notify_all();
    for (auto &t : threads)
        t.join();
    std::printf("sum %d guarded %ld\n", sum.load(), guarded);
    check(sum == 6000, "atomic sum");
    check(guarded == 4000, "mutex protected counter");
    check(destroyed == 4, "thread_local destructors ran at thread exit");
    check(tracker.value == 3, "thread_local value of the main thread");

    auto answer = std::async(std::launch::async, [] { return 42; });
    int value = answer.get();
    std::printf("future %d\n", value);
    check(value == 42, "future value");

    /* An exception thrown and caught inside a thread. */
    int caught = 0;
    std::thread thrower([&] {
        try {
            throw std::runtime_error("inside");
        } catch (const std::exception &) {
            caught = 1;
        }
    });
    thrower.join();
    check(caught == 1, "exception caught inside a thread");

    /* An exception carried to the main thread by a future. */
    auto failing = std::async(std::launch::async, []() -> int { throw std::out_of_range("across"); });
    try {
        failing.get();
        check(false, "the future should have thrown");
    } catch (const std::out_of_range &e) {
        std::printf("future threw %s\n", e.what());
        caught = 2;
    }
    check(caught == 2, "exception carried by a future");

    if (ok)
        std::printf("All C++ thread checks passed\n");
    return ok ? 31 : 1;
}
