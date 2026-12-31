//! The programs whose stops are compared (`owner_windows_gdb_step_tests.rs`): every way in which a loop
//! on one line is written, left, and stopped in. `// BP` marks a line with a breakpoint, and `// COND x`
//! one with the condition `x`.

/// What each of them begins with.
pub(super) const HEAD: &str = r#"#include <bits/stdc++.h>
#include <csetjmp>
using namespace std;
#define rep(i, n) for (int i = 0; i < (int)(n); ++i)
"#;

/// The programs, by name.
pub(super) const PROGRAMS: &[(&str, &str)] = &[
    (
        "brk",
        r#"int main() {
    vector<int> a = {1, 2, 3, 4, 5, 6};  // BP
    int k = 0;
    rep(i, 6) if (a[i] == 4) break;
    rep(i, 6) { if (a[i] == 4) break; k += a[i]; }
    k = 1;
    return 0;
}
"#,
    ),
    (
        "ret",
        r#"int find(const vector<int> &a, int x) {
    int seen = 0;  // BP
    rep(i, a.size()) if (a[i] == x) return i;
    seen = 1;
    return -seen;
}
int main() {
    vector<int> a = {1, 2, 3, 4, 5, 6};
    int p = find(a, 4);
    int q = find(a, 9);
    return p + q > 100;
}
"#,
    ),
    (
        "rethere",
        r#"int sum(int n) { int s = 0; for (int i = 0; i < n; ++i) s += i; return s; }  // BP
void fill(vector<int> &a) {
    for (auto &x : a) x = 3;  // BP
}
int main() {
    vector<int> a(7);
    fill(a);
    int x = sum(9);
    x += sum(4);
    return x < 0;
}
"#,
    ),
    (
        "exc",
        r#"int f(int i) { if (i == 3) throw runtime_error("x"); return i; }
int g() {
    int s = 0;
    rep(i, 6) s += f(i);
    return s;
}
int main() {
    int s = 0;  // BP
    try {
        rep(i, 6) s += f(i);
        s = -1;
    } catch (const exception &e) {
        s = 5;  // BP
    }
    try {
        s = g();
        s = -2;
    } catch (const exception &e) {
        s = 6;  // BP
    }
    s = 7;
    return s == 0;
}
"#,
    ),
    (
        "excsame",
        r#"int f(int i) { if (i % 3 == 1) throw i; return i; }
int main() {
    int s = 0;  // BP
    rep(i, 6) try { s += f(i); } catch (int e) { s += 100; }
    s = 7;
    return s == 0;
}
"#,
    ),
    (
        "excnobp",
        r#"int f(int i) { if (i == 3) throw runtime_error("x"); return i; }
int main() {
    int s = 0;  // BP
    try {
        rep(i, 6) s += f(i);
        s = -1;
    } catch (const exception &e) {
        s = 5;
    }
    s = 7;
    s = 8;
    return s == 0;
}
"#,
    ),
    (
        "excout",
        r#"int f(int i) { if (i == 3) throw runtime_error("x"); return i; }
int g() {
    int s = 0;  // BP
    rep(i, 6) s += f(i);
    return s;
}
int main() {
    int s = 0;
    try {
        s = g();
        s = -2;
    } catch (const exception &e) {
        s = 6;
    }
    s = 7;
    s = 8;
    return s == 0;
}
"#,
    ),
    (
        "uncaught",
        r#"int f(int i) { if (i == 3) throw runtime_error("x"); return i; }
int main() {
    int s = 0;  // BP
    rep(i, 6) s += f(i);
    s = 7;
    return s == 0;
}
"#,
    ),
    (
        "dfs",
        r#"vector<vector<int>> g(8);
vector<int> seen(8), order_;
void dfs(int v) {
    seen[v] = 1;  // BP
    for (int to : g[v]) if (!seen[to]) dfs(to);
    order_.push_back(v);
}
int main() {
    rep(i, 7) g[i / 2].push_back(i + 1);  // BP
    dfs(0);
    int done = order_.size();
    return done == 0;
}
"#,
    ),
    (
        "dfsafter",
        r#"vector<vector<int>> g(8);
vector<int> seen(8), order_;
void dfs(int v) {
    seen[v] = 1;
    for (int to : g[v]) if (!seen[to]) dfs(to);
    order_.push_back(v);  // BP
}
int main() {
    rep(i, 7) g[i / 2].push_back(i + 1);  // BP
    dfs(0);
    int done = order_.size();
    return done == 0;
}
"#,
    ),
    (
        "dfsfirst",
        r#"vector<vector<int>> g(8);
vector<int> seen(8), order_;
void dfs(int v) {
    seen[v] = 1;  // COND v == 1
    for (int to : g[v]) if (!seen[to]) dfs(to);
    order_.push_back(v);
}
int main() {
    rep(i, 7) g[i / 2].push_back(i + 1);  // BP
    dfs(0);
    int done = order_.size();
    return done == 0;
}
"#,
    ),
    (
        "dfsnone",
        r#"int depth = 0;
int f(int n) {
    int s = 0;  // COND n == 3
    rep(i, n) s += f(n - 1);
    s += 1;
    return s;
}
int main() {
    int x = f(4);
    return x == 0;
}
"#,
    ),
    (
        "callbp",
        r#"int f(int i) {
    int r = i * 2;  // COND i == 3
    return r;
}
int main() {
    int s = 0;  // BP
    rep(i, 6) s += f(i);
    s = 1;
    return s == 0;
}
"#,
    ),
    (
        "callbpall",
        r#"int f(int i) {
    int r = i * 2;  // BP
    return r;
}
int main() {
    int s = 0;  // BP
    rep(i, 4) s += f(i);
    s = 1;
    return s == 0;
}
"#,
    ),
    (
        "linebp",
        r#"int main() {
    int s = 0;  // BP
    rep(i, 6) s += i;  // BP
    s = 1;  // BP
    while (s < 9) s += 2;  // BP
    do s -= 2; while (s > 0);  // BP
    return s == 100;
}
"#,
    ),
    (
        "lambp",
        r#"int main() {
    vector<int> a = {3, 1, 2};  // BP
    int s = 0;
    rep(i, 3) [&] { s += a[i]; }();
    rep(i, 3) s += [&](int x) { return x * 2; }(a[i]);  // BP
    sort(a.begin(), a.end(), [](int l, int r) { return l > r; });
    s = 1;
    return s == 0;
}
"#,
    ),
    (
        "nest",
        r#"int main() {
    int s = 0;  // BP
    rep(i, 3) {
        rep(j, 4) s += j;
    }
    rep(i, 2)
        rep(j, 3) s += j;
    rep(i, 2) {
        s += 1;
        rep(j, 3) rep(k, 2) s += k;
        if (s % 2) continue;
        while (s % 5) ++s;
    }
    return s == 0;
}
"#,
    ),
    (
        "scope",
        r#"struct T { int v; ~T() { v = 0; } };
void f() {
    T t{3};  // BP
    vector<int> a(4);
    rep(i, 4) a[i] = i;
}
void h() {
    rep(i, 4) { T u{i}; string w = "abc"; w += 'x'; }  // BP
}
int main() {
    f();
    h();
    { string s; rep(i, 3) s += 'a'; }
    if (string s = "q"; true) rep(i, 3) s += 'a';
    return 0;
}
"#,
    ),
    (
        "ifelse",
        r#"int main() {
    int s = 0;  // BP
    if (s == 0) for (int i = 0; i < 4; ++i) s += i; else s = 9;
    if (s == 0) rep(i, 4) s += i;
    else rep(i, 5) s -= i;
    for (int i = 0; i < 3; ++i) s += i; for (int i = 0; i < 3; ++i) s += i;
    for (int i = 0; i < 0; ++i) s += i;
    switch (s) { case 1: rep(i, 3) s++; break; default: rep(i, 3) s--; }
    rep(i, 5) switch (i) { case 0: s++; break; case 1: s--; break; case 2: s += 2; break; case 3: s += 5; break; case 4: s *= 2; break; }
    rep(i, 3) s = i > 1 ? s + 1 : s - 1;
    int l = 0, r = 100; while (r - l > 1) { int m = (l + r) / 2; (m * m <= 50 ? l : r) = m; }
    return s == 1000;
}
"#,
    ),
    (
        "quit",
        r#"int main() {
    int s = 0;  // BP
    rep(i, 6) { s += i; if (i == 3) exit(3); }
    s = 1;
    return s;
}
"#,
    ),
    (
        "crash",
        r#"int main() {
    int s = 0;  // BP
    int *p[3] = {&s, &s, nullptr};
    rep(i, 3) s += *p[i];
    s = 1;
    return s;
}
"#,
    ),
    (
        "crashin",
        r#"int f(int *p) {
    return *p;
}
int main() {
    int s = 0;  // BP
    int *p[3] = {&s, &s, nullptr};
    rep(i, 3) s += f(p[i]);
    s = 1;
    return s;
}
"#,
    ),
    (
        "threads",
        r#"atomic<int> n{0};
void work(int i) {
    n += i;
}
int main() {
    vector<thread> t;  // BP
    rep(i, 4) t.emplace_back(work, i);
    for (auto &x : t) x.join();
    int s = n;
    return s == 0;
}
"#,
    ),
    (
        "jump",
        r#"jmp_buf b;
void f(int i) {
    if (i == 3) longjmp(b, 1);
}
int main() {
    int s = 0;  // BP
    if (setjmp(b) == 0) {
        rep(i, 6) f(i);
        s = 1;
    } else {
        s = 2;
    }
    s = 3;
    return s == 0;
}
"#,
    ),
    (
        "goto",
        r#"int main() {
    int s = 0;  // BP
    rep(i, 9) rep(j, 9) if (i * j == 12) goto out;
    s = 1;
out:
    s = 2;
    int i = 0;
back:  if (++i < 5) goto back;
    s = 3;
    return s == 0;
}
"#,
    ),
    (
        "computed",
        r#"int main() {
    int s = 0;  // BP
    void *to[] = {&&on, &&out};
    for (int i = 0; i < 9; ++i) { s += i; goto *to[i / 7]; on: s += 1; }
    s += 100;
    s += 200;
out:
    s += 1000;
    s += 2000;
    return s == 0;
}
"#,
    ),
    (
        "toolong",
        r#"#define TEN(x) x x x x x x x x x x
int main() {
    int s = 0;  // BP
    for (int i = 0; i < 9; ++i) if (i < 10) s += i; else { TEN(TEN(TEN(s += i * i;))) }
    s += 100;
    return s == 0;
}
"#,
    ),
    (
        "forever",
        r#"int f() {
    int i = 0;  // BP
    while (true) if (++i > 5) return i;
}
int g() {
    int i = 0;  // BP
    while (true) { if (++i > 5) break; }
    return i;
}
int main() {
    int s = f();
    s += g();
    for (;;) if (++s > 30) break;
    return s == 0;
}
"#,
    ),
    (
        "std",
        r#"int main() {
    map<int, int> m;  // BP
    rep(i, 5) m[i * 3 % 5]++;
    int s = 0;
    for (auto [k, v] : m) s += k * v;
    for (auto it = m.begin(); it != m.end(); ++it) s += it->second;
    priority_queue<int> q;
    rep(i, 5) q.push(i);
    while (!q.empty()) { s += q.top(); q.pop(); }
    string t; rep(i, 5) t += char('a' + i);
    for (char c : t) s += c;
    vector<vector<int>> dp(4, vector<int>(5, 1)); rep(i, 3) rep(j, 4) dp[i + 1][j + 1] = max(dp[i][j], dp[i + 1][j]) + 1;
    rep(i, 4) sort(dp[i].begin(), dp[i].end(), greater<int>());
    rep(i, 4) reverse(dp[i].begin(), dp[i].end()), s += dp[i][0];
    return s == 0;
}
"#,
    ),
    (
        "tmpl",
        r#"template <class T> T sum(const vector<T> &a) {
    T s{};
    for (const T &x : a) s += x;
    return s;
}
struct Dsu {
    vector<int> p;
    Dsu(int n) : p(n) {
        rep(i, n) p[i] = i;
    }
    int root(int x) {
        while (p[x] != x) x = p[x];
        return x;
    }
    int find(int x) { return p[x] == x ? x : p[x] = find(p[x]); }
    void unite(int a, int b) { a = root(a); b = root(b); if (a != b) p[a] = b; }
};
int main() {
    Dsu d(6);  // BP
    rep(i, 5) d.unite(i, i + 1);
    int r = d.root(0);
    rep(i, 6) r += d.find(i);
    double x = sum(vector<double>{1, 2, 3});
    long long y = sum(vector<long long>{1, 2, 3});
    return r + x + y == 0;
}
"#,
    ),
    (
        "tmplin",
        r#"template <class T> T sum(const vector<T> &a) {
    T s{};  // BP
    for (const T &x : a) s += x;
    return s;
}
struct Dsu {
    vector<int> p;
    Dsu(int n) : p(n) {
        rep(i, n) p[i] = i;  // BP
    }
    int root(int x) {
        while (p[x] != x)  x = p[x];  // BP
        return x;
    }
    int find(int x) { return p[x] == x ? x : p[x] = find(p[x]); }
    void unite(int a, int b) { a = root(a); b = root(b); if (a != b) p[a] = b; }
};
int main() {
    Dsu d(6);  // BP
    rep(i, 5) d.unite(i, i + 1);
    int r = d.root(0);
    rep(i, 6) r += d.find(i);
    double x = sum(vector<double>{1, 2, 3});
    long long y = sum(vector<long long>{1, 2, 3});
    return r + x + y == 0;
}
"#,
    ),
    (
        "inl",
        r#"int main() {
    int s = 0, n = 5;  // BP
    vector<int> a(n);
    rep(i, n) a[i] = i;
    vector<int> b(n);
    rep(i, n) b[i] = i;
    vector<vector<int>> c(n, vector<int>(n));
    rep(i, n) rep(j, n) c[i][j] = i;
    string t = "ab";
    rep(i, n) t += 'c';
    map<int, int> m; rep(i, n) m[i] = i; vector<int> d(3);
    rep(i, n) s += i; vector<int> e(3); rep(i, 3) e[i] = i;
    vector<string> f(3);
    rep(i, 3) { vector<int> w(3); s += w[0]; }
    set<int> g;
    rep(i, 3) g.insert(i);
    unordered_map<int, int> h;
    rep(i, 3) h[i]++;
    pair<int, string> q{1, "x"};
    rep(i, 3) q.second += "y";
    deque<int> r(3);
    while (r.size()) r.pop_back();
    vector<pair<int, int>> u(3);
    for (auto &[x, y] : u) x = y;
    return s == 0;
}
"#,
    ),
    (
        "inlfn",
        r#"vector<int> read(int n) {
    vector<int> a(n);  // BP
    rep(i, n) a[i] = i;
    return a;
}
void solve() {
    int n = 4;
    auto a = read(n);
    rep(i, n) a[i]++;
    vector<long long> s(n + 1);
    rep(i, n) s[i + 1] = s[i] + a[i];
    if (s[n] > 3) {
        rep(i, n) s[i] = 0;
        vector<int> t;
        rep(i, n) t.push_back(i);
    }
    cout << s[n] << endl;
}
int main() {
    int t = 2;  // BP
    while (t--) solve();
    rep(i, 2) solve();
}
"#,
    ),
];

