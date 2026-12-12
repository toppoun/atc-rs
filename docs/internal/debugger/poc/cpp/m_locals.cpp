// DBG0-M: locals in different construction states for lldb-dap (Apple Clang, libc++).
// Extends w2_locals.cpp with the containers of the DBG0-M request. argv[1] is a hex byte that fills
// the stack before body() runs, so that not-yet-constructed locals hold a known garbage pattern.
// Breakpoints are found by the "BP:<tag>" markers (m_locals.py reads them from this file).
#include <cstdio>
#include <cstdlib>
#include <deque>
#include <map>
#include <queue>
#include <set>
#include <string>
#include <unordered_map>
#include <unordered_set>
#include <utility>
#include <vector>
using namespace std;

__attribute__((noinline)) void scribble(unsigned char value) {
    volatile unsigned char buffer[16384];
    for (size_t i = 0; i < sizeof buffer; ++i) buffer[i] = value;
}

__attribute__((noinline)) string make_name() {
    return "node";  // BP:ctor (Node under construction in the caller)
}

struct Node {
    string name;
    vector<int> adj;
    Node() : name(make_name()), adj{1, 2} {}
};

class Fenwick {
    int n;
    vector<long long> t;

public:
    explicit Fenwick(int size) : n(size), t(size + 1, 0) {}
    void add(int i, long long x) {
        for (++i; i <= n; i += i & -i) t[i] += x;
    }
    long long sum(int i) const {
        long long s = 0;
        for (++i; i > 0; i -= i & -i) s += t[i];
        return s;
    }
};

__attribute__((noinline)) int body() {  // no parameters: VS Code expands the first scope (Locals)
    int i = 3;                           // BP:entry (later locals not constructed)
    long long big = 1LL << 40;
    double ratio = 0.25;
    bool flag = true;
    string s;
    s = "hello";  // BP:partial (s constructed and empty, later locals not constructed)
    vector<int> v = {1, 2, 3};
    vector<int> empty_v;
    vector<vector<int>> dp(4, vector<int>(5, 0));
    vector<string> vs{"x", "yy"};
    pair<string, int> p{"key", 7};
    map<int, string> m{{1, "one"}, {2, "two"}};
    map<int, int> empty_m;
    set<string> st{"a", "b"};
    unordered_map<string, int> um{{"u1", 1}, {"u2", 2}};
    unordered_set<int> us{5, 6, 7};
    deque<int> dq{4, 5, 6};
    queue<int> q;
    q.push(8);
    q.push(9);
    priority_queue<int> pq;
    pq.push(3);
    pq.push(10);
    pq.push(1);
    vector<int> huge(200000);
    for (int k = 0; k < (int)huge.size(); ++k) huge[k] = k * 2;
    Node node;
    Fenwick fw(8);
    fw.add(2, 5);
    {
        int scoped = 42;
        dp[1][2] = scoped;
    }
    long long sum = 0;
    for (int k = 0; k < (int)v.size(); ++k) sum += v[k];
    int total = (int)(s.size() + v.size() + vs.size() + m.size() + st.size() + um.size() + us.size() + dq.size() + q.size() +
                      pq.size() + node.adj.size() + empty_v.size() + empty_m.size()) +
                (int)fw.sum(7) + (int)sum + (flag ? 1 : 0) + (int)(ratio * 4) + (int)(big >> 40) + i + dp[1][2] +
                huge[199999] % 7;  // BP:all (all constructed; `scoped` is out of scope)
    return total;
}

int main(int argc, char** argv) {
    unsigned char pattern = argc > 1 ? (unsigned char)strtoul(argv[1], nullptr, 16) : 0x41;
    scribble(pattern);
    int total = body();
    printf("%d\n", total);
    return 0;
}
