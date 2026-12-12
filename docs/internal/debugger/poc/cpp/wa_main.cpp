// DBG1-WA: ends of a program and breakpoints around the beginning of main.
// argv[1]: how to end: "exit" (default; argv[2] is the code), "abort", "segv", "loop", or
// "spawn" (starts this program again with "loop", leaves it running, and ends with code 0).
#include <windows.h>

#include <cstdio>
#include <cstdlib>
#include <string>

struct Global {
    int value;
    Global() {
        value = 41;
        std::printf("constructor\n");  // BP:ctor
        std::fflush(stdout);
    }
} global;

int main(int argc, char** argv) {  // BP:open
    int total = global.value;  // BP:first
    std::string how = argc > 1 ? argv[1] : "exit";
    for (int x; std::scanf("%d", &x) == 1;) total += x;
    std::printf("total %d\n", total);
    std::fflush(stdout);
    std::fprintf(stderr, "to stderr\n");
    int code = argc > 2 ? std::atoi(argv[2]) : 0;  // BP:body
    if (how == "abort") std::abort();
    if (how == "segv") *(volatile int*)nullptr = 1;
    if (how == "spawn") {
        std::string command = "\"" + std::string(argv[0]) + "\" loop";
        STARTUPINFOA startup{};
        startup.cb = sizeof startup;
        PROCESS_INFORMATION info{};
        CreateProcessA(nullptr, command.data(), nullptr, nullptr, FALSE, 0, nullptr, nullptr, &startup, &info);
    }
    while (how == "loop") Sleep(50);  // BP:end
    return code;
}
