# DBG0: 状態の所有権・依存方向・既存基盤との接続

開発者向け。設計案の比較で、確定した設計ではありません。2026-12-11 の DBG0-W2 で、UI 非依存性（2〜4 章）、実行世代（2・7 章）、終了・回収（9 章）、エディタ連携プロトコル（8 章）の案を修正しました。修正の根拠は [WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) です。2026-12-12 の DBG0-M（macOS 実機）の結果と、アーキテクチャ改善 総合調査報告書との照合を 11 章に追記しました。1〜10 章の Windows 前提の設計と 11 章の食い違いは、DBG0-W3 で 12 章に整理しました。**食い違う場合は 12 章を優先します**。最終仕様の確定時に 1 つに統合します（[DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) の「DBG0-M のレビュー後の申し送り」）。表記は [OVERVIEW.md](OVERVIEW.md) と同じです。コードの行番号は `1f76599` の時点です。

## 1. 既存実装で確認した部品

| 部品 | 場所 | デバッガでの扱い |
| --- | --- | --- |
| C++ のコンパイル | [src/runner.rs:90](../../../src/runner.rs) `compile_cpp_with_cancel_in`、[src/runner.rs:112](../../../src/runner.rs) `cpp_arguments` | 再利用できる。フラグは呼び出し側が渡す。`BuildOptions` は `debug.hpp` の include 用（`-DLOCAL`、`-D_GLIBCXX_ASSERTIONS`、`-I`）で、`-g` の指定はない |
| プロセス木の管理・タイムアウト・取消 | [src/runner.rs:198](../../../src/runner.rs)、`ChildGuard`（[src/runner.rs:413](../../../src/runner.rs)）、Job Object（[src/runner.rs:555](../../../src/runner.rs)） | コンパイルに再利用できる。被デバッグプロセスはデバッガの子なので対象外 |
| 取消の観測 | [src/attempt.rs:15](../../../src/attempt.rs) `AttemptCancellation`、[src/attempt.rs:47](../../../src/attempt.rs) `run_attempt` | 準備（コンパイル）の取消に同じ考え方を使える |
| 実行直前の再検証 | [src/commands/attempt_executor.rs:161](../../../src/commands/attempt_executor.rs) `RunContext::revalidate`、[src/commands/attempt_executor.rs:249](../../../src/commands/attempt_executor.rs) `resolve_source` | 準備の直前に同じ検証（世代のラベルでソース名を読み直し、`check_source_file`）を行う。`RunContext` は `pub(super)` なので、共有には可視性の調整が必要 |
| ソース名 | [src/source_name.rs:50](../../../src/source_name.rs) `SourceName`、[src/source_name.rs:190](../../../src/source_name.rs) `parse_source_name` | 対象の識別にそのまま使う |
| ソースの確認 | [src/workspace.rs:2304](../../../src/workspace.rs) `check_source_file`（`Runnable`・`Missing`・`StressHelper`） | 準備の直前に使う。別のソースへのフォールバックはしない |
| サンプルの読込 | [src/workspace.rs:2014](../../../src/workspace.rs) `load_test_samples`（2 回読んで一致を確認） | 入力スナップショットの元。`Sample.input` は UTF-8 の `String` で、ファイルのバイト列と同じ |
| User Input | [src/user_input.rs:97](../../../src/user_input.rs) `load_user_inputs`、実行要求の `UserInputRunSnapshot`（[src/tui/message.rs:495](../../../src/tui/message.rs)、`input: Arc<str>`） | 保存済みの入力または編集中のバッファをスナップショットにする（DBG5） |
| Stress の反例 | [src/stress.rs:1474](../../../src/stress.rs) `load_saved_case_for_task`、`SavedCaseLoad`（[src/stress.rs:1598](../../../src/stress.rs)） | 反例の `failed.in` をスナップショットにする（DBG5）。所有の確認は既存の束縛を使う |
| 既存の Debug | [src/debug.rs:8](../../../src/debug.rs) `materialize_debug_header`、[src/commands/test.rs:358](../../../src/commands/test.rs)、[docs/testing.md](../../testing.md) | 別機能として残す。新機能のビルドに `-DLOCAL` を含めるかは判断事項 |
| 実行の受付と世代 | [src/tui/message.rs:80](../../../src/tui/message.rs) `RunScope`、[src/tui/message.rs:245](../../../src/tui/message.rs) `RunKind`、[src/tui/message.rs:261](../../../src/tui/message.rs) `RunRequest`、[src/commands/run_scheduler.rs:50](../../../src/commands/run_scheduler.rs) `RunScheduler`、[src/commands/watch_worker.rs:30](../../../src/commands/watch_worker.rs) `RunWorker` | 変更しない方針（5 章） |
| Workspace の実行時間 | [src/commands/watch_tui.rs:545](../../../src/commands/watch_tui.rs) `WorkspaceRuntime`、[src/commands/watch_tui.rs:555](../../../src/commands/watch_tui.rs) `WorkspaceRuns` | デバッグ基盤の寿命をここに結び付ける案（8 章） |
| エディタの判定と起動 | [src/editor.rs:171](../../../src/editor.rs) `resolve`、[src/editor.rs:394](../../../src/editor.rs) `detect_integrated_editor`、[src/editor.rs:416](../../../src/editor.rs) `launch`、[src/tui/mod.rs:1012](../../../src/tui/mod.rs) | VS Code の判定（Windows はプロセスの祖先、macOS は `TERM_PROGRAM` と環境変数）を再利用し、拡張機能が応答しないときに `code <Workspace>` を開く |
| 設定 | [src/config.rs:168](../../../src/config.rs) `RunnerConfig`（`deny_unknown_fields`） | 新しい設定項目は Config・Settings・Doctor・利用者向け文書の変更を伴う |

