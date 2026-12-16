// Prints one line and then runs without output and without an end, as a program in an endless loop.
#include <iostream>
#include <string>
using namespace std;

int main() {
    string mode;
    cin >> mode;
    cout << "spin " << mode << endl;
    volatile unsigned long long count = 0;
    for (;;) ++count;
}
