#include <cstdio>
#include <cstdint>
int main() {
    unsigned char buf[4096];
    size_t total = 0;
    uint64_t h = 1469598103934665603ULL;
    size_t got;
    while ((got = fread(buf, 1, sizeof buf, stdin)) > 0) {
        for (size_t i = 0; i < got; ++i) { h ^= buf[i]; h *= 1099511628211ULL; }
        total += got;
    }
    printf("bytes=%zu fnv=%016llx eof=%d\n", total, (unsigned long long)h, feof(stdin) ? 1 : 0);
    return 0;
}
