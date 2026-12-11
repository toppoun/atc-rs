// DBG0-W2: a debuggee that starts a child process (a "grandchild" of the debugger) and waits.
// argv[1]: path of the child executable.
#include <windows.h>

#include <string>

int main(int argc, char** argv) {
    if (argc < 2) return 2;
    STARTUPINFOA startup{};
    startup.cb = sizeof startup;
    PROCESS_INFORMATION info{};
    std::string command = std::string("\"") + argv[1] + "\"";
    if (!CreateProcessA(nullptr, command.data(), nullptr, nullptr, FALSE, 0, nullptr, nullptr, &startup, &info)) {
        return 3;
    }
    CloseHandle(info.hThread);
    CloseHandle(info.hProcess);
    volatile int spawned = 1;  // L18: BP after the child started
    while (spawned) Sleep(100);
    return 0;
}
