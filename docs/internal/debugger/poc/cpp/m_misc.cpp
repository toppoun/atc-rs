// DBG0-M: small debuggees selected by argv[1].
//   spin   : infinite loop (pause)
//   flood  : infinite output on stdout
//   abort  : abort() (SIGABRT)
//   segv   : null pointer write (SIGSEGV)
//   exit7  : exit code 7
//   sleep  : sleeps 60 s
//   bytes  : prints the stdin byte count, FNV-1a hash and EOF (like bytes.cpp)
//   cwd    : prints the working directory and the first stdin line, then exits 0
#include <unistd.h>

#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <iostream>
#include <string>

int main(int argc, char** argv) {
    const char* mode = argc > 1 ? argv[1] : "spin";
    if (strcmp(mode, "flood") == 0) {
        std::string line(99, 'x');
        for (;;) std::cout << line << '\n';
    }
    if (strcmp(mode, "abort") == 0) abort();
    if (strcmp(mode, "segv") == 0) {
        volatile int* p = nullptr;
        *p = 1;
    }
    if (strcmp(mode, "exit7") == 0) return 7;
    if (strcmp(mode, "sleep") == 0) {
        sleep(60);
        return 0;
    }
    if (strcmp(mode, "cwd") == 0) {
        char buf[4096];
        std::string line;
        std::getline(std::cin, line);
        printf("cwd=%s\nline=%s\n", getcwd(buf, sizeof buf) ? buf : "?", line.c_str());
        return 0;
    }
    if (strcmp(mode, "bytes") == 0) {
        unsigned char buf[4096];
        size_t total = 0, got;
        uint64_t h = 1469598103934665603ULL;
        while ((got = fread(buf, 1, sizeof buf, stdin)) > 0) {
            for (size_t i = 0; i < got; ++i) {
                h ^= buf[i];
                h *= 1099511628211ULL;
            }
            total += got;
        }
        printf("bytes=%zu fnv=%016llx eof=%d\n", total, (unsigned long long)h, feof(stdin) ? 1 : 0);
        return 0;
    }
    volatile unsigned long long counter = 0;
    for (;;) counter = counter + 1;
}