## 2. 状態の所有者

| 対象 | 正本 | 備考 |
| --- | --- | --- |
| デバッグ対象ソース | atc-rs（要求時に確定した `SourceName` とそのパス） | M2 と同じく要求時に固定し、準備の直前に再検証する |
| Contest と task の識別 | atc-rs（サービス独自の `DebugTarget`: Contest のディレクトリ・ID、task ID、問題のラベル、`ContestTaskSnapshot` の束縛） | TUI の `RunScope` には依存しない（W2 で修正）。準備時のメタデータに束縛し、Refresh では「データが更新された」と表示する |
| 入力スナップショット | atc-rs（セッションのディレクトリにバイト列で保存） | 開始後は元のサンプル・User Input の変更に追従しない |
| デバッグ用バイナリ | atc-rs（セッションのディレクトリにビルド） | 通常実行の一時ビルド（attempt ごとの `tempdir`）とは別 |
| セッション ID | atc-rs（推測できない乱数） | パイプ名・ファイル名・要求に使う |
| 起動要求 | atc-rs（要求ファイル） | 拡張機能は読むだけ |
| 実行世代 | atc-rs（拡張機能の `createDebugAdapterDescriptor` での要求に対して、受け口を用意してから確定する） | 入力・stdout・stderr・アダプタの起動・デバッグ対象プロセス・終了通知を同じ世代に結び付ける。出力の接続から推測しない（W2） |
| 起動完了 | 拡張機能が報告し、atc-rs が記録する | `startDebugging` の結果、アダプタの生成、`process` イベントの PID（PID は表示と記録だけに使う） |
| デバッガの稼働状態 | アダプタ（とエディタ） | atc-rs は推測・確定しない。拡張機能が中継した場合も「エディタからの報告」として表示するだけ |
| デバッグ対象プロセス | デバッガ（GDB・LLDB） | atc-rs の子ではない。アダプタホスト（W2）の Job に入るので、ホストの終了で子まで終わる |
| アダプタの生存 | アダプタホストが保持する世代ごとのロック | 所有者のロックの解放はデバッグ対象の終了を意味しない（W2） |
| 出力 | atc-rs（名前付きパイプ・FIFO の読み手、またはファイル） | 世代ごとに受け口のインスタンスを作り、前の世代を閉じてから次を作る。読み続けて 8 MiB まで保持し、超過分を捨てる（W2） |
| 終了状態 | 拡張機能が中継する `exited` の終了コード、パイプの切断 | 両者が食い違う場合は「不明」と表示する |
| 資源の回収 | atc-rs | セッションのディレクトリ、パイプ、ロック |

デバッグ対象の Running・Stopped はアダプタが持つ状態です。atc-rs の状態遷移（7 章）には含めません。

## 3. 依存方向とモジュール

```text
tui/ ──購読・操作──▶ debugger::service ◀──操作── commands/（CLI、将来）
                        │   ▲
                        │   └── debugger::bridge（エディタ連携のファイルプロトコル）◀── VS Code 拡張機能
                        ├──▶ debugger::prepare（ソースの再検証、ビルド、入力スナップショット）
                        │        └──▶ runner / workspace / source_name / user_input / stress / safe_file
                        ├──▶ debugger::launch（LaunchSpec → GDB DAP・lldb-dap・cppdbg・CodeLLDB の設定）
                        └──▶ debugger::output（パイプ・FIFO の読み手、上限、世代）

atc debugger adapter-host（案。拡張機能がアダプタとして起動する薄いプロセス）
    Job Object に自分を入れてから GDB 等を標準入出力の継承で起動し、世代のロックを保持する。DAP は読まない。
```

- `debugger` は `tui` に依存しない。`src/tui/message.rs` の `RunScope`・`RunGeneration`・`RunId` も使わない。TUI の接続層が、`RunScope`・選択中のソース・サンプルの番号を `DebugTarget` と `InputSelector` に変換して Command を送り、サービスの Event を TUI の `Message` に変換する（W2）。TUI はサービスのイベントを購読する（`RunView` と同じ形）。既存の型の全面移動はしない。
- アダプタ固有の型（GDB の文字列の `args`、lldb-dap の `stdio`）は `debugger::launch` の中に閉じ込める。サービスは `LaunchSpec` だけを扱う。
- エディタ固有の通信は `debugger::bridge` に閉じ込める。サービスの状態とファイルの書式を混同しない。
- DAP のメッセージの型は MVP の atc-rs には不要（DAP を話すのは拡張機能とアダプタ）。可視化で必要になったら、アダプタ非依存のスナップショット型として別モジュールにする（[VISUALIZATION_EXTENSION.md](VISUALIZATION_EXTENSION.md)）。

