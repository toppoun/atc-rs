# DBG0: デバッガとエディタ連携の比較

開発者向け。表記（[公式]・[実機]・[推定]・NOT RUN）は [OVERVIEW.md](OVERVIEW.md) と同じです。2 章の表の [実機] は Windows 11（MSYS2 UCRT64、GDB 17.2、VS Code 1.150.0、cpptools 1.35.6）の結果です。環境の詳細は [POC_RESULTS.md](POC_RESULTS.md) 1 章を参照してください。macOS（DBG0-M）の Apple 版 lldb-dap の実機結果は、4 章の「macOS のアダプタの比較（DBG0-M）」と [MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) にあります。

## 1. 参照した公式資料

| 対象 | URL |
| --- | --- |
| GDB の DAP | <https://sourceware.org/gdb/current/onlinedocs/gdb.html/Debug-Adapter-Protocol.html> |
| GDB のインタプリタ（`-i`） | <https://sourceware.org/gdb/current/onlinedocs/gdb.html/Interpreters.html> |
| GDB の入出力・起動 | <https://sourceware.org/gdb/current/onlinedocs/gdb.html/Input_002fOutput.html>、<https://sourceware.org/gdb/current/onlinedocs/gdb.html/Starting.html> |
| GDB/MI | <https://sourceware.org/gdb/current/onlinedocs/gdb.html/GDB_002fMI.html>（今回は個別の記述を確認していない） |
| lldb-dap | <https://lldb.llvm.org/use/lldbdap.html>、<https://github.com/llvm/llvm-project/blob/main/lldb/tools/lldb-dap/README.md>、<https://marketplace.visualstudio.com/items?itemName=llvm-vs-code-extensions.lldb-dap> |
| CodeLLDB | <https://github.com/vadimcn/codelldb/blob/master/MANUAL.md>、<https://github.com/vadimcn/codelldb> |
| VS Code C/C++（cppdbg） | <https://code.visualstudio.com/docs/cpp/launch-json-reference>（ページの日付は 2021-06-10 で、古い可能性がある） |
| VS Code 拡張機能 API | <https://code.visualstudio.com/api/references/vscode-api>、<https://code.visualstudio.com/api/extension-guides/debugger-extension> |
| VS Code のデバッグ設定・CLI | <https://code.visualstudio.com/docs/debugtest/debugging-configuration>、<https://code.visualstudio.com/docs/editor/command-line> |
| DAP | <https://microsoft.github.io/debug-adapter-protocol/overview>、<https://microsoft.github.io/debug-adapter-protocol/specification> |
| nvim-dap | <https://github.com/mfussenegger/nvim-dap/blob/master/doc/dap.txt>、<https://codeberg.org/mfussenegger/nvim-dap/wiki/Debug-Adapter-installation> |
| Vimspector | <https://puremourning.github.io/vimspector/configuration.html>、<https://github.com/puremourning/vimspector> |

GDB の NEWS（<https://sourceware.org/git/?p=binutils-gdb.git;a=blob_plain;f=gdb/NEWS;hb=HEAD>）は取得を拒否されたため、DAP の各機能が入った GDB の版は公式資料で確認できていません。nvim-dap の wiki は GDB 14.0 以上を要件としています。

## 2. デバッガ

