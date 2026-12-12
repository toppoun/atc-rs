// Starts a child and a grandchild in its process group and waits. Input "leave" lets the
// child leave the group first.
#include <iostream>
#include <spawn.h>
#include <string>
#include <unistd.h>
using namespace std;
extern char** environ;

static void start(const char* self, const char* role, const char* mode) {
    pid_t pid = 0;
    char* arguments[] = {const_cast<char*>(self), const_cast<char*>(role), const_cast<char*>(mode), nullptr};
    posix_spawn(&pid, self, nullptr, nullptr, arguments, environ);
}

int main(int argc, char** argv) {
    string role = argc > 1 ? argv[1] : "parent";
    string mode = argc > 2 ? argv[2] : "stay";
    if (role == "parent") {
        cin >> mode;
        start(argv[0], "child", mode.c_str());
        cout << "spawned" << endl;
        sleep(1);  // BP:spawned
    } else if (role == "child") {
        if (mode == "leave") setsid();
        start(argv[0], "leaf", mode.c_str());
    }
    alarm(300);  // Nothing outlives a failed check for long.
    while (role != "parent" || mode != "exit") pause();
}
