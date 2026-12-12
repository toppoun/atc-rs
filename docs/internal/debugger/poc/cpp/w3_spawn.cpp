// DBG0-W3: a debuggee that starts a child, which starts a grandchild (CreateProcess of itself).
// argv[1]: role "parent" (default), "child" or "leaf".
// argv[2]: "keep" (default), or "breakaway": the parent first asks for CREATE_BREAKAWAY_FROM_JOB and
//          starts the child normally when that is refused.
// BP:spawned marks the breakpoint line in the parent after the child started.
#include <windows.h>

#include <cstdio>
#include <string>

static DWORD start(const std::string& self, const std::string& role, const std::string& mode, DWORD flags) {
    STARTUPINFOA startup{};
    startup.cb = sizeof startup;
    PROCESS_INFORMATION info{};
    std::string command = "\"" + self + "\" " + role + " " + mode;
    if (!CreateProcessA(nullptr, command.data(), nullptr, nullptr, FALSE, flags, nullptr, nullptr, &startup, &info)) return GetLastError();
    CloseHandle(info.hThread);
    CloseHandle(info.hProcess);
    return 0;
}

int main(int argc, char** argv) {
    std::string role = argc > 1 ? argv[1] : "parent", mode = argc > 2 ? argv[2] : "keep";
    char self[MAX_PATH];
    GetModuleFileNameA(nullptr, self, sizeof self);
    if (role == "leaf") Sleep(INFINITE);
    if (role == "child") {
        start(self, "leaf", mode, 0);
        Sleep(INFINITE);
    }
    DWORD breakaway = mode == "breakaway" ? start(self, "child", mode, CREATE_BREAKAWAY_FROM_JOB) : 1;
    if (breakaway) start(self, "child", mode, 0);
    volatile int spawned = 1;
    Sleep(500);
    fprintf(stderr, "breakaway error %lu\n", mode == "breakaway" ? breakaway : 0UL);  // BP:spawned
    while (spawned) Sleep(50);
    return 0;
}