| 項目 | GDB DAP（`gdb -i=dap`） | GDB/MI（cppdbg 経由） | lldb-dap | CodeLLDB | cpptools（cppdbg） |
| --- | --- | --- | --- | --- | --- |
| 起動 | GDB の DAP インタプリタ。Python 付きのビルドが必要 [公式] | MI は GDB の機械向けインタフェース。DAP への変換は OpenDebugAD7 が行う | LLVM の DAP 実装。VS Code 拡張「LLDB DAP」は lldb-dap を同梱せず、`PATH` または `lldb-dap.executable-path` を使う [公式] | VS Code 拡張。LLDB と Python を同梱 [公式（要約から）] | VS Code 拡張。アダプタは OpenDebugAD7、デバッガは GDB（Windows・Linux）または LLDB（macOS） |
| 入力ファイルの指定 | `launch` に専用の項目はない [公式]。Windows では `args` を 1 つの文字列で渡すとリダイレクトが効く。配列では効かない [実機] | `args` に `"<", "file"` を並べる。Windows で成立 [実機]。リダイレクトの書式は公式の reference に記載なし | `stdio` 配列 `[stdin, stdout, stderr]`、要素はファイル・名前付きパイプ・TTY、`null` はターミナル。lldb-dap 22.0 から [公式] | `stdio` 配列（同様の意味、`null` はターミナル） [公式] | cppdbg の `args`（上と同じ） |
| 被デバッグプロセスの出力 | stdin は `NUL`、stdout と stderr は 1 本のパイプに合流し、`output`（category `stdout`）で送る。GDB のメッセージも混ざる [実機・実装] | Windows では `runInTerminal` で `WindowsDebugLauncher.exe` を統合ターミナルに起動する [実機] | `console`: internalConsole・integratedTerminal・externalTerminal（21.0 から）。`runInTerminal` は非推奨 [公式] | `terminal`: console・integrated（既定）・external [公式] | `externalConsole` が false なら統合ターミナル（Windows・Linux）、macOS では Debug Console [公式] |
| Restart | `supportsRestartRequest` なし。VS Code は終了と再起動で代替する [実機] | 未確認 | `supportsRestartRequest` あり（launch のみ）[公式] | 未確認 | 未確認 |
| 変数の部分取得 | `variables` の `start`・`count` が動く [実機] | VS Code 経由は未確認 | 能力表に記載なし [公式] | 未確認 | 同左 |
| プリティプリンタ | libstdc++ の Python プリンタを使う。vector は `std::vector of length 5, capacity 5` と子要素 [実機] | 同じ GDB のプリンタ（`-enable-pretty-printing`）[実機] | LLDB のデータフォーマッタ [公式] | vector・string・map などの可視化を内蔵 [公式] | 同左 |
| 既知の問題 | 非 ASCII のパス、Locals 全体の失敗（W2 で原因を特定: GCC 16.1 の libstdc++ の map・set の `num_children` の不具合と未構築の値。保護スクリプトで解消）、`a[2]` が `@0x…` と参照の表示になる [実機] | 同じ GDB を使うので非 ASCII のパスは同様の可能性が高い [推定] | NOT RUN | NOT RUN（Windows の MinGW バイナリへの対応は資料に記載なし） | Locals は取得でき、`a[2]` は `4` [実機] |
| 対応 OS | Windows（MSYS2）で実機確認。Linux は NOT RUN。Apple Silicon の macOS では GDB を使えない前提 | Windows・Linux | macOS（Xcode の `xcrun -f lldb-dap` または LLVM の配布物）、Linux、Windows [公式]。NOT RUN | Windows 10/11 x86_64、macOS 11+ arm64、Linux [公式] | Windows・macOS・Linux |
| Windows での入手（W2） | MSYS2 UCRT64 に GDB 18.1 がある（導入済みは 17.2）[公式] | — | MSYS2 UCRT64 の `mingw-w64-ucrt-x86_64-lldb` 23.1.7 が `lldb-dap.exe` を含む [公式]。未導入 | Windows は GNU（DWARF）・MSVC（PDB）の両方に対応し DWARF を推奨（wiki）[公式]。libstdc++ の表示は記載なし。未導入 | — |

補足:

- GDB DAP の能力（GDB 17.2、`initialize` の応答）[実機]: `supportsTerminateRequest`、`supportTerminateDebuggee`、`supportsCancelRequest`、`supportsConditionalBreakpoints`、`supportsHitConditionalBreakpoints`、`supportsLogPoints`、`supportsFunctionBreakpoints`、`supportsInstructionBreakpoints`、`supportsEvaluateForHovers`、`supportsSetVariable`、`supportsSetExpression`、`supportsValueFormattingOptions`、`supportsReadMemoryRequest`、`supportsWriteMemoryRequest`、`supportsDisassembleRequest`、`supportsSteppingGranularity`、`supportsSingleThreadExecutionRequests`、`supportsCompletionsRequest`、`supportsModulesRequest`、`supportsLoadedSourcesRequest`、`supportsDelayedStackTraceLoading`、`supportsBreakpointLocationsRequest`、`supportsExceptionFilterOptions`、`supportsConfigurationDoneRequest`。`supportsRestartRequest` はありません。
- GDB DAP の実装は `C:\msys64\ucrt64\share\gdb\python\gdb\dap\` の Python です。`launch.py` の `launch` は `program`・`cwd`・`args`・`env`・`stopAtBeginningOfMainSubprogram`・`stopOnEntry` を受け取り、`args` を `inferior.arguments` に代入します。`__init__.py` の `run` は GDB の stdin を `os.devnull` に、stdout と stderr を同じパイプに付け替えます。`server.py` の `_read_inferior_output` がそのパイプを読み、category `stdout` の `output` イベントにします。`terminate` は `kill`、`disconnect` は `terminateDebuggee` が真なら `kill` してから終了します。
- `evaluate` の `context: "repl"` は GDB の CLI コマンドを実行し、被デバッグプロセスを再開させる場合があります [公式]。関数呼び出しを含む式（`a.size()`）でも `stopped`（reason `function call`）と `continued` のイベントが出ます [実機]。

## 3. エディタ連携の手段

| 手段 | できること | 制約 |
| --- | --- | --- |
| launch.json の生成 | 既存アダプタの設定を書けば、利用者が F5 で開始できる | 利用者の `.vscode` を書き換える必要がある。TUI から開始できない。サンプルの切り替えは固定パスの入力ファイルを差し替える形になる |
| `vscode.debug.startDebugging(folder, config, options)` | launch.json にないインライン設定を渡せる [公式]。拡張機能からの呼び出しで実機確認。設定に追加した独自の項目（`atcSessionId`）は Restart 後も保たれた [実機] | 拡張機能が必要 |
| `DebugConfigurationProvider` | `resolveDebugConfiguration`（変数置換前）と `resolveDebugConfigurationWithSubstitutedVariables`（置換後）で設定を補う [公式] | 他の拡張の型（`cppdbg` など）に登録できるかは文書に明記がない [公式・未確認] |
| `DebugAdapterDescriptorFactory` | `DebugAdapterExecutable`（stdio）、`DebugAdapterServer`（ソケット）、`DebugAdapterNamedPipeServer`、`DebugAdapterInlineImplementation`（拡張内の実装）を返せる [公式]。`gdb -i=dap` を返す形を実機確認 | 自分の拡張が登録した型にだけ使える [公式（要約から）] |
| `DebugAdapterTracker` | `onWillReceiveMessage`・`onDidSendMessage` などで DAP の送受信を観察できる [公式]。`stopped`・`output` などを観察できた [実機] | メッセージは変更できない（観察のみ）[公式（要約から）]。アダプタの起動ごとに作られる（Restart でも作り直される）[公式・W2 実機] |
| `DebugSession.customRequest` | 拡張機能から任意の DAP 要求を送れる。停止中の `stackTrace`・`scopes`・`variables`・`evaluate` を取得できた [実機] | VS Code 本体の要求と同じ接続を共有する |
| URI ハンドラ（`window.registerUriHandler`） | `vscode://<publisher>.<name>/...` で拡張機能を起動する。`onUri` で活性化 [公式] | 複数ウィンドウでは最前面のウィンドウが処理する [公式]。特定のウィンドウを指定する方法は文書にない |
| CLI | `-r`/`--reuse-window` は最後に使ったウィンドウ [公式] | `--open-url` は CLI の頁の表に記載がない（URL での起動は別の節）[公式] |
| ファイル監視（`workspace.createFileSystemWatcher`） | 要求ファイルの作成で拡張機能が開始する形を実機確認 | 監視は拡張機能の活性化後。ウィンドウの特定は要求の内容（Workspace のパス）で行う必要がある |
| nvim-dap | `dap.adapters` に `gdb --interpreter=dap`、lldb-dap、codelldb を定義でき、`dap.run(config)` で動的な設定を実行できる。`dap.listeners` でイベントを観察できる [公式] | NOT RUN（Neovim 0.11.6 はあるが nvim-dap は未導入） |
| Vimspector | `.vimspector.json`、`vimspector#LaunchWithConfigurations` で設定を直接渡せる。cpptools・CodeLLDB をガジェットとして扱う [公式] | NOT RUN。GDB DAP の設定例は文書にない |
| 独自 DAP プロキシ | エディタとアダプタの間で要求・応答・イベントを中継し、書き換えや追加の要求ができる | 実装・保守の負担。シーケンス番号の付け替え、逆方向の要求、取消への対応が必要 |
| 独自 DAP アダプタ | GDB/MI や LLDB API を直接使い、DAP を自前で実装する | 実装規模が最も大きい |

lldb-dap と CodeLLDB は、拡張機能が `vscode://` の URL での起動を持ちます [公式]。CodeLLDB はさらに RPC サーバー（`lldb.rpcServer`、任意のトークン）を持ちますが、開発者自身がトークンを「rudimentary security」と表現しています。URL の起動はどちらも最後に使ったウィンドウ（最前面）で動き、リモート接続では使えません [公式]。

