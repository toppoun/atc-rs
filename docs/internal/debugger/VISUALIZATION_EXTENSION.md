# DBG0: 将来の独自可視化への拡張経路

開発者向け。MVP には含めません。可視化エンジン、変数の履歴、独自描画、プラグイン機構は実装していません。表記は [OVERVIEW.md](OVERVIEW.md) と同じです。

## 1. 対象

一次元配列、二次元配列・DP テーブル、グラフ・隣接リスト、BFS・DFS の訪問状態、Union-Find、セグメント木、Fenwick Tree、変数の変化履歴。

## 2. DAP で取得できる情報（GDB DAP、Windows）

| 情報 | 結果 |
| --- | --- |
| `stopped` イベント | reason（`breakpoint`・`step`・`function call`・`stopped`）、`threadId`、`hitBreakpointIds` [実機] |
| `stackTrace` | フレーム名、行、ソースのパス、命令アドレス。`levels` で範囲を指定 [実機] |
| `scopes` | Locals と Registers。`namedVariables` で件数がわかる [実機] |
| `variables` | 名前・型・値・子の参照（`variablesReference`）、`indexedVariables`。`start`・`count` で部分取得できる [実機] |
| `evaluate`（`watch`） | 式の値と子の参照。関数呼び出しを伴う式は被デバッグプロセスを一時的に動かす（`continued` → `stopped(function call)`）[実機] |
| 参照の寿命 | Continue 後に古い `variablesReference` は `invalid variablesReference` [実機]。DAP の規定でも、参照は停止中だけ有効で、再開で無効になる [公式] |
| 二次元 vector | 外側 6 行の参照、各行 3 要素を取得 [実機] |

拡張機能の `DebugSession.customRequest` から、VS Code 本体と同じセッションに対して上の要求を送れました [実機]。

### 2.1 macOS の Apple 版 lldb-dap（DBG0-M）

2026-12-12 の macOS 実機の結果です（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 5〜7 章）。表記は同文書の [macOS実機] にあたります。

| 情報 | 結果 |
| --- | --- |
| `stopped` イベント | reason（`breakpoint`・`step`・`exception`）、`threadId`、`hitBreakpointIds`。Pause も `exception`（`signal SIGSTOP`）になる |
| `stackTrace`・`scopes`・`variables` | 名前・型・値・`indexedVariables`。コンテナは `size=N` の要約と子 |
| 部分取得 | 2×10^5 要素の vector で `start: 150000, count: 3` が 0.3 ms、先頭 100 件が 6.7 ms、件数指定なしの全件は 10.9 s |
| 参照の寿命 | 停止ごとに新しい番号（増え続ける）。**古い `variablesReference` は Continue 後もエラーにならず、空の一覧を返す**ので、失効をアダプタの応答で判定できない |
| `evaluate`（`watch`） | `a[i]`・`dp[i][j]`・`a.size()`・`sum + a[i]` が動作。関数呼び出しは被デバッグプロセスの中で実行されるが、`continued`・`stopped` は出ない。副作用のある呼び出し（`fw.add(0, 100)`）の後は値が変わる |
| `evaluate`（`hover`） | 変数のパスだけで、関数を呼ばない。自動取得に使える候補 |
| 未構築のコンテナ | 件数指定なしで展開すると 60 秒以上応答しない（`supportsCancelRequest` なし）。自動取得は件数を必ず指定する |

macOS の結果から、可視化の取得では (1) 停止の世代（StopEpoch）を atc-rs 側で持ち、古い停止の応答を捨てる、(2) 件数を必ず指定し、取得予算を決める、(3) 関数呼び出しを伴う `evaluate` を使わず、`hover` 相当か `variables` だけを使う、の 3 点が両アダプタで必要です。

### 2.2 Windows の lldb-dap（DBG0-W3）

2026-12-12 の LLDB 22.1.8 の実機結果です（[WINDOWS_LLDB_COMPARISON.md](WINDOWS_LLDB_COMPARISON.md) 14 章）。

| 情報 | 結果 |
| --- | --- |
| 部分取得 | 2×10^5 要素の 3 件で約 1 ms、100 件で 34 ms。件数指定なしの全件は 67 s で 2 GiB を超えたため打ち切り（GDB 17.2 は約 2.4 s・約 340 MiB） |
| 参照の寿命 | **番号が停止ごとに再利用される**。次の停止で変数を取り直した後に古い番号を使うと、別の停止の値が返る。GDB DAP も再開のたびに番号を振り直す実装 |
| 未構築のコンテナ | `indexedVariables` が 4294967295 になる。件数を指定しない取得や、大きい番号からの取得で応答が止まり、`cancel`・`disconnect` も効かない |
| `map` の Watch 式 | `m[1]` はキーの検索ではなく 2 番目の子を返す。可視化では式ではなく変数の木をたどる |
| Python のない LLDB（23.1.7-1） | libstdc++ のコンテナの子を取得できない |

古い参照は、エラーにも空にもならず、正しそうな別の値を返す場合があります。StopEpoch による失効と、遅れた応答の拒否は、どのアダプタでも必須です。

