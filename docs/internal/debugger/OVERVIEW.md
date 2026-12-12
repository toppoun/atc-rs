# インタラクティブデバッガ DBG0: 結論と推奨方式

開発者向け。2026-12-11 に `master`（`1f76599`）から作成した `feat/interactive-debugger` で行った技術調査（DBG0、コミット `e9f7f6b`）と、そのレビュー後の Windows 追加調査（DBG0-W2）、2026-12-12 の macOS 実機調査（DBG0-M、`86a88ff`）、同日の Windows の lldb-dap の比較検証（DBG0-W3、`8378706`）の要約です。DBG0 の主要な技術調査は終了しました。レビュー後の決定（macOS は Apple 版 lldb-dap、Windows は GDB DAP を暫定採用、DBG1 は macOS から）と、設計・実装の注意事項は [DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) の「DBG0 の終了と DBG1 以降の決定事項」にあります。製品コード・テスト・CI・`Cargo.toml` は変更していません。設計案は確定していません。現行の仕様ではなく、DBG1 以降の判断材料です。

## 1. 文書の構成

| 文書 | 内容 |
| --- | --- |
| [OVERVIEW.md](OVERVIEW.md) | この文書。結論、推奨方式、判断が必要な事項 |
| [PROTOCOL_COMPARISON.md](PROTOCOL_COMPARISON.md) | デバッガ（GDB・GDB DAP・GDB/MI・LLDB・lldb-dap・CodeLLDB・cpptools）とエディタ連携（launch.json・拡張機能 API・nvim-dap・Vimspector・独自プロキシ・独自アダプタ）の比較。構成 A〜D の比較 |
| [STDIO_RESEARCH.md](STDIO_RESEARCH.md) | 標準入出力の方式比較と実測（ファイル、パイプ、名前付きパイプ、PTY・ConPTY、DAP の `output` イベント、アダプタ固有の設定） |
| [POC_RESULTS.md](POC_RESULTS.md) | DBG0 の実機検証の環境・手順・結果・実際の通信例 |
| [MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) | DBG0-M の macOS 実機調査（Apple 版 lldb-dap、起動フックによる入出力と世代、FIFO、libc++ の変数表示、Restart の 3 案、グループガードとアダプタホストによる回収、パスとビルド、VS Code の画面確認、Windows との比較） |
| [WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) | DBG0-W2 の追加調査（Locals の失敗の原因と回避、アダプタの再比較、終了・回収、Restart と世代、出力の上限と名前付きパイプ、文字列の `args`、非 ASCII のパス、UI 非依存性、Watch との共存、エディタ連携プロトコル、macOS への引き継ぎ） |
| [WINDOWS_LLDB_COMPARISON.md](WINDOWS_LLDB_COMPARISON.md) | DBG0-W3 の Windows の lldb-dap の比較（LLDB 22.1.8 と 23.1.7-1 の変数表示、Python に依存しない Restart と世代の管理、所有者の消失時の回収、日本語のパス、DLL、GDB 方式の残課題への効果、両 OS の統一の判断） |
| [ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md) | 状態の所有者、依存方向、公開操作の境界、既存の実行基盤・Watch との接続、障害時の扱い、初期の設計と追記の不整合の整理（12 章） |
| [VISUALIZATION_EXTENSION.md](VISUALIZATION_EXTENSION.md) | 将来の独自可視化への拡張経路 |
| [DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) | MVP までの段階的な計画 |
| [poc/README.md](poc/README.md) | 再現資料（スクリプト、C++、試作拡張機能）と手順 |

表記: **[公式]** は公式資料・上流のソースで確認した事項、**[実機]** は Windows 実機で検証した事項、**[推定]** は資料や実装からの推論、**NOT RUN** は未実施です。DBG0 と W2 の事実の区別は各文書に記載しています。DBG0-M の文書は OS を区別するため **[Windows実機]**・**[macOS実機]**・**[画面確認]** を使います。Linux の実機検証は NOT RUN です。

