// Writes lines without an end ("forever"), or 20 MB and then a normal exit.
#include <cstdio>
#include <iostream>
#include <string>
using namespace std;

int main() {
    string mode;
    cin >> mode;
    const string line(99, 'x');
    for (long count = 0; mode == "forever" || count < 200000; ++count) puts(line.c_str());
    fputs("flood done\n", stderr);
}
