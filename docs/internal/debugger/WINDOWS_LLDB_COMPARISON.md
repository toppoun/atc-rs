# DBG0-W3: Windows の lldb-dap の比較検証

開発者向け。2026-12-12 に、Windows 11 と MSYS2 UCRT64 で lldb-dap を検証し、DBG0・DBG0-W2 の GDB DAP と比べた記録です。対象は `feat/interactive-debugger` の `8378706`（`origin/feat/interactive-debugger` と一致）です。主要な技術調査はこれで終わりとします。製品コード・テスト・CI・`Cargo.toml` は変更していません。設計は確定していません。

レビュー後の決定（Windows は GDB DAP を暫定採用、DBG1 は macOS から）と、設計・実装で守る注意事項は [DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) の「DBG0 の終了と DBG1 以降の決定事項」にあります。この文書は調査の記録です。

表記: **[公式]** は公式資料・上流のソース、**[実機]** は今回の Windows 実機、**[画面確認]** は隔離した VS Code の画面、**[W2]**・**[macOS実機]** は以前の調査の結果、**[推定]** は推論、**NOT RUN** は未実施です。LLDB は 2 つの版を試したので、結果は必ず版ごとに書きます。「両版」は 22.1.8 と 23.1.7-1 の両方で確認したことを示します。

## 1. 結論

1. **Windows の MVP には GDB DAP を推奨します**。両 OS の LLDB 系への統一は、現時点では行いません。
2. 理由は、**MSYS2 が現在配布している LLDB 23.1.7-1 が、MVP の最優先の条件（VS Code 標準の変数表示）を満たさない**ことです。この版は Python なしでビルドされていて、libstdc++ の `vector`・`map`・`set`・`unordered_map`・`deque` などが、要素があっても**エラーなしで `size=0` と表示されます** [実機・画面確認]。回避する設定はありません（4 章）。
3. **Python ありの LLDB 22.1.8 は、MVP の必須条件をすべて満たしました** [実機・画面確認]。変数表示は正しく、日本語のパスの制約もなく、GDB より優れた点もあります。ただし、いま新しく導入する利用者は通常の手順ではこの版を入手できません。22.1.8 だけで成り立つ構成を「LLDB で使える構成」とはみなしません。
4. **起動・Restart・実行世代の管理は、LLDB の Python に依存せずに両版で成立しました** [実機]。LLDB 標準の `platform shell` と `command source` だけで所有者と受け渡しします（7 章）。LLDB を使う場合は、22.1.8 でしか動かない Python の起動フックではなく、この方式を採用候補とします。
5. **W2 で残っていた所有者の異常終了時の回収は解決しました** [実機]。アダプタホストが所有者のロックの解放を待つ方式で、エディタの応答を待たずに 10〜30 ms で孫プロセスまで回収できました。LLDB の両版と GDB のどれにも使えます（9 章）。
6. GDB 方式の残課題も減りました。リダイレクトの失敗は `main` の先頭で検出でき（グローバル変数の初期化やコンストラクタよりは後）[実機]、文字列の `args` は GDB 18.1 のソースでも通ります [公式]（12 章）。一方、GCC 16.1 では `std::unordered_map` の要素の半分が表示されない不具合を新しく見つけました。PoC の補正で直り、GCC 16.2.0 では上流で修正済みです（4.5 節）。

**LLDB へ切り替える条件**: Python を戻した MSYS2 の版（git の 23.1.7-2 以降。調査日の時点で未配布）が配布され、その版で `w3_locals.py states`・`w3_restart.py`・`w3_vscode.py` が 22.1.8 と同じ結果になることです。DBG1 で Windows の部分に着手する直前に 1 度だけ確かめ、満たしていれば切り替えを判断します。GDB と LLDB の両方を正式に対応する必要はありません。

## 2. 検証環境と導入

| 項目 | 値 [実機] |
| --- | --- |
| OS | Windows 11 Home 10.0.26300、システムのコードページ 932 |
| コンパイラ | `C:\msys64\ucrt64\bin\g++.exe`、g++ 16.1.0（Rev5）。変更なし |
| GDB | 17.2-1。変更なし |
| VS Code | 1.150.0（commit `c1c08d4bc39acf595a956a93846b9cd257d466af`）。一時プロファイルだけを使用 |
| LLDB（Python あり） | `mingw-w64-ucrt-x86_64-lldb` **22.1.8-1**。`C:\msys64\ucrt64\bin` の `lldb.exe`・`lldb-dap.exe`・`liblldb.dll`（22.1.8） |
| その LLDB の Python | あり（`version -v` が `python: yes`）。3.14.6（MSYS2 の Python）。SB API（`import lldb`）を使用可 |
| LLDB（Python なし） | **23.1.7-1** と依存 DLL を、リポジトリの外の作業ディレクトリに展開。`python: no`、`script` は「built without scripting language support」 |

### 2.1 環境に加えた変更

利用者の承認を得て、パッケージ DB を更新せずに `pacman -S --needed mingw-w64-ucrt-x86_64-lldb` を実行しました。

| パッケージ | 版 | 既存の有無 |
| --- | --- | --- |
| `mingw-w64-ucrt-x86_64-lldb` | 22.1.8-1 | 新規 |
| `mingw-w64-ucrt-x86_64-clang-libs` | 22.1.8-1 | 新規 |
| `mingw-w64-ucrt-x86_64-llvm-libs` | 22.1.8-1 | 新規 |
| `mingw-w64-ucrt-x86_64-libxml2` | 2.15.3-1 | 新規 |

