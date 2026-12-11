# インタラクティブデバッガ DBG0: 結論と推奨方式

開発者向け。2026-12-11 に `master`（`1f76599`）から作成した `feat/interactive-debugger` で行った技術調査（DBG0）の要約です。製品コード・テスト・CI・`Cargo.toml` は変更していません。設計案は確定していません。現行の仕様ではなく、DBG1 以降の判断材料です。

## 1. 文書の構成

| 文書 | 内容 |
| --- | --- |
| [OVERVIEW.md](OVERVIEW.md) | この文書。結論、推奨方式、判断が必要な事項 |
| [PROTOCOL_COMPARISON.md](PROTOCOL_COMPARISON.md) | デバッガ（GDB・GDB DAP・GDB/MI・LLDB・lldb-dap・CodeLLDB・cpptools）とエディタ連携（launch.json・拡張機能 API・nvim-dap・Vimspector・独自プロキシ・独自アダプタ）の比較。構成 A〜D の比較 |
| [STDIO_RESEARCH.md](STDIO_RESEARCH.md) | 標準入出力の方式比較と実測（ファイル、パイプ、名前付きパイプ、PTY・ConPTY、DAP の `output` イベント、アダプタ固有の設定） |
| [POC_RESULTS.md](POC_RESULTS.md) | 実機検証の環境・手順・結果・実際の通信例 |
| [ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md) | 状態の所有者、依存方向、公開操作の境界、既存の実行基盤・Watch との接続、障害時の扱い |
| [VISUALIZATION_EXTENSION.md](VISUALIZATION_EXTENSION.md) | 将来の独自可視化への拡張経路 |
| [DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) | MVP までの段階的な計画 |

表記: **[公式]** は公式資料で確認した事項、**[実機]** は今回の Windows 実機で検証した事項、**[推定]** は資料や実装からの推論、**NOT RUN** は未実施です。macOS・Linux の実機検証はすべて NOT RUN です。

## 2. 結論

1. **MVP は既存のデバッグアダプタだけで実現できる見込みが高い**（Windows で実機確認）。独自の DAP アダプタは MVP に不要です。
2. **入力の自動供給と、別の可視ターミナルなしの起動は、Windows で成立しました** [実機]。
   - GDB のネイティブ DAP（`gdb -i=dap`）では、`launch` の `args` を**配列ではなく 1 つの文字列** `"< in.txt > out.txt 2> err.txt"` で渡すと、Windows 版 GDB がリダイレクトを処理します。配列で渡すと `<` がリテラルの引数になり、入力は `NUL` のままです。公式文書は `args` を文字列の配列と記述しているので、文字列の受理は実装依存の挙動です（[STDIO_RESEARCH.md](STDIO_RESEARCH.md) 3 章）。
   - VS Code C/C++ 拡張（`cppdbg`）では、文書化された配列形式 `["<", "in.txt", ">", "out.txt", "2>", "err.txt"]` でリダイレクトできます。ただし Windows では `runInTerminal` で統合ターミナルのタブを開きます。
   - 隔離した VS Code（一時プロファイル）で、最小の拡張機能から `vscode.debug.startDebugging` を呼び、ブレークポイント停止・Step Over・Continue・正常終了まで成立しました。ターミナルは 1 件も開いていません。画面の目視確認は未実施です。
3. **stdout と stderr は DAP の `output` イベントでは分離できません**。GDB DAP は被デバッグプロセスの stdout と stderr を同じパイプに流し、どちらも category `stdout` で送ります。GDB 自身のメッセージも同じ category で混ざります [実機]。atc-rs が出力を管理するには、アダプタの外でリダイレクトする必要があります。
4. **最も実装負担の小さい方式**は、atc-rs がビルド・入力スナップショット・出力の受け口を用意し、薄い VS Code 拡張機能が既存のアダプタでセッションを開始する構成（構成 B）です。拡張機能を作らない構成 A（launch.json の生成）は、TUI からの開始ができず、利用者の `.vscode` を書き換える必要があります。
5. **Windows の GDB には重要な制約があります** [実機]。
   - プログラムのパス、`cwd`、ソースのパスに日本語（非 ASCII）を含むと、GDB DAP は失敗します。プログラムは起動せず、エラーも返しません。ソースのパスでは、ブレークポイントが解決せず、`stackTrace` が `'cp932' codec can't decode` で失敗します。GDB の CLI でも同じパスのブレークポイントは解決しません。
   - 未初期化の `std::string` がスコープにあると、Locals 全体の `variables` 要求が `Invalid length.` で失敗します。1 件ずつ要求すれば他の変数は取得できます。VS Code の Variables ビューにも影響する見込みです [推定]。`cppdbg`（GDB/MI 経由）では同じ状況で Locals を取得できました。
6. **macOS** は lldb-dap の `stdio`（lldb-dap 22.0 から）または CodeLLDB の `stdio` で同じ構成をとれる見込みです [公式]。実機は NOT RUN で、Xcode 付属の lldb-dap が `stdio` に対応しているかは未確認です。

## 3. 推奨方式（暫定）

