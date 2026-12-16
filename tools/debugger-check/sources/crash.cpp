// Ends abnormally as the input says: "abort" calls abort(), "null" writes through a null pointer.
#include <cstdlib>
#include <iostream>
#include <string>
using namespace std;

int main() {
    string mode;
    cin >> mode;
    cout << "crash " << mode << endl;
    if (mode == "abort") abort();  // BP:abort
    volatile int* nothing = nullptr;
    *nothing = 1;  // BP:null
    return 0;
}
