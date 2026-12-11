#include <bits/stdc++.h>
using namespace std;

long long add(long long s, long long x) {
    long long r = s + x;
    return r;
}

int main() {
    int n;
    if (!(cin >> n)) {
        cerr << "no input" << endl;
        return 2;
    }
    vector<long long> a(n);
    for (auto& x : a) cin >> x;
    vector<vector<int>> dp(n + 1, vector<int>(3, 0));
    long long sum = 0;
    for (int i = 0; i < n; ++i) {
        sum = add(sum, a[i]);
        dp[i + 1][i % 3] = dp[i][i % 3] + (int)a[i];
        cout << "prefix " << i << " " << sum << "\n";
        cerr << "debug i=" << i << "\n";
    }
    string rest;
    int extra = 0;
    while (cin >> rest) ++extra;
    cout << "sum " << sum << " extra " << extra << endl;
    return (int)(sum % 2);
}
