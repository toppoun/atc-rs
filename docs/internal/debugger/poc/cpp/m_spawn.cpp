// DBG0-M: a debuggee that starts a child, which starts a leaf (posix_spawn of itself).
// argv[1]: role "parent" (default), "child" or "leaf".
// argv[2]: "keep" (default) keeps the process group, "setsid" makes the child leave it.
// argv[3]: an optional tag passed to the child and the leaf, so that a test can find exactly
//          the processes it started from their command lines.
// BP:spawned marks the breakpoint line in the parent after the child started.
#include <signal.h>
#include <spawn.h>
#include <sys/wait.h>
#include <unistd.h>

#include <cstdio>
#include <cstring>

extern char** environ;

static pid_t spawn_self(const char* self, const char* role, const char* mode, const char* tag) {
    pid_t pid = 0;
    char* argv[] = {const_cast<char*>(self), const_cast<char*>(role), const_cast<char*>(mode), const_cast<char*>(tag), nullptr};
    if (posix_spawn(&pid, self, nullptr, nullptr, argv, environ) != 0) return -1;
    return pid;
}

int main(int argc, char** argv) {
    const char* role = argc > 1 ? argv[1] : "parent";
    const char* mode = argc > 2 ? argv[2] : "keep";
    const char* tag = argc > 3 ? argv[3] : "-";
    if (strcmp(role, "leaf") == 0) {
        for (;;) pause();
    }
    if (strcmp(role, "child") == 0) {
        if (strcmp(mode, "setsid") == 0) setsid();
        spawn_self(argv[0], "leaf", mode, tag);
        for (;;) pause();
    }
    pid_t child = spawn_self(argv[0], "child", mode, tag);
    volatile int spawned = child > 0;
    fprintf(stderr, "parent=%d child=%d pgid=%d\n", (int)getpid(), (int)child, (int)getpgrp());  // BP:spawned
    while (spawned) sleep(1);
    return 0;
}
