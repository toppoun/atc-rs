// Containers of 200000 nodes. Every turn changes the end of each of them, and `i`, on one line.
#include <iostream>
#include <map>
#include <set>
#include <unordered_map>
using namespace std;

int turn(set<int>& s, map<int, int>& m, unordered_map<int, int>& u, int last, int i) {
    s.erase(prev(s.end()));
    s.insert(1000000 + i);
    m.rbegin()->second = i;
    u[last] = i;
    return i;
}

int main() {
    const int n = 200000;
    set<int> s;
    map<int, int> m;
    unordered_map<int, int> u;
    for (int k = 0; k < n; ++k) {
        s.insert(s.end(), k);
        m.emplace_hint(m.end(), k, k);
        u.emplace(k, k);
    }
    int last = 0;  // The key at the end of `u`, as a loop over it goes.
    for (const auto& x : u) last = x.first;
    int i = turn(s, m, u, last, 1);
    while (i < 1000000) {
        i = turn(s, m, u, last, i + 1);  // BP:loop
    }
    cout << s.size() + m.size() + u.size() << endl;
}
