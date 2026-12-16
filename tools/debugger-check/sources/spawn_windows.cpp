// Windows version of spawn.cpp: starts a child and a grandchild of itself and waits. Input "leave"
// asks for the child to leave the job of the debugger (which that job refuses: it is started in
// it anyway), and "exit" lets the parent end once they run. They inherit its handles, so they
// keep its output open, as on macOS.
#include <windows.h>
#include <iostream>
#include <string>
using namespace std;

static void start(const char* self, const string& role, const string& mode) {
    string line = string("\"") + self + "\" " + role + " " + mode;
    STARTUPINFOA startup{};
    startup.cb = sizeof startup;
    PROCESS_INFORMATION started{};
    DWORD leave = mode == "leave" ? CREATE_BREAKAWAY_FROM_JOB : 0;
    if (!CreateProcessA(nullptr, line.data(), nullptr, nullptr, TRUE, leave, nullptr, nullptr, &startup, &started)) {
        if (!leave || !CreateProcessA(nullptr, line.data(), nullptr, nullptr, TRUE, 0, nullptr, nullptr, &startup,
                                      &started)) {
            cerr << "cannot start " << role << ": " << GetLastError() << endl;
            return;
        }
        cerr << "the job refused to let it leave" << endl;
    }
    CloseHandle(started.hThread);
    CloseHandle(started.hProcess);
}

int main(int argc, char** argv) {
    string role = argc > 1 ? argv[1] : "parent";
    string mode = argc > 2 ? argv[2] : "stay";
    if (role == "parent") {
        cin >> mode;
        start(argv[0], "child", mode);
        cout << "spawned" << endl;
        Sleep(1000);  // BP:spawned
    } else if (role == "child") {
        start(argv[0], "leaf", mode);
    }
    // Nothing outlives a failed check for long.
    for (int second = 0; second < 300 && (role != "parent" || mode != "exit"); ++second) Sleep(1000);
}