## 2. 結論

1. **MVP は既存のデバッグアダプタだけで実現できる見込みが高い**（Windows で実機確認）。独自の DAP アダプタ・プロキシは MVP に不要です。W2 で追加したのは、DAP を解釈しない「アダプタホスト」と、GDB の Python で読み込むプリティプリンタの保護スクリプトだけです。
2. **入力の自動供給と、別の可視ターミナルなしの起動は、Windows で成立しました** [実機]。
   - GDB のネイティブ DAP（`gdb -i=dap`）では、`launch` の `args` を**配列ではなく 1 つの文字列** `"< in.txt > out.txt 2> err.txt"` で渡すと、Windows 版 GDB がリダイレクトを処理します。公式文書は `args` を文字列の配列としているので、実装依存の挙動です。引用符で囲めば特殊文字・日本語を含むリダイレクト先も扱えましたが、開けない先があると GDB は**エラーを出さずに全リダイレクトなしで実行**します（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 6・7 章）。
   - VS Code C/C++ 拡張（`cppdbg`）では配列形式でリダイレクトできますが、Windows では統合ターミナルのタブを開きます。
   - 隔離した VS Code で、拡張機能から `vscode.debug.startDebugging` を呼び、停止・ステップ・終了・Restart まで成立しました。W2 で、現在行の矢印と Variables ビューの表示を画面で確認しました。
3. **stdout と stderr は DAP の `output` イベントでは分離できません**。atc-rs が名前付きパイプの読み手になり、stdout・stderr を別々に読み続け、8 MiB まで保持して超過分を捨て、切り詰めを記録します（W2 で方式を修正。読むのをやめる DBG0 の案は撤回）。20 MiB×2 系統の同時出力・無限出力でもプログラムは止まりませんでした [実機]。
4. **GDB DAP の Variables ビューは、そのままでは主要な場面で使えません**（W2 で原因を特定）。GCC 16.1 の libstdc++ プリンタの不具合（`std::map`・`std::set` の `num_children` が `NameError`）により、**初期化済みの map・set があるだけで Locals 全体が失敗**し、VS Code には赤字のエラー行が 1 行だけ表示されます。未構築の string などでも同様に失敗します。GDB の公開 Python API で例外を値に変える保護スクリプトを読み込むと、すべての場面で正しく表示されました [実機]。上流 GCC では 2026-07 に修正済みです [公式]。
5. **Windows の GDB と MinGW の binutils は非 ASCII のパスに弱い** [実機]。GDB はプログラム・cwd・ソースのパスが日本語だと失敗します（DBG0）。W2 では、`as`・`ld` が日本語の出力パスを開けないことを、Python と Rust の `std::process::Command` の両方で確認しました。既存の runner でも、`TEMP` が日本語（ユーザー名が日本語など）だと C++ の Sample Test がコンパイルエラーになります（デバッガとは別の既存の問題として報告。未修正）。
6. **終了・回収**: GDB を直接起動すると、被デバッグプロセスが起動した孫プロセスが残ります。アダプタホスト（自分を `KILL_ON_JOB_CLOSE` の Job Object に入れてから GDB を起動する薄いプロセス）を挟むと、Extension Host や VS Code 本体を強制終了しても、孫まで含めて回収できました [実機]。所有者のロックの解放は、デバッグ対象の終了を意味しません。
7. **macOS**（DBG0-M）: Command Line Tools 付属の Apple 版 lldb-dap だけで MVP が成立しました（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md)）。この版では `stdio` が使えないので、`launchCommands` で LLDB の Python の起動フックを呼び、FIFO を開いて起動します。自動入力・EOF・ターミナルなし・stdout と stderr の分離・停止中の出力、libc++ の Locals（未構築の値があっても全体は失敗しない）、Restart（lldb-dap が自分で処理し、起動フックで世代を確定）、子・孫の回収（グループガード＋アダプタホスト）、日本語のパスを確認し、VS Code の隔離したインスタンスで矢印・Locals・STL の展開・Call Stack を画面で確認しました。残る問題は、ブレークポイントの未検証の表示、未構築のコンテナの展開での応答停止、開発者ツールの権限の初回設定です。

