// DBG0-W2: locals in different construction states for GDB DAP variable requests.
// argv[1] is a hex byte that fills the stack before body() runs, so that the
// not-yet-constructed locals hold a known garbage pattern (41, ff, 00).
#include <bits/stdc++.h>
using namespace std;

__attribute__((noinline)) void scribble(unsigned char value) {
    volatile unsigned char buffer[8192];
    for (size_t i = 0; i < sizeof buffer; ++i) buffer[i] = value;
}

__attribute__((noinline)) string make_name() {
    return "node";  // L13: BP inside a member initializer of Node (Node under construction)
}

struct Node {
    string name;
    vector<int> adj;
    Node() : name(make_name()), adj{1, 2} {}
};

__attribute__((noinline)) int body() {  // no parameters: VS Code expands the first scope (Locals)
    vector<int> v = {1, 2, 3};  // L23: BP entry (later locals not constructed)
    string s;
    s = "hello";  // L25: BP s constructed (empty), later locals not constructed
    pair<string, int> p{"key", 7};
    map<int, string> m{{1, "one"}, {2, "two"}};
    set<string> st{"a", "b"};
    vector<string> vs{"x", "yy"};
    Node node;
    int total = (int)(s.size() + p.first.size() + m.size() + st.size() + vs.size() + v.size() + node.adj.size()) + 3;  // L31: BP all constructed
    return total;
}

int main(int argc, char** argv) {
    unsigned char pattern = argc > 1 ? (unsigned char)strtoul(argv[1], nullptr, 16) : 0x41;
    scribble(pattern);
    int total = body();
    cout << total << "\n";
    return 0;
}
