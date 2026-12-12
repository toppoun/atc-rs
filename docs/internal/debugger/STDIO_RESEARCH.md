# DBG0: 標準入出力の調査

開発者向け。表記（[公式]・[実機]・[推定]・NOT RUN）は [OVERVIEW.md](OVERVIEW.md) と同じです。実機の環境と再現手順は [POC_RESULTS.md](POC_RESULTS.md) を参照してください。利用者のソースは変更せず、flush も強制していません。

## 1. 前提: 通常実行の入出力

| 項目 | 現行の実装 |
| --- | --- |
| 入力 | `runner::execute_with_cancel_observer_in` が stdin をパイプにし、別スレッドで `&str` を書き込んで閉じる（[src/runner.rs:198](../../../src/runner.rs)、[src/runner.rs:384](../../../src/runner.rs)）。サンプルは UTF-8 として読み込み済みの `String`（[src/workspace.rs:1790](../../../src/workspace.rs)） |
| 出力 | stdout と stderr を別のパイプで読み、各 8 MiB まで保持して残りは読み捨てる（[src/runner.rs:12](../../../src/runner.rs)、[src/runner.rs:354](../../../src/runner.rs)） |
| プロセス木 | Windows は Job Object（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`、`CREATE_SUSPENDED` で起動して割り当て後に再開）、Unix はプロセスグループ（[src/runner.rs:511](../../../src/runner.rs)〜[src/runner.rs:686](../../../src/runner.rs)） |

被デバッグプロセスはデバッガ（GDB・LLDB）が作るので、atc-rs はパイプを直接渡せず、Job Object にも入れられません。入出力の管理は「デバッガに渡すリダイレクト先」で行う必要があります。

## 2. 方式の比較

| 方式 | 入力 | 出力の分離 | 停止中の出力 | 上限 | Restart | 評価 |
| --- | --- | --- | --- | --- | --- | --- |
| 一時ファイル（リダイレクト） | 正確なバイト列、EOF あり [実機] | 可 [実機] | ファイルを読めば取得できる（プログラム側のバッファリングによる）[実機] | ファイルは無制限に伸びる。atc-rs が監視して停止を要求する必要がある | 同じパスを開き直し、先頭から読む [実機]。`>` は切り詰めるので古い出力は残らない [実機] | stdin は第一候補 |
| 匿名パイプ | デバッガ経由では渡せない | — | — | — | — | 不採用。GDB DAP は自身の stdin・stdout を DAP 用に付け替えるので、継承もできない [実装] |
| 名前付きパイプ（Windows）・FIFO（macOS） | 可能だが、Restart のたびに書き手が必要 | 可 [実機] | 書いた時点で受け取れる [実機] | 読み続けて保持分だけ残し、超過分を捨てる（W2 で確認。読むのをやめると書き手が `WriteFile` で待つので採用しない） | 世代ごとに新しいインスタンスを用意して受ける（W2）。macOS は世代ごとに新しい FIFO を作る（DBG0-M） | stdout・stderr の第一候補。macOS でも成立（DBG0-M） |
| PTY・ConPTY | 端末入力として与える | PTY は stdout と stderr が同じ端末に混ざる | 可 | 要実装 | 要実装 | 不採用。プログラムが端末を検出するとバッファリングが変わり、通常実行（パイプ）と挙動が分かれる。ConPTY は制御シーケンスが混ざる [推定] |
| DAP の `output` イベント | — | GDB DAP は stdout と stderr を合流し、category `stdout` で送る。GDB 自身のメッセージも同じ category で混ざる [実機] | 可 | なし | — | 不採用（分離できない） |
| アダプタ固有の設定 | lldb-dap・CodeLLDB の `stdio`、cppdbg の `args` のリダイレクト、GDB DAP の文字列の `args`（Windows）、lldb-dap の `launchCommands` の起動フック（macOS。Apple 版は `stdio` を無視する）| — | — | — | — | 上のファイル・パイプを指定する手段として使う |

## 3. Windows の実測（GDB 17.2、MSYS2 UCRT64）

### 3.1 リダイレクトの渡し方

| 渡し方 | 結果 |
| --- | --- |
| GDB DAP、`"args": ["<", "in.txt", ">", "out.txt", "2>", "err.txt"]` | 失敗。プログラムは入力なし（`NUL`）で始まり、`no input` が stderr から `output` イベントで届いた。`<` などはリテラルの引数になる |
| GDB DAP、`-iex "set startup-with-shell off"` と配列 | 失敗（同上） |
| GDB DAP、`"args": "< in.txt > out.txt 2> err.txt"`（文字列） | 成功。stdin、stdout、stderr がそれぞれのファイルに接続された |
| cppdbg、`"args": ["<", "in.txt", ">", "cd-out.txt", "2>", "cd-err.txt"]` | 成功（`runInTerminal` の対応の有無にかかわらず） |

GDB DAP の `launch` は `args: Sequence[str]` と型を宣言していますが、Python の `str` も `Sequence[str]` として通り、`inferior.arguments` に文字列のまま入ります（`launch.py`）。Windows 版 GDB は引数の文字列にある `<`・`>`・`2>` を自分で処理します [実機]。公式文書は `args` を「文字列の配列」としているので、この方法は文書化されていない挙動に依存します。GDB の更新で型検査が厳しくなれば使えなくなります。Linux の GDB DAP で文字列を渡すと、シェル経由の起動（`startup-with-shell`）でリダイレクトされる見込みですが NOT RUN です。

### 3.2 パスの引用符・空白・Unicode（システムのコードページは 932）

| 条件 | 結果 |
| --- | --- |
| ASCII のパスに空白（`"…\space dir\sample 1.in"` を二重引用符で囲む） | 成功 |
| リダイレクト先のファイルのパスに日本語（`入力 テスト\sample 1.in` の絶対パス） | 成功 |
| プログラムのパスに日本語 | 失敗。`launch` は成功を返すが、プログラムは起動せず、エラーの `output` もない |
| `cwd` に日本語（相対パスのリダイレクト） | 失敗。入力が開けず `no input` で終了 |
| ソースのパスに日本語（ブレークポイント） | 失敗。フルパスでは pending のまま停止しない。ファイル名だけで指定すると停止するが、`stackTrace` が `'cp932' codec can't decode byte 0x9b` で失敗する |
| GDB の CLI で同じフルパスのブレークポイント | 失敗（`No source file named …`）。DAP 層ではなく GDB 本体の制約 |
| `-iex "set host-charset UTF-8"` | 改善なし |

