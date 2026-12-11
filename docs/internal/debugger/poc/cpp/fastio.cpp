#include <bits/stdc++.h>
using namespace std;
int main() {
    ios::sync_with_stdio(false);
    cin.tie(nullptr);
    int n;
    cin >> n;
    long long sum = 0;
    for (int i = 0; i < n; ++i) {
        long long x;
        cin >> x;
        sum += x;
        cout << "fast " << i << "\n";
        cerr << "err " << i << "\n";
        printf("printf %d\n", i);
    }
    cout << sum << '\n';
    return 0;
}