## 4. 構成の比較

- **A**: atc-rs が起動設定と入出力ファイルを生成し、既存アダプタを使う（拡張機能なし）。
- **B**: 薄い VS Code 拡張機能と atc-rs の共通サービスを接続する（アダプタは既存のもの）。
- **C**: atc-rs が既存アダプタへのプロキシになる。
- **D**: atc-rs が独自の DAP アダプタを提供する。

| 観点 | A | B | C | D |
| --- | --- | --- | --- | --- |
| MVP の要件 | 入力の自動供給と出力の分離は可（リダイレクト）。TUI からの開始は不可（cppdbg）。lldb-dap・CodeLLDB は URL 起動で可だが、最前面ウィンドウに依存 | 満たす。開始・ブレークポイント・ステップ・終了を実機確認 | 満たせる。エディタ側の開始操作は別途必要（VS Code では型の登録に拡張機能が要る） | 満たせるが過大 |
| Windows・macOS | アダプタごとに設定を変える | 拡張機能は共通、アダプタの設定は atc-rs が変換 | 共通のプロキシで差を吸収できる | 自前で両方に対応 |
| エディタ依存 | VS Code の launch.json 形式 | VS Code 用の拡張機能。他のエディタは別の薄い連携 | 低い（DAP クライアントなら接続できる） | 低い |
| 実装規模 | 小（生成のみ）。ただし `.vscode` の安全な更新が必要 | 小〜中（拡張機能は数百行、atc-rs のサービスとファイルプロトコル） | 中（Rust で DAP の中継と書き換え） | 大（GDB/MI と LLDB の両方、変数参照、ステップの意味論） |
| 追加の依存 | なし | 拡張機能の開発環境（Node.js、`vsce`）。atc-rs の Rust 依存は不要（`serde_json` は既存） | Rust 依存は不要の見込み | 同左 |
| セットアップ | launch.json の生成先を決める必要 | 拡張機能を 1 回入れる | エディタごとにアダプタとして登録 | 同左 |
| 配布 | atc-rs のみ | atc-rs と拡張機能（Marketplace または VSIX） | atc-rs のみ（VS Code は型を登録する拡張機能が必要） | 同左 |
| セッション管理 | atc-rs は開始・終了を観測できない（パイプの接続・切断で推測するしかない） | 拡張機能が開始・終了・Restart・アダプタの終了を通知できる | atc-rs が全メッセージを観測できる | 完全に管理できる |
| 将来の可視化 | 不可 | `customRequest` で可（実機確認） | 中継に要求を挿入して可 | 可 |
| GDB の不具合の回避 | 不可 | 拡張機能内のインライン実装（プロキシ）で可能 | 可 | 可 |
| 大規模改修時の移行 | 生成部分のみ | 拡張機能との境界（ファイルプロトコル）を API に置き換える | プロキシを Backend の一部に移す | 同左 |

### Windows のアダプタの再比較（W2）

レビュー後の優先順位（変数表示、自動入力、ターミナルなし、出力の分離、回収、パス、セットアップ、可視化）で、GDB DAP・cppdbg・lldb-dap・CodeLLDB を比較しました（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 3 章）。Windows の第一候補は GDB DAP＋保護スクリプト＋アダプタホスト、代替は cppdbg です。cppdbg は統合ターミナルのタブを開き、アダプタを他の拡張機能が起動するのでアダプタホストで包めません。lldb-dap は macOS と同じ LLDB 系にそろえられる可能性があるため、macOS の調査の後の優先比較候補にし、両 OS で成立すれば LLDB 系への統一も検討します（導入は利用者の了承後）。

VS Code の挙動（W2 で確認）: Restart は、`supportsRestartRequest` がないアダプタでは同じ `DebugSession.id` のままアダプタを作り直し、インラインの設定は再解決しない。ある場合は同じアダプタに `restart` を送る。Variables ビューは名前付きの変数を部分取得しない（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 2.3、5.1）。

### macOS のアダプタの比較（DBG0-M）

macOS では、Command Line Tools 付属の Apple 版 lldb-dap（lldb-1703.0.234.3、LLVM 17 相当）を実機で評価しました。Homebrew LLVM の lldb-dap、CodeLLDB、LLVM の「LLDB DAP」拡張は未導入で NOT RUN です（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 3 章）。