/// A recursion through something else than the function itself: every call leaves the line, and the
/// depth tells whose call it is.
pub(super) const RECURSIONS: &[(&str, &str)] = &[
    (
        "function",
        r#"vector<vector<int>> g(16);
int total = 0;
int main() {
    for (int i = 2; i < 16; ++i) g[i / 2].push_back(i);
    function<void(int)> dfs = [&](int v) {
        total += v;
        for (int to : g[v]) dfs(to);  // BP
        total += 1;
    };
    dfs(1);
    total += 1;
    return total == 0;
}
"#,
    ),
    (
        "mutual",
        r#"vector<vector<int>> g(16);
int total = 0;
void two(int v);
void one(int v) {
    total += v;
    for (int to : g[v]) two(to);  // BP
    total += 1;
}
void two(int v) {
    for (int to : g[v]) one(to);
    total += 2;
}
int main() {
    for (int i = 2; i < 16; ++i) g[i / 2].push_back(i);
    one(1);
    total += 1;
    return total == 0;
}
"#,
    ),
    (
        "outer",
        r#"vector<vector<int>> g(16);
int total = 0;
int main() {
    for (int i = 2; i < 16; ++i) g[i / 2].push_back(i);
    function<void(int)> dfs = [&](int v) {
        total += v;
        for (int c = 0; c < 3; ++c)
            for (int to : g[v]) if (to % 3 == c) dfs(to);  // BP
        total += 1;
    };
    dfs(1);
    total += 1;
    return total == 0;
}
"#,
    ),
    (
        "lambda",
        r#"vector<vector<int>> g(16);
int total = 0;
int main() {
    for (int i = 2; i < 16; ++i) g[i / 2].push_back(i);
    auto dfs = [&](auto self, int v) -> void {
        total += v;
        for (int to : g[v]) self(self, to);  // BP
        total += 1;
    };
    dfs(dfs, 1);
    total += 1;
    return total == 0;
}
"#,
    ),
];