Windows の GDB では、成果物の置き場所・`cwd`・ソースのパスを ASCII に限る必要があります。ユーザー名に日本語を含むと `%LOCALAPPDATA%` も非 ASCII になる点に注意が必要です。回避策（ASCII の作業場所へのコピーと `-fdebug-prefix-map`、パスの写像）は未検証で、写像にはプロキシが必要になる見込みです。cppdbg（同じ GDB を使う）での挙動は未確認です。

W2 では、MinGW の `as`・`ld` も非 ASCII の出力パスを開けないこと（Python・Rust の `std::process::Command` の両方）と、既存の runner でも `TEMP` が非 ASCII だと C++ のコンパイルに失敗することを確認しました。方針の比較は [WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 8 章を参照してください。

### 3.3 バイト列と EOF

| 入力 | ファイルの長さ | デバッグ実行（リダイレクト） | 通常のパイプ実行 |
| --- | --- | --- | --- |
| `5\n3 1 4 1 5\n` | 12 | 12 バイト、同じハッシュ、EOF | 同じ |
| `3\r\n10 20 30\r\nextra tokens\r\n` | 27 | 24 バイト（CRLF を LF に変換）、EOF | 同じ |
| `A\x1aB\r\nC`（Ctrl-Z を含む） | 6 | 1 バイトで EOF | 同じ |

ファイルからのリダイレクトと atc-rs の通常のパイプ実行は、UCRT のテキストモードで同じ変換を受け、プログラムから見えるバイト列は一致しました [実機]。複数行の入力と、入力の最後で `while (cin >> s)` が終わること（EOF）も確認しました。手動入力は不要です。

### 3.4 バッファリングと停止中の出力

| プログラム | 停止中のファイル・パイプの内容 |
| --- | --- |
| `cout << … << "\n"`（`sync_with_stdio` は既定）、`cerr` | ループの 2 回目の停止時点で、1 回目の行が stdout と stderr の両方に届いていた |
| `ios::sync_with_stdio(false); cin.tie(nullptr);` の `cout` | 同上（届いていた） |
| 同じプログラムの `printf` | 停止中は届かず、終了時にまとめて出力された。`cout` の行より後に並んだ |

出力の届き方はプログラムのバッファリングで決まり、通常のパイプ実行と同じです。atc-rs は利用者のソースを変えず、flush も強制しません。デバッガから `fflush` を呼ぶ方法はプログラムの状態を変えるので、採用しません（必要なら利用者が明示的に選ぶ機能として別途検討します）。

### 3.5 名前付きパイプ

atc-rs の代わりに PoC のスクリプトが `\\.\pipe\atc-dbg0-<pid>-<label>-out` と `-err` を `CreateNamedPipe`（受信専用、最大 1 インスタンス）で作り、GDB DAP に `"< in.txt > \\.\pipe\…-out 2> \\.\pipe\…-err"` を渡しました [実機]。

- stdout と stderr を別々に受け取れ、停止中に書かれた分をその時点で読めた。
- 無限に出力するプログラムで、読み手が 64 KiB で読むのをやめると、プログラムは `ntdll!ZwWriteFile` ← `ucrtbase!fwrite` で待った。ディスクは消費せず、`terminate` で回収できた。**この「読むのをやめる」方式は、デバッグ対象を書き込みで止めるので採用しません**（DBG0-W2 のレビューで撤回）。
- 終了時はパイプが切断（`ERROR_BROKEN_PIPE`、109）になる。

DBG0 で未確認だった既定のセキュリティ記述子、リダイレクト先を開けない場合の GDB の挙動、Restart での再接続、接続前の取消、読み取り待ちの解除は、W2 で確認しました（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 6 章）。要点: 既定の DACL は Everyone と Anonymous に読み取りを許すので明示的な DACL が必要、開けない先が 1 つでもあると GDB はエラーを出さずに全リダイレクトなしで実行する、重なり I/O で接続待ち・読み取り待ちを取り消せる、世代ごとに新しいインスタンスで再接続できる。

### 3.6 Windows 固有の注意

- **DLL の解決**: 被デバッグプロセスは、アダプタを起動した側の `PATH` で `libstdc++-6.dll` を探します。Git Bash から起動した PoC では Git 同梱の `C:\Program Files\Git\mingw64\bin\libstdc++-6.dll`、PowerShell から起動した PoC では `C:\msys64\ucrt64\bin\libstdc++-6.dll` が読み込まれました [実機]。VS Code から起動する GDB は VS Code の環境を継承するので、atc-rs の通常実行と異なる DLL を読む可能性があります。GDB DAP の `env` は環境を丸ごと置き換えます（`inf.clear_env()`）。デバッグ用ビルドで静的リンクするかは判断事項です。
- **コンソール**: GDB DAP はコンソールを作らず、ターミナルも開きませんでした [実機]。cppdbg は Windows で `runInTerminal` を要求し、VS Code では統合ターミナルのタブが開く構造です（`WindowsDebugLauncher.exe` が名前付きパイプで GDB を中継）[実機]。
- **改行**: 出力ファイルは CRLF になります（テキストモード）。通常実行のパイプも同じで、比較は CRLF を吸収します（[INVARIANTS.md](../INVARIANTS.md#2-verdict-integrity)）。

## 4. 確認項目への回答（Windows）

| 項目 | 結果 |
| --- | --- |
| Sample の正確なバイト列を入力できるか | できる。通常実行と同じバイト列をプログラムが受け取る（3.3） |
| 複数行の入力 | できる |
| EOF | 伝わる |
| 手動入力が不要か | 不要 |
| 別の可視ターミナルなしで実行できるか | GDB DAP はできる（VS Code でターミナル 0 件）。cppdbg は統合ターミナルのタブが開く |
| stdout と stderr の分離 | リダイレクトでできる。DAP の `output` イベントではできない |
| 実行中・停止中の出力の取得 | ファイル・名前付きパイプで取得できる。届くかはプログラムのバッファリングによる |
| 出力バッファリングの影響 | `printf` は終了まで届かないことがある。通常実行と同じ |
| 巨大出力の制限 | 名前付きパイプを読み続け、8 MiB まで保持して超過分を捨て、切り詰めを記録する。20 MiB×2 系統の同時出力・無限出力でもプログラムは止まらない（W2）。ファイルは無制限に伸びるので、監視して停止を要求する必要がある |
| Restart で入力を先頭から読み直せるか | できる（DAP で新しいセッション、VS Code の Restart の両方） |
| 古いセッションの出力の混入 | ファイルは `>` で切り詰められ、1 回分だけ残った。パイプは接続ごとに区別できる。読み手が古い内容を読みかけている競合は未検証 |
| 一時ファイルの回収 | atc-rs がセッションの終了を知れば消せる。デバッグ対象が残っている間は Windows でファイルを消せない場合がある（未検証）。atc-rs の異常終了後は次回起動時の掃除が必要 |

## 5. macOS（DBG0-M で実施）

DBG0 の時点では NOT RUN でした。2026-12-12 の macOS 実機の結果は [MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 4 章にあります。要点:

- Command Line Tools 付属の Apple 版 lldb-dap（lldb-1703.0.234.3、LLVM 17 相当）は `stdio` を無視します。lldb-dap 22.0 からの機能なので [公式]、この版にはありません。`launchCommands` で LLDB の Python の起動フックを呼び、SB API でファイル・FIFO を開いて起動しました。`target.input-path` などの設定でも初回は動きますが、Restart で同じパスを使い続けるので世代を分けられません。
- 入力のバイト列（CRLF、Ctrl-Z、NUL、空）は通常実行と一致し、EOF は 1 回でした。CRLF の変換はありません。
- FIFO は、読み手を `O_NONBLOCK` で先に開いておけば書き手（被デバッグプロセス）が待たずに済みます。`select` と取消用のパイプで、接続前・接続後の待ちを 1 ms 未満で取り消せました。`poll`・`kqueue` は FIFO の EOF を通知しませんでした。
- 各 20 MiB の同時出力・無限出力でも、8 MiB を保持して残りを読み捨て、プログラムは止まりませんでした。読み手が先に終わると、被デバッグプロセスは `SIGPIPE` で終了します。
- stdout の FIFO がないと、LLDB は同じパスに通常のファイルを作って成功を返します。所有者が FIFO を作ってから応答し、起動フックが開く前に種類を確かめる必要があります。
- バッファリングは Windows と同じ傾向で、`endl`・`flush` のない `cout`・`printf` は停止中に見えません（仕様上の制限）。libc++ では `sync_with_stdio(false)` でも順序は変わりませんでした。

### 5.1 Windows の lldb-dap（DBG0-W3 で実施）

LLDB 22.1.8 と 23.1.7-1 の結果です（[WINDOWS_LLDB_COMPARISON.md](WINDOWS_LLDB_COMPARISON.md) 6〜7 章）。

- `stdio` でファイルと名前付きパイプを指定でき、入力のバイト列は通常実行と一致しました。名前が固定なので、Restart で世代を分けるには `launchCommands` を使います。
- 開けないリダイレクト先はエラーになりません。`process launch -s` で入口に止め、両方のパイプの接続を所有者が確かめてから進めると、プログラムを続行する前に検出できました。
- GDB でも、`stopAtBeginningOfMainSubprogram` で `main` の先頭に止めれば、同じ確認ができました。ただし、グローバル変数の初期化やコンストラクタはその前に実行されるので、利用者のコードが動く前の確認ではありません。

## 6. 推奨

- stdin: セッションごとの入力ファイル。サンプル、User Input、Stress の反例を、開始時点のバイト列でスナップショットにする。
- stdout・stderr: Windows は atc-rs が読み手の名前付きパイプ、macOS は FIFO（DBG0-M で成立を確認）。ファイルは代替。実行世代は接続やファイルから推測せず、世代の要求（GDB DAP は拡張機能のアダプタ生成時、lldb-dap は起動フック）と所有者の応答（世代のハンドシェイク）で確定する。所有者は世代 `n` を確定してから、その世代だけの受け口（パイプのインスタンス）を用意する（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 5.2。DBG0 の「1 回の接続を 1 回の実行世代とする」案は撤回）。
- stdout と stderr を別々に読み続け、既存の通常実行の上限（8 MiB）まで保持し、超過分は読み捨てて、切り詰め（捨てたバイト数）を記録する。上限に達しただけではプログラムを止めない（W2 で修正。DBG0 の「読むのをやめる」案は撤回）。
- リダイレクトの失敗は GDB も LLDB も報告しないので、所有者が世代の stdout・stderr の両方への接続を確かめる（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 6.3）。確かめる時点は、起動時の停止（GDB は `main` の先頭、LLDB は入口）にし、続行するときは利用者自身のブレークポイントを飛ばさない（DBG0-W3）。
