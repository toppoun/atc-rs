// Reads a sample, then every remaining word, so that a missing end of input would hang it.
#include <iostream>
#include <map>
#include <set>
#include <string>
#include <vector>
using namespace std;

long long add(long long s, long long x) {
    long long r = s + x;  // BP:callee
    return r;
}

int main() {
    int n;
    if (!(cin >> n)) return 2;
    vector<long long> a(n);
    for (auto& x : a) cin >> x;
    vector<vector<int>> dp(n + 1, vector<int>(3, 0));
    map<string, int> count{{"one", 1}, {"two", 2}};
    set<int> seen{5, 7};
    cout << SOURCE_NAME << " n=" << n << endl;
    cerr << "start" << endl;
    long long sum = 0;
    for (int i = 0; i < n; ++i) {
        sum = add(sum, a[i]);  // BP:loop
        dp[i + 1][i % 3] = (int)sum;  // BP:after
    }
    string rest;
    int extra = 0;
    while (cin >> rest) ++extra;
    cout << "sum=" << sum << " extra=" << extra << endl;  // BP:end
    cerr << "done" << endl;
    return (int)(sum % 2);
}