- 追加はこの 4 個だけで、ダウンロード 64.4 MiB、導入後 296.8 MiB です。導入の前後で、ほかのパッケージの版と、`g++`・`gdb`・`libstdc++-6.dll`・`libgcc_s_seh-1.dll`・`libwinpthread-1.dll`・`ld`・`as`・`python` のハッシュは変わっていません。グローバルの `PATH`、VS Code の設定・拡張機能も変えていません。
- 取り消す場合は `pacman -Rs mingw-w64-ucrt-x86_64-lldb` です（実行していません）。
- 23.1.7-1 は、作業用の空の DB とキャッシュで署名を検証してダウンロードし、展開だけしました。MSYS2 には登録していません。lldb-dap 23.1.7 は自分のディレクトリの DLL を使い、被デバッグプロセスは `PATH` の UCRT64 の DLL を使います。

### 2.2 MSYS2 の LLDB の版と Python [公式・実機]

| 版 | UCRT64 の Python | 根拠 |
| --- | --- | --- |
| 22.1.8-1 | あり | 実機 |
| 23.1.3 以降、23.1.7-1 まで | **なし** | 更新のコミット（`d3b2d8f`）が、Clang 系以外の環境で SWIG を無効にし、Python の依存を外した。23.1.7-1 は実機で確認。23.1.6-1 は利用者の報告（[issue 34265](https://github.com/msys2/MINGW-packages/issues/34265)） |
| 23.1.7-2（git のみ） | 戻る見込み | 2026-12-11 のコミット [`c12a728`](https://github.com/msys2/MINGW-packages/commit/c12a72853dae9fb830542b547b39c115ac020e6b)「lldb: restore Python scripting in GCC builds」。調査日の時点で未配布。NOT RUN |

Python の有無は一度失われた実績があるので、LLDB を使う場合は版番号ではなく `version -v` の `python: yes` で判定する必要があります。

## 3. MVP の必須条件の判定

| 優先順位 | 条件 | LLDB 22.1.8 | LLDB 23.1.7-1 | GDB 17.2（保護スクリプト＋W3 の補正） |
| --- | --- | --- | --- | --- |
| 1 | 標準のデバッグ UI と変数表示 | 満たす | **満たさない**（`size=0`） | 満たす |
| 2 | Sample の自動入力 | 満たす | 満たす | 満たす |
| 3 | 別の可視ターミナルなし | 満たす | 満たす | 満たす |
| 4 | stdout・stderr の分離 | 満たす | 満たす | 満たす |
| 5 | 子孫プロセスの回収 | 満たす（ホスト経由） | 満たす（ホスト経由） | 満たす（ホスト経由） |
| 6 | Restart と世代 | アダプタ内で処理 | アダプタ内で処理 | アダプタを作り直す [W2] |
| 7 | 日本語・空白のパス | 制約なし | 制約なし | プログラム・cwd・ソースが日本語だと不可 [DBG0] |
| 8 | セットアップ | 追加の 4 パッケージ。現在の配布では入手できない | 追加の 4 パッケージ | 多くの環境で導入済み |
| 9 | macOS との共通化 | 一部（13 章） | 一部 | 入出力・世代・回収の契約だけ |
| 10 | 可視化への拡張 | 部分取得は可。全件は実用外 | コンテナの子が取れない | 部分取得・全件とも可 |

## 4. 変数表示 [実機]

`m_locals.cpp` を変更せずに g++ でビルドし、スタックを 0x41・0xff・0x00 で埋めてから、宣言前・一部構築・構築途中・構築済みの 4 か所で止めました（12 通り）。

### 4.1 構築済みの値

| 変数 | 22.1.8 | 23.1.7-1 |
| --- | --- | --- |
| `int`・`long long`・`double`・`bool`・`std::string` | 正しい | 正しい |
| `vector`・`vector<vector<int>>`・`vector<string>`・`deque` | 件数と要素が正しい。`indexedVariables` あり | **`size=0`、子なし** |
| `map`・`set`・`unordered_map`・`unordered_set` | 件数と要素が正しい。**macOS の g++-16 で起きた `unordered_*` の誤表示は起きない** | **`size=0`、子なし** |
| `pair`・利用者の `struct`・`class` | 型名だけの表示。展開すれば正しい | 同左（メンバーのコンテナは `size=0`） |
| `queue`・`priority_queue` | 型名だけの表示。`c` を開けば要素が正しい | `c` が `size=0` |
| 空のコンテナ | `size=0` | `size=0`（要素がある場合と区別できない） |

原因: LLDB の libstdc++ 用の処理は Python のクラス（`lldb.formatters.cpp.gnu_libstdcpp.*`）として登録されています。23.1.7-1 でも登録は残りますが実行できず、子が 0 件になり、要約の文字列だけが `size=0` を表示します。`frame variable -R v` の生のメンバー（`_M_start` など）は正しく読めていて、データの読み取りではなく表示の問題です [実機]。Watch 式の `v[1]`・`v.size()` は 23.1.7-1 でも正しい値になります。

### 4.2 実際の競プロの構成（22.1.8）

`w3_acl.cpp`（`bits/stdc++.h`、C++23、ACL）を、atc-rs の既定のフラグ（`-std=c++23 -O2 -Wall -Wextra`）の後にフラグを足してビルドしました。

| 追加したフラグ | 結果 |
| --- | --- |
| `-g -O0` | すべての変数が見える。`array`・`bitset`・`multiset`・`tuple`・`optional`・`string_view`、ACL の `modint`・`dsu`・`fenwick_tree` も表示または展開できる |
| `-g -O0 -gdwarf-4`、`-g -O0 -static`、`-g -O0` と `debug.hpp`（`-DLOCAL -D_GLIBCXX_ASSERTIONS`）、`-g -O0 -D_GLIBCXX_DEBUG` | 同じ。DWARF の版の指定も静的リンクも不要 |
| `-g -Og` | 一部の変数が「optimized out」 |
| `-g`（`-O2` のまま） | 「optimized out」が増え、`vector<vector<Edge>>` が `size=0` と誤表示される |

利用者のフラグの後に `-g -O0` を加える方針で足ります。

### 4.3 未構築の値（22.1.8）

- 12 通りすべてで Locals の取得に成功しました。1 つの変数の失敗が全体に広がることはありません（GDB DAP は保護スクリプトなしでは全体が失敗します）。
- スタックが 0x41 のとき、`map`・`set`・`unordered_*` は `size=4294967295` になります。壊れた値は変数ごとの `<error: …>` や `Summary Unavailable` にとどまります。

| 未構築のコンテナの展開 | 結果 |
| --- | --- |
| VS Code と同じ取り方（100 件ずつ） | 0.1〜0.6 s で応答 |
| VS Code の画面で `m`・`um` を開く [画面確認] | `[0..99999999]` などの範囲の行になり、止まらない。その後の Stop は 0.2 s で終了 |
| 件数を指定しない取得 | **応答が止まる**（20 s 以上、CPU を使い続ける）。`supportsCancelRequest` はあるが `cancel` は効かず、`disconnect` にも 10 s 応答しない |
| 大きい番号からの 100 件（`start: 100000` など） | 同じく止まる。`unordered_map` は 5 s で 2 GiB を超えた |

macOS の応答停止は、`indexedVariables` がなく VS Code が件数を指定しなかったためでした。Windows の 22.1.8 は `indexedVariables` を返すので、通常の操作では起きにくくなっています。それでも、範囲の行を深く開くと止まり得るので、DAP に依存しない強制終了の経路は必要です。アダプタホストの経路では、応答が止まった lldb-dap を 26 ms で子孫ごと回収できました（9 章）。

### 4.4 Watch 式（22.1.8）

| 式 | 結果 |
| --- | --- |
| `v[1]`・`dp[1][2]`・`huge[199999]`・`v.size()`・`m.size()`・`sum + v[1]`・`fw.sum(7)` | 正しい値 |
| **`m[1]`（`map<int, string>`）** | **キー 1 の値ではなく、2 番目の要素 `{2, "two"}` を返す**。LLDB は `[N]` を子の番号として解釈する。`hover` も同じ。エラーにならないので誤解しやすい |
| `m.at(1)`・`pq.top()`・`q.front()` | プログラム中で使われていない関数は「symbol not found」。GDB も評価できない |
| `um["u1"]`・`st.count("a")` | エラー |
| 副作用 | `fw.add(0, 100)` の評価で `fw.sum(7)` が 5 から 105 に変わる。DAP のイベントは出ない（macOS と同じ）。`hover` は関数を呼ばない |

### 4.5 GDB DAP との比較と、GDB の新しい不具合

同じプログラムを `gdb -i=dap` で評価しました。

| 観点 | GDB 17.2 | LLDB 22.1.8 |
| --- | --- | --- |
| `queue`・`priority_queue` | 要素を直接表示 | `c` を開く |
| `map` | キーと値が交互に並ぶ（`[0]=1, [1]="one", …`） | `pair` の行。4.6 節の設定で `(1, "one")` |
| Watch の `v[1]` | `@0x…`（参照の表示） | `2` |
| Watch の `m[1]` | 「Could not find operator[]」 | 誤った要素（4.4 節） |
| Locals の取得 | 1〜4 ms | 最初の停止で約 180 ms、以後約 20 ms |

**GDB の新しい不具合** [実機]: GCC 16.1 の `unordered_map` のプリンタは、`num_children()` が要素数を返すのに、`children()` はキーと値を 1 つずつ並べます。GDB DAP は件数の分しか取らないので、**後半の要素がエラーなしで欠けます**（2 要素なら 1 要素分だけ表示）。W2 の保護スクリプトでは直りません。`w3_safe_printers.py` の補正（`map` の表示を持つプリンタの `num_children` を使わない）で正しくなりました。上流では `2 *` を付ける修正が入り、`releases/gcc-16.2.0` のタグに含まれています。W2 の原因 A（`map`・`set` の `NameError`）も同じタグで直っています [公式: [printers.py](https://github.com/gcc-mirror/gcc/blob/releases/gcc-16.2.0/libstdc%2B%2B-v3/python/libstdcxx/v6/printers.py)]。MSYS2 の現在の GCC は 16.2.0-7 です。GCC 16.2.0 の実機の確認は NOT RUN です。

### 4.6 Python なしでできる表示の改善

`initCommands` の `type summary add` だけで、`pair`・`queue`・`priority_queue`・`stack` を 1 行で表示できました（`p = ("key", 7)`、`m` の子が `(1, "one")`）[実機・画面確認]。コンテナの子を作る処理は Python が必要なので、23.1.7-1 の `size=0` はこの方法では直りません。

## 5. DAP の基本機能 [実機]

| 項目 | 22.1.8 | 23.1.7-1 |
| --- | --- | --- |
| ブレークポイント | 応答もイベントも `verified: true`。VS Code でも検証済みの表示 [画面確認]。**macOS の Apple 版の未検証表示は起きない** | 同じ |
| Step Into・Over・Out、Continue、Call Stack、現在行の矢印 | 動作 [画面確認] | 動作 |
| Pause | 動作。`reason: exception`（`Exception 0x80000003`）になり、デバッガが作ったスレッドで止まる。VS Code では例外の表示になり、`main` を見るにはスレッドを選ぶ。GDB と同じ性質 | 動作。`exception`（`interrupt`） |
| `supportsRestartRequest` | `initialize` の応答にはなく、起動後の `capabilities` イベントで true になる | 同じ |
| `supportsCancelRequest` | true。ただし 4.3 節の停止には効かない | true |
| `terminate` | 能力表になし（`disconnect` を使う） | 同じ |
| 異常終了 | 終了コード 7 をそのまま通知。`abort()` と NULL への書き込みは `stopped`（`exception`）で、`main` の行まで見える。Continue しても終了しないので Stop が必要 | 同じ |
| プロセスの構成 | lldb-dap が直接デバッグする | `lldb-server.exe` を子として起動し、そちらがデバッグする |

## 6. 標準入出力と名前付きパイプ [実機]

### 6.1 起動方法

| 方法 | 22.1.8 | 23.1.7-1 | 世代の分離 |
| --- | --- | --- | --- |
| A. `stdio` | 動作。ファイルも名前付きパイプも可 | 同じ | 名前が固定で、Restart の前に所有者と受け渡しする機会がない（7.1 節） |
| B. `launchCommands`＋Python の起動フック | 動作 | 不可（Python なし） | 可 |
| C. `launchCommands`＋`platform shell`・`command source`（`script` 方式） | **動作** | **動作** | 可 |
| `preRunCommands` の `target.input-path` など | 動作 | 同じ | 不可（Restart で再実行されない） |
| 配列の `args` に `<` など | 不可（ただの引数になる） | 同じ | — |
| 指定なし | プログラムは擬似コンソールの入力を待ち続ける | 同じ | — |

B は macOS 用のフックをそのまま使うと 0xC0000135（DLL が見つからない）で失敗しました。スクリプトから作った起動情報には環境変数が入らないためで、`w3_lldb_gen.py` で親の環境を加えると動きました。

### 6.2 バイト列・出力

| 検証 | 結果（両版） |
| --- | --- |
| 複数行、空の入力、CRLF、Ctrl-Z、NUL と非 UTF-8 のバイト | 通常実行（パイプ）と、プログラムが読むバイト数・ハッシュ・EOF が一致。A・B・C のどれでも同じ |
| cwd | 指定した Contest 相当のディレクトリ。成果物の置き場所とは別 |
| 停止中の出力 | `endl` までの `cout` と `cerr` は届く。`printf` と `endl` のない `cout` は、次のフラッシュまで届かない。`sync_with_stdio(false)` では `printf` が最後にまとまる。通常実行のパイプと同じ性質で、仕様上の制限とする |
| stdout・stderr に各 20 MiB を同時に出力 | 1 s 未満で正常終了。各 8 MiB を保持し、12,583,232 バイトの切り捨てを記録 |
| 無限の出力 | 2 s で 1.2 GiB（22.1.8）・1.9 GiB（23.1.7-1）を読み捨て。Pause 中は増えず、Continue で再開。`disconnect` の後 14 ms・120 ms で消えた |
| 読み手（所有者）が先に閉じる | プログラムは止まらず正常終了。もう片方は正常に届く |
| 接続前の取消 | 1 ms で取消。後から起動しても古い受け口にはつながらない |
| 別ターミナル | 作られない。VS Code の `window.terminals` は開始前・停止中・終了後とも 0 |

W2 の読み手（`w2_pipe_server.py`。DACL、最初のインスタンスだけ、リモート拒否、取消）を変更せずに使えました。パイプを開くのは、22.1.8 では lldb-dap、23.1.7-1 では lldb-server です。被デバッグプロセスではないので、接続元の PID から世代を判断できない点は GDB と同じです。

### 6.3 リダイレクトの失敗

**LLDB も、開けないリダイレクト先をエラーなしで無視します**（両版）。GDB と違い、失敗した系統だけが擬似コンソールに付きます。stdin がないとプログラムは入力を待ち続け、stdout・stderr は Debug Console に流れます。`launch` の応答はどの場合も成功です。

`script` 方式では、次の形で**プログラムを入口から続行する前に**検出できました（両版）。`main` より前の停止ですが、グローバル変数のコンストラクタを持つプログラムで、実行より前であることは個別に確かめていません（NOT RUN）。

1. `process launch -s` で、入口で止めた状態で起動する。
2. 所有者は、その世代の stdout・stderr の両方に接続があったときだけ目印を書く。
3. 確認用のコマンドが目印を見て、成功したときだけ `checked.lldb` を書く。次の `!command source checked.lldb` が失敗すれば `launch`（または `restart`）の失敗になる。

入力ファイルは、起動の直前に要求側が存在と種類を確かめます。

## 7. Restart と実行世代

### 7.1 lldb-dap の Restart（両版）[実機]

| 項目 | 結果 |
| --- | --- |
| 再実行されるもの | **`launchCommands` だけ**。`initCommands`・`preRunCommands`・`postRunCommands` は最初の 1 回だけ（macOS と同じ） |
| アダプタ・`DebugSession.id`・Tracker・`createDebugAdapterDescriptor`・`resolveDebugConfiguration` | 作り直されない。すべて 1 回 |
| イベント | 新しい `process` が来る（macOS では来ない）。古い世代の `exited`・`terminated` は来ない |
| 入力 | 先頭から読み直す |
| `stdio` だけの場合 | 同じ名前のパイプを開こうとする。受け口がなければ、**エラーなしで Debug Console に出力しながら実行する**。古いパイプには混ざらないが、所有者は新しい世代を知らない |

### 7.2 Python を使わない世代の受け渡し（`script` 方式）

`launchCommands` は次の 4 つです。アダプタの起動のたびに拡張機能が組み立て、要求ファイルからは受け取りません。

```text
platform shell -h -t 20 -- %ATC_W3_ARM%
!command source -e true -s true "<session>\\launch.lldb"
platform shell -h -t 10 -- %ATC_W3_CHECK%
!command source -e true -s true "<session>\\checked.lldb"
```

1. 1 行目は、所有者への要求を行うコマンド（PoC は `w3_owner.py arm`、製品では atc-rs のサブコマンドの想定）を実行します。古い `launch.lldb`・`checked.lldb` を消し、`gen/<n>.request` を排他作成し、所有者が世代 `n` の受け口を用意して `gen/<n>.ready` を書くのを待ち、`launch.lldb` を書きます。
2. `launch.lldb` の中身は、その世代のパイプ名・cwd・環境変数・引数を持つ `process launch -s …` の 1 行です。
3. 3・4 行目は 6.3 節の接続の確認です。

| 場合 | 結果（両版） |
| --- | --- |
| Restart | 世代 1 は停止中までの出力、世代 2 は全出力。混ざらない。応答まで 0.8 s（22.1.8）・0.3 s（23.1.7-1）。大半は PoC の Python の起動時間 |
| 所有者が拒否 | `restart` が失敗し、古いプロセスは終了済み、新しいプロセスは起動しない |
| 所有者が応答しない | 期限（PoC は 5 s）の後に `restart` が失敗。同上 |
| 世代 2 の stderr の受け口がない | `restart` が失敗し、新しいプロセスは入口で止まったまま続行しない |

試したどの場合も、古い世代の受け口で実行が続くことはありませんでした。VS Code では、拡張機能が `restart` の失敗、または期限内に要求が増えないことを見て `stopDebugging` を呼び、セッションを終えました [実機]。

実装上の注意（両版で確認）:

- `platform shell` は、コマンドが 0 以外で終わっても LLDB の成功として扱います。`command source` の中の失敗も外に伝わりません。`!` が効くのは、`command source` がファイルを開けない場合です。このため、成功したときだけファイルを書く形にします。
- Windows の `platform shell` は、空白を `\` でエスケープしてから `cmd.exe` に渡すので、**空白を含む引数を渡せません**。コマンド全体をアダプタの環境変数に入れ、`cmd.exe` に展開させると、空白・日本語のパスでも動きました。
- `-s true` を付けると、パイプ名などが Debug Console に出ません。
- **前の世代の成功ファイルの再利用**（未対策）: `launchCommands` は Restart でも同じ文字列なので、`launch.lldb`・`checked.lldb` の名前を世代ごとに変えられません。PoC は要求側（`arm`）が最初に古いファイルを消しますが、`arm` 自体が起動できない場合（実行ファイルがない、展開に失敗したなど）は消えずに残り、前の世代のコマンドが実行され得ます。この場合は試していません（NOT RUN）。製品では、使い終えた時点と世代の失効時に所有者側でも消し、内容を世代と照合する必要があります。
- 引用符と環境変数の展開は OS で違います。macOS で使う場合は別に確かめ、検証済みの Python の起動フックも候補として残します。

### 7.3 方式の比較

| 方式 | 評価 |
| --- | --- |
| `script` 方式（Python なし） | **LLDB を使う場合の採用候補**。両版で成立 |
| Python の起動フック | 22.1.8 だけで成立。LLDB 全般の方式としては採用しない |
| アダプタの再生成 | GDB DAP はこの形 [W2]。lldb-dap では能力の書き換えが必要で、不要な複雑さ |
| Restart を終了に切り替える | 失敗時の安全策として拡張機能が持つ |

## 8. VS Code の実機 [実機・画面確認]

隔離した VS Code（一時の `--user-data-dir`・`--extensions-dir`）と `vscode-ext-w3` で確かめました。Workspace は `ws 作業`（日本語と空白）、成果物はセッションのディレクトリ、cwd は Workspace です。

| 項目 | 結果（22.1.8） |
| --- | --- |
| `startDebugging`、`DebugAdapterDescriptorFactory`、Tracker、`customRequest` | 動作 |
| ファイルプロトコル | 2 ウィンドウの片方だけが受け持つ。古い要求、未知の版、別の Workspace、セッション外のプログラム（`cmd.exe`）を拒否。W2 と同じ |
| 矢印、Locals、`vector`・`map`・`unordered_map` の展開、Call Stack、Debug Console | 画面で正常。ターミナルは作られない |
| ステップ、Watch 式、部分取得、Restart、開始直後の取消、Stop | 動作 |

23.1.7-1 では、起動・停止・Restart・所有者の消失時の回収は動作しました。変数は画面でも `v = size=0`、`huge = size=0` などになりました。

## 9. プロセスの回収と所有者の寿命

### 9.1 アダプタホストの改良（`w3_adapter_host.py`）

W2 のホストと次の点が違います。DAP を読まない点は同じです。

| 点 | 内容 |
| --- | --- |
| 所有者の消失の検知 | 所有者が `owner.alive` のバイト範囲ロック（`LockFileEx`）を持ち、ホストの別スレッドが待つ。Windows は所有者のプロセスがどう終わってもロックを解放する。所有者が遅い・一時停止しているだけなら解放されない |
| 強制終了の経路 | 所有者が自分でロックを放せば、同じ経路でセッションを終えられる。DAP にもエディタにも依存しない |
| Job との関係 | ホストは Job の外に残り、アダプタを停止状態で作って Job に入れてから再開する（`src/runner.rs` と同じ手順） |
| 回収の確認 | Job を終了させ、Job の中のプロセスが 0 になってから終わり、`adapter-<n>.lock` を放す。**ただし、ロックが空くことだけでは回収済みとは言えない**。ホスト自身が異常終了した場合もロックは空く。PoC は確認を 10 秒で打ち切った場合もロックを放し、確認できたという記録も残さない |

### 9.2 結果 [実機]

被デバッグプロセスが子と孫を起動し、ブレークポイントで止まった状態から終わらせました。生存は、実行中に開いたハンドルで判定しています。

| 終わり方 | LLDB 22.1.8 | LLDB 23.1.7-1 | GDB 17.2 |
| --- | --- | --- | --- |
| ホストなし（`disconnect`、アダプタの強制終了、stdin を閉じる、被デバッグプロセスの正常終了） | **子・孫が残る** | 同じ | 子・孫が残る（`disconnect` で確認） |
| ホストあり、`disconnect` | 約 0.7 s ですべて消える | 約 1.0 s | 15 ms |
| アダプタの強制終了 | 5 ms | 11 ms | 6 ms |
| ホストの強制終了 | 11 ms | 11 ms | 5 ms |
| 被デバッグプロセスの正常終了（子・孫が残った状態） | セッションの終了時に消える | 同じ | 同じ |
| **所有者の強制終了**（停止中・実行中） | 16 ms・11 ms | 16 ms・16 ms | 10 ms・11 ms |
| 所有者がロックを放す | 15 ms | 21 ms | 16 ms |
| 応答が止まったアダプタ | 26 ms | —（この版では停止を再現できない） | NOT RUN |
| 起動途中に所有者が消える（0〜800 ms の 9 点） | 残りなし | 残りなし | 残りなし |
| 所有者がいない状態での開始 | アダプタを起動せずに終わる（終了コード 4） | 同じ | 同じ実装 |
| 所有者を一時停止（3 s） | 何も終わらない | 同じ | 同じ |
| 子が `CREATE_BREAKAWAY_FROM_JOB` で離脱を試みる | 離脱できず、回収される | 同じ | NOT RUN |

VS Code では（22.1.8）、Stop 215 ms、アダプタ・ホスト・Extension Host の強制終了で約 95 ms、本体の強制終了で 42 ms、所有者の強制終了で 21 ms（いずれも終了操作の時間を含む）で、すべて消えました。所有者の消失では、VS Code のセッションも自動で終わりました。

lldb-dap・lldb-server・`conhost.exe`・被デバッグプロセス・子・孫は、すべて Job に入っていました。`JOB_OBJECT_LIMIT_BREAKAWAY_OK` を付けないので、macOS の `setsid` に当たる離脱はできません。

**PID だけに頼れない実例**: 調査中、プロセス木の列挙に無関係な常駐プロセスが混ざりました。その親の PID が、PoC が起動したアダプタに再利用されていたためです。そのプロセスには影響していません。PoC は、子が親より後に作られたことも照合するように直しました。製品でも、保存した PID や親の PID だけで終了対象を決めない規則（W2 4.4）を守る必要があります。

### 9.3 区別する状態

| 状態 | 根拠 |
| --- | --- |
| 所有者が終了した | `owner.alive` のロックが解放された |
| アダプタが終了した | ホストが子の終了を知る。拡張機能の `onExit` は補助 |
| デバッグ対象が終了した | `exited`。補助としてパイプの切断 |
| 子孫が回収された | ホストが Job が空になったことを確かめて終わった。ロックが取れることだけでは、ホストの異常終了と区別できない。製品では正常回収の記録を残し、正常回収・異常終了・回収未確認を分ける（[ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md) 12.2） |
| 受け口が閉じた | 所有者が世代の読み手を閉じた |
| 資源を削除できる | 上の 3 つ（子孫の回収、受け口、所有者のロック）がそろい、`gen/<n>.request` だけがあってアダプタのロックが一度も作られていない状態ではない。Windows では実行ファイルの削除の成否も確認に使える |

VS Code の `onDidTerminateDebugSession` は、アダプタの終了より先に来ることがありました。セッションの終了とアダプタの終了を同じものとして扱えません。

## 10. パス [実機]

| 条件 | LLDB（両版） | GDB 17.2 [DBG0] |
| --- | --- | --- |
| 日本語と空白のプログラム・cwd | 動作 | 失敗 |
| 日本語のソース（ブレークポイント、停止位置のパス） | 動作 | 失敗 |
| 日本語の入力・出力ファイル、セッションのディレクトリ | 動作 | リダイレクト先だけ動作 |
| コードページ 932 で表せない文字（`한국어 é`）のソース・cwd | 動作 | NOT RUN |
| ドライブ文字の大小、`/` と `\`、ファイル名・ディレクトリ名の大小の違い | 動作 | ドライブ文字と区切りは動作 |
| ビルドとブレークポイントで、ジャンクションと実体が食い違う | **ブレークポイントが効かない**（macOS のリンクと同じ）。両方が同じ表記なら動作 | 未確認 |

- コンパイラ側: g++ 16.1.0 は、コードページが 932 でも、デバッグ情報のパスを UTF-8 で書きます。`as`・`ld` が非 ASCII の出力パスを開けない制約（W2 8.1）は残るので、**LLDB でも、バイナリとコンパイラの `TEMP` は ASCII の場所に置く**必要があります。ソースと cwd は日本語のままで構いません。
- `-fdebug-prefix-map` と lldb-dap の `sourceMap` の組み合わせも動作しました。今回の条件では不要です。
- 既存の runner の `TEMP` の問題（W2 8.2）は修正していません。

## 11. DLL と環境変数 [実機]

| アダプタの `PATH` | 設定なし | `env` の `PATH`、または `launch.lldb` の `-E PATH=…` |
| --- | --- | --- |
| UCRT64 が先頭 | UCRT64 の `libstdc++-6.dll` | 同じ |
| Git の `mingw64\bin` が先頭（Git Bash から起動した状態） | **Git の `libstdc++-6.dll`** | UCRT64 |
| ツールチェーンなし | 起動に失敗 | UCRT64 |

- 両版で同じです。被デバッグプロセスはアダプタの環境を引き継ぐので、VS Code をどこから起動したかで DLL が変わります。GDB と同じ問題です。
- lldb-dap 自身の DLL は、自分のディレクトリから解決します。
- 通常の起動と環境変数を比べると、違いは指定した追加分だけでした。LLDB の `env` は追加・上書きで、GDB DAP の `env` は全体の置き換えです。
- 対策: 拡張機能がアダプタを起動するときに、そのプロセスの `PATH` だけを設定します。グローバルの `PATH` の変更も静的リンクも不要です。所有者が通常実行の `PATH` を渡せば、通常実行と同じ DLL にそろえられます。

## 12. GDB DAP の残課題への効果

W3 は LLDB の比較が目的ですが、GDB を採用するために残っていた課題にも結果が出ました。

| 課題 | 結果 |
| --- | --- |
| 所有者の異常終了時の回収 | 解決。9 章のホストと所有者のロックが GDB でも動作 [実機] |
| リダイレクトの失敗を報告しない | `stopAtBeginningOfMainSubprogram: true` で `main` の先頭に止め、両方のパイプの接続を確かめると検出できた [実機]。すべて開けたときは両方が接続、入力がないときは両方とも未接続、stderr がないときは片方だけ。接続がそろわなければ終了し、そろえば自動で続行する形にできる。**グローバル変数の初期化やコンストラクタは `main` より前に実行されるので、利用者のコードが動く前の保証にはならない**。自動の続行では、利用者自身のブレークポイントを飛ばさない設計が要る。VS Code での見え方は NOT RUN |
| 文書にない文字列の `args` | MSYS2 の現在の版である GDB 18.1 のソースでも、`launch` の型検査と代入は 17.2 と同じ [公式: [launch.py](https://github.com/gnutools/binutils-gdb/blob/gdb-18.1-release/gdb/python/lib/gdb/dap/launch.py)・[typecheck.py](https://github.com/gnutools/binutils-gdb/blob/gdb-18.1-release/gdb/python/lib/gdb/dap/typecheck.py)。読み取り専用のミラー]。実機は NOT RUN |
| 保護スクリプト | 継続して必要（未構築の値のため）。`unordered_map` の補正を加える（4.5 節） |
| 非 ASCII のパス | 変わらず制約あり。開始時に拒否する（W2 8.4） |

## 13. 共通アーキテクチャの比較

### 13.1 案 A と案 B

案 A は Windows が GDB DAP・macOS が Apple 版 lldb-dap、案 B は両 OS とも lldb-dap です。

| 観点 | 案 A | 案 B |
| --- | --- | --- |
| 変数表示 | 良い（保護スクリプトが必要） | **現在の配布版は不可**。Python ありなら良いが、`m[1]` の誤解に注意 |
| 入出力の信頼性 | 失敗を `main` の先頭で検出できる（コンストラクタの実行よりは後） | 失敗を入口で検出できる（`main` より前） |
| 起動設定の安定性 | 文書にない挙動に依存（17.2 で実機、18.1 はソースで確認） | 文書にある `launchCommands`。ただし `platform shell` と `command source` の細かい挙動に依存 |
| Restart | アダプタを作り直す。世代の要求は拡張機能 | アダプタ内。世代の要求は `launchCommands` |
| 回収 | 同じホスト | 同じホスト |
| 日本語のパス | 開始時に拒否 | 制約なし（成果物だけ ASCII） |
| 追加の導入（Windows） | なし（多くの環境） | 4 パッケージ、約 297 MiB |
| 補助スクリプト | GDB の Python（保護スクリプト） | `script` 方式ならなし |
| 配布の安定性 | GDB は Python ありで配布され続けている | Python が外れた期間がある |
| 長期の保守 | 2 種類のアダプタの検証 | 1 系統だが、Apple 版・MSYS2 版で別の検証が必要 |

### 13.2 統一で実際に減るもの

| 部分 | 共通化の程度 |
| --- | --- |
| Debugger Service、状態遷移、世代の確定、入力スナップショット、出力の上限、ファイルプロトコル、拡張機能の大部分 | **どちらの案でも共通**。アダプタに依存しない |
| 名前付きパイプと FIFO、Job Object とグループガード、ロック | **どちらの案でも OS 別** |
| 起動設定の組み立て | 案 B なら `launchCommands` の形をそろえられる。ただし `script` 方式が Apple 版（LLVM 17 相当）で動くかは NOT RUN で、シェルの展開（`%VAR%` と `$VAR`）と引用は違う |
| 世代の要求元 | 案 B ならどちらも `launchCommands`。案 A では拡張機能と `launchCommands` の 2 か所 |
| 変数の表示・検証 | 案 B でも共通にならない。libc++ と libstdc++ で処理も不具合も違う |
| イベントの違い | 案 B でも残る。`process` は Windows の Restart で来て macOS では来ない。`indexedVariables` の有無、古い参照の扱いも違う |

統一で減るのは、主に起動設定の変換 1 系統、GDB の保護スクリプト、非 ASCII の拒否です。OS 別の部分と表示の検証は減りません [推定]。変数表示の条件を崩してまで統一する利点はありません。

### 13.3 推奨する MVP の構成（暫定）

| 層 | Windows | macOS |
| --- | --- | --- |
| アダプタ | GDB DAP（文字列の `args`、`stopAtBeginningOfMainSubprogram` での接続の確認） | Apple 版 lldb-dap |
| 補助 | 保護スクリプト（`unordered_map` の補正込み） | 起動フック（Python）。`script` 方式が動けば置き換える候補 |
| 世代の要求 | 拡張機能の `createDebugAdapterDescriptor` | `launchCommands` |
| 出力 | 名前付きパイプ | FIFO |
| 回収 | アダプタホスト（所有者のロックを待つ） | アダプタホスト＋グループガード |
| 非 ASCII のパス | 開始時に拒否、成果物は ASCII | 制限なし |
| 共通 | 所有者が世代を確定し、応答がなければ起動しない。起動時の停止で受け口がそろっていなければ続行しない。DAP に依存しない強制終了の経路を持つ | 同左 |

起動設定の変換層を分けておけば、条件がそろったときに Windows を LLDB に替えても、Service・拡張機能の大部分・ホスト・パイプは変わりません。

## 14. 可視化に向けた確認（22.1.8）[実機]

| 項目 | LLDB 22.1.8 | GDB 17.2 |
| --- | --- | --- |
| `stopped`・`stackTrace`・`scopes`・`variables`・`evaluate` を `customRequest` で取得 | 可 | 可 [W2] |
| 2×10^5 要素の `vector` の 3 件（`start: 150000`） | 0.6〜1.3 ms | 0.2 ms |
| 先頭の 100 件 | 34 ms | 1.1 ms |
| 全件 | **67 s で 2 GiB を超えて打ち切り**（最大 3.7 GiB） | 2.3〜2.5 s、約 340 MiB |
| 再開後、次の停止で変数を取り直す前の古い参照 | エラーにならず空の一覧 | エラー [DBG0] |
| **次の停止で変数を取り直した後の古い番号** | **同じ番号が新しい停止の変数に割り当て直され、古い番号で新しい値が返る** | 再開のたびに番号を 1 から振り直す実装（`varref.py`）なので、同じ問題が起こり得る |
| コンテナの子（23.1.7-1） | 取れない（`size=0`） | — |

macOS の Apple 版は番号が増え続けるので、古い番号は空になるだけでした。Windows では番号が再利用され、**古い参照が別の停止の値を返します**（22.1.8 は実機、GDB 17.2 は実装で確認）。DBG0 の「GDB では古い参照がエラーになる」は、次の停止の前に限った結果です。atc-rs が StopEpoch を持ち、古い停止の参照を使わず、遅れた応答を捨てる方針は必須です。取得予算、件数の指定、関数を呼ばない取得、アダプタ非依存のスナップショット、可視化層の分離も維持します。

## 15. 残課題の分類

| 分類 | 事項 |
| --- | --- |
| MVP の成立を妨げる問題 | GDB 方式ではなし。LLDB 方式では、現在の MSYS2 の配布版に Python がないこと |
| DBG1 で解決する問題 | `main` の先頭での接続の確認を VS Code に組み込む形（利用者のブレークポイントとの区別、自動の続行）。アダプタホストと所有者のロックの製品形（atc-rs のサブコマンド、正常回収の記録）。GDB 18.1・GCC 16.2.0 の確認は、現在の環境の更新を必須とせず、必要なら隔離した環境か承認を得た環境で行う。macOS で `script` 方式が動くか。LLDB の 23.1.7-2 以降の確認（1 回だけ） |
| 製品実装時に解決する問題 | 非 ASCII のパスの開始時の拒否と成果物の置き場所。アダプタに渡す `PATH` の決め方。セッションの資源の後始末の順序（9.3 節）。状態通知の回収・順序・上限。ジャンクション経由で開いた Workspace の扱い。拡張機能の配布 |
| MVP 後に対応可能な問題 | Windows の LLDB への切り替え（1 章の条件）。切り替える場合は、起動前の `python: yes` の確認、`pair` などの要約の設定、`m[1]` の注意書き。Pause が例外と表示される点。独自可視化 |
| 非対応として明示する条件 | Windows で日本語などを含むソース・Contest のパス（GDB 方式）。Python のない LLDB。`-O2` や `-Og` のままの正確な変数表示。flush されていない出力の停止中の表示。件数を指定しない巨大なコンテナの取得 |

## 16. 再現手順

資料は [poc/README.md](poc/README.md) の「DBG0-W3（Windows の lldb-dap）」にあります。`<work>` はリポジトリの外のディレクトリ、`<poc>` は `<work>\dbgw3 poc` です。

```powershell
python -I -B docs\internal\debugger\poc\scripts\w3_prepare.py <work>
```

```powershell
python -I -B docs\internal\debugger\poc\scripts\w3_locals.py "<poc>" 22 states
```

```powershell
python -I -B docs\internal\debugger\poc\scripts\w3_restart.py "<poc>" 22 restart=script refuse=script silent=script fault=script:no-stderr
```

```powershell
python -I -B docs\internal\debugger\poc\scripts\w3_vscode.py <work> 22 steps restart owner_killed screen
```

## 17. 未検証事項（NOT RUN）

- MSYS2 の LLDB 23.1.7-2（Python を戻した版）と、22.1.8・23.1.7-1 以外の版。
- GDB 18.1 と GCC 16.2.0 の実機での動作（ソースだけ確認）。
- グローバル変数のコンストラクタを持つプログラムでの、起動時の停止と出力の順序。
- 要求側のコマンド自体が起動できない場合の `script` 方式の動作（7.2 節）。
- Windows の lldb-dap の Restart で、旧世代が起動した子・孫がアダプタの終了まで残るか。
- `script` 方式の macOS での動作。
- `stopAtBeginningOfMainSubprogram` を使う確認の、VS Code の画面での見え方。
- シンボリックリンク経由のパス（ジャンクションだけ確認）。
- 通常の VS Code（拡張機能開発用でないウィンドウ）での Extension Host の異常終了後の自動再起動。
- CodeLLDB、LLVM の公式配布物の lldb-dap、VS Code の「LLDB DAP」拡張機能。新しいアダプタの比較は行わない方針です。
- 別の利用者アカウントからの名前付きパイプへのアクセス。