8. **Windows の lldb-dap**（DBG0-W3）: **Windows は GDB DAP を暫定採用し、両 OS の LLDB 系への統一は現時点では行いません**（[WINDOWS_LLDB_COMPARISON.md](WINDOWS_LLDB_COMPARISON.md)）。2026-12-12 に GDB DAP に確定しました（[DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 1 章）。
   - MSYS2 が現在配布している LLDB 23.1.7-1 は Python なしで、libstdc++ のコンテナを、要素があってもエラーなしで `size=0` と表示します [実機]。MVP の最優先の条件を満たしません。
   - Python ありの LLDB 22.1.8 は必須条件をすべて満たし、日本語のパスの制約もありません [実機]。Python を戻した版が配布され、同じ結果になれば切り替えを検討します。
   - 起動・Restart・世代の管理は、LLDB の Python を使わない方式で両版とも成立しました [実機]。
   - 所有者（atc-rs）が異常終了しても、アダプタホストが検知して、孫プロセスまで 10〜30 ms で回収できました。GDB にも使えます [実機]。
   - GDB 方式では、リダイレクトの失敗を `main` の先頭で検出でき（グローバル変数の初期化やコンストラクタよりは後）[実機]、文字列の `args` は GDB 18.1 のソースでも通ります [公式]。一方、GCC 16.1 の `unordered_map` は要素の半分が欠けて表示されるので、保護スクリプトに補正が必要です [実機]。

## 3. 推奨方式（暫定）

| 層 | 推奨 | 理由 |
| --- | --- | --- |
| デバッグ基盤（atc-rs、UI 非依存） | 対象ソースの確定、デバッグ用ビルド、入力スナップショット、出力の受け口、セッション ID と世代、資源の回収を持つ `DebugService`。RunScheduler とは別の資源として管理し、`RunScope` など TUI の型に依存しない | デバッグ対象は長時間停止するので、物理 attempt 最大 1 件のスケジューラに入れると通常実行を止める |
| 起動仕様 | アダプタに依存しない `LaunchSpec` を作り、アダプタごとの設定に変換する | GDB DAP は文字列の `args`、cppdbg は配列の `args`、lldb-dap・CodeLLDB は `stdio` |
| Windows のアダプタ | GDB DAP＋保護スクリプト（`unordered_map` の補正込み）＋所有者の消失を検知するアダプタホスト。`main` の先頭で出力の接続を確かめる（コンストラクタの実行よりは後）。暫定採用。lldb-dap は、Python ありの版が MSYS2 で配布された後の切り替え候補 | 優先順位 1〜5（変数表示、自動入力、ターミナルなし、出力の分離、回収）を実機で満たす（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 3 章）。現在の配布版の LLDB は 1 を満たさない（[WINDOWS_LLDB_COMPARISON.md](WINDOWS_LLDB_COMPARISON.md) 3 章） |
| macOS のアダプタ | Apple 版 lldb-dap（`xcrun -f lldb-dap`）＋起動フック（`launchCommands`）。代替は Homebrew LLVM の lldb-dap・CodeLLDB（NOT RUN） | 優先順位 1〜5 を実機で満たす。導入が不要（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 3 章） |
| エディタ連携 | 薄い VS Code 拡張機能とファイルプロトコル（要求の atomic publish、排他 claim、世代のハンドシェイク、1 事象 1 ファイルの状態通知）。常駐の HTTP サーバーは作らない | 2 ウィンドウでの排他、起動前の要求、古い要求・別 Workspace・未知の版・セッション外のプログラムの拒否を実機で確認 |
| 実行世代 | 世代の要求（GDB DAP は拡張機能の `createDebugAdapterDescriptor`、lldb-dap は起動フック）に、所有者が受け口を用意してから応答する（一か所で確定） | Windows の GDB DAP は Restart でアダプタを作り直す [実機]。macOS の lldb-dap はアダプタ内で Restart し、そのたびに `launchCommands` を再実行する [macOS実機] |
| stdin | セッションごとの入力ファイル（スナップショット） | 正確なバイト列、EOF、Restart での読み直しを確認 |
| stdout・stderr | Windows は atc-rs が読み手の名前付きパイプ（現在のユーザーだけの DACL、最初のインスタンスだけ、リモート拒否、重なり I/O）。macOS は世代ごとの FIFO（0700 のディレクトリ、0600、`O_NOFOLLOW`） | 停止中の取得、分離、上限、取消、世代ごとの受け口を両 OS で確認 |
| 非 ASCII のパス | Windows だけ: 成果物の保存先を ASCII のパスに置き（被デバッグプロセスの cwd は区別し、原則として通常実行と同じ Contest のディレクトリ）、ソースのパスが非 ASCII なら Debugger の開始時だけ理由を示して拒否 | 通常の機能は制限しない。パスの写像は初期版では避ける。macOS には制限を入れない（日本語のパスが動作 [macOS実機]） |
| TUI | 開始操作、状態表示、出力の表示、終了操作だけを持つ。ソースは重複表示しない | 状態遷移はサービスが持ち、TUI は購読する |

## 4. 既存 atc-rs への変更範囲（見込み）

- 追加: UI 非依存のデバッグ基盤のモジュール、エディタ連携のファイルプロトコル、アダプタホスト（サブコマンド）、保護スクリプトの同梱、TUI の操作と表示、Config の `[debugger]` 相当の設定、VS Code 拡張機能（別ディレクトリ）。
- 再利用: `runner` のコンパイル、`workspace::load_test_samples`、`user_input::load_user_inputs`、`stress::load_saved_case_for_task`、`SourceName` と `workspace::check_source_file`、`ContestTaskSnapshot`、`safe_file` の no-clobber 配置・移動、`editor` のエディタ判定。
- 原則として変更しない: `RunScheduler`、`RunResultStore`、`RunKind`、Cross-Contest Watch の受付・指紋・世代管理。
- 既存の `debug.hpp` による Debug（`d` キー、`--debug`）は別機能として残す。名称の衝突を避けるため、新機能は「Debugger」などの別名にする。
- 別件: 既存の runner の `TEMP` が非 ASCII の場合の問題（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 8.2）。

## 5. 将来の大規模改修への影響

デバッグ基盤は TUI・コマンド・エディタ連携から独立したモジュールとし、Command・Query・Event の境界を最初から分けます。TUI の型（`RunScope` など）は接続層で変換し、サービスは独自の対象・世代の型を持ちます。Backend の公開 API 化では、この境界をそのまま公開し、TUI の購読とエディタ連携を接続し直すだけで済む構造を目指します。常駐サーバー化・Cargo workspace 化は先行しません。DBG0-M で、アーキテクチャ改善 総合調査報告書（M2 完了時点）の 3・6・7・12・13・14 章と照合しました。Backend が UI に依存しない構成（報告書 13.1）、状態の所有（13.2）、Command・Query・Event（13.3）、受付と停止の契約（13.4）、常駐サーバーを作らない構成（13.5）と整合し、デバッガは報告書のフェーズ 1・2 が触る実行の受付境界に手を入れません。再利用できる部分・接続先だけを変える部分・移行が必要な部分は [ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md) 11 章にあります（DBG0・W2 の時点では報告書が未提供で、照合していませんでした）。

## 6. 独自可視化への拡張性

停止ごとの `stackTrace`・`scopes`・`variables`・`evaluate` は、拡張機能の `DebugSession.customRequest` から取得できました [実機]。vector の部分取得も動作し、`variablesReference` は Continue 後に無効になります [実機]。macOS の lldb-dap でも部分取得が動作し（2×10^5 要素の 3 件で 0.3 ms、全件は 10.9 s）、古い `variablesReference` はエラーではなく空の一覧を返すので、停止の世代は atc-rs 側で持つ必要があります [macOS実機]。可視化は、停止の世代に結び付けたアダプタ非依存のスナップショットとして atc-rs に渡す経路が有力です（[VISUALIZATION_EXTENSION.md](VISUALIZATION_EXTENSION.md)）。

## 7. 判断が必要な事項

0. （決定済み）アダプタと進め方。macOS は Apple 版 lldb-dap、Windows は GDB DAP を暫定採用する。DBG1 は macOS から始め、Windows の実装の直前に LLDB の Python を戻した版を 1 回だけ確認し、条件がそろわなければ GDB DAP で進める。（2026-12-12 に確認を終え、GDB DAP に確定。）
1. GDB の libstdc++ プリンタの不具合を保護スクリプトで回避するか、修正済みの GCC（上流は 16.2.0）を要件にするか。未構築の値のための保護は、どちらでも必要。
2. GDB DAP の文字列の `args`（文書にない挙動）を受け入れるか。17.2 は実機、18.1 はソースで確認済み。受け入れない場合の代替は cppdbg だけ（現在の LLDB は変数表示で不可）。
3. 非 ASCII のパスの方針（推奨: 成果物を ASCII に置き、ソースが非 ASCII なら開始時に拒否）と、成果物の置き場所を設定可能にするか。
4. 既存の runner の `TEMP` の問題を別の不具合として扱うか。
5. （決定済み）GDB 18.1・GCC 16.2.0 の確認のために、現在の環境を更新することは必須としない。必要な場合は、隔離した環境か、利用者の承認を得た環境で行う。
6. VS Code 拡張機能の配布方法（Marketplace、Release に VSIX を添付、未配布で開発者向けのみ）。
7. デバッグセッションの寿命（Home・終了で終了確認を出す案）。
8. デバッグ用ビルドのフラグ（`-g -O0` を加え、`-O2` を外すか。`-DLOCAL` と `debug.hpp` を含めるか。Windows で静的リンクするか）。
9. lldb-dap の Restart の方式。DBG0-M の推奨は、lldb-dap 自身の Restart と起動フックで世代を確定する案A（DAP プロキシ不要）。`launchCommands` を再実行しない版では Restart を終了に切り替える（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 8 章）。
10. （DBG0-W3 で実施済み）Windows の lldb-dap の比較。LLDB 22.1.8 の 4 パッケージを導入したままにするか、取り除くか（[WINDOWS_LLDB_COMPARISON.md](WINDOWS_LLDB_COMPARISON.md) 2.1）。
11. macOS の起動フック・グループガードの製品形（LLDB の Python を atc-rs が同梱するか、Python を避ける形にするか。Windows では Python を使わない `script` 方式が成立した。macOS では未確認）と、Developer mode が無効な環境の扱い（Doctor の確認、開始時の表示）。
12. （決定済み）Homebrew LLVM の lldb-dap・CodeLLDB などの追加の比較は行わない。

W2 のレビュー後に追記した未確定の設計上の注意点（所有者の消失の検知、起動途中のアダプタとの競合、リダイレクト失敗の判定、成果物の保存先と cwd の区別、status ファイルの管理など）は [WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 15 章にあります。

未確認事項の一覧は [POC_RESULTS.md](POC_RESULTS.md) 9 章、[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 14 章、[WINDOWS_LLDB_COMPARISON.md](WINDOWS_LLDB_COMPARISON.md) 17 章、[DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) 4 章を参照してください。
