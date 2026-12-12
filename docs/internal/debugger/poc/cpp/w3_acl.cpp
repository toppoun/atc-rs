// DBG0-W3: a program shaped like a contest solution (bits/stdc++.h, C++23, ACL, optional debug.hpp).
// w3_locals.py `flags` builds it with the atc-rs default flags followed by the debug flags.
// Without ACL in the include path the ACL part is left out.
#include <bits/stdc++.h>
#if __has_include(<atcoder/all>)
#include <atcoder/all>
#define HAS_ACL 1
#endif
#ifdef LOCAL
#include "debug.hpp"
#endif
using namespace std;
using ll = long long;

struct Edge {
    int to;
    ll cost;
};

int main() {
    ios::sync_with_stdio(false);
    cin.tie(nullptr);
    int n = 4;
    vector<vector<Edge>> g(n);
    for (int i = 0; i + 1 < n; ++i) g[i].push_back({i + 1, i * 10LL});
    vector<ll> dist(n, LLONG_MAX);
    priority_queue<pair<ll, int>, vector<pair<ll, int>>, greater<>> que;
    dist[0] = 0;
    que.emplace(0, 0);
    while (!que.empty()) {
        auto [d, v] = que.top();
        que.pop();
        if (dist[v] < d) continue;
        for (const auto& [to, cost] : g[v])
            if (dist[to] > d + cost) que.emplace(dist[to] = d + cost, to);
    }
    array<int, 3> arr{7, 8, 9};
    bitset<8> bits(0b10110);
    multiset<int> ms{3, 1, 3};
    map<string, vector<int>> groups{{"a", {1, 2}}, {"b", {3}}};
    tuple<int, string> tp{5, "five"};
    optional<int> opt = 12;
    string_view sv = "view";
    ll best = dist[n - 1];
#ifdef HAS_ACL
    using mint = atcoder::modint998244353;
    mint m = mint(2).pow(10);
    vector<mint> mv{1, 2, 3};
    atcoder::dsu uf(n);
    uf.merge(0, 1);
    atcoder::fenwick_tree<ll> fw(n);
    fw.add(1, 5);
    best += m.val() + (ll)mv.size() + uf.size(0) + fw.sum(0, n);
#endif
    cout << best << " " << arr[0] << bits.count() << ms.size() << groups.size() << get<0>(tp) << *opt << sv << endl;  // BP:acl
    return 0;
}