| 層 | 推奨 | 理由 |
| --- | --- | --- |
| デバッグ基盤（atc-rs、UI 非依存） | 対象ソースの確定、デバッグ用ビルド、入力スナップショット、出力の受け口、セッション ID、資源の回収を持つ `DebugService`。RunScheduler とは別の資源として管理する | デバッグ対象は長時間停止するので、物理 attempt 最大 1 件のスケジューラに入れると通常実行を止める（[ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md) 5 章） |
| 起動仕様 | アダプタに依存しない `LaunchSpec`（プログラム、cwd、stdin、stdout、stderr、環境）を作り、アダプタごとの設定に変換する | GDB DAP は文字列の `args`、cppdbg は配列の `args`、lldb-dap・CodeLLDB は `stdio` と、表現が異なる |
| Windows のアダプタ | 第一候補は GDB DAP（拡張機能の `DebugAdapterDescriptorFactory` で `gdb -i=dap` を起動）。代替は cppdbg | GDB DAP はターミナルを開かず、追加の拡張機能も要らない。ただし 2 章 5 の制約の扱いを DBG1 で決める |
| macOS のアダプタ | lldb-dap。代替は CodeLLDB | どちらも `stdio` でファイル・パイプを指定できる [公式]。NOT RUN |
| エディタ連携 | 薄い VS Code 拡張機能。atc-rs とはユーザー単位の状態ディレクトリにある要求・状態ファイルでやり取りする。常駐の HTTP サーバーは作らない | 起動要求は実機で成立。ポートを開かず、認証なしのコマンド実行経路を作らない |
| stdin | セッションごとの入力ファイル（スナップショット） | 正確なバイト列、EOF、Restart での読み直しを実機で確認 |
| stdout・stderr | Windows は名前付きパイプ（atc-rs が読み手）、macOS は FIFO を第一候補とし、DBG1 で macOS を確認してから確定する。ファイルは代替 | パイプは停止中の出力取得、分離、上限（読まなければ書き手が待つ）を実機で確認 |
| TUI | 開始操作、状態表示、出力の表示、終了操作だけを持つ。ソースは重複表示しない | 状態遷移はサービスが持ち、TUI は購読する |

## 4. 既存 atc-rs への変更範囲（見込み）

- 追加: UI 非依存のデバッグ基盤のモジュール、エディタ連携のファイルプロトコル、TUI の操作と表示、Config の `[debugger]` 相当の設定、VS Code 拡張機能（別ディレクトリ）。
- 再利用: `runner` のコンパイルとプロセス木の管理、`workspace::load_test_samples`、`user_input::load_user_inputs`、`stress::load_saved_case_for_task`、`SourceName` と `workspace::check_source_file`、`safe_file` の no-clobber 配置、`editor` のエディタ判定。
- 原則として変更しない: `RunScheduler`、`RunResultStore`、`RunKind`、Cross-Contest Watch の受付・指紋・世代管理。
- 既存の `debug.hpp` による Debug（`d` キー、`--debug`）は別機能として残す。名称の衝突を避けるため、新機能は「Debugger」などの別名にする。

詳細は [ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md) を参照してください。

## 5. 将来の大規模改修への影響

デバッグ基盤は TUI・コマンド・エディタ連携から独立したモジュールとし、Command・Query・Event の境界を最初から分けます。Backend の公開 API 化では、この境界をそのまま公開し、TUI の購読とエディタ連携（ファイルプロトコル）を接続し直すだけで済む構造を目指します。常駐サーバー化・Cargo workspace 化は先行しません。

## 6. 独自可視化への拡張性

停止ごとの `stackTrace`・`scopes`・`variables`・`evaluate` は、拡張機能の `DebugSession.customRequest` から取得できました [実機]。vector の部分取得（`start`・`count`）も GDB DAP で動作し、`variablesReference` は Continue 後に無効になります [実機]。可視化は、停止の世代に結び付けたアダプタ非依存のスナップショットとして atc-rs に渡す経路が有力です（[VISUALIZATION_EXTENSION.md](VISUALIZATION_EXTENSION.md)）。

## 7. 判断が必要な事項

1. Windows で、非 ASCII を含むパス（Workspace・ユーザー名・成果物の置き場所）を MVP で非対応として明示的に拒否するか、回避策（ASCII の作業場所へのコピーとパスの写像）を作るか。
2. Windows の第一アダプタを GDB DAP にするか cppdbg にするか（ターミナルのタブ、Variables の堅牢性、cpptools への依存の比較）。
3. VS Code 拡張機能の配布方法（Marketplace、Release に VSIX を添付、未配布で開発者向けのみ）。
4. デバッグセッションの寿命（Contest 切り替え・Refresh・Home・atc-rs の終了で終えるか）。
5. デバッグ中の保存の扱い（通常実行を続ける案を推奨。[ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md) 6 章）。
6. デバッグ用ビルドのフラグ（`-g -O0` を加え、`-O2` を外すか。`-DLOCAL` と `debug.hpp` を含めるか。Windows で `-static` 等を使うか）。
7. macOS 実機（Apple Silicon）での DBG0 の残り（lldb-dap の版と `stdio`、FIFO、Xcode の有無）を誰がいつ実施するか。

未確認事項の一覧は [POC_RESULTS.md](POC_RESULTS.md) 9 章と [DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) 4 章を参照してください。
