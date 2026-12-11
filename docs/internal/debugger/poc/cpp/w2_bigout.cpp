// DBG0-W2: finite large output on stdout and stderr at the same time.
// argv[1]: MiB per stream (default 20). Two threads write concurrently, then the program exits 0.
#include <bits/stdc++.h>
using namespace std;

static void writer(FILE* stream, char fill, size_t mib) {
    vector<char> chunk(64 * 1024, fill);
    chunk.back() = '\n';
    size_t chunks = mib * 16;
    for (size_t i = 0; i < chunks; ++i) {
        fwrite(chunk.data(), 1, chunk.size(), stream);
    }
    fflush(stream);
}

int main(int argc, char** argv) {
    size_t mib = argc > 1 ? strtoul(argv[1], nullptr, 10) : 20;
    thread out(writer, stdout, 'o', mib);
    thread err(writer, stderr, 'e', mib);
    out.join();
    err.join();
    return 0;
}