## 4. 公開操作の境界（案）

| 種類 | 名前（案） | 内容 |
| --- | --- | --- |
| Command | `PrepareSession { target: DebugTarget, input: InputSelector }` | 対象の再検証、パスの検査（Windows の非 ASCII は開始時だけ拒否）、入力スナップショット、ビルド。結果は `SessionId` |
| Command | `RequestStart { session, editor: EditorTarget }` | 要求ファイルを置く。エディタの起動は別の Command |
| Command | `OpenEditor { session }` | 要求を受け取るウィンドウがないときに `code <Workspace>` を実行する |
| Command | `EndSession { session }` | 拡張機能に終了を依頼し、回収まで進める |
| Command | `CancelPreparation { session }` | ビルド中の取消 |
| Query | `session(id) -> SessionSnapshot` | 準備の段階、エラー、エディタの受付、世代、終了コード、ソースの失効 |
| Query | `output(id, stream, range) -> OutputChunk` | 出力の取得。世代と切り詰めを含む |
| Event | `Prepared`・`PreparationFailed`（コンパイルエラー、非 ASCII のパスを含む）・`Claimed`・`GenerationArmed { generation }`・`DebuggeeStarted { generation, pid }`・`Output { generation, stream, truncated }`・`RedirectFailed { generation }`・`DebuggeeEnded { generation, exit }`・`Ended`・`Released`・`SourceChanged`・`SourceRemoved`・`ContestDataChanged` | TUI と将来の API の通知 |

`InputSelector` は `Sample(n)`（MVP）、`UserInput(id) | UserInputDraft(snapshot)`、`StressCase`（DBG5）です。状態遷移は純粋な関数（状態 × 入力 → 状態 × 副作用の指示）にし、ファイル・プロセス・パイプの操作は実行器が行います（既存の `ExecutionState` と同じ分け方）。

## 5. 実行基盤との関係: RunKind か独立したセッションか

| 観点 | `RunKind::Debug` として RunScheduler に入れる | 独立した `DebugSession` |
| --- | --- | --- |
| 物理 attempt の上限（Workspace で最大 1 件） | 停止中も枠を占有し、Sample・Stress・User Input をすべて止める | 枠を使わない。デバッグは別枠で最大 1 件 |
| 最新要求が勝つ規則 | 同じ問題の保存（新しい要求）がデバッグを取り消してしまう | 影響しない |
| 再キュー | 中断した Samples の再キューの規則がデバッグに合わない | 不要 |
| 取消 | `AttemptCancellation` は atc-rs の子プロセスを止める前提。被デバッグプロセスは GDB の子 | エディタ経由で終了を依頼する |
| 世代の失効（Home、Refresh、Contest の手動切り替え） | 失効の join がデバッグを強制終了する | 寿命を別に決められる |
| 結果の表示 | `RunResultStore` の保持上限・R1 に乗る | 出力は別の表示にする |
| 既存契約への影響 | M2 の受付・失効・帰属の契約と INVARIANTS 5 章の多くに手を入れる | 変更なし（INVARIANTS に別枠の追記が必要） |

**独立した `DebugSession` を推奨します。** RunScheduler と RunResultStore は変更しません。M2 の原則（要求時のソース名の固定、直前の再検証、フォールバックなし）は準備に適用します。デバッグの出力は RunResultStore に書かないので、Sample の結果と取り違えません。

INVARIANTS の「Workspace の物理 attempt は最大 1 件」は通常実行の契約として残し、デバッグ用のビルドと被デバッグプロセスは別枠であることを明記する必要があります。CPU の競合（Stress 実行中のデバッグ）は許容し、ビルドだけは通常実行と同時に走り得ることを利用者向けに説明します。

## 6. Watch との共存

| ケース | 推奨する扱い |
| --- | --- |
| Sample の実行中にデバッグを開始 | 実行は続ける。デバッグのビルドは別スレッドで行う |
| Stress の実行中にデバッグを開始 | 同上。CPU を取り合う |
| デバッグ中に同じソースを保存 | 通常の Watch はそのまま Sample Test を実行する。デバッグ中のバイナリは古いままなので、TUI に「ソースが変わった（再ビルドが必要）」と表示する。行番号がずれる |
| デバッグ中に別の問題を保存 | 通常どおり |
| デバッグ対象ソースの削除・同名の再作成 | セッションは続ける（バイナリとソースは独立）。M2 の削除の失効は通常実行の要求・結果に適用され、デバッグには「ソースが削除された」とだけ表示する。再作成されたファイルは別のものとして扱い、自動で関連付けない |
| Contest を切り替える | Cross-Contest Watch 有効時の通常の切り替えでは続ける（Workspace の実行時間に属する）。単一 Contest モードの手動切り替えは判断事項 |
| Refresh | 対象 Contest のメタデータが変わり得るので、セッションを「Contest のデータが更新された」と表示する。継続するか終了するかは判断事項 |
| Home に戻る | 判断事項。案は「終了の確認を出して終了」。提出と同じく Workspace の寿命で続ける案もある |
| atc-rs の終了 | 終了を拡張機能に依頼し、一定時間待って回収する。エディタが応答しない場合、デバッグはエディタ側に残り、資源は次回起動時に回収する（9 章） |