| 項目 | Apple 版 lldb-dap [macOS実機] |
| --- | --- |
| 入出力の指定 | `stdio` は無視される（22.0 からの機能 [公式]）。`launchCommands` で LLDB の Python の起動フックを呼び、`SBLaunchInfo.AddOpenFileAction` で入力ファイル・FIFO を開く |
| 被デバッグプロセスの出力 | `output` イベントには来ない（LLDB のコマンドの表示だけ）。統合ターミナルは作られない |
| Restart | `supportsRestartRequest` あり。アダプタ内で処理し、`launchCommands` を再実行する。`preRunCommands`・`initCommands` は再実行しない |
| 終了 | `supportsTerminateRequest` なし（`terminate` に応答しない）。`disconnect` の `terminateDebuggee` を使う |
| 変数の部分取得 | `start`・`count` が動く（能力表には項目がない） |
| データフォーマッタ | libc++ の未構築の値は変数ごとの表示にとどまり、Locals 全体は失敗しない。未構築の `unordered_map`・`map` を件数指定なしで展開すると 60 秒以上応答しない |
| 既知の問題 | ブレークポイントが起動直後に `verified: false` へ変わる（実際には止まる）、Pause が `reason: exception` になる、大文字・小文字やシンボリックリンクの違うパスのブレークポイントは未検証のまま |
| 優先順位 1〜5 | 満たす（変数表示、自動入力、ターミナルなし、出力の分離、回収） |

VS Code の挙動（DBG0-M で確認）: lldb-dap では Restart で `restart` が同じアダプタに送られ、`createDebugAdapterDescriptor`・Tracker・`DebugConfigurationProvider` は再実行されません。`initialize` の応答から `supportsRestartRequest` を外すと、Windows の GDB DAP と同じく同じ `DebugSession.id` でアダプタを作り直します（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 8.2）。

### Windows の lldb-dap の比較（DBG0-W3）

2026-12-12 に、MSYS2 UCRT64 の LLDB 22.1.8（Python あり）と 23.1.7-1（Python なし。調査日の配布版）を実機で比較しました（[WINDOWS_LLDB_COMPARISON.md](WINDOWS_LLDB_COMPARISON.md)）。上の表の Windows の lldb-dap の NOT RUN は、この結果で置き換えます。

| 項目 | LLDB 22.1.8 | LLDB 23.1.7-1 |
| --- | --- | --- |
| libstdc++ のコンテナ | 正しい（`unordered_*` を含む） | **要素があっても `size=0`**。表示の処理が Python のクラスのため |
| 入出力の指定 | `stdio`、`launchCommands` とも名前付きパイプを使える | 同じ |
| 開けないリダイレクト先 | エラーなしで、その系統だけ擬似コンソールになる | 同じ |
| Restart | アダプタ内。`launchCommands` だけ再実行 | 同じ |
| Python なしの世代の受け渡し | `platform shell`・`command source` で成立 | 同じ |
| ブレークポイントの検証表示 | 正常（macOS の Apple 版の不具合なし） | 正常 |
| 非 ASCII のパス | 制約なし | 制約なし |
| プロセスの構成 | lldb-dap が直接デバッグ | `lldb-server.exe` が子として加わる |

結論: Windows は GDB DAP を暫定採用します（レビューで決定）。現在の配布版の LLDB が変数表示の条件を満たさないためです。Windows の実装の直前に、Python を戻した版（23.1.7-2 以降）を 1 回だけ確認し、22.1.8 と同じ結果になれば切り替えを検討します。

### 推奨と移行コスト

- MVP は **B** を推奨します。拡張機能は「要求の受け取り、`startDebugging`、状態の通知、終了要求の実行」だけを持ち、デバッグ状態の正本はアダプタ、準備と資源は atc-rs が持ちます。
- GDB DAP の不具合（Locals の失敗、非 ASCII のパス）を DAP の層で回避する必要が出た場合は、拡張機能の `DebugAdapterInlineImplementation` で `gdb -i=dap` を包む薄いプロキシ（B の拡張）か、atc-rs 側のプロキシ（C）に進みます。C は VS Code 以外の DAP クライアント（nvim-dap）にも効きますが、Rust での中継の実装と、`seq` の付け替えを伴う要求の挿入が必要です。
- D は、可視化のために GDB/LLDB 固有の情報（DAP にない型情報、メモリの一括取得）が必須になった場合だけ検討します。移行コストは、変数参照の管理、ステップの意味論、2 種類のデバッガのテストの作り直しです。MVP の時点では理由がありません。