## 3. アクセス経路の比較

| 経路 | 内容 | 評価 |
| --- | --- | --- |
| VS Code 拡張機能経由 | Tracker で `stopped` を受け、`customRequest` で取得し、atc-rs に送る | MVP の構成 B の延長。VS Code 専用 |
| DAP プロキシ経由（構成 C） | atc-rs がエディタとアダプタの間で `stopped` を見て、自分の要求を挿入する | エディタに依存しない。`seq` の付け替えと応答の振り分けが必要 |
| 独立した DAP クライアント | 別のクライアントが同じアダプタに接続する | 不可。GDB DAP は stdio の 1 接続で、DAP は 1 セッション 1 クライアントの前提で書かれている [公式（明文の規定はない）] |
| デバッガの API を直接使う（構成 D） | GDB の Python、LLDB の SB API | DAP にない情報（型の詳細、メモリの一括取得）が必要になった場合だけ |

同じセッションを複数のクライアントが独立して操作することは前提にしません。

## 4. アダプタ非依存のスナップショット（案）

```text
StopEpoch { session, generation, stop_seq }     // 停止ごとに増える
Frame { epoch, index, function, source, line }
Value { epoch, path: ["dp", "[2]", "[1]"], type_name, display, child_count: Option<u64>, handle: Option<ChildHandle> }
ChildHandle { epoch, adapter_reference }        // epoch が古ければ使わない
```

- 取得はすべて StopEpoch に結び付け、再開（`continued`・`continue` の要求）を観測したら、その世代の取得を打ち切って結果を捨てる。遅れて届いた応答も世代で捨てる。
- 子は遅延取得する。件数（`indexedVariables`）を先に取り、表示する範囲だけ `start`・`count` で取る。1 回の停止あたりの要求数・要素数の予算を設ける。
- 値の表示は文字列のまま保持し、数値として扱う場合だけ解析する。GDB では参照を返す式が `@0x…` になる [実機] ので、可視化は式の評価より変数の木をたどる方を優先する。
- 関数呼び出しを伴う `evaluate` は被デバッグプロセスを動かす [実機] ので、可視化からは使わない（`a.size()` ではなく `indexedVariables` を使う）。
- 可視化層は GDB・LLDB のメッセージを直接見ず、このスナップショットだけを扱う。アダプタごとの差（GDB の `std::vector of length N`、LLDB の表示）は変換層で吸収する。

## 5. 利用者による指定

`vector<vector<int>>` が DP テーブルか隣接リストかは型だけで判断できません。利用者が対象の変数と表示方式を指定する形を想定します。

```toml
# 例（未確定）
[[view]]
expr = "dp"
kind = "table2d"

[[view]]
expr = "g"
kind = "adjacency"
visited = "seen"
```

指定の置き場所（ソースのコメント、Contest ごとの設定、TUI での一時指定）は未定です。ソースのコメントを読む場合も、利用者のソースは変更しません。

## 6. コストとリスク

| 項目 | 内容 |
| --- | --- |
| 巨大なコンテナ | 2×10^5 要素の vector を毎回すべて取ると遅い。部分取得と予算で抑える。GDB の部分取得は動作した [実機]。LLDB は能力表に記載がないが、macOS の Apple 版 lldb-dap で `start`・`count` が動作し、全件は 10.9 s かかった（DBG0-M） |
| VS Code 本体の要求との競合 | 停止ごとに VS Code も `threads`・`stackTrace`・`scopes`・`variables` を送る [実機]。追加の要求は順に処理されるが、遅延が増える |
| プリティプリンタの失敗 | 1 つの変数の失敗で一括の要求が失敗する（GDB DAP）[実機]。1 件ずつの取得に切り替える |
| 変数の履歴 | 停止ごとにスナップショットを保存すると、件数とサイズが増える。指定した変数だけ、上限付きで保持する |
| 再開後の遅延応答 | 世代で捨てる |
| `invalidated` イベント | 対応するアダプタでは再取得の合図に使える [公式] |
| 1 変数の失敗の波及（W2） | GDB DAP では、GCC 16.1 の libstdc++ の map・set のプリンタの不具合や未構築の値で、一括の `variables` 要求全体が失敗する [実機]。スナップショットの取得は保護スクリプトを前提にし、失敗した変数だけを `<error>` として扱う |
| VS Code の部分取得（W2） | VS Code は名前付きの変数を部分取得せず、`indexedVariables` だけを分割して取得する [公式]。可視化側の取得は VS Code の要求と独立に予算を決める |

## 7. 推奨する経路

1. MVP（構成 B）の拡張機能に、停止ごとのスナップショットの取得を足し、atc-rs へ送る経路を作る。送る経路はファイルでは遅いので、このとき初めてトークン付きのローカル IPC を検討する。
2. VS Code 以外のエディタでも可視化が必要になったら、取得部分を DAP プロキシ（構成 C）に移す。スナップショットの型と可視化層はそのまま使う。
3. DAP で取れない情報が必須になった場合だけ、デバッガの API（構成 D の一部）を検討する。
