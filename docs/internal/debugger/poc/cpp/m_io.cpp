// DBG0-M: buffering of cout / cerr / printf / endl with and without sync_with_stdio(false).
// argv[1]: "sync" (default iostreams) or "fast" (sync_with_stdio(false) + cin.tie(nullptr)).
// L22 is the breakpoint line (inside the loop, after each line was written).
#include <cstdio>
#include <cstring>
#include <iostream>
using namespace std;

int main(int argc, char** argv) {
    bool fast = argc > 1 && strcmp(argv[1], "fast") == 0;
    if (fast) {
        ios::sync_with_stdio(false);
        cin.tie(nullptr);
    }
    int n = 0;
    cin >> n;
    for (int i = 0; i < n; ++i) {
        cout << "cout-nl " << i << "\n";
        cout << "cout-endl " << i << endl;
        cerr << "cerr " << i << "\n";
        printf("printf %d\n", i);
        fprintf(stderr, "fprintf-stderr %d\n", i);  // L22
    }
    cout << "done" << "\n";
    return 0;
}
