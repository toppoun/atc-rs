// DBG0-M: portable version of w2_bigout.cpp (no <bits/stdc++.h>).
// argv[1]: MiB per stream (default 20); "inf" writes forever on both streams.
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <thread>
#include <vector>

static void writer(FILE* stream, char fill, size_t mib, bool forever) {
    std::vector<char> chunk(64 * 1024, fill);
    chunk.back() = '\n';
    size_t chunks = mib * 16;
    for (size_t i = 0; forever || i < chunks; ++i) {
        fwrite(chunk.data(), 1, chunk.size(), stream);
    }
    fflush(stream);
}

int main(int argc, char** argv) {
    bool forever = argc > 1 && strcmp(argv[1], "inf") == 0;
    size_t mib = (argc > 1 && !forever) ? strtoul(argv[1], nullptr, 10) : 20;
    std::thread out(writer, stdout, 'o', mib, forever);
    std::thread err(writer, stderr, 'e', mib, forever);
    out.join();
    err.join();
    return 0;
}