共存の条件（バイナリの分離、取消しない、ソースの変化の通知、出力の非混入、物理 attempt の契約、CPU 競合の実測）は [WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 10 章にまとめました。

デバッグ終了時の保存の扱い:

| 案 | 内容 | 評価 |
| --- | --- | --- |
| 通常実行を続ける（推奨） | デバッグ中も保存ごとに通常どおり実行する。終了時に追加の実行はしない | Watch・Cross-Contest Watch の基準指紋・受付順・通知の集約・世代管理に手を入れない |
| 停止中の保存をすべて実行 | 受付を保留し、終了後に順に実行 | 受付の保留は Home の吸収と似た新しい境界が必要で、契約の変更が大きい |
| 最新の保存だけ実行 | 同上で最新だけ | 同上 |
| 明示的な再実行を待つ | 終了後に利用者が `r` | 自動実行の契約に例外を作る |

## 7. セッションの状態遷移（atc-rs が持つ部分）

> Restart、`DebuggeeActive` への遷移、`RedirectFailed` の時点は、12.1 節で修正しました。

```text
Preparing ──(ビルド失敗)──▶ PreparationFailed ──▶ Released
    │(取消)──▶ Ending
    ▼
Prepared ──RequestStart──▶ Requested ──(拡張機能が受付)──▶ Claimed
    │                         │(時間切れ: 受け手なし)──▶ Unclaimed ──OpenEditor──▶ Requested
    ▼                         ▼
  Ending ◀──EndSession── Claimed ──(gen n の要求→受け口を用意→ready)──▶ Armed(n)
    │                                   │(process イベント＋stdout・stderr の接続)
    │                                   ▼
    │                             DebuggeeActive(n) ──(接続が欠ける)──▶ RedirectFailed(n) ──▶ Ending
    │                                   │(DebuggeeEnded(n)／アダプタのロック解放)
    ▼                                   ▼
  Ended ◀──(エディタがセッション終了を報告／依頼の期限)── Claimed（次の gen n+1 の要求を待つ）
    │
    ▼
 Released（パイプを閉じ、ディレクトリを削除、ロックを解放）
```

- `DebuggeeActive` の中の Running・Stopped は持たない（2 章）。
- Restart は `DebuggeeActive(n)` → `Claimed` → `Armed(n+1)` → `DebuggeeActive(n+1)`。VS Code は同じ `DebugSession.id` のままアダプタを作り直す [実機]。世代は、拡張機能の `createDebugAdapterDescriptor` での要求と所有者の `ready` のハンドシェイクで一か所で確定する。パイプの接続から推測しない（W2 で修正。DBG0 の「パイプの新しい接続で数える」案は撤回）。アダプタが `restart` を自分で処理する場合（lldb-dap）の扱いは未解決（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 5.2）。
- 古い世代の出力・終了通知は世代で拒否する（`RunId` と同じ考え方）。

## 8. エディタ連携（ファイルプロトコル案）

| 項目 | 案 |
| --- | --- |
| 置き場所 | ユーザー単位の状態ディレクトリの `debug/sessions/<id>/`（Workspace には書かない。Workspace 監視の通知と利用者のファイルを避ける）。Windows では ASCII のパスが必要（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 8.4）。成果物の保存先と被デバッグプロセスの cwd は区別し、cwd は原則として通常実行と同じ Contest のディレクトリにする |
| 要求 | `request.json` を no-clobber で置く。内容は session ID、Workspace のルート、Contest、ソースのパス、バイナリのパス、入力、出力の受け口、アダプタの種類。**コマンドやアダプタの実行ファイルのパスは含めない** |
| 受付 | 拡張機能は、自分の Workspace フォルダが Contest を含む場合だけ `claim` を no-clobber で作る。先に作れたウィンドウが受け持つ |
| 世代 | 拡張機能が `gen/<n>.request` を排他作成し、所有者が受け口を用意して `gen/<n>.ready` を書く（W2） |
| 状態 | 拡張機能が `status/` に 1 事象 1 ファイルを一時名から rename で書く（部分書き込みを読まない。W2 で追記方式から変更）。受付、`startDebugging` の結果、アダプタの生成、`process` の PID、`exited` の終了コード、セッション終了。各事象に世代を付ける。atc-rs は内容を表示と状態遷移の入力にだけ使い、実行しない |
| 終了依頼 | atc-rs が `control` を置き、拡張機能が `vscode.debug.stopDebugging(session)` を呼ぶ |
| ロック | atc-rs が `owner.lock`、アダプタホストが世代ごとの `adapter-<n>.lock` を保持する。所有者のロックが取れる要求は古い要求として拒否する。回収の条件は 9 章 |
| 版と照合 | `protocol: 1`（未知の版は拒否）、`workspaceRoot` と自分の Workspace フォルダの一致、プログラムと入力はセッションのディレクトリ内の通常ファイル、パイプ名は形式を照合、`args` は拡張機能が組み立てる（W2 で実機確認） |
| 安全性 | ネットワークのポートを開かない。拡張機能はアダプタの実行ファイルを自分の設定から決め、バイナリはセッションのディレクトリ内に限る。Workspace Trust を要求する |

URI ハンドラは最前面のウィンドウが処理し [公式]、ウィンドウを選べないので MVP では使いません。常駐の HTTP サーバーは不要です。可視化でイベントの遅延が問題になったら、トークン付きの名前付きパイプ・Unix ドメインソケットを検討します。

エディタ側から開始する代替（拡張機能のコマンドが `atc debug prepare --json` のような CLI を呼ぶ）も成立します。TUI が開いていない場合に有用ですが、TUI と CLI の 2 つのプロセスがセッションを持つことになるので、所有者の規則（CLI で作ったセッションは拡張機能が終了時に回収を依頼する）を決める必要があります。

## 9. 障害条件

> 所有者の消失、強制終了、回収の確認は、12.1 節で修正しました。

| 条件 | 扱い（案） |
| --- | --- |
| コンパイル失敗 | `PreparationFailed` にし、診断を表示する。要求ファイルは置かない |
| デバッグアダプタの起動失敗 | 拡張機能が `startDebugging` の失敗・アダプタの終了を報告し、`Ended` にする。GDB の場所は Doctor でも確認する |
| エディタが存在しない・受け手がない | 時間切れで `Unclaimed`。`OpenEditor` を提示する |
| エディタとの通信切断・Extension Host の終了 | 状態ファイルの更新が止まり、終了通知は来ない。GDB は DAP の接続が切れると終了し、被デバッグプロセスも消える [実機]。孫プロセスはアダプタホストがなければ残る [W2 実機]。アダプタのロックの解放とパイプの切断で検出する |
| デバッグ対象の異常終了 | `exited` の終了コードとパイプの切断。セッションはエディタが終えるまで続く |
| エディタの強制終了 | 隔離した VS Code の本体を強制終了すると、アダプタホスト経由の GDB・被デバッグプロセス・孫プロセスがすべて消えた [W2 実機] |
| デバッグアダプタの起動途中の取消 | `configurationDone` の前後での `disconnect`、VS Code の開始直後の `stopDebugging` で、残存なし [W2 実機] |
| リダイレクトの失敗 | GDB は報告せず、全リダイレクトなしで実行する [W2 実機]。所有者が世代の stdout・stderr の接続を確かめ、欠けていれば終了を依頼する |
| atc-rs の終了 | 終了依頼を出して待つ。応答がなければエディタ側に残す。所有者のロックは解放されるが、デバッグ対象は動き続ける [W2 実機]。次回起動時に回収 |
| 停止中のデバッグ対象の強制終了 | TUI → `EndSession` → 拡張機能 → `stopDebugging`。`terminate`（GDB は `kill`）で回収を確認 [実機] |
| 古い終了通知の遅着 | session ID と世代で照合し、終了済みのセッション・古い世代の通知を捨てる |
| セッションの再起動 | 新しい世代。入力は同じスナップショットを先頭から読む [実機] |

Windows では、被デバッグプロセスが実行中の間はバイナリを削除できません（`ERROR_ACCESS_DENIED`）[W2 実機]。回収は、所有者のロック・すべての世代のアダプタのロックが取れ、バイナリを削除できる場合だけ行い、そろわなければ次回起動時に再試行します。保存した PID を根拠にプロセスを終了しません（PID は再利用され得る）。詳細は [WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 4 章です。所有者の消失をアダプタホストが検知する方式、起動途中のアダプタとの競合、リダイレクト失敗の判定での到着順序と切断、status ファイルの回収・順序・重複・件数の上限は未確定です（同 15 章）。

## 10. 大規模改修での変更箇所と再利用箇所

| 区分 | 内容 |
| --- | --- |
| 再利用 | `debugger::service` の Command・Query・Event、`prepare`、`launch`、`output`、状態遷移の純粋関数 |
| 接続の移し替え | TUI の購読（チャネルから公開 API のイベントへ）、`bridge`（ファイルプロトコルから API の通知へ置き換えるか併存） |
| 変更しない | アダプタ（既存のものを使う）、拡張機能のデバッグ部分（`startDebugging` と Tracker） |
| 先行しない | 常駐サーバー化、Cargo workspace 化、全体の API 化 |

## 11. DBG0-M: macOS の結果と総合調査報告書との照合

2026-12-12 に追記。macOS の実機結果は [MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) です。照合した報告書は「atc-rs アーキテクチャ改善 総合調査報告書」（M2 完了時点の `d30aec7` を対象とした調査。リポジトリには含まれていない）で、特に 3 章（現行アーキテクチャと責務）、6 章（実行要求のライフサイクル）、7 章（並行処理・同期・Watch）、12 章（設計案の比較と移行リスク）、13 章（公開 API による Frontend／Backend 分離）、14 章（移行ロードマップ）を見ました。報告書と現在のコードが違う場合はコードを正とし、`86a88ff` で次の部品が報告書の記述どおり存在することを確認しました: `src/tui/message.rs` の `RunScope`・`RunGeneration`・`RunId`、`runner::compile_cpp_with_cancel_in`、`workspace::load_test_samples`・`check_source_file`・`ContestTaskSnapshot`、`user_input::load_user_inputs`、`stress::load_saved_case_for_task`。報告書の開発順序（M3〜M6・U1/U2 の後にフェーズ 0 から）よりも、今回のデバッガ優先の指示を優先しています。既存アーキテクチャの改善と、報告書の既知の不具合（F13 など）の修正には着手していません。

### 11.1 macOS の結果による設計案の修正

| 項目 | 修正 |
| --- | --- |
| 起動仕様の変換（`debugger::launch`） | lldb-dap 向けに「起動フック」（`launchCommands` で LLDB の Python を読み込み、世代の要求・FIFO を開いた起動・ガードの起動を行う）を追加する。Apple 版 lldb-dap では `stdio` が使えない。GDB DAP の文字列の `args` と同じく、アダプタ固有の部品として変換層に閉じ込める |
| 世代の確定点 | 所有者の側（要求を受けて受け口を作り、`ready` を書く）は共通。要求を出す側はアダプタで違う: GDB DAP は拡張機能の `createDebugAdapterDescriptor`（Restart でアダプタを作り直す）、lldb-dap は起動フック（Restart のたびに `launchCommands` を再実行する）。どちらも FIFO・パイプの接続から世代を推測しない |
| 回収（`atc debugger adapter-host` 案） | Windows は Job Object。macOS はアダプタホスト（所有者のロックを待って lldb-dap のグループを終了）とグループガード（被デバッグプロセスのグループに入り、関係するプロセスの終了・所有者の消失で `killpg`）の 2 つ。OS ごとの別モジュールにし、9 章の状態の区別（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 9.6）を共通の契約にする |
| 回収の判定 | Unix では実行中のバイナリを unlink できるので、削除の成功をプロセスの終了の根拠にしない（Windows の 9 章の規則は使えない）。ロック・ガードの終了・`NOTE_EXIT` で判断する |
| 出力の受け口（`debugger::output`） | macOS は FIFO（0700 のディレクトリ、0600、`O_NOFOLLOW`、`fstat` の照合、`select` と取消用パイプ）。保持上限・読み捨て・切り詰めの記録は共通 |
| エディタ連携（`debugger::bridge`） | 同じファイル方式が成立した。拡張機能の所有者の生存確認には、Node に `flock` がないので補助（atc-rs のサブコマンドなど）が必要 |

### 11.2 報告書の目標との対応

| 報告書の観点 | デバッガの設計 |
| --- | --- |
| Backend は UI に依存しない（13.1） | `debugger` は `tui` に依存せず、`RunScope`・`RunGeneration`・`RunId` も使わない（3 章）。Ratatui の型、キー、モーダルを参照しない |
| 状態の所有（13.2） | Backend: セッション ID、世代、入力スナップショット、出力のバッファと切り詰め、アダプタ・ガードの生存、資源の回収。Frontend: 選択中の Sample、出力の表示位置、終了確認のモーダル。エディタ（VS Code）が持つ状態（ブレークポイント、表示中の変数）を atc-rs に複製しない |
| Command・Query・Event（13.3） | 4 章の案のとおり。要求ファイルを置いたこと（Published）と拡張機能の受付（Claimed）を区別し、`Submitted` と `Accepted` を混同しない報告書の考え方と合わせる |
| 受付・停止・起動・終了の契約（13.4） | 準備の拒否は状態を変えない。`EndSession` は session ID と世代で対象を固定する。長い I/O（ビルド、FIFO の読み取り、ガードの待機）は状態のロックの外で行う。出力・状態通知の容量を決める（各 8 MiB、通知の件数の上限は DBG1 以降） |
| 並行処理（7 章） | デバッグは RunScheduler の物理 attempt（最大 1 件）に入らない別枠（5 章）。FIFO の読み手と要求の監視は専用のスレッドで、Watch のワーカー・RunWorker とロックを共有しない |
| プロセス・crate 構成（13.5） | 常駐サーバーを作らない。エディタとはファイル、アダプタとは既存のアダプタ（DAP は拡張機能と lldb-dap の間）。アダプタホスト・ガードは短命の OS 用プロセスで、13.5 の IPC サーバーとは別物 |
| 最小プロトタイプ（13.7） | DBG1 の縦切り（TUI なしの CLI からサンプル 1 件をデバッグ）は、報告書の「Sample Test の 1 経路を公開境界から使う headless の試作」と同じ形で、Service の境界の検証を兼ねられる |
| 移行ロードマップ（14 章） | フェーズ 1・2 が触る `watch_worker`・`run_scheduler`・`run_results`・`message` の受付境界に、デバッガは手を入れない。デバッガの追加が後のフェーズの比較・切り戻しの妨げにならない |

### 11.3 将来の大規模改修での扱い

| 区分 | 内容 |
| --- | --- |
| 将来も変更せず再利用できる部分 | 状態遷移の純粋関数、`LaunchSpec` とアダプタごとの変換（起動フック、GDB DAP の設定）、出力の読み手（FIFO・名前付きパイプ、上限と切り詰め）、回収の OS 別モジュール（グループガード・アダプタホスト・Job Object）、世代のハンドシェイク、ファイルプロトコルの書式と VS Code 拡張機能、準備（ソースの再検証、デバッグ用ビルド、入力スナップショット） |
| 接続先だけを変更すればよい部分 | TUI の購読（TUI のチャネル → 公開 API の Event）、TUI の操作（キー → Command）、TUI の型（`RunScope`・選択中のソース・Sample の番号）から `DebugTarget`・`InputSelector` への変換、出力の表示（Query）、CLI の隠しサブコマンドからの利用 |
| 現在の構造への依存が残る部分 | `runner` のコンパイル関数と `RunnerConfig`（フラグの組み立て）、`workspace`・`user_input`・`stress` の読み込み関数、`ContestTaskSnapshot`・`SourceName`・`safe_file`。これらは報告書の Backend の領域にあり、Engine の内部に移っても意味は変わらない見込み。TUI の `App` が DebugService のハンドルを持つ点（Watch のワーカーと同じ形） |
| 将来の大規模改修時に移行が必要な部分 | DebugService の所有者を TUI の `App` から Engine へ移すこと、Event の配送を公開 API の購読に置き換えること、`[debugger]` 相当の設定の置き場所（報告書 13.2 の設定の所有）、Home・終了時のセッションの寿命の規則（報告書 13.5 の常駐化をしない前提の Quit／Home の契約に合わせる） |
| 先行しない | Cargo workspace 化、Backend 全体の API 化、常駐サーバー化、全体の状態管理の刷新、大規模リファクタリング |

## 12. DBG0-W3: 設計の不整合の整理

2026-12-12 に追記。1〜10 章は Windows の GDB DAP だけを前提にした初期の設計、11 章は macOS の結果による追記で、両者には食い違いがあります。Windows の lldb-dap の比較（[WINDOWS_LLDB_COMPARISON.md](WINDOWS_LLDB_COMPARISON.md)）の結果も踏まえて、どちらを使うかを整理しました。1〜11 章の本文は経緯として残し、**食い違う場合はこの章を優先します**。アダプタの選択はレビューで決まりました（macOS は Apple 版 lldb-dap、Windows は GDB DAP を暫定採用）。それ以外の仕様は DBG1 以降で確定します。設計と実装の注意事項は [DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) の「DBG0 の終了と DBG1 以降の決定事項」にあります。

### 12.1 食い違いと統一案

| 項目 | 1〜10 章 | 11 章・W3 | 統一案 |
| --- | --- | --- | --- |
| 世代の要求元（2・7・8 章） | 拡張機能の `createDebugAdapterDescriptor` | lldb-dap は起動のたびに実行される `launchCommands` | 要求元はアダプタごとに違ってよい。**確定するのは常に所有者**で、受け口を用意してから `ready` を書く。パイプの接続や DAP のイベントから世代を推測しない |
| アダプタのロック（2・8 章） | 世代ごとの `adapter-<n>.lock` | lldb-dap は 1 つのアダプタで複数の世代を実行する | ロックの番号は**アダプタの起動の通し番号**とし、実行世代 `n` とは別の番号にする。GDB ではたまたま一致する |
| Restart（7 章） | VS Code がアダプタを作り直す | アダプタの中で処理される | 状態遷移は `DebuggeeActive(n)` → `Armed(n+1)` だけを持つ。アダプタの終了は必須の段階にしない |
| `DebuggeeActive` への遷移（7 章） | `process` イベントと stdout・stderr の接続 | macOS の Restart では `process` が来ない | **両方の受け口の接続を、起動時の停止で確かめてから続行する**ことを条件にする。`process` の PID は表示と記録だけに使う |
| リダイレクトの失敗（7・9 章） | 実行開始後に接続の欠けを見て終了を依頼する | 入口（LLDB）・`main` の先頭（GDB）で検出できる | 起動時の停止で判定し、失敗なら続行せずに起動の失敗として扱う。**GDB の停止は、グローバル変数の初期化やコンストラクタの後**なので、利用者のコードが動く前の保証ではない。自動で続行するときは、利用者自身のブレークポイントを飛ばさない |
| 所有者の消失（6・9 章） | デバッグはエディタ側に残り、次回起動時に回収する | macOS・Windows とも、ホストが所有者のロックの解放を検知して回収できる | **所有者が消えたらホストが回収する**。次回起動時は、12.2 節の回収の結果を確かめ、正常回収と確認できたものだけ残ったファイルを削除する |
| 強制終了（8・9 章） | 終了依頼は拡張機能の `stopDebugging` | アダプタが応答しないと効かない | 通常は拡張機能に依頼し、期限を過ぎたら所有者がロックを放してホストに終了させる。DAP には依存しない |
| 回収の確認（9 章） | ロックとバイナリの削除 | Unix では削除の成功が根拠にならない | ホストは、プロセスがなくなったことを確かめ、**その記録を残してから**ロックを放す。ホスト自身が異常終了するとロックだけが解放されるので、ロックが取れることだけでは回収の完了としない（12.2 節の 3 つの結果）。バイナリの削除は Windows だけの補助 |
| アダプタホストの構造（3 章の図） | 自分を Job Object に入れる | W3 では Job の外に残り、アダプタを停止状態で作って Job に入れる | W3 の形。回収の確認ができ、`src/runner.rs` の手順と同じ |
| 起動設定（3 章） | lldb-dap は `stdio` | Apple 版は `stdio` を無視。Windows では使えるが、世代を分けられない | lldb-dap は `launchCommands`。アダプタ固有の設定は `debugger::launch` に閉じ込める |
| 終了コード・終了通知 | `exited` と `terminated` | lldb-dap の Restart では古い世代の `exited` が来ない | 新しい世代の要求を受けた時点で、古い世代を**論理的に失効**させる（以後の出力・通知を受け付けない）。古い世代のプロセスと子孫の**物理的な回収**は別に確かめる |
| Restart で使うもの（7・9 章） | 同じ入力スナップショット | 同じバイナリを起動し直す | 同じ入力スナップショットと**同じバイナリ**を使う。再ビルドは別のセッションの開始にする |
| 終了対象の特定（9 章） | 保存した PID を使わない | 親の PID も再利用される（W3 で実例） | PID・PPID だけで終了対象を決めない。Job Object・プロセスグループ、開いたままのハンドル、生成時刻の照合を使う |

### 12.2 区別する寿命

| 寿命 | 始まり | 終わりの根拠 |
| --- | --- | --- |
| セッション | `request.json` の公開 | 下のすべてが終わり、資源を削除した |
| アダプタ（通し番号 `a`） | ホストの起動 | ホストの正常回収の記録があり、`adapter-<a>.lock` が取れる |
| 実行世代 `n`（論理） | `gen/<n>.ready` | 次の世代の要求、`exited`、またはアダプタの終了。以後の出力・通知を受け付けない |
| 実行世代 `n` のプロセスと子孫（物理） | プロセスの起動 | OS の仕組みで、残っていないことを確かめた。世代ごとに確かめられない場合は、アダプタの正常回収まで「残っている可能性がある」とする |
| 受け口 `n` | 世代 `n` の準備 | 所有者が閉じた |
| 停止（StopEpoch） | `stopped` | 次の `continued`・実行の要求 |

エディタのセッションの終了通知は、どの寿命の終わりの根拠にもしません（アダプタの終了より先に来ることがあるため）。

アダプタの回収の結果は、次の 3 つに分けます。

| 結果 | 見分け方 | 資源の扱い |
| --- | --- | --- |
| 正常回収 | ホストが、Job・グループにプロセスがないことを確かめた記録を残して終わり、ロックも取れる | 削除できる |
| 異常終了 | ロックは取れるが、記録がない（ホスト自身が強制終了されたなど） | 削除しない。Windows では Job のハンドルが閉じてプロセスが終了する見込みだが、完了は別の方法で確かめる |
| 回収未確認 | 確認の期限切れ、または世代の要求だけがあってアダプタのロックが作られていない | 削除しない。次回の起動時に確かめ直す |

W3 の PoC のホスト（`w3_adapter_host.py`）は正常回収の記録を残さず、10 秒で確認を打ち切った場合もロックを放します。製品では 3 つを区別できる形にします。

### 12.3 共通化の境界

| 部分 | 区分 |
| --- | --- |
| `debugger::service`、状態遷移、世代の確定、入力スナップショット、出力の保持と切り詰め、`debugger::bridge`、拡張機能の受付・状態通知・終了依頼 | 共通 |
| 受け口（名前付きパイプ／FIFO）、ホスト（Job Object／プロセスグループとガード）、ロック（`LockFileEx`／`flock`）、no-clobber の公開 | OS 固有。共通の契約は 12.1 と 12.2 |
| 起動設定の組み立て、世代の要求元、接続を確かめる時点、保護スクリプト・要約の設定、対応版の確認（LLDB では Python の有無） | アダプタ固有。`debugger::launch` と拡張機能のアダプタ別の部分 |
| 非 ASCII のパスの拒否 | アダプタ固有（GDB だけ）。成果物とコンパイラの `TEMP` を ASCII に置く規則は Windows の MinGW 固有 |

組み合わせは Windows が GDB DAP（DBG0-W3 で暫定採用、2026-12-12 に確定）、macOS が Apple 版 lldb-dap です。Windows を lldb-dap に替える場合に変わるのは、上の表の「アダプタ固有」の行だけです。

### 12.4 報告書の方針との整合

11.2・11.3 節の対応は変わりません。アダプタホストは短命の OS 用プロセスで、常駐サーバーではありません。Debugger Service は TUI の型に依存せず、RunScheduler・RunResultStore・Watch の受付境界には手を入れません。所有者のロックと世代の受け渡しは Service の内側にあり、公開 API に移すときも Command・Query・Event の形は変わりません。