/// Programs that were made at random out of such loops, those with the most of them.
pub(super) const GENERATED: &[(&str, &str)] = &[
    (
        "generated 12",
        r#"int f(int x) { return x * 2; }
int g(int n) {
    int s = 1;
    rep(i, n) s += g(n - 1);
    return s;
}
int h(int i) { if (i == 2) throw 7; return i; }
int part(int s) {
    vector<int> a = {3, 1, 2, 5, 4}, b; map<int, int> m; string t;
    for (int i = 0; i >= 0; --i) { vector<int> w(2); s += w[0]; }
    for (int i = 0, z = 2; z--; ++i) b.push_back(s % 9);
    for (int i : a) sort(a.begin(), a.end());
    return s;
}
int main() {
    int s = 0;  // BP
    vector<int> a = {3, 1, 2, 5, 4}, b; map<int, int> m; string t;
    for (int i : a) for (int i : a) try { s += h(i); } catch (int e) { s -= e; }  // BP
    vector<vector<int>> v1(3);
    for (int i = 0; i >= 0; --i) if (s % 4 == 1) continue; else s++;
    rep(i, 1) { s += 1; s %= 1000; }
    for (int i = 0, z = 2; z--; ++i) a[i % 5] += s % 7;
    for (int i = 0; i >= 0; --i) for (int i = 0, z = 3; z--; ++i) for (int i = 3; i >= 0; --i) s += *max_element(a.begin(), a.end());  // BP
    for (int i = 4; i >= 0; --i) s ^= f(i);
    rep(i, 4) { string q = "z"; t += q; } vector<int> v2(3);
    s = part(s);
    return s == 12345;
}
"#,
    ),
    (
        "generated 17",
        r#"int f(int x) { return x * 2; }
int g(int n) {
    int s = 1;
    rep(i, n) s += g(n - 1);
    return s;
}
int h(int i) { if (i == 2) throw 7; return i; }
int part(int s) {
    vector<int> a = {3, 1, 2, 5, 4}, b; map<int, int> m; string t;
    for (int i : a) s ^= f(i);
    { int c = 3; while (c--) s += c; }
    for (int i : a) s ^= f(i);  // COND s % 2 == 0
    return s;
}
int main() {
    int s = 0;  // BP
    vector<int> a = {3, 1, 2, 5, 4}, b; map<int, int> m; string t;
    for (int i : a) for (int i : a) for (int i = 0; i >= 0; --i) if (s % 11 == 5) break;  // BP
    { int c = 3; do s += c; while (--c); }
    for (int i : a) if (s % 11 == 5) break;
    rep(i, 4) for (int i = 1; i >= 0; --i) s += *max_element(a.begin(), a.end());
    for (int i : a) a[i % 5] += s % 7; vector<int> v1(3);
    rep(i, 2) {
        rep(i, 4) if (s % 4 == 1) continue; else s++;
    }
    for (int i : a) s += i;
    rep(i, 2) {  // BP
        for (int i = 1; i >= 0; --i) if (s % 4 == 1) continue; else s++;  // COND s % 2 == 0
    }
    for (int i : a) for (int i = 4; i >= 0; --i) for (int i : a) if (s % 3 == 0) s += 2;
    s = part(s);
    return s == 12345;
}
"#,
    ),
    (
        "generated 28",
        r#"int f(int x) { return x * 2; }
int g(int n) {
    int s = 1;
    rep(i, n) s += g(n - 1);
    return s;
}
int h(int i) { if (i == 2) throw 7; return i; }
int part(int s) {
    vector<int> a = {3, 1, 2, 5, 4}, b; map<int, int> m; string t;
    for (int i = 0, z = 1; z--; ++i) s += *max_element(a.begin(), a.end());
    { int c = 3; while (c--) s += c; }
    for (int i = 0, z = 1; z--; ++i) for (int i = 0, z = 2; z--; ++i) rep(i, 0) { string q = "z"; t += q; } vector<int> v4(3);
    return s;
}
int main() {
    int s = 0;  // BP
    vector<int> a = {3, 1, 2, 5, 4}, b; map<int, int> m; string t;
    map<int, int> v1;
    for (int i = 1; i >= 0; --i) for (int i = 0, z = 3; z--; ++i) for (int i = 0, z = 1; z--; ++i) s += g(i % 4); for (int i = 1; i >= 0; --i) for (int i = 3; i >= 0; --i) for (int i : a) m[s % 5]++;  // COND s % 2 == 0
    rep(i, 2) {
        for (int i = 2; i >= 0; --i) try { s += h(i); } catch (int e) { s -= e; } vector<int> v3(3);  // BP
        for (int i = 1; i >= 0; --i) s ^= f(i);  // COND s % 2 == 0
        for (int i : a) for (int i = 0, z = 2; z--; ++i) s += g(i % 4);
    }
    for (int i = 2; i >= 0; --i) s += *max_element(a.begin(), a.end());
    for (int i = 0; i >= 0; --i) for (int i : a) if (s % 11 == 5) break;
    s = part(s);
    return s == 12345;
}
"#,
    ),
    (
        "generated 33",
        r#"int f(int x) { return x * 2; }
int g(int n) {
    int s = 1;
    rep(i, n) s += g(n - 1);
    return s;
}
int h(int i) { if (i == 2) throw 7; return i; }
int part(int s) {
    vector<int> a = {3, 1, 2, 5, 4}, b; map<int, int> m; string t;
    rep(i, 2) {
        vector<int> v3(3);  // BP
        vector<vector<int>> v4(3);
        if (s % 2 == 1) {
            for (int i = 0, z = 4; z--; ++i) for (int i = 0, z = 4; z--; ++i) if (s % 11 == 5) break;
            for (int i = 2; i >= 0; --i) for (int i : a) s += [&](int x) { return x + 1; }(i);  // BP
        } else for (int i = 4; i >= 0; --i) if (s % 4 == 1) continue; else s++;
    }
    for (int i : a) sort(a.begin(), a.end());
    for (int i = 0; i >= 0; --i) { vector<int> w(2); s += w[0]; }  // BP
    return s;
}
int main() {
    int s = 0;  // BP
    vector<int> a = {3, 1, 2, 5, 4}, b; map<int, int> m; string t;
    for (int i : a) s += *max_element(a.begin(), a.end());
    rep(i, 2) {
        if (s % 2 == 1) {
            for (int i : a) sort(a.begin(), a.end());
            for (int i = 0, z = 0; z--; ++i) { vector<int> w(2); s += w[0]; }  // BP
        }
    }
    if (s % 2 == 0) {
        for (int i = 2; i >= 0; --i) if (s % 3 == 0) s += 2;
        for (int i : a) if (s % 11 == 5) break;
    }
    rep(i, 0) s += i;
    for (int i : a) for (int i = 0, z = 1; z--; ++i) if (s < -5000) return 1;
    { int c = 3; while (c--) s += c; }
    for (int i : a) s += i; for (int i = 0, z = 3; z--; ++i) if (s % 4 == 1) continue; else s++;  // BP
    vector<int> v2(3);
    for (int i = 0, z = 4; z--; ++i) s += g(i % 4);
    s = part(s);
    return s == 12345;
}
"#,
    ),
    (
        "generated 36",
        r#"int f(int x) { return x * 2; }
int g(int n) {
    int s = 1;
    rep(i, n) s += g(n - 1);
    return s;
}
int h(int i) { if (i == 2) throw 7; return i; }
int part(int s) {
    vector<int> a = {3, 1, 2, 5, 4}, b; map<int, int> m; string t;
    for (int i = 0, z = 3; z--; ++i) for (int i = 2; i >= 0; --i) for (int i = 0, z = 3; z--; ++i) b.push_back(s % 9);
    vector<int> v5(3);
    rep(i, 2) {
        for (int i : a) s ^= f(i);
    }
    return s;
}
int main() {
    int s = 0;  // BP
    vector<int> a = {3, 1, 2, 5, 4}, b; map<int, int> m; string t;
    for (int i : a) s += i;
    for (int i = 1; i >= 0; --i) for (int i : a) s += *max_element(a.begin(), a.end()); s++;
    { int c = 3; while (c--) s += c; }
    for (int i = 0, z = 1; z--; ++i) for (int i = 0, z = 4; z--; ++i) { s += 1; s %= 1000; }
    for (int i = 0, z = 1; z--; ++i) if (s % 3 == 0) s += 2; for (int i = 4; i >= 0; --i) for (int i = 0, z = 3; z--; ++i) for (int i = 0, z = 1; z--; ++i) if (s % 4 == 1) continue; else s++;  // COND s % 2 == 0
    rep(i, 2) {
        if (s % 2 == 1) {
            for (int i = 0, z = 4; z--; ++i) s += [&](int x) { return x + 1; }(i);
        }
        rep(i, 1) if (s % 4 == 1) continue; else s++; s++;
        for (int i : a) for (int i = 3; i >= 0; --i) for (int i = 2; i >= 0; --i) m[s % 5]++;
    }
    rep(i, 2) {
        for (int i = 0, z = 0; z--; ++i) { vector<int> w(2); s += w[0]; } vector<int> v4(3);
    }
    s = part(s);
    return s == 12345;
}
"#,
    ),
    (
        "generated 37",
        r#"int f(int x) { return x * 2; }
int g(int n) {
    int s = 1;
    rep(i, n) s += g(n - 1);
    return s;
}
int h(int i) { if (i == 2) throw 7; return i; }
int part(int s) {
    vector<int> a = {3, 1, 2, 5, 4}, b; map<int, int> m; string t;
    for (int i = 0; i >= 0; --i) sort(a.begin(), a.end());
    for (int i : a) rep(i, 4) for (int i = 0, z = 1; z--; ++i) try { s += h(i); } catch (int e) { s -= e; } s++;
    { int c = 3; while (c--) s += c; }
    return s;
}
int main() {
    int s = 0;  // BP
    vector<int> a = {3, 1, 2, 5, 4}, b; map<int, int> m; string t;
    rep(i, 4) if (s % 4 == 1) continue; else s++;
    for (int i = 0, z = 0; z--; ++i) s += [&](int x) { return x + 1; }(i);
    rep(i, 2) {
        rep(i, 1) for (int i : a) { string q = "z"; t += q; }
        { int c = 3; do s += c; while (--c); }
        rep(i, 4) { s += 1; s %= 1000; } s++;
    }
    rep(i, 1) { s += 1; s %= 1000; }
    map<int, int> v2;
    for (int i : a) s += [&](int x) { return x + 1; }(i);
    for (int i = 0, z = 1; z--; ++i) rep(i, 2) b.push_back(s % 9);
    for (int i : a) a[i % 5] += s % 7; for (int i = 3; i >= 0; --i) s += i;
    if (s % 2 == 0) {
        vector<vector<int>> v4(3);
    } else for (int i : a) s += g(i % 4);
    s = part(s);
    return s == 12345;
}
"#,
    ),
];
