# DBG2: Debugger Service の現状調査と設計

開発者向け。2026-12-17 に、`feat/interactive-debugger` の `e89fcf4`（DBG1 の正式な完了の記録）を基準に、現在のデバッガの構成を調べ、DBG2（UI 非依存の Debugger Service）の設計と実装計画をまとめたものです。

**状態（2026-12-17）**: Service の基本方針と、既存の実装を再利用する方針は承認されました（判断の結果は 14 章）。R3-1・R3-2 には追加の条件が付き、8 章を改めました。続けて **DBG2-1** を実装しました。R3-2・R3-3・最新の CI の失敗を直し、2 回目の回答（同日）を受けて R3-1 を案 W で直しました（8 章、実装の記録は 15 章）。DBG2-1 は同日の独立レビュー R1 で、製品の必須の修正なしに承認され、コミットしました（16 章、[DBG2_1_REVIEW_R1.md](DBG2_1_REVIEW_R1.md)）。R3-1 は模擬の検証だけで、実際の認証ダイアログでは確かめていません。続けて **DBG2-2**（Service の境界と、レビューの後に決まった必須事項）を実装しました（17 章）。5〜7 章は実装に合わせて改めました。DBG2-2 の独立レビュー R1（同日）で、製品の必須の修正が 1 件（K-1: 準備中の 3 回目の Ctrl+C）見つかりました（18 章、[DBG2_2_REVIEW_R1.md](DBG2_2_REVIEW_R1.md)）。K-1 と任意の改善 J-2 を同日に直しました（18.1）。同日の限定の再レビュー R2 で、K-1・J-2 の対応が確かめられ、新しい必須の修正なしに **DBG2-2 全体が承認され、コミットしました**（19 章、[DBG2_2_REVIEW_R2.md](DBG2_2_REVIEW_R2.md)）。続けて、コミット `bfc0edc` の CI の全ジョブが成功したことを確かめ、**同日に DBG2-1・DBG2-2・DBG2-3 と DBG2 全体の正式な完了を記録しました**（20 章）。同日、利用者の判断で、インタラクティブデバッガの master への統合と一般の利用者向けの正式な配布を延期しました。DBG3〜DBG6 は機能開発のブランチの中で進めます（20.4〜20.6）。

根拠は次のように区別します。

- **[コード]**: `e89fcf4` のコードを読んで確かめた。
- **[文書]**: 既存の記録による。過去の実測を含み、今回は実測していない。
- **[推定]**: コードと記録からの推定で、確かめていない。
- **[未確認]**: 実装のときに確かめる必要がある。

行番号は `e89fcf4` の時点です（DBG2-1 で変えた部分は関数名で示します）。[ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md) は DBG0 の案なので、現在のコードと照合し、食い違う点はコードを正としました。

## 0. 要約

- **DBG2 の要件の多くは、DBG1 で既に満たしている。** `debugger` は TUI・CLI・DAP に依存せず、状態遷移は I/O のない [session.rs](../../../src/debugger/session.rs) にあり、世代の失効、出力の保持と範囲の取得、終了と強制終了、回収の 3 区分、OS ごとの部品がそろっている（2 章）。
- **足りないのは 4 点。** (1) `start` がビルドの間、呼び出し側のスレッドを止める。(2) 現在の状態を問い合わせる手段がなく、UI が Event を畳み込むしかない。(3) 準備の進捗・起動中・出力の更新・回収中を表す Event がない。(4) 準備の失敗が Event ではなく `Result` で返る。
- **提案（4〜7 章）。** 新しいサービス層やモジュールは作らない。`start` を非ブロッキングにし、セッションのスレッドが準備から回収まで受け持つ。`SessionHandle` に `snapshot()` を加える。Event を 5 種類加える。Snapshot は Event 列の畳み込みで作るので、Query と Event は食い違わない。
- **R3-1（8.1）** は macOS で、案 W により **起動の期限の中で作成が終わる場合を直した**（Windows では起きない）。終了の求めの後も、ホストは答えの時刻から数えた起動の期限（60 s）の残りまで起動フックの記録を待ち、所有者もその分だけホストを待つ。回収の証明は変えず、期限の中で記録が届かなければ今までどおり回収未確認。終了の求めの後はプログラムを動かさない。案 F（止めた親の子を所属とする）は採らない。**模擬の検証だけで、実際の認証ダイアログでは確かめていない**。
- **R3-2（8.2）** は macOS で **直した**。状態ディレクトリの直下の `live/<ID>.json` に、作成から停止を確かめた削除までセッションの存在を記録し、ディレクトリのない記録があれば OS の再起動まで新しいセッションを始めない。所有者の強制終了や `lost.json` の失敗にもよらないので、`active.lock` と早い `lost.json` は不要になった。
- **R3-3（8.3）** は回帰テストを **加えた**。`files.lock` を早く放す 2 通りの変異で失敗することを確かめた。
- **最新の CI の失敗（8.4）** は製品の競合だった。受付を読むのがホストの登録より先だったので、間に書かれると `Claimed` が出なかった。読む順番を直した。
- **実装は 3 段階**（11 章）。DBG2-1（R3-1〜R3-3 と CI の失敗。実装済み、独立レビュー R1 で承認）、DBG2-2（Service の境界。実装済み。独立レビュー R1 の必須の修正 K-1 を直し、限定の再レビュー R2 で承認され、コミットした）、DBG2-3（文書・検証・独立レビュー）。3 段階とも完了し、2026-12-17 に DBG2 の正式な完了を記録した（20 章）。
- **DBG2-2（17 章）。** `start` は待たずにハンドルを返し、セッションのスレッドが準備から回収までを受け持つ。`snapshot()`・`request()` と 5 種類の Event を加えた。準備の失敗・取消は `Completed(NotPrepared)` に統一した。エディタの Stop を所有者が読んだ後は新しい `go` を出さない（必須事項 6）。I-1〜I-3 も直した。
- **判断の結果**は 14 章、**DBG2-1 の実装の記録**は 15 章、**独立レビュー R1 の要約**は 16 章、**DBG2-2 の実装の記録**は 17 章、**DBG2-2 の独立レビュー R1 の要約と K-1・J-2 の対応**は 18 章、**DBG2-2 の限定の再レビュー R2 の要約**は 19 章、**DBG2 の正式な完了と今後の開発方針**は 20 章にあります。

## 1. 現在の実装構成

### 1.1 モジュール

| ファイル | 責務 | OS |
| --- | --- | --- |
| [debugger.rs](../../../src/debugger.rs) | 公開する名前（`pub(crate) use`）。ここが UI との境界 | 共通（macOS・Windows 以外は `UNAVAILABLE` だけ） |
| [types.rs](../../../src/debugger/types.rs) | 識別子（`SessionId`・`ExecutionGeneration` など）、`DebugTarget`・`StartRequest`・`Event`・`EndReason`・`Reclaim`・`Completion`・`DebuggerError` | 共通 |
| [owner.rs](../../../src/debugger/owner.rs) | `start`、セッションの作成・掃除（`begin`・`sweep`）、`Owner` のループ、`SessionHandle`・`EndHandle`、`check`・`state` の答え | 共通の部分と macOS の部分（`#[cfg]`） |
| [owner_windows.rs](../../../src/debugger/owner_windows.rs) | 所有者の Windows の部分（権限の構成、Job と台帳による回収の証明、`HeldFiles`） | Windows |
| [session.rs](../../../src/debugger/session.rs) | 1 セッションの状態遷移（`Input` → `Action`）。I/O なし | 共通 |
| [requests.rs](../../../src/debugger/requests.rs) | 世代の要求の読み取りと応答。読む番号は `Session` が決める | 共通 |
| [prepare.rs](../../../src/debugger/prepare.rs)・`prepare/cpp.rs` | 対象の再検証、入力のスナップショット、デバッグ用ビルド、ツール用のパス | 共通（Windows はパスの検査） |
| [output.rs](../../../src/debugger/output.rs) | 世代ごと・ストリームごとの出力の保持（8 MiB、超過分は数だけ数える）、範囲の取得 | 共通 |
| [store.rs](../../../src/debugger/store.rs) | 状態ディレクトリ（非公開、リンクをたどらない、no-clobber の公開、作成・削除の手順） | 共通（Windows は DACL） |
| [bridge.rs](../../../src/debugger/bridge.rs) | 拡張機能・ホスト・フックと交わすファイルの書式 | 共通 |
| [adapter.rs](../../../src/debugger/adapter.rs)・`adapter/` | アダプタの選択、`Restarts`、lldb-dap・GDB 固有の部分と起動フック | アダプタ固有 |
| [editor.rs](../../../src/debugger/editor.rs) | 拡張機能の有無と、Contest を開いたウィンドウの確認 | 共通 |
| [platform/](../../../src/debugger/platform.rs) | ロック、出力の受け口（FIFO・名前付きパイプ）、ホスト、ガード、回収の判定、プロセスの同定 | OS 固有 |
| [wording.rs](../../../src/debugger/wording.rs) | OS ごとの文言 | 共通 |
| [commands/debugger.rs](../../../src/commands/debugger.rs) | 暫定 CLI（`atc debugger start`）と、拡張機能・フック用の内部コマンド | 共通（割り込みは OS ごと） |

### 1.2 現在の公開境界

[debugger.rs](../../../src/debugger.rs) が UI に見せるのは次だけです [コード]。

| 種類 | 名前 |
| --- | --- |
| 操作 | `start(&StartRequest, is_cancelled, notify) -> Result<SessionHandle, DebuggerError>` |
| ハンドル | `SessionHandle`（`end_handle`・`next_event`・`output`、`Drop`）。`EndHandle`（`end`・`force`）は `end_handle()` から得る |
| 値 | `DebugTarget`・`StartRequest`・`Event`・`Completion`・`Reclaim`・`EndReason`（テストだけ）・`Stream`・`ExecutionGeneration`・`EditorStart`・`DebuggerError` |
| 内部コマンド用 | `adapter_host`・`check_request`・`state_answer`・`group_guard`（拡張機能・フックが使う。Service の境界には含めない） |

`debugger` から `tui`・`RunScope`・`RunGeneration`・`RunId`・`RunScheduler`・`RunResultStore` への参照はありません [コード: `src/debugger/`・`src/commands/debugger.rs` を検索]。

### 1.3 StartRequest と DebugTarget

[types.rs:168](../../../src/debugger/types.rs) と [types.rs:179](../../../src/debugger/types.rs) [コード]。

| 型 | 項目 | 意味 |
| --- | --- | --- |
| `DebugTarget` | `contest_directory`・`contest_id`・`labels`・`problem`・`source` | 何をデバッグするか。ソース名（言語を含む）は要求の時点で固定し、使う直前に同じ名前で読み直す。別のソースへのフォールバックはしない |
| `StartRequest` | `target`・`sample: NonZeroUsize`・`runner: RunnerConfig` | Sample 1 件の入力で対象をデバッグする要求。コンパイラの設定は呼び出し側が渡す |

どちらも `Clone` で、TUI の型を含みません。DBG5 の User Input・Stress の反例は、`sample` を入力の種類に置き換えて `prepare::resolve` だけで扱える形です（12 章）。

### 1.4 SessionHandle の責務と寿命

[owner.rs:739](../../../src/debugger/owner.rs) [コード]。

- **持つもの**: コマンドの送り口（`Sender<Command>`。中身は `End { force }` だけ）、Event の受け口（`Receiver<Event>`）、出力（`Arc<Outputs>`）、所有者のスレッドの `JoinHandle`。
- **作られる時点**: `start` が準備を終え、要求を公開し、`Owner::spawn` が所有者のスレッドを起動した後。`Event::Published` はスレッドの起動前に送られる（[owner.rs:867](../../../src/debugger/owner.rs)）。
- **終わり**: `Drop` が `End { force: true }` を送り、所有者のスレッドを `join` する。回収が終わるまで呼び出し側を止める。
- **所有者が panic したとき**: `next_event` は受け口の切断を見て、失敗の `Completed`（回収未確認）を作って返す。

### 1.5 Event の種類

[types.rs:294](../../../src/debugger/types.rs) [コード]。

| Event | 送る時点 | 送る場所 |
| --- | --- | --- |
| `Published` | 要求を公開した後 | `Owner::spawn` |
| `Claimed` | エディタのウィンドウが `claim.json` を作った | `Session`（`Requested` → `Claimed`） |
| `Started { generation, pid }` | 両方のストリームの接続とガード（Windows は Job の一員）を確かめ、実行を許可した | `Session::proceed` |
| `Expired { generation }` | その世代の出力が完結し、以後の通知を受け付けない（プロセスの消滅は意味しない） | `Session::expire` |
| `Exited { generation, exit_code }` | プログラムが自分で終わったとエディタが報告した（表示用） | `Session::notice` |
| `Stopped { generation }` | 終了の途中でプログラムが終わった（終了コードは自分のものではない） | 同上 |
| `Stopping` | エディタに終了を依頼した | `Session::end`（アダプタがあるときだけ） |
| `Forcing` | 所有者のロックを放し、エディタを通さずに終わらせ始めた | `Session::force` |
| `Completed(Completion)` | 回収の判定が終わった。最後に 1 回 | `Owner::finish` |

### 1.6 状態の問い合わせと出力の取得

- **状態**: 問い合わせる手段はありません。UI は Event を順に受け取り、自分で状態を作ります。CLI の `follow` は `Started`・`Expired` から、どの世代の出力を表示するかを決めています [コード: [commands/debugger.rs:145](../../../src/commands/debugger.rs)]。
- **出力**: `SessionHandle::output(generation, stream, offset, max) -> Option<OutputChunk>`。読み手のスレッドがバッファに写し、表示は自分の速さで範囲を取り出します。`OutputChunk` は `bytes`・`next`（次に頼む位置）・`state`（未接続・接続中・EOF・取消）・`dropped`（上限の後に捨てたバイト数）を持ちます。保持するのは現在とその前の 2 世代です（[output.rs:12](../../../src/debugger/output.rs)）。
- **出力の更新の通知**: ありません。CLI は 30 ms ごとに取りに行きます。

### 1.7 開始・取消・終了

- **開始**: `start` は呼び出し側のスレッドで、環境の確認・以前のセッションの掃除（最大 10 s 待つ）・ビルドを行い、要求を公開してから所有者のスレッドを起動します。
- **準備中の取消**: 呼び出し側が渡す `is_cancelled` を、ロックの待ち・GDB の確認（Windows）・コンパイル・公開の直前で見ます。`start` を呼んだスレッドは止まっているので、取消は別のスレッドが立てた旗で伝えます（CLI は Ctrl+C の回数）。
- **終了**: `EndHandle::end`（エディタに依頼し、時間内に終わらなければエディタなしで終わらせる）、`EndHandle::force`（すぐにエディタなしで）。CLI は Ctrl+C の 1 回目を `end`、2 回目を `force`、3 回目を即時の終了に割り当てています。

### 1.8 OS 依存部分と共通部分

| 区分 | 内容 |
| --- | --- |
| 共通 | `types`・`session`・`requests`・`output`・`store`（Windows の DACL を除く）・`bridge`・`editor`・`wording`・`prepare`・`owner.rs` の共通部分（`start_with` の骨組み、`Owner::run`・`collect`・`perform`、`check_records`・`remember_lost_records`）・CLI の表示 |
| macOS | `platform/macos/`（FIFO、`flock`、ホスト、グループガード、記録からの回収の判定、プロセスの同定）、`owner.rs` の `begin`・`sweep`・`classify`・`standing`・`finish`・`prepare` など、lldb-dap と起動フック |
| Windows | `platform/windows/`（アクセス制御、`LockFileEx`、Job Object、台帳、名前付きパイプ、権限の構成、ホスト、回収の証明、ツール用のパス）、`owner_windows.rs`、GDB と起動フック |
| アダプタ固有 | `adapter/`（`Restarts`、`lldb.rs`・`gdb.rs`、フック）、拡張機能の `lib/adapters.js` |

### 1.9 ロック・スレッド・プロセス・ファイルの所有者

| 資源 | 持ち主 | 期間 | 補足 |
| --- | --- | --- | --- |
| `store.lock` | セッションを作る・消す atc | 掃除と作成、削除、`lost.json` の記録の間だけ（待ちは最大 5 s） | 状態ディレクトリの相互排他 |
| `owner.lock` | 所有者のプロセス（`Locks.owner`） | 作成から `ReleaseOwnership` まで | 放すと、ホストとガードがすべてのプロセスを終わらせる |
| `files.lock` | 所有者のプロセス（`Locks._files`） | 作成から、削除の直前（store lock の下）または回収未確認の確定まで | 他の atc は待たず、持たれているかだけを見る |
| `build.lock` | 準備中の atc（macOS はコンパイラと、ビルド中に同じ atc が起動したほかの子も継承し得る） | ビルドの間 | 所有者が消えても、コンパイラが動く間は残す |
| `adapters/<a>.lock` | アダプタホスト（VS Code の子） | ホストの起動から結果の記録まで | |
| 所有者のスレッド（`debugger-session`） | `SessionHandle` が `join` する | `Owner::spawn` から `Completed` の送信まで | |
| 出力の読み手（`debugger-output`） | 世代の `Sinks` | 準備から世代の失効まで | macOS は失効で `join`。止めるためのパイプは、ほかの子に引き継がれない（`child_process.rs`、DBG4-B2）。Windows は最大 1 s 待ち、止まらなければ切り離す（`FINISH_LIMIT`） |
| CLI の割り込みのスレッド | CLI | セッションの間 | |
| コンパイラ | 準備のスレッド（`runner` の取消付き） | ビルドの間 | 取消の競合は R3-4（範囲外） |
| アダプタホスト | VS Code が起動 | アダプタの間 | |
| lldb-dap／GDB | ホスト | 同上 | macOS は自分のプロセスグループ、Windows はアダプタごとの Job |
| debugserver | lldb-dap が `--setsid` で起動（別のグループ） | | [文書: [MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 9.1] |
| 被デバッグプロセス | debugserver の子で自分のグループ（Windows は Job の一員） | | |
| グループガード | 起動フック | プログラムの間 | macOS のみ |
| セッションのファイル | 所有者: `session.json`・`request.json`・`gen/*.ready`・`gen/*.go`・`stop.json`・`lost.json`（Windows は `reclaimed.json`・`gdb.json`）。拡張機能: `claim.json`・`replies/`・`status/`。ホスト: `adapters/*`。フック: `gen/*.request`・`launched`・`failed`・`guard`（macOS） | | 書式は `bridge.rs` |

## 2. DBG2 の要件との対応表

| 要件 | 現状 | 根拠 | DBG2 で行うこと |
| --- | --- | --- | --- |
| `debugger` は `tui` と TUI 固有の型に依存しない | 満たす | 1.2 [コード] | なし |
| `RunScheduler`・`RunResultStore` を変えない。通常実行と独立 | 満たす | [コード]。INVARIANTS 12 章 | なし |
| デバッグ開始（Command） | 一部 | `start` がビルドの間ブロックする | 非ブロッキングにする（5.1） |
| 準備中の取消 | 一部 | 呼び出し側の `is_cancelled` | `EndHandle` で統一（6.3） |
| セッション終了・強制終了 | 満たす | `EndHandle` | 準備中にも効くようにする |
| 現在のセッション（Query） | なし | Event を UI が畳み込む | `snapshot()`（5.2） |
| 準備・起動・実行・終了・回収の状態 | なし | 同上 | `Phase`（5.2・7.1） |
| 対象と実行世代 | 一部 | 対象は呼び出し側が持つ。世代は Event だけ | `request()`・`snapshot().run` |
| 出力の取得 | 満たす | `output()`（1.6） | なし |
| 終了結果 | 一部 | 最後の Event だけ | `snapshot().completion` |
| 回収未確認などの状態 | 一部 | `Completion.reclaim`。以前のセッションは開始の拒否（`Busy`）で分かる | 変更なし（14 章 D-8） |
| 準備の進捗（Event） | なし | `notify` の文字列 | `Preparing`・`Note` |
| 開始要求の公開と受付 | 満たす | `Published`・`Claimed` | なし |
| 起動中 | なし | 内部の `GenerationStage::Prepared` だけ | `Launching` |
| 実行世代の開始 | 満たす | `Started` | なし |
| 出力の更新 | なし | 30 ms ごとに取りに行く | `Output`（合図だけ） |
| 終了 | 一部 | `Stopping`・`Forcing`・`Completed`。終了の決定と回収の完了の間が見えない | `Reclaiming` |
| 回収 | 満たす | `Completion.reclaim` の 3 区分 | なし |
| エラー | 一部 | 準備の失敗は `Result`、実行中は `EndReason` | `EndReason::NotPrepared`（5.4） |
| 状態遷移の純粋関数とテスト | 満たす | `session.rs` の 56 件、`requests_tests.rs` の 14 件、`owner_tests.rs` の 38 件（macOS、エディタ・ホスト・フックを模擬）、`owner_windows_tests.rs` の 20 件 | 活用する（10 章） |
| 古い要求・世代の失効 | 満たす | `RequestNumber`・nonce・`is_expired`。出力は世代ごとの別バッファ | なし。ハンドルの失効をテストで確かめる |
| UI スレッドを止めない | 一部 | 所有者は専用のスレッド。準備と `Drop` が呼び出し側を止める | 6 章 |
| 共有状態のロック中に長い I/O をしない | 満たす | `Outputs`・`OutputBuffer` のロックは複製の間だけ。ファイルとプロセスの操作は所有者のスレッドがロックなしで行う [コード] | 新しいロックにも同じ規則（6.8） |
| R3-1・R3-2・R3-3 | DBG2-1 で対応（R3-1 は案 W。起動の期限の中で作成が終わる場合だけ。実際の認証ダイアログでは未検証） | 8 章 | 8 章 |
| macOS・Windows の両方 | 満たす | 1.8 | 共通の部分で行う |

## 3. 現在の CLI から Owner までの処理の流れ

### 3.1 準備（呼び出し側のスレッド）

1. **対象の解決**（[commands/debugger.rs:105](../../../src/commands/debugger.rs) `resolve`）: 作業ディレクトリと `-c` から Contest を決め、メタデータ・問題・ラベル・ソース名（既定は C++ の主ソース）を読み、`Config::load()?.runner` と合わせて `StartRequest` を作る。
2. **呼び出し**（[commands/debugger.rs:89](../../../src/commands/debugger.rs) `start`）: 割り込みのハンドラを入れ、`debugger::start(&request, &|| 割り込み > 0, &mut |note| 表示)` を呼ぶ。ここで止まる。
3. **選択と確認**（[owner.rs:71](../../../src/debugger/owner.rs) `start` → [owner.rs:83](../../../src/debugger/owner.rs) `start_with`）: `adapter::select` → `prepare::resolve`（Contest の正規化、ソースの再検証、Sample の読み込みと `ContestTaskSnapshot`）→ `prepare::tool_paths`（Windows は使えないパスを拒否）→ `adapter::check_environment`（macOS は lldb-dap と権限の警告、Windows は GDB の機能）→ Windows の権限の構成 → `Store::open_at` → `editor::check`。
4. **セッションの作成**（[owner.rs:283](../../../src/debugger/owner.rs) `begin`、Windows は [owner_windows.rs:137](../../../src/debugger/owner_windows.rs)）: store lock の下で `sweep`（終わったセッションの削除と、障害の判定）。障害がなければ `create`（`partial/` で作って `sessions/` へ移し、`owner.lock`・`files.lock` を取る）。待つ価値のある障害なら最大 10 s 待つ。
5. **ビルドと公開**（[owner.rs:176](../../../src/debugger/owner.rs) `prepare_session`）: `build.lock` → `prepare::materialize`（入力の書き込み、ソースの再確認、SHA-256、`cpp::build`、SHA-256 の再確認）→ `build.lock` の削除 → 取消の確認 → `Launch`（macOS は入力の dev・ino、Windows は入力とプログラムを開いたまま持つ `HeldFiles`）→ Windows の `gdb.json` → メタデータの再検証 → `request.json` と `requests/<id>.json` の公開。
6. **失敗したとき**: セッションを消し（macOS は `remove_session`、Windows は `remove_unused`）、消せなければ `notify` で伝え、`Err` を返す。
7. **所有者の起動**（[owner.rs:854](../../../src/debugger/owner.rs) `Owner::spawn`）: チャネルと `Outputs` を作り、`Published` を送り、スレッドを起動して `SessionHandle` を返す。

### 3.2 実行（所有者のスレッド）

[owner.rs:900](../../../src/debugger/owner.rs) `Owner::run` は、20 ms ごとに次を繰り返します [コード]。

1. 届いたコマンドを `Input::End` にする。
2. `collect`: 受付・拒否、エディタの通知、ホストの登録とロックの解放（`judge_end` で終わり方を判定）、置き換えたアダプタの確認、フックの記録、ストリームの接続、世代の要求（番号は `Session::next_request`）を読む。読めなければ `Input::Failed`。
3. `Session::handle` が `Action` を返し、`perform` が実行する（ストリームを作って応答、拒否、失効、実行の許可 `go`、拒否の `go`、`stop.json`、所有者のロックの解放、Event の送信）。
4. `Action::Finish` で `finish` に進む。

### 3.3 終了と回収

- **macOS**（[owner.rs:1331](../../../src/debugger/owner.rs)）: 受け口を閉じ、所有者のロックを放す → `standing`（ホストを最大 5 s、結果のないホストの記録を最大 10 s 待つ）→ `check_records`（最後に確かめる）→ 完全回収なら `remove_session`、そうでなければ残す。記録が消えていれば `remember_lost_records` で `lost.json` を置く。
- **Windows**（[owner_windows.rs:887](../../../src/debugger/owner_windows.rs)）: 所有者のロックを放し、許可を閉じ、Job ごとに `end_generation`（1 つの期限 10 s）→ ホストを待つ → `check_records` → 証明がそろえば `reclaimed.json` を置いて `remove_owned`。
- 最後に `Completed` を送る。

### 3.4 CLI が担当している処理

| 処理 | 場所 | DBG2 での扱い |
| --- | --- | --- |
| CLI の引数から `StartRequest` を作る | `resolve` | CLI に残す（TUI は自分の状態から作る） |
| 割り込みの数え方と、`end`・`force`・即時終了への割り当て。Windows のコンソールを閉じたときの待ち | `interrupts`・`InterruptWatch` | CLI に残す |
| 準備中の取消の旗と、メモの表示 | `start` の引数 | 旗は Service の `EndHandle` に移る。表示は `Note` で残す |
| どの世代の出力を追うかの判断 | `follow`・`Shown` | `snapshot().run` で分かるようになる。表示は CLI に残す |
| 出力の表示（ラベル、CR LF、UTF-8 の分割、制御文字） | `Console` | CLI に残す |
| 終了理由と回収の表示、終了コード | `report` | CLI に残す |

## 4. 提案する Service の境界

### 4.1 方針

- **既存の部品をそのまま境界にする。** 境界は [debugger.rs](../../../src/debugger.rs) の `pub(crate) use` で、`SessionHandle` がセッションごとの Command・Query・Event の窓口になる。新しい `service` モジュールやトレイトは作らない（14 章 D-7）。
- **1 セッション = 1 ハンドル = 1 スレッド。** セッションのスレッドが準備から回収までを受け持つ。UI スレッドは、どの操作でも待たない。
- **状態は Service が決める。** UI は Phase を表示するだけで、Event の組み合わせから段階を推測しない。
- **Snapshot は Event の畳み込み。** 同じ純粋関数で作るので、Query と Event は食い違わない。
- **session.rs は変えない。** 追加の Event は所有者が `Action` から作る。

### 4.2 境界の図

```text
TUI（DBG4）・CLI・将来の GUI
   │ start(request, wake)            ─▶ SessionHandle
   │ EndHandle::end / force          ─▶ コマンド（どの段階でも受け付ける）
   │ snapshot() / output() / request() ◀─ Query（短いロックで複製を返す）
   │ next_event()                     ◀─ Event（順序付きの待ち行列。wake で起こす）
───┼────────────────────────── ここから下は UI を知らない
   ▼
セッションのスレッド: 準備（prepare・begin）→ Owner::run（session.rs）→ finish（回収）
   ├─ 出力の読み手（platform の Sinks）── Outputs
   └─ ファイル（bridge）── 拡張機能・ホスト・フック
```

### 4.3 Command・Query・Event の割り当て

| 種類 | 操作 | 既存か |
| --- | --- | --- |
| Command | `start(request, wake)` | 変更（非ブロッキング） |
| Command | `EndHandle::end()`: 準備中は取消、実行中はエディタへの依頼 | 変更（準備中にも効く） |
| Command | `EndHandle::force()`: 準備中は取消、実行中はすぐにエディタなしで | 変更（同上） |
| Query | `snapshot() -> SessionSnapshot` | 新規 |
| Query | `request() -> &StartRequest`（対象と入力。不変） | 新規 |
| Query | `output(generation, stream, offset, max)` | 既存 |
| Event | `next_event(timeout)`（`Duration::ZERO` で待たない） | 既存。Event を 5 種類追加 |

ほかの Command は、今は作りません。エディタを開く操作（`OpenEditor`）は DBG3、Restart はエディタが行い、Watch との共存の通知は DBG5 です。R3 が DBG2 の候補に挙げた「回収未確認のセッションを管理する操作」は、14 章 D-8 で扱います。

### 4.4 送った時点・受け付けた時点・始まった時点

| 操作 | 送った | 受け付けた | 実行が始まった・終わった |
| --- | --- | --- | --- |
| 開始 | `start` が返る（`Preparing`） | 要求の公開 `Published`、エディタの受付 `Claimed` | 実行の許可を出した `Launching{n}`、実行を許した `Started{n}` |
| 終了 | `end()`・`force()` を呼んだ（UI が知っている） | `Stopping`・`Forcing`。アダプタがなければ直接 `Reclaiming` | `Reclaiming`（終わりが決まった）→ `Completed`（回収の判定まで済んだ） |
| 準備中の取消 | 同上 | 準備が旗を見たとき | `Completed`（`NotPrepared(Cancelled)`）。公開の後に届いた取消は通常の終了になる（6.3） |

コマンドを送ったことを Snapshot には入れません。Snapshot は Event だけから作り、送った後で受け付けられるまでの表示は UI が持ちます。

### 4.5 作らないもの

HTTP サーバー、常駐デーモン、公開 API、トレイトによる差し替え、複数セッションの同時実行、通常実行の `RunScheduler`・`RunResultStore` への統合、DAP の型。

## 5. Command・Query・Event の型

DBG2-2 で実装しました。この章は実装に合わせて改めた型と契約です（実装の記録は 17 章）。

### 5.1 Command

```rust
/// 準備から回収までを自分のスレッドで行うセッションを始める。準備の結果は Event で伝える。
/// 失敗するのはスレッドを作れなかったときだけ。
pub(crate) fn start(request: StartRequest, wake: Option<Wake>) -> io::Result<SessionHandle>;

/// Event を待ち行列に入れた後に、セッションごとの通知用のスレッドから呼ぶ（5.7 の 1）。
/// 待っても panic してもセッションは止まらない。合図であって、Event の数ではない。
/// 中で `snapshot()` を呼んでもよい（共有の状態のロックを放してから呼ぶ）。
pub(crate) type Wake = Box<dyn FnMut() + Send>;

impl EndHandle {
    /// 準備中なら取消。実行中ならエディタに依頼し、時間内に終わらなければエディタなしで終わらせる。
    pub(crate) fn end(&self);
    /// 準備中なら取消。実行中ならすぐにエディタなしで終わらせる。
    pub(crate) fn force(&self);
}
```

- `request` は値で受け取ります（セッションのスレッドが持つ）。`StartRequest` は `Clone` です。
- `EndHandle` は、取消の旗（`Arc<AtomicBool>`）を立て、コマンドも送ります。準備中は旗が、公開の後はコマンドが効きます。両方に残るので、境目で取りこぼしません。
- テストの入口は 3 つです（新しいトレイトは作らない。10.1）。`start_with(request, kind, base, components, wake)`（アダプタの種類と状態ディレクトリを差し込む。Windows の GDB のテストが使う。準備の結果は Event で返る）、準備を省いて所有者を直接起動する `Owner::spawn`、準備の関数を引数で受け取る内部の入口 `spawn(request, wake, limits, prepare)`（`start` もこれを使う）。

### 5.2 Query

```rust
impl SessionHandle {
    pub(crate) fn snapshot(&self) -> SessionSnapshot;   // 短いロックで複製
    pub(crate) fn request(&self) -> &StartRequest;      // 不変
    pub(crate) fn output(&self, generation: ExecutionGeneration, stream: Stream,
                         offset: usize, max: usize) -> Option<OutputChunk>; // 既存
    pub(crate) fn case(&self) -> Option<Arc<DebugCase>>;  // `Published` から。不変
}

/// 今のソースの内容。セッションがなくても使える。すぐに戻り、答えは後で 1 回だけ届く（DBG4-B3）。
pub(crate) fn read_source(source: PathBuf) -> Receiver<SourceContent>;

/// それまでに出した Event（`revision` 個）だけから作る。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionSnapshot {
    pub(crate) revision: u64,
    pub(crate) phase: Phase,
    /// 最後に始まった実行。
    pub(crate) run: Option<RunStatus>,
    /// `Completed` の後だけ。
    pub(crate) completion: Option<Completion>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Preparing(PrepareStep),
    /// 要求を公開し、エディタのウィンドウを待っている。
    WaitingForEditor,
    /// エディタが受け付け、アダプタを起動している。
    StartingDebugger,
    /// 実行の許可を出し、デバッガがプログラムを作っている（macOS は認証のダイアログが出ることがある）。
    Launching(ExecutionGeneration),
    Running(ExecutionGeneration),
    /// 最後の実行が失効し、次はまだない（Restart の途中か、終わる直前）。
    BetweenRuns,
    Ending { forced: bool },
    /// 終わりが決まり、残ったものを確かめている。`awaits_launch` は、起動中の世代があり、
    /// その記録を起動の期限まで待ち得ること（5.7 の必須事項 7）。
    Reclaiming { awaits_launch: bool },
    Completed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrepareStep {
    /// アダプタ・ツール・エディタ・状態ディレクトリの確認。
    Checking,
    /// 以前のセッションの終わりを待っている（最大 `EARLIER_LIMIT`）。
    WaitingForEarlier,
    /// 入力の書き込みとビルド。
    Building,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RunStatus {
    pub(crate) generation: ExecutionGeneration,
    pub(crate) pid: i32,
    /// 出力は完結し、以後の通知はない（`Expired`）。プロセスの消滅は `Completion.reclaim` だけが示す。
    pub(crate) expired: bool,
    pub(crate) end: Option<RunEnd>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunEnd {
    Exited(i64),
    /// 終わったが、終了コードは分からない（Windows）。
    Unknown,
    Stopped,
}
```

`DebugTarget` は `PartialEq` を持たないので Snapshot に入れず、`request()` で返します。

**固定した内容とソースの照合（DBG4-B2）**

```rust
/// 準備で固定した内容。`Debug` は入力と期待出力の長さだけを示す。
pub(crate) struct DebugCase { input: String, expected: String, source: PathBuf, source_sha256: String }

pub(crate) enum SourceContent { Sha256(String), Missing, Unreadable(String) }
```

- 期待出力は、入力と同じ 1 回の読み取り（`prepare::resolve`）の値です。後から読み直しません。
- `case()` は `Published` を加える直前に置くので、`Published` を見た人は必ず受け取れます。終了の後も残り、`NotPrepared` のセッションでは常に `None` です。Event と Snapshot には本文を入れません。
- `read_source(source)` は専用のスレッドで今のソースを読み、内容の SHA-256・ない・読めないのどれかを答えます。使う側が `DebugCase::source_sha256` や、自分が持つ基準と比べます。答えずに切断されたら「読めない」です。そのスレッドは誰も待ちません（セッションの終了と `Drop` も）。読み終わらないソースはスレッドを 1 本占めたままにするので、使う側が 1 つのソースにつき同時に 1 件までに抑えます。判定の基準は `check_unchanged` と同じで、ヘッダーの変更は見ません。
- 使う側は TUI の `DebugHub`（DBG4-B3）です。基準の決め方、保存の途中を読まないための読み直し、照合の結果の扱いは [INVARIANTS.md](../INVARIANTS.md#5-watch--tui-consistency) の「デバッグの状態とソースの照合」にあります。DBG4-B2 の `SessionHandle::compare_source`（答えは同じ・違う・ない・読めないだけで、読んだ内容を返さず、セッションがないと使えない）は、これに置き換えました。

### 5.3 Event

```rust
pub(crate) enum Event {
    Preparing(PrepareStep),                       // 新規
    Note(String),                                 // 新規。`notify` の置き換え
    Published,                                    // 既存
    Claimed,                                      // 既存
    Launching { generation: ExecutionGeneration },// 新規
    Started { generation, pid },                  // 既存
    Output { generation: ExecutionGeneration },   // 新規。合図だけで、データは `output()`
    Exited { generation, exit_code },             // 既存
    ExitUnknown { generation },                   // Windows だけ。終わったが、終了コードは分からない
    Stopped { generation },                       // 既存
    Expired { generation },                       // 既存
    StoppedInEditor,                              // DBG4-C1 で追加
    Stopping,                                     // 既存
    Forcing,                                      // 既存
    Reclaiming { reason: EndReason, awaits_launch: bool }, // 新規
    Completed(Completion),                        // 既存。準備の失敗も表す
}
```

| 新しい Event | 送る場所 | 理由 |
| --- | --- | --- |
| `Preparing(step)` | セッションのスレッド（準備の各段階の前）。`WaitingForEarlier` は今の「waiting for an earlier debug session to end」のメモの代わり | 準備の進捗を UI が推測しない |
| `Note(text)` | 今 `notify` を呼んでいる場所（環境の警告、以前のセッションの掃除、ビルドのメモ） | 利用者へのメモ。準備の後には来ない |
| `Launching{n}` | 所有者が `Action::Prepare` を実行し、許可を公開した直後 | 実行の許可から開始まで最大 60 s（`Limits::launch`）あり、macOS では認証のダイアログで長引く。R3-1 の終了もこの段階で起きる |
| `Output{n}` | 所有者のループ（20 ms ごと）。`Started{n}` の後、保持量・破棄数・状態が前回から変わったときだけ。`Expired{n}` の直前にも 1 回確かめる | 取りに行く間隔を UI が決めなくてよい。高頻度にならない |
| `Reclaiming{reason, awaits_launch}` | 所有者の `finish` の初め（macOS は所有者のロックを放した後、ホストを待つ前。Windows も所有者のロックを放した後）。`awaits_launch` は、ホストを待つ時間を起動中の世代のために延ばしたとき（`Owner::late_host_limit`）だけ真 | 終わりの決定から回収の完了まで、ホストが消えた場合などに 10 s 以上、起動の途中の終了では最長で約 73 s かかる（8.1 の「期限」）。その間を「終了処理中」と、「起動の処理の終わりを待っている」に分けて表示できる。認証ダイアログが出ているとは断定しない |

**`StoppedInEditor`（DBG4-C1 で追加）** は、利用者がエディタで止めたことを、後片付けを待たずに伝えます。`session.rs` が作ります。

- 送るのは、`certain` の付いた `disconnecting` を読んだ時点です。アダプタごとに最初の 1 回だけで、次のどれかなら送りません: プログラムの確実な終了コードがある、起動に失敗している、Restart で置き換えられる途中、atc が終わりを決めている。
- まだ見えないアダプタの Stop は取っておき、そのアダプタが見えた時に送ります。見えないまま終わったときは、`EndKind` を `StoppedInEditor` と決めた場合だけ、終わりの処理の前に送ります。
- 通知を足しただけで、`EndKind`・`Phase`・終了・回収の決め方は変わりません。`EndKind` が `StoppedInEditor` でも、この通知が来なかったことはあり得ます（逆も同じ）。`atc debugger start` は何も表示しません。

`Launching` と `Reclaiming` は所有者が作るので、`session.rs` の `Action` の列は変わりません（`session.rs` の変更は 5.7 の必須事項 6 の Stop だけ。17.3）。

### 5.4 準備の失敗

```rust
pub(crate) enum EndReason {
    // 既存の 11 種類はそのまま
    /// 準備が終わらなかった。要求は公開していない。
    NotPrepared(DebuggerError),
}
```

- 準備の失敗（対象・環境・エディタ・使用中・ビルド・取消・I/O）は、`Completed(Completion { reason: NotPrepared(error), reclaim })` で伝えます。`reclaim` は `Reclaimed` にしません（5.7 の 7）。`Reclaim::NotStarted { files: Option<String> }` を加えて、それを使います。
- **`NotStarted` の意味**（DBG2-2 で 5.4 と 5.7 の 7 の補足を統一した）: 要求を公開しなかったので、デバッグ対象・アダプタ・ホストが一度も起動していないこと**だけ**を表し、回収できたことは表しません。拡張機能は `requests/` の要求がなければ受け付けず、ホストは受付がなければ起動しません [コード]。`files: None` は、このセッションのディレクトリと `live/` の記録を消せたか、何も作る前に失敗したこと。`files: Some(理由)` は消せなかったことで、消えたとは言いません（CLI は今と同じ「the files of the session could not be removed: …」を表示する）。残ったセッションは所有者のロックが外れ、要求もないので、次の開始の掃除が消します（`a_failed_preparation_removes_what_it_made_or_says_what_is_left`）。コンパイラの子孫が終わったことは保証しません（R3-4）。要求を公開した後の失敗には使わず、所有者の回収の判定にします。公開の境目は、`requests/` への公開（名前を置き換えない 1 回の改名）が成功したかどうかです（17.2）。
- `Event`・`Completion`・`EndReason` は `PartialEq`・`Eq` を持つので、`DebuggerError` に `Clone`・`PartialEq`・`Eq` を持たせます。妨げは `Io(io::Error)` だけなので、`Io { kind: io::ErrorKind, message: String }` に変えます（`From<io::Error>` と取消の判定はそのまま。`source()` はなくなるが、使っている場所はない [コード]）。別の案は 14 章 D-2。
- CLI は `NotPrepared(error)` を `AppError::Debugger(error)` に戻すので、表示と終了コードは今と同じです。

**終わり方の分類（DBG4-B2）**

`Completion` は、`reason`（理由の文）・`kind`（何で終わったか）・`reclaim`（何が残ったか）の 3 つを別々に持ちます。どれもほかの値から導きません。`atc debugger start` は `kind` を使わず、表示と終了コードは変わりません。

```rust
pub(crate) enum EndKind {
    Finished,                        // 終了コード 0 で自分で終わった
    RuntimeError { exit_code: i64 }, // 0 以外で自分で終わった
    StoppedInEditor,                 // 利用者がエディタで止めた
    StartFailed,                     // 起動できなかった証拠がある
    EndedByCaller,                   // atc が終了を求めた（準備の取消を含む）
    Unidentified,                    // それ以外。根拠が足りないものはすべてここ
}
```

- 根拠にする通知は、拡張機能が `certain` を付けたものだけです（条件は [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 4.5）。印のない通知しか書かない古い拡張機能では `Unidentified` になります。
- Windows では、確実な終了コードが 0 なら、所有者が Windows の記録した値に置き換えてから渡します。読めなければ `Input::ExitUnknown` を渡し、`session.rs` は終了コードを記録しないので、ほかの根拠がなければ `Unidentified` になります（[DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 2.6）。
- 判定は `session.rs` が `reason` と同じ場所で行い、`Action::Finish(End { reason, kind })` で渡します。終了コードは世代に、利用者の Stop はアダプタに記録するので、どちらも Restart の後に残りません。同じアダプタの中の Restart（lldb-dap）では、予告を読んだ時点で前の終了コードを捨てます。
- `reason` が `Finished`・`Requested`・`EditorGone` のとき、atc の終了の求めより前に届いた確実な終了コードを最優先にし、次に `Requested`、最後に確実な Stop を見ます。`RuntimeError` になるのは、確実な終了コードが Stop より先に届いた場合だけです。不正アクセスなどでデバッガがプログラムを止めている間は、プログラムはまだ終わっておらず終了コードもないので、そこで Stop を押すと `StoppedInEditor` です。
- 起動の失敗の証拠は、`disconnecting` より前に届いたものだけです。Stop の後の `startFailed`・フックの失敗・ホストの `NotStarted` は、Stop の結果でも起きるので証拠にしません。確実な Stop なら `StoppedInEditor`、そうでなければ `Unidentified` です。`reason` と表示は変えません。期限切れ・受付の拒否は証拠になります。証拠なしに動く前に終わっただけなら `StartFailed` にしません。
- 起動の失敗（フックの失敗、ホストの `NotStarted`、前の実行の終了を確認できないこと）と Stop を同じ見回りで読むと、ファイルからは順番が分かりません。次のどれかに当てはまれば、失敗が先だったと判断して `StartFailed` にし、それ以外は、確実な Stop でも `Unidentified` にします。`reason` と表示は変えません。1 つ目と 3 つ目は、拡張機能が通知を起きた順にすぐ書くことを前提にしています。`disconnect` を保留している間はこの前提が成り立ちません（下の「分かっている限界」）。
  - 失敗を読んだ後に通知を読み直しても、Stop がない（`Owner::collect`）。
  - `disconnecting` に `launchFailed` が付いている。拡張機能が、失敗した `launch` の応答をその前に見た（[DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 4.5）。
  - 同じアダプタの `exited` の通知が `disconnecting` より前にある。フックは失敗を記録してからプログラムを終わらせるため。1 つのアダプタが 1 回だけ実行する方式（GDB）に限る。lldb-dap では、前の実行の終わりのことがある。
- `AdapterFailed`・`HostLost`・`Failed`・`RestartNotConfirmed` は `Unidentified` です。
- `StartFailed` は、すべて回収できたことを意味しません。残ったものは `reclaim` だけが示します。

分かっている限界: Debug Console の `kill` で終わらせたプログラムは、GDB の報告も Windows の記録も 0 なので、`Finished` になります。macOS では、所有者が遅れると、届いていた通知より先にアダプタの終わりを処理することがあり、`Unidentified` になります。所有者は、atc の終了の求めを、まだ読んでいない通知より先に処理します。そのため、終了コードの通知が書かれてから所有者が読むまでの短い間（見回りは 20 ms ごと）に atc が終了を求めると、終了コードが先に書かれていても `EndedByCaller` になります。GDB で、Restart で始まったアダプタに `restart` の付かない `disconnect` が最初に届くと、拡張機能は通知を書かずに最大 1 秒保留します（`receiver.js` の `hold`）。その間は、通知を読み直しても `disconnect` があったことは分からず、プログラムが終われば `exited` が `disconnecting` より先に書かれます。そのため、起動の失敗が `disconnect` の後でも、失敗が先だったと判断して `StartFailed` にすることがあります。利用者の Stop は `terminate` から始まるので保留されず、保留中の `disconnect` が原因で起動が失敗する経路は見つかっていません。影響は `kind` だけで、`reason`・表示・回収は変わりません。VS Code のウィンドウを閉じた場合は、macOS では `Unidentified`、Windows では Stop と同じになることがあります（受け入れ済み）。

### 5.5 Event の順序の契約

| 番号 | 契約 |
| --- | --- |
| E1 | 最初は `Preparing(Checking)`、最後はちょうど 1 回の `Completed`。その後は何も来ない |
| E2 | `Preparing` は `Checking` →（`WaitingForEarlier`）→ `Building` の順で各 1 回まで。`Note` と同じく `Published` の後には来ない |
| E3 | `Published` は準備が成功したときだけ 1 回。`Claimed` はその後に 1 回まで。受付の前に終わったセッションには来ない。来る場合は、どの `Launching` よりも前（`session.rs` は、アダプタの登録の後に届いた受付を受け付けないため。8.4 の修正で、ホストが手順に従う限り、受付は登録より先に届く） |
| E4 | 世代 n は `Launching{n}` → `Started{n}` → `Output{n}`* →（`Exited{n}`・`ExitUnknown{n}`・`Stopped{n}` のどれか）→ `Expired{n}` の順。`Launching{n}` は `ready`（実行の許可）の公開の後、`Started{n}` は `go` の公開の後にだけ来る（5.7 の 8）。`Started{n}` が来ないこともある（起動の失敗）。`Exited{n}`・`ExitUnknown{n}`・`Stopped{n}` は、`session.rs` が現在の世代を実行中（`Active`）として持つ間だけ来る。`go` の公開に失敗した世代には `Started{n}`・`Exited{n}`・`ExitUnknown{n}`・`Stopped{n}` を送らない。`Output{n}` は `Started{n}` の後、`Expired{n}` の前にだけ来る。`Expired{n}` の後に n の Event は来ない。`Expired{n}` は `Launching{n+1}` より前。許可の前に取り下げられた世代（前のアダプタの終わりを待っていた `Held`）には、`Launching{n}` なしに `Expired{n}` が来ることがある |
| E5 | `Stopping`・`Forcing` は各 1 回まで。`Forcing` の前に必ず `Stopping` がある |
| E6 | 公開したセッションでは、`Reclaiming{reason: r, ..}` がちょうど 1 回あり、その後は `Completed` だけが来て、`Completed.reason == r`。例外はセッションのスレッドの panic で、失敗の `Completed`（回収未確認）を、巻き戻しの中の見張り（`Departure`）か、スレッドの終了を見たハンドルが 1 回だけ作る（`Reclaiming` はない。5.7 の 4） |
| E7 | 公開しなかったセッションには `Published`・`Reclaiming` は来ず、`Completed(NotPrepared(..))` で終わる |
| E8 | `StoppedInEditor` は `Published` の後、`Stopping`・`Reclaiming` の前にだけ、アダプタごとに 1 回まで来る。プログラムの終わりではないので、その後に `Stopped{n}`・`Expired{n}` が来る。Restart されれば `Launching{n+1}` も来る（DBG4-C1） |

E3〜E5 は `session.rs` の動作で成り立っています [コード: `accept` は新しい世代の `Prepare` の前に `expire` する。`current()` は失効した世代を返さないので、失効の後に `Exited`・`ExitUnknown`・`Stopped` は出ない。`force` は `ending` があるときだけ動く]。E4 の「`go` の公開の後」は、DBG2-1 の時点の所有者が `go` の公開に失敗しても `Started` を送っていたので、DBG2-2 で直しました（`Owner::permit`。17.4）。

### 5.6 畳み込みの規則

`SessionSnapshot::apply(&mut self, &Event)` は I/O のない関数で、`types.rs` にあります。`revision` は `Output` 以外の Event で 1 増やします（5.7 の 3）。`Output` では何も変えません。

| Event | `phase` | `run` | `completion` |
| --- | --- | --- | --- |
| `Preparing(s)` | `Preparing(s)` | | |
| `Note` | 変えない | | |
| `Published` | `WaitingForEditor` | | |
| `Claimed` | `StartingDebugger` | | |
| `Launching{n}` | `Launching(n)` | | |
| `Started{n, pid}` | `Running(n)` | `{n, pid, expired: false, end: None}` | |
| `Output{n}` | 変えない（`revision` も） | | |
| `Exited{n, c}`・`ExitUnknown{n}`・`Stopped{n}` | 変えない | `run.generation == n` なら `end` | |
| `Expired{n}` | `Launching(n)`・`Running(n)` なら `BetweenRuns` | `run.generation == n` なら `expired` | |
| `StoppedInEditor` | 変えない（`revision` は増やす） | | |
| `Stopping`・`Forcing` | `Ending{forced}` | | |
| `Reclaiming{awaits_launch}` | `Reclaiming{awaits_launch}` | | |
| `Completed(c)` | `Completed` | | `Some(c)` |

終わりの段階は `Ending{forced: false}` < `Ending{forced: true}` < `Reclaiming` < `Completed` の順で、`phase` はこの順に進むだけです（`Phase::stage`）。終わりの段階に入った後は、`Launching`・`Started`・`Expired`・`Published`・`Preparing` で `phase` を戻さず、`Stopping` で `Ending{forced: true}` を `false` に戻すこともしません（`run` は更新する）。

### 5.7 DBG2-2 の追加条件（2026-12-17 の回答）

`session.rs` は変えません。例外は、正当な Stop を認識した後に新しい `go` を出さない対応だけです（下の「DBG2-1 の独立レビューの後に決まった必須事項」の 6）。新しい Event の契約は、既存の状態遷移と矛盾させません（E3・E4 を上のとおり改めた）。

| 番号 | 事項 | 設計 |
| --- | --- | --- |
| 1 | `wake` が待機・panic した場合 | セッションのスレッドは `wake` を直接呼ばない。セッションごとに通知用のスレッドを 1 本置き、セッションのスレッドは容量 1 の通知の口（`sync_channel(1)` の `try_send`）に合図を入れるだけにする。口が埋まっていれば、合図は既に 1 つあるのでまとめる。`wake` が止まっても、セッションのスレッドは `try_send` が失敗するだけで止まらない。`wake` が panic したら、通知用のスレッドが `catch_unwind` で受け止め、以後は呼ばない。Event と Snapshot は今までどおりで、UI は問い合わせで追いつける。`Drop` は通知用のスレッドを `join` しない。`wake` が止まったままでも `Drop` は終わり、通知用のスレッドは口が閉じた後、今の `wake` が戻ったところで終わる |
| 2 | 出力の通知の統合と待ち行列の上限 | `Output{n}` は、同じ世代の `Output` がまだ受け取られていないときだけ入れる（`next_event` が返したら旗を下ろす）。待ち行列の中の `Output` は世代ごとに 1 つまでで、出力を保持する世代は 2 つ。ほかの Event は、準備で数個、世代ごとに定数個、終了で数個で、世代の数は利用者の Restart の回数に比例するだけ。UI が読まなくても、待ち行列は Restart の回数に比例した大きさにとどまる |
| 3 | Snapshot の `revision` と配送される Event | `revision` は Snapshot に畳み込んだ Event の数で、`Output` は数えない（状態を変えないため）。畳み込みと待ち行列への追加は、共有の状態（`Shared`）のロックの中で同じ順に行う（追加は同じロックの中の `VecDeque` への追加で、待たない。`next_event` の待ちは `Condvar` で起こす）。k 番目に配送される `Output` 以外の Event と、`revision` を k にした Event は同じ。`Output` をまとめても `revision` とずれない（6.7 の Q2 をこの意味に改める） |
| 4 | panic・スレッドの消失の場合の `Completed` と Snapshot | セッションのスレッドは最初に見張り（`Departure`）を作る。panic で巻き戻すと、見張りが失敗の `Completed`（「the debug session stopped unexpectedly」、回収未確認）を共有の状態に加え、通知の合図も入れる。ハンドルも、`snapshot`・`next_event` の中でスレッドの終了（`JoinHandle::is_finished`）を見たら同じものを加える。共有の状態は `Completed` の後の追加を捨てるので、どちらが先でも `Completed` は 1 回で、Snapshot と Event は同じ値を持つ。`Mutex` が poison されていても中身を使う（畳み込みは途中で止まらないように作る）。回収を確かめたとは扱わない |
| 5 | UI スレッドで `SessionHandle` を `Drop` する場合 | 今の `Drop` は強制してから `join` するので、実行中なら数十秒止まり得る（6.4 の上限）。UI は実行中のハンドルを UI スレッドで捨てない。`force()` を呼び、`Completed` まで持つ（DBG4 の規則）。どうしても先に手放すときは、別のスレッドに移して捨てる。`Drop` は変えない（テストとプロセスの終了の前に、セッションのスレッドを残さないため） |
| 6 | `Running` の意味 | `Running(n)` は「世代 n の実行を許可した（`go` を公開した）」ことで、デバッグ対象が CPU の上で動いていることではない。ブレークポイント・一時停止・入力待ちで止まっていても `Running`。UI は「デバッグ中」のように表示する |
| 7 | 準備の失敗で、回収できたことを根拠なく保証しない | 準備の失敗では要求を公開していないので、デバッグ対象は一度も起動していない（拡張機能は `requests/` の要求がなければ受け付けず、ホストは受付がなければ起動しない）[コード]。一方、コンパイラの子孫が終わったことは、デバッガの回収では確かめていない（runner の取消。R3-4）。そのため `Reclaimed` を使わず、5.4 の `NotStarted { files }` にする。CLI は今と同じく `AppError` に戻すので、表示は変わらない |
| 8 | `Launching`・`Started` を `ready`・`go` の公開の時点に合わせる | `Launching{n}` は、`Action::Prepare` が `ready`（実行の許可）を公開できた後にだけ送る。公開できなければ送らない（今と同じく拒否を書いて `PreparationFailed` になる）。`Started{n}` は `go` を公開できた後にだけ送る。今の所有者は、`Action::Proceed` の公開に失敗しても、続く `Action::Notify(Started)` を実行する（`Owner::run` は失敗を入力に戻し、残りの `Action` を続けるため）[コード]。DBG2-2 で、所有者が同じ世代の `Proceed` の失敗を覚え、その `Started` を送らないようにする。`Started{n}` は許可の公開を示すだけで、フックが `go` を読んで lldb-dap が続行したことまでは示さない（読めなければ `failed` が届き、起動の失敗で終わる） |

#### 2 回目の回答（7 章）による補足

- **通知用のスレッドの寿命と回収（1 の補足）**: 通知用のスレッドが持つのは、通知の口の受け取り側と `wake` だけで、ファイル・ロック・プロセスは持たない。セッションのスレッドが終わると送り側が消え、通知用のスレッドは、今の `wake` が戻った後の受け取りで切断を知って終わる。`wake` が戻らなければ、そのスレッドはプロセスの終わりまで残る（`join` しない。残るのはスレッド 1 本と `wake` の中身だけで、セッションの終了・回収・次の開始を妨げない）。`wake` の panic は `catch_unwind` で受け止め、受け取り側を捨てて終わる。以後の `try_send` は切断で失敗し、セッションのスレッドはそれを無視する。`Cargo.toml` は `panic = "abort"` を指定していない [コード]。指定すると `catch_unwind` は効かなくなるので、指定を変えるときはこの規則を見直す。テストは、戻らない `wake` と panic する `wake` で、セッションが `Completed` まで進み、ハンドルの `Drop` が終わることを確かめる。
- **出力の通知の統合と `revision`（2・3 の補足）**: `Output{n}` は「世代 n の出力が増えたかもしれない」という合図で、件数や内容を表さない。UI は合図を受けたら Snapshot から読み直す。`revision` は `Output` 以外の Event を Snapshot に畳み込んだ数なので、出力だけが増えたときは変わらない。UI が「出力が増えたか」を `revision` で判断してはならない（出力の量は Snapshot の出力の長さで見る）。
- **panic の `Completed` と Snapshot（4 の補足）**: 失敗の `Completed` は、見張りかハンドルのどちらかが、Snapshot への畳み込みと待ち行列の末尾への追加を同じロックの中で行う。どちらが先でも作られるのは 1 回で、両者は同じ値を持つ。回収の結果は回収未確認で、セッションのファイルは消さない（次の開始の掃除が判定する）。
- **`NotStarted` を使える場合（7 の補足）**: 5.4 の「`NotStarted` の意味」に統一した。要求を公開していない（拡張機能もホストも動いていない）ときだけ使い、ファイル・記録を消せなかったときは `files` にその理由を入れる（消えたとは言わない）。コンパイラの子孫が終わったことは保証しない（R3-4）。要求の公開の後の失敗は、ホストが動いた可能性があるので `NotStarted` にせず、今までどおりの回収の判定にする。
- **`go` の公開に失敗したら `Started` を送らない（8 の補足）**: DBG2-2 の修正で確かめること: `Proceed` の公開の失敗の後、同じ世代の `Started` が Event にも Snapshot にも現れないこと。その世代はフックの `go` の待ちが時間切れになり、`failed` で終わること。失敗の入力（今は先頭に戻す）を処理した後のセッションの状態が、`Started` を出さない前提と矛盾しないこと。

#### DBG2-1 の独立レビューの後に決まった必須事項（2026-12-17）

DBG2-1 の独立レビュー R1（[DBG2_1_REVIEW_R1.md](DBG2_1_REVIEW_R1.md) 9 章）の後、利用者の判断で、次を DBG2-2 の**必須事項**としました。Service の実装は DBG2-1 では行っていません。

| 番号 | 事項 | 条件 |
| --- | --- | --- |
| 1 | 非ブロッキングの `start` | 6 章。準備をセッションのスレッドで行う |
| 2 | Snapshot・Event と `revision` の整合性 | 上の表の 3 と補足 |
| 3 | `Output` の通知の統合 | 上の表の 2 と補足 |
| 4 | 準備中の取消と `Completed` の統一 | 5.4、上の表の 7 と補足（`NotStarted`） |
| 5 | `go` の公開に失敗した世代の `Started` を送らない | 上の表の 8 と補足 |
| 6 | **正当な Stop を認識した後に、新しい `go` を公開しない** | エディタの Stop からホストの SIGTERM までの間に作成が終わった世代に、所有者が `go` で実行を許し得る問題（8.1 の「残る隙間」）。この対応に限り `session.rs` の変更を認める。現在のアダプタ・世代に属する正当な Stop を認識した後は新しい実行の許可を出さない。Restart と Stop を区別する。古いアダプタからの通知で新しい世代を止めない。F-4 の保留の通知の契約を保つ。異常終了を正常な Stop として隠さない。既に公開した `go` を取り消せるとは保証しない。利用者が Stop を押した時点と、所有者が通知を認識した時点を区別する。**DBG3 の正式配布の前に、修正と検証を済ませる** |
| 7 | 起動の途中の終了で待ちが長くなるとき、UI がその理由を知れること | 案 W では、atc の終わりが許可から約 73 s まで延び得る（8.1 の「期限」）。認証ダイアログが出ていると断定せず、「起動の処理の終わりと安全な回収を待っている」ことを表示できるようにする |
| 8 | `Claimed` の競合の決定的な回帰テスト | 既存の所有者の作り方を整理するときに、小規模な追加でできるかを考え直す（8.4）。決定的なテストのためだけに所有者の構築を大きく変えない |

DBG2-2 での対応は 17.1 の表にあります。


## 6. 非同期処理と所有権

### 6.1 スレッドの構成

| スレッド | 何をするか | 長く待つもの |
| --- | --- | --- |
| UI（TUI・CLI の表示） | `start`・`end`・`force`・`snapshot`・`output`・`next_event(ZERO)` | なし（`Drop` を除く。6.4） |
| セッション（`debugger-session`。今の所有者のスレッドを準備にも使う） | 準備（確認・掃除・ビルド）→ `Owner::run` → `finish` | ビルド、store lock（最大 5 s）、以前のセッション（最大 10 s）、回収の確認 |
| 通知（`debugger-wake`。`wake` を渡したときだけ） | 容量 1 の口から合図を受け、`wake` を呼ぶ（5.7 の 1） | `wake`（`join` しない） |
| 出力の読み手（ストリームごと） | バッファに写すだけ | パイプの読み取り |
| CLI の割り込み | Ctrl+C を `EndHandle` に伝える | なし |

スレッドを 1 本増やす案（準備用と所有者用を分ける）は採りません。準備の後にそのまま所有者になるので、取消の旗とコマンドの受け渡しが 1 か所で済みます。

### 6.2 UI スレッドから呼ぶ操作

どれも待ちません。

| 操作 | 中で行うこと |
| --- | --- |
| `start` | チャネル・共有状態の作成とスレッドの起動 |
| `end`・`force` | 旗を立て、コマンドを送る |
| `snapshot` | Snapshot のロックを取り、複製を返す |
| `output` | `Outputs` のロックで世代のバッファの `Arc` を得て、バッファのロックで最大 `max` バイトを写す（既存） |
| `next_event(ZERO)` | 待ち行列から 1 つ取る |

### 6.3 取消・終了の受付

| 段階 | `end` | `force` |
| --- | --- | --- |
| `Preparing(Checking)` | 次の確認点で取消（GDB の確認、store lock の待ち） | 同じ |
| `Preparing(WaitingForEarlier)` | 次の見直し（100 ms ごと）の store lock の待ちで取消（既存） | 同じ |
| `Preparing(Building)` | コンパイルの取消（既存）。公開の直前の確認（既存） | 同じ |
| 公開から受付・起動まで | エディタに依頼。アダプタがなければすぐ終わる（`Session::end`） | 同じ |
| `Launching`・`Running`・`BetweenRuns` | エディタに依頼し、5 s（`Limits::stop`）で強制。アダプタの交代中（Windows の Restart）はすぐ終わる | すぐにロックを放す |
| `Ending{false}` | 何もしない | 強制に進む |
| `Ending{true}`・`Reclaiming`・`Completed` | 何もしない | 何もしない |

公開の直前の確認と公開の間に届いた取消は、コマンドとして残っているので、所有者が通常の終了（`Requested`）として扱います。取りこぼしはありません。

### 6.4 SessionHandle の所有者と UI を閉じた場合

- **持ち主**: セッションを始めた UI（DBG4 では TUI の `App`。Watch のワーカーのハンドルと同じ形）。`EndHandle` は複製して別のスレッドに渡せる。
- **`Drop`**: 今と同じく、強制してからセッションのスレッドを `join` します。待つ時間には上限があります。準備中はビルドの取消と store lock の待ち（最大 5 s）まで、実行中はホストの報告（最大 15 s）、`standing`（5 s と、結果のないホスト 1 つにつき 10 s）、store lock（最大 5 s）までです [コード]。
- **UI を閉じるとき**: `force()` を呼び、`Completed` まで表示を続けるのが基本です。待ちきれずにプロセスが終わっても安全側です。所有者のロックはプロセスの終了で外れ、ホストとガードがすべてを終わらせ、次の開始が記録を確かめ直します [文書: DBG1_SPEC 9 章・INVARIANTS 12 章]。TUI の終了と Home の規則は DBG4 で決めます（12 章）。

### 6.5 イベントの購読

- 共有の状態（`Shared`）の待ち行列（`VecDeque`。上限なし。`Output` をまとめるので、大きさは 5.7 の 2 のとおり）を使い、Event を入れるたびに通知用のスレッドを通して `wake` を呼びます（5.7 の 1）。`next_event(timeout)` は `Condvar` で待ちます。UI は `wake` で自分の Message を送り（TUI の `Sender<Message>` は待たない）、UI スレッドで `next_event(ZERO)` を空になるまで読み、`snapshot()` を見ます。`RunResultStore` の「通知は合図、状態は問い合わせ」と同じ形です。
- 遅い UI が所有者を止めることはありません。待ち行列に Event がたまるだけで、`Output` は 20 ms に 1 回までです。
- 受け手は 1 つです。複数の表示が要るときは、UI の接続層が配ります。
- 別の案は 14 章 D-1。

### 6.6 終了時のスレッドと資源の回収

- 出力の読み手は世代の失効で止まります（macOS は `join`、Windows は最大 1 s で切り離し、以後の追記は捨てる）[コード]。
- セッションのスレッドは `Completed` を送って終わります。`Drop` が `join` します。通知用のスレッドは `join` しません。セッションのスレッドが終わると合図の送り側が消え、今の `wake` が戻った後に終わります（戻らない `wake` のスレッドは残る。17.6）。
- `Outputs` は `SessionHandle` が持つので、`Completed` の後も最後の 2 世代の出力を読めます。ハンドルの `Drop` で解放されます。

### 6.7 Query と Event の整合性

| 番号 | 契約 |
| --- | --- |
| Q1 | セッションのスレッドは、Snapshot のロックの中で Event を畳み込んで待ち行列に入れ、ロックを放してから通知の合図を入れる（5.7 の 1・3） |
| Q2 | `snapshot().revision` は、それまでに出した `Output` 以外の Event の数。UI は受け取った数と比べられる（5.7 の 3） |
| Q3 | Event を受け取った後に取った Snapshot は、その Event を必ず含む。Snapshot が先に進んでいることはある（Snapshot を正とする） |
| Q4 | `Expired{n}` を含む Snapshot を見た後は、世代 n の出力はもう増えない（`state` は `Ended` か `Cancelled`）[コード: 失効の `Action::Expire` は `Notify(Expired)` より先に実行され、受け口を閉じる] |
| Q5 | 出力のバイトは `Started{n}` より前からあり得る（Windows でコンストラクタが書いた分など）。UI は `Started{n}` を見たら位置 0 から読む。始まらなかった世代の出力も、`output()` で読める |

### 6.8 ロックの規則

- 新しい共有状態は、Snapshot と待ち行列を持つ `Shared` の `Mutex` だけです。持つのは畳み込み・追加・取り出し・複製の間だけで、I/O・プロセスの待ち・`join`・`wake` の呼び出しをしません。取消の旗は `AtomicBool` です。
- `Outputs`・`OutputBuffer` の規則は今のままです。
- ファイル・プロセス・パイプの操作は、セッションのスレッドが共有のロックなしで行います（今のまま）。

## 7. 状態遷移と寿命

### 7.1 Phase の遷移

```text
準備  Preparing(Checking) → [Preparing(WaitingForEarlier)] → Preparing(Building) → WaitingForEditor
受付  WaitingForEditor → StartingDebugger
実行  StartingDebugger → Launching(1) → Running(1) → BetweenRuns → Launching(2) → Running(2) → …
終了  アダプタがある段階 → Ending{forced: false} → Ending{forced: true} → Reclaiming{..} → Completed
      アダプタがない段階、またはアダプタが自分で終わった → Reclaiming{..} → Completed
      Preparing(*) → Completed    準備の失敗・取消（NotPrepared）
      どこからでも → Completed    セッションのスレッドの panic（回収未確認）
```

- `Launching(n)` から `Running(n)` を経ずに、`BetweenRuns`（Restart で取り下げられた）や `Ending`（起動の失敗）に進むことがあります。
- `Ending{forced: false}` を経ずに `Ending{forced: true}` になることはありません（E5）。
- アダプタがない段階は、`WaitingForEditor`、ホストの登録前の `StartingDebugger`、Windows の Restart でアダプタを交代している間の `BetweenRuns` です。`Session::end` は、アダプタがなければ `Stopping` を出さずにすぐ終わります [コード: [session.rs:1263](../../../src/debugger/session.rs)]。

### 7.2 session.rs の段階との対応

| `session.rs` | Phase |
| --- | --- |
| `Stage::Requested` | `WaitingForEditor` |
| `Stage::Claimed` | `StartingDebugger` |
| `Attached` で世代なし、または `GenerationStage::Held`（Windows の Restart で、前のアダプタの終わりを待つ） | `StartingDebugger`、Restart なら `BetweenRuns` |
| `GenerationStage::Prepared`・`Created` | `Launching(n)` |
| `GenerationStage::Active` | `Running(n)` |
| `Stage::Between`（Windows の Restart の途中） | `BetweenRuns` |
| `ending` あり | `Ending{forced}` |
| `Stage::Finished` | `Reclaiming` → `Completed` |

`session.rs` の判定（どのアダプタ・どの世代が現在のものか、要求の番号、失効）は変えていません。DBG2-2 で変えたのは、正当な Stop を読んだ後の実行の許可と、その後の終わり方だけです（17.3）。

### 7.3 寿命

| 寿命 | 始まり | 終わり |
| --- | --- | --- |
| `SessionHandle` | `start` | `Drop`（強制して `join`） |
| セッションのスレッド | `start` | `Completed` の送信 |
| `live/<ID>.json`（DBG2-1。8.2。macOS） | `create`（store lock の下、ディレクトリの公開の後） | 停止を確かめた削除（ディレクトリより先）、または OS の再起動の後の掃除 |
| `owner.lock` | `create` | `ReleaseOwnership`（終わりの決定・強制） |
| `files.lock` | `create` | 削除の直前（store lock の下）、または回収未確認の確定 |
| `build.lock` | ビルドの前 | ビルドの後（macOS はコンパイラが終わるまで残る） |
| セッションのディレクトリ | `create` | 削除、または回収未確認として残す |
| 実行世代 n（論理） | `Launching{n}` | `Expired{n}` |
| 世代 n のプロセス（物理） | プログラムの作成 | 回収の確認（`Completion.reclaim`、Windows は世代の交代ごとの証明） |
| 世代 n の出力 | 許可の準備 | 2 つ後の世代の準備、またはハンドルの `Drop` |
| 出力の読み手 | 許可の準備 | 世代の失効 |

## 8. R3-1〜R3-3 と最新の CI の失敗

2026-12-17 の回答（14 章）を受けて改めた内容です。R3-2・R3-3・CI の失敗と、2 回目の回答の後の R3-1（案 W）を DBG2-1 で実装しました（記録は 15 章、独立レビュー R1 は 16 章）。

### 8.1 R3-1: 起動の途中の終了で、何も動いていなくても再起動まで使えなくなる

**2026-12-17 の 2 回目の回答で案 W を採り、DBG2-1 で実装しました（macOS）。** 案 F（止めた親の子だけを所属とする新しい回収の方式）は採りません。回収の証明は今のまま（起動フックの記録とホストの確認）で、起動の途中の終了だけを変えています。**模擬の検証だけで、実際の認証ダイアログでの検証は済んでいません**（D-6。DBG3 の正式配布の前に行う）。

#### 変更前の状態

- ホストは、許可したが結果の記録がない世代（`in_flight`）があると、終了の求めから 3 s（`LAUNCH_GRACE`）だけ待ってから lldb-dap のグループを `SIGKILL` した。`Remaining::is_gone` は `in_flight` が空であることを求めるので、回収未確認になった [コード]。
- lldb-dap を強制終了すると、debugserver はプログラムを切り離して動かしたまま残す [文書: [MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 9.1・9.2]。起動中の世代にはまだガードがない。したがって回収未確認は必要な判定で、記録がないことを「何も作られていない」と読み替えることはできない。
- 変更前の動作を模擬で再現した: プログラムの作成を 8 s 遅らせて Ctrl+C を送ると、「could not confirm … the debugger ended while it was starting the program」で回収未確認になった（`check.py` の `an_end_during_a_slow_creation_waits_for_it` を、ホストの待ちを 3 s に戻した版で実行）[実測]。

#### 案 W の内容

1. **ホスト**（[host.rs](../../../src/debugger/platform/macos/host.rs) `wind_down`）: 終了の求めの後、起動中の世代がある間は、`LAUNCH_GRACE`（3 s）と「起動の期限の残り」の長いほうまで、起動フックの記録（`launched` か `failed`）を待つ。待つ間も、lldb-dap・debugserver・起動フックには何もしない（作成を続けられる）。記録が届けば、今までどおりの経路（`PROGRAM_GRACE` でプログラムが LLDB で終わるのを待ち、`ADAPTER_GRACE` の後に lldb-dap のグループを終わらせ、`confirm` で確かめる）に戻る。
2. **起動の期限の残り**（[reclaim.rs](../../../src/debugger/platform/macos/reclaim.rs) `launch_time_left`）: 所有者の起動の期限（`Limits::launch` の 60 s。要求を読んだ時から数える）を、所有者が答え（`gen/<n>.ready.json`）を書いた時刻から数える。**終了の求めの時点から新しい 60 s を数えない**。答えの時刻が読めない・未来にある（時計が戻された）ときは残りなしとし、`LAUNCH_GRACE` だけ待つ（今までどおり）。
3. **`PROGRAM_GRACE` の起点**: プログラムが記録された時点から数える。以前は終了の求めの時点から数えていたので、長い起動の後にはプログラムを LLDB で終わらせる猶予が残らず、debugserver を先に終わらせてしまうところだった。プログラムが既に記録されている通常の終了では、起点は今までどおり（終了の求めの時点）。
4. **所有者**（[owner.rs](../../../src/debugger/owner.rs) `Owner::late_host_limit`）: `finish` でホストを待つ時間は、起動中の世代があるときだけ、`LATE_HOST_LIMIT`（5 s）と「起動の期限の残り ＋ `host::AFTER_LAUNCH`（ホストが期限の後に結果を書くまでの上限。`PROGRAM_GRACE`＋`ADAPTER_GRACE`＋`CONFIRM_LIMIT`＋1 s ＝ 12.8 s）」の長いほう。起動の期限の残りは、ホストと同じ関数で、同じ答えの時刻から数える。起動中の世代がなければ今までどおり 5 s。**DBG2-2 で I-1 を採り、「起動の期限の残りと `LAUNCH_GRACE` の長いほう ＋ 12.8 s」に改めた**（17.5）。
5. **起動フック**（[lldb_launch.py](../../../src/debugger/adapter/lldb_launch.py)）: ホストが終了を求めた（パイプを閉じた）後に作成が終わったプログラムは、記録（`launched`）を公開した直後に、`go` を待たずに LLDB で終わらせ、`failed`（「the debug adapter is ending」）を書く。これまでも、ホストがパイプを閉じた後は、終了用のスレッドが作成の終わりを待って LLDB で終わらせていたが、それがスレッドの順番に頼っていたので、フック自身が先に確かめるようにした。**DBG2-2 で I-2 を採り、作成の前（作成のロックの中）にも確かめ、終了が求められていれば何も作らずに `failed`（`launched: false`）を書くようにした**（17.5）。

`session.rs`・Windows・拡張機能・ファイルの書式は変えていません。

#### 期限

| 期限 | 起点 | 長さ | 変更 |
| --- | --- | --- | --- |
| 起動の期限（所有者の `Limits::launch`） | 世代の要求を読んだ時（`read_at`）。答え（`ready`）は要求を受け付けた時に書くので、要求が登録や Restart の予告を待った場合は、答えの時刻は最大 3 s（`Limits::decide`）遅い。前の実行の終わりを待った世代（`Held`）は、答えを書く時から数える | 60 s | なし |
| ホストが起動中の世代の記録を待つ | ホストが終了を求められた時 | `LAUNCH_GRACE`（3 s）と、答えの時刻から 60 s までの残りの長いほう | **変更**（以前は 3 s） |
| ホストがプログラムの終わりを待つ（`PROGRAM_GRACE` 1.5 s） | プログラムが記録された時 | 1.5 s | 起点だけ変更 |
| ホストのその他（`ADAPTER_GRACE` 0.3 s、`CONFIRM_LIMIT` 10 s） | 今までどおり | 今までどおり | なし |
| 所有者の終了の依頼から強制まで（`Limits::stop` 5 s）、報告の待ち（`Limits::report` 15 s） | 今までどおり | 今までどおり | なし |
| 所有者が `finish` でホストを待つ | `finish` に入った時 | 起動中の世代があれば、5 s と「起動の期限の残り＋12.8 s」の長いほう。なければ 5 s | **変更**（起動中の世代があるときだけ） |
| 所有者が結果のないホストの記録を照会し直す（`RECHECK_LIMIT` 10 s） | 今までどおり | 今までどおり | なし |

- 起動の期限と終了処理の期限は別の値です。起動の期限は「記録を待つ間」だけに使い、記録が届いた後や期限が過ぎた後は、今までの終了処理の期限だけが働きます。
- ホストと所有者は、同じ答えの時刻から同じ関数で残りを数えるので、所有者は、ホストが待ち得る間と、その後に結果を書くまでの間を待ちます。ホスト・所有者とも残りを 1 回だけ数え、それ以後は延ばしません。
- 壁時計で数えます。時計を進められると両方とも短くなります（安全側）。答えの時刻が未来にある（答えの前の時刻に戻された）なら残りはなしです。答えの後に時計を戻されると残りは長くなりますが、数えた時点から 60 s を超えません。ホストと所有者が数える間に時計が変わると両者の期限がずれますが、所有者のほうが短ければ下の「ホストの終わりを待ちきれない場合」と同じ回収未確認になるだけで、回収を誤って確かめることはありません。
- 通常の Stop・Restart・異常終了（起動中の世代がない場合）の待ち時間は変わりません。起動中の世代があっても、期限が既に過ぎていれば `LAUNCH_GRACE` だけで、今までと同じです。
- **ホストの終わりを待ちきれない場合**（DBG2-1 の時点。DBG2-2 の I-1 で解消した。17.5）: 起動の期限の残りが 3 s 未満なら、ホストは `LAUNCH_GRACE`（3 s）まで記録を待ちますが、所有者の待ちは「残り＋12.8 s」なので、ホストが `confirm` に 10 s 近くかかる最悪の場合には、所有者が最大で「3 s − 残り」だけ先に打ち切ります（期限が過ぎていて残りがない場合の 5 s は案 W の前からのまま）。打ち切りは「its debug adapter host has not finished」の回収未確認で、ディレクトリと記録は残り、次の開始はホストの結果を読んで判定し直します（`a_session_waits_for_an_earlier_one_that_is_being_ended`）。安全側の結果で、回収を誤って確かめる問題ではありません。改善案は独立レビュー R1 の I-1（[DBG2_1_REVIEW_R1.md](DBG2_1_REVIEW_R1.md) 8.2）。
- 起動中の世代がある終了では、所有者の `finish` の待ちは最長で「答えから 60 s ＋ 12.8 s」（約 73 s）まで延びます。これは所有者の `finish` の待ちの上限で、atc 全体が終わるまでの時間の保証ではありません。DBG2-2 から、この待ちに入るとき `Reclaiming{awaits_launch: true}` を送り、CLI は「the debugger was still starting the program; waiting until it is done with that, so that nothing of the program is left running」と表示します（認証ダイアログが出ているとは断定しない）。2 回目の Ctrl+C（強制）でも同じです。ホストは通常の終了と強制を区別できない（どちらも所有者のロックの解放か SIGTERM で知る）ためです。これは案 W が加えた上限で、今までの上限（終了の求めから `Limits::stop` 5 s ＋ `Limits::report` 15 s ＋ `LATE_HOST_LIMIT` 5 s）も残ります。atc が終わるのは両者の遅いほうで、起動の期限の終わり近くに終了を求めた場合は後者のほうが遅くなり得ます。ほかに、今までどおり `store.lock` の待ち（最大 5 s）と、結果を書かずに消えたホストの照会（`RECHECK_LIMIT` 10 s）が加わり得ます。3 回目の Ctrl+C で CLI はすぐに終わり、その後もホストは独立して待って結果を記録し、次の開始がそれを読みます。

#### 終了の求めの後にプログラムを動かさない

- 所有者が終了を決めた後（Ctrl+C・Stop・時間切れ・失敗）は、`Session` が新しい世代を拒否し（`verdict`「the debug session is ending」）、作成が終わった世代には `Deny`（`go` で `proceed: false`）を書き、`go` で実行を許すことはない（`proceed` は終了の後に何もしない）[コード: [session.rs](../../../src/debugger/session.rs) `end`・`launched`・`proceed`・`verdict`]。
- 所有者がまだ終了を決めていない間に、エディタが先にアダプタを終わらせる場合（VS Code の Stop。VS Code は `disconnect` に約 2 s 答えがないとホストに SIGTERM を送る [文書: [DBG1_MACOS_RESULTS.md](DBG1_MACOS_RESULTS.md) 4 章・8 章]）も、ホストはパイプを閉じるので、フックは作成が終わったプログラムを `go` を待たずに終わらせる（上の 5）。
- 実行を許した（`go` を公開した）後の世代は、起動中ではないので案 W の対象ではありません。今までどおりの終了です。
- **残る隙間**: エディタの Stop から、VS Code がホストに SIGTERM を送るまで（約 2 s）の間に作成が終わった場合は、ホストはまだパイプを閉じておらず、所有者はエディタの `disconnecting` を終了と扱わない（`Session::disconnected` は切断の期限を設けるだけ）ので、`go` で実行を許し得る [コード]。ただし lldb-dap は `launch` の処理が終わるまで次の要求を処理せず、プログラムは入口で止まっていて、再開は VS Code の `configurationDone` の後なので、先に届いている `disconnect` で再開の前に終わる見込み [推定・未確認]。起動の直後に Stop を押した場合と同じ既存の動作で、案 W は変えていない（独立レビュー R1 で、案 W がこの問題を悪化させていないことを確かめた。[DBG2_1_REVIEW_R1.md](DBG2_1_REVIEW_R1.md) 3.5）。**2026-12-17 の判断で、DBG2-2 の必須事項とした**（5.7 の「DBG2-1 の独立レビューの後に決まった必須事項」の 6。この対応に限り `session.rs` の変更を認める）。**DBG2-2 で直した**（17.3）。所有者は、現在のアダプタの Stop の通知（`disconnecting`）を読んだ時点から、新しい `go` を `proceed: true` で公開しない。通知を読む前に公開した `go` は取り消せない（利用者が Stop を押してから、拡張機能が通知を書き、所有者が読むまでの間。17.3）。実際の VS Code での検証は、DBG3 の正式配布の前に済ませる。
- **フックの確認の後の小さな隙間**: フックが記録の直後に `SHARED.ending` を確かめた後、作成のロックを放すまでの間に終了が求められた場合は、フックはガードと `go` に進み、終了用のスレッドがロックの解放を待ってプログラムを終わらせる（案 W の前からの仕組み）。所有者が終了を決めていれば `go` は `proceed: false` なので動かない。所有者がまだ終了を決めていない（エディタがアダプタを終わらせた）ときだけ、`go` と終了用のスレッドの順番に頼っていた。DBG2-2 で、所有者が Stop の通知を読んだ後は `go` を `proceed: false` にするので、順番に頼るのは通知を読む前に `go` を公開した場合だけになった [コード]。

#### 解決する条件と残る条件

| 場合 | 結果 |
| --- | --- |
| 起動の期限の中で作成が終わる（認証ダイアログに答えた・取り消した、作成が遅いだけ） | **解決**。フックの記録で今までどおり回収を確かめ、完全回収（作成が失敗したときも記録で確かめる）。次の開始は成功する |
| 作成が 3 s 以内に終わる | 今までと同じ（変更なし） |
| 起動の期限までに作成が終わらない（ダイアログに答えない） | **残る**。期限が来たら今の経路（lldb-dap を終わらせ、回収未確認。OS の再起動まで次を拒否） |
| 起動の途中で lldb-dap が自分で消えた（異常終了・強制終了） | **残る**。待たずに今の経路（回収未確認）。DBG1 の既存の制限（[DBG1_SPEC.md](DBG1_SPEC.md) 9.3） |
| ホスト自身が強制終了された（`SIGKILL`） | **残る**。結果がないので回収未確認（既存の制限） |
| debugserver だけが起動の途中で消えた | 作成が失敗として記録されれば、その記録で確かめる。記録の前に lldb-dap も消えれば回収未確認（既存） |
| VS Code がアダプタを先に終わらせる（SIGTERM） | ホストは SIGTERM で終了の処理に入り、起動の期限まで待つので、**解決**（作成が期限の中で終われば）。回収は完全回収 [実測: 模擬]。DBG2-1 の時点の終わり方は「the program could not be started: the debug adapter is ending」（起動の失敗、終了コード 1）だった。DBG2-2 で、所有者が現在のアダプタの Stop を読んだ後の作成の失敗は Stop の結果として扱い、「the debug session ended in the editor」（終了コード 0）にした（I-3。17.3） |
| VS Code がホストを `SIGKILL` する | macOS の VS Code は SIGTERM を送ると記録されている [文書]。`SIGKILL` なら上の「ホスト自身が強制終了」 |
| 時計を戻された | 答えの時刻が未来なら残りなしで、`LAUNCH_GRACE` だけ待つ（回収未確認になり得る。安全側）。答えの後に戻されたなら残りは長くなるが、数えた時点から 60 s を超えない（上の「期限」） |
| 実際の認証ダイアログ | **未検証**。作成中のプログラムの状態（[未確認]）によらず、W はフックの記録だけを根拠にするので、記録が期限の中で届けば解決する見込み [推定]。DBG3 の正式配布の前に、別途承認を得て確かめる |

#### 検証（模擬）

| 確認事項 | 方法 | 結果 |
| --- | --- | --- |
| 起動途中の取消、3 s を超えてから作成が終わる、実行の許可が出ない、回収が成立して次の開始が成功する | `check.py` の `an_end_during_a_slow_creation_waits_for_it`（実際の lldb-dap。フックを書き換えて作成を 8 s 遅らせ、Ctrl+C、2 s 後に VS Code と同じくホストへ SIGTERM） | 成功（12.4 s。理由は「ended from atc」、終了コード 0、`started (process` も出力もない、完全回収、次の開始が成功）。ホストの待ちを 3 s に戻すと回収未確認になり失敗する |
| VS Code がアダプタを先に終わらせる | `the_editor_ends_the_adapter_during_a_slow_creation`（エディタの `disconnect` と、2 s 後のホストへの SIGTERM だけ） | 成功（プログラムは動かず、完全回収、次の開始が成功） |
| 起動の期限まで作成が終わらない、回収を証明できなければ次を拒否する | `a_creation_that_does_not_end_in_time_stays_unconfirmed`（作成を 120 s 遅らせる） | 成功（61.1 s で回収未確認、次の開始は「not confirmed to have ended」で拒否。プロセスは残らない） |
| 起動途中でアダプタが異常終了する | `an_adapter_that_disappears_during_a_slow_creation`（待つ間に lldb-dap を `SIGKILL`） | 成功（5.2 s。待たずに回収未確認、次を拒否、ゾンビなし） |
| 3 s 以内に作成が終わる | 既存の `a_forced_end_at_every_step_of_a_launch` | 15.4 章 |
| ホストの待ちの規則 | [host.rs](../../../src/debugger/platform/macos/host.rs) のテスト 3 件（記録が 4 s 後に届くと待ち、プログラムの猶予は記録から数える。残りが 2 s なら 3 s だけ、残りが 5 s なら 5 s で打ち切り、記録がなければ起動中のまま。待つ間にアダプタが消えたらすぐ戻る） | 成功 |
| 期限の数え方 | [reclaim.rs](../../../src/debugger/platform/macos/reclaim.rs) `the_time_for_a_launch_counts_from_the_answer`（答えがない・新しい・50 s 前・61 s 前・未来、複数、起動中の世代だけ） | 成功 |
| 所有者の待ち | `the_owner_waits_for_a_host_whose_program_is_still_created`（起動中なら 5 s を超えて待ち、完全回収）、`the_owner_waits_as_before_for_a_host_without_a_launch`（起動中でなければ 5 s で回収未確認） | 成功 |

変異テストは 15.3 にあります。

#### 案 F を採らない理由（調査の記録）

案 F は、lldb-dap と debugserver を止め、止まった親の子だけを所属とする案でした。止まったプロセスが子を作らないこと、止めた親の子が終わってもゾンビとして残ることは、この Mac で確かめました [実測: 使い捨てのプロセス]。しかし、起動中に既に切り離されたプログラムを見落とさない根拠が LLDB の作りの推定に頼り、新しい低レイヤーの仕組みにもなるので、採りません。一覧にないこと、実行ファイルのパスや dev・ino の一致、子孫の一覧が変わらないこと、PID と開始時刻の一致だけによる所属の確定は、回収の証明にしません（回答の 2 章。案 W もこれらに頼らない）。

`kill_exactly`・`kill_group_of` は、記録した PID と開始時刻の組がまだ動いていることを確かめてから `SIGKILL` を送ります。保証するのは「確認の時点で、記録したプロセスとは別のプロセスを終わらせない」ことだけで、確認と送信の間の番号の再利用（[DBG1_SPEC.md](DBG1_SPEC.md) 9.3）は残ります。案 W はこの範囲を変えません。

### 8.2 R3-2: 実行中にディレクトリが消されると、次のセッションが始まることがある

**DBG2-1 で実装しました（macOS）。** 回答で検討を求められた「状態ディレクトリの直下にセッションの存在を記録する方法」を採り、`active.lock` と早い `lost.json` は実装していません（理由は下）。

#### 実装前の状態

- `sweep` は `sessions/` だけを見るので、ディレクトリが消えたセッションは見えなかった [コード]。
- 所有者が気づくのは、ホストが登録した後なら次の 20 ms の確認（`collect_adapters` の `is_locked` が `NotFound` で失敗する）。`finish` は所有者のロックを先に放し、`standing` を待ってから `check_records` を行い、そこで初めて `lost.json` を置く。R3 の実測の 20.1 s と合う [文書: [DBG1_REVIEW_R3.md](DBG1_REVIEW_R3.md) 4.2]。

#### 採用した方法: `live/<セッション>.json`

- **場所と内容**: 状態ディレクトリの直下の `live/` に、セッションごとに 1 つ。内容は `session.json` と同じ（版・セッションの ID・OS の起動の識別子）。macOS だけ。ファイルの書式の版（`PROTOCOL`）と拡張機能は変えていない。
- **作る**: `create` の中で、`store.lock` を持ったまま、`sessions/` への公開の後、ロックを取る前。要求（`requests/`）の公開はさらに後（ビルドの後）なので、ホストやプログラムが動き得る時点には必ずある。
- **消す**: `discard`（停止を確かめたセッションの削除。`store.lock` の下）で、ディレクトリより**先に**消す。
- **調べる**（`sweep`、`store.lock` の下）: `sessions/` にディレクトリのない記録について、
  - 同じ OS の起動の記録: 回収未確認（`may_pass: false`）。理由「its files disappeared before it was confirmed to have ended」、記録の場所、OS の再起動の案内を表示する。
  - 別の起動の記録: 消す（再起動の後は何も動かない）。消せなければ注記する。
  - 読めない・知らない版・別のセッションを指す記録: 回収未確認。いつ作られたかが分からないので再起動しても消さず、利用者が消す場所として記録を示す。
  - ディレクトリがあれば、記録は見ない（今までどおりディレクトリで判定する）。所有者が `lost.json` を置くためにディレクトリを作り直した場合も同じ。
  - `<ID>.json` の形でない名前（中断した公開の一時ファイルなど）は見ない。

#### `active.lock` と早い `lost.json` を実装しなかった理由

- 記録は、所有者の生死と `lost.json` の成否によらない。所有者が削除の直後に強制終了された場合も、`lost.json` の公開に失敗した場合も、記録が残るので新しいセッションは始まらない。`active.lock` は所有者の終了で外れるので、この 2 つの場合を守れない。
- ディレクトリが消えたセッションは、所有者が生きていても回収済みを示せない（`check_records` が失敗し、必ず回収未確認になる）。待っても結果は変わらないので、`active.lock` で所有者の生存を見分ける必要がない。
- `lost.json` を早めても、拒否の理由の文が早く詳しくなるだけで、安全性は変わらない。記録による拒否の文も、回収未確認と再起動による復旧を伝える。
- そのため、`active.lock` に固有の問題（取得・保持・解放の順番、準備の失敗時の解放、ロックのファイルの置き換え）がなくなる。

#### 確認事項への答え

| 確認事項 | 動作 |
| --- | --- |
| セッションの削除の直後に所有者が強制終了された場合 | 記録が残り、OS の再起動まで新しいセッションを拒否する（テスト `a_session_whose_directory_disappears_stops_new_ones_until_a_restart`） |
| `lost.json` の公開が失敗した場合 | 同じ（記録だけで拒否する） |
| 作成・削除の順番 | 作成: ディレクトリの公開 → 記録 → ロック（すべて `store.lock` の下）。削除: 要求 → 記録 → ディレクトリ（`store.lock` の下）。中断しても「ディレクトリのない記録」は作らない。作成の途中で終われば、ロックのないセッションとして次の掃除で消える。削除の途中で終われば、ディレクトリ（`sessions/` か `partial/`）が残り、次の掃除が判定し直す（変異テストで確かめた。15 章） |
| 準備の失敗・取消 | `remove_session` → `discard` で記録も消える。以前のセッションを待つ間の取消では、まだ何も作っていない |
| ファイルが置き換えられた場合 | 記録をリンク・ディレクトリ・壊れた内容に替えられると、読めない記録として回収未確認にする（安全側。利用者が消す）。ディレクトリがあれば記録は見ないので、影響しない。記録だけを消されると、その後にディレクトリも消された場合を検出できない（外からの削除が 2 回要る。保証しない） |
| 既存のセッションとの整合性 | この変更より前の atc が作ったセッションには記録がなく、ディレクトリでの判定は今までどおり。それらのディレクトリが消された場合は保証しない。この変更の後のセッションは、完全回収・警告付き回収では `remove_session` → `discard` で記録も消える。回収未確認ではディレクトリと記録が残り、後の掃除がディレクトリで判定し、停止を確かめたら両方を消す。再起動の後は、ディレクトリ（`session.json`）と記録のどちらからでも消える |
| 利用者がディレクトリを消した場合 | 知らない版のセッションなどについて、OS の再起動の後に表示された場所を消すのは、今までどおりの復旧の方法で、記録は再起動の前の起動の識別子を持つので自動で消える。再起動せずに消した場合は、記録が新しいセッションを拒否する（R3-2 の保護そのもの） |
| Windows | 変えていない。所有者が動いている間は、ロックのファイルと入力・`main.exe` を削除の共有なしで開いているので、ディレクトリ自体を消せない（[platform/windows/lock.rs](../../../src/debugger/platform/windows/lock.rs) `holder`、[owner_windows.rs](../../../src/debugger/owner_windows.rs) `HeldFiles`）[コード] |

#### 追加の確認（2 回目の回答の 4 章）

| 確認事項 | 結果 | 根拠 |
| --- | --- | --- |
| `store.lock` の下での公開・ロックの取得の順番 | ディレクトリの公開（`partial/` で作って `sessions/` へ rename）→ 記録の公開 → `owner.lock`・`files.lock` の取得。すべて `begin` が持つ `store.lock` の下。要求の公開はビルドの後で、記録より後 | [コード: `create`]。既存の `a_session_is_locked_before_anyone_else_sees_it` |
| 記録を作れない場合は始めない | `create` が失敗し、作ったディレクトリも消して、開始は失敗する。何も残らない | テスト `a_session_whose_record_cannot_be_made_does_not_start`（`live/` を書けなくする） |
| 記録を作る前に所有者が消えた場合 | ロックのないディレクトリだけが残り、次の掃除がディレクトリで判定して消す（何も起動していない） | 既存の `an_interrupted_creation_leaves_nothing_that_counts` |
| 記録とディレクトリの一方だけがある場合 | ディレクトリだけ: 今までどおりディレクトリで判定する。記録だけ: 同じ起動なら回収未確認、別の起動なら消す | `a_session_whose_directory_disappears_stops_new_ones_until_a_restart`、`records_of_sessions_are_trusted_only_for_what_they_can_tell` |
| 記録の内容が不正・読めない場合 | JSON でない、知らない版、別のセッションを指す、リンク（たどらない）は、回収未確認で、再起動しても自動では消さず、場所を示す | `records_of_sessions_are_trusted_only_for_what_they_can_tell` |
| ディレクトリが消えた直後に所有者が強制終了された | 記録で拒否する | `a_session_whose_directory_disappears_stops_new_ones_until_a_restart` |
| `lost.json` の公開の失敗 | 記録で拒否する（`lost.json` に頼らない） | 同上（`lost.json` がない状態で拒否） |
| 通常の終了・準備の失敗・取消・回収未確認 | 完全回収・警告付き回収と準備の失敗・取消は `remove_session` → `discard` で記録も消える。回収未確認では記録もディレクトリも残る | `assert_everything_is_removed`（完全回収の既存のテストすべて）、`files_are_kept_while_a_process_runs_and_removed_once_it_is_gone`。準備の失敗・取消は `check.py` の `compile_errors`・`a_cancelled_build` で、`live/` が空であることも確かめる（`expect_nothing_left` に加えた） |
| 記録の削除とディレクトリの削除の間の異常終了 | 記録を先に消すので、残るのはディレクトリで、次の掃除が判定し直す（停止を確かめたセッションなので消える） | 変異テスト M3（15.3） |
| 回収を証明する前に記録を消さない | 記録を消すのは `discard` と、別の起動の記録の掃除だけ。`discard` を呼ぶのは、停止を確かめた削除（`Standing::Gone`、掃除の `Earlier::Over`）と、要求を公開していない（何も起動していない）作成・準備の失敗だけ。回収未確認と `remember_lost_records` は記録に触れない | [コード] |
| 起動の識別子による判定の根拠 | 記録の `boot` は `session.json` と同じ `platform::boot_session()`（`kern.bootsessionuuid`）で、比べ方も同じ。macOS の既存の再起動の判定を変えていない。テストは識別子を書き換えて再起動を模擬しただけで、**実際の再起動では確かめていない** | [コード: `session_record`・`sessions_without_files`] |
| 旧版が作ったセッション | 記録がなく、ディレクトリで今までどおり判定する。それらのディレクトリが消された場合は保証しない。将来の版の記録（知らない版）は解釈せず、回収未確認にする | 同上 |
| Windows | 製品のコードを変えていない（`Store::live` は macOS だけ） | [コード] |

#### 保証しないこと

- 状態ディレクトリ全体、または `live/` を外から消された場合。所有者が気づいて `lost.json` を置くまで（ホストが登録した後なら 20 ms ごとの確認で気づき、`finish` の終わりに置く。所有者が強制終了されていれば置かれない）は、新しいセッションが始まり得る。
- 記録とセッションのディレクトリの両方を消された場合（上と同じ）。
- 記録を書き換えて、別の起動の識別子にされた場合。
- この変更より前の atc が作ったセッション。
- 所有者が `SIGKILL` された後に、ディレクトリの中の記録を 1 つずつ消された場合（既存の制限。[DBG1_SPEC.md](DBG1_SPEC.md) 9.3）。
- Windows で、所有者が終わった後にディレクトリを消された場合（既存のまま）。

### 8.3 R3-3: `files.lock` の保持期間の回帰テスト

**DBG2-1 で実装しました（macOS）。** 製品のコードは変えていません。

- 所有者は `Locks._files` を、macOS では `remove_session` の中で `store.lock` を取った後に放し、回収未確認なら結果の確定の後に放します [コード]。保持が要るのは、所有者のロックを放した後も、ホストが終わり、所有者が記録を読み終えるまで、ほかの atc にセッションを消されてはいけないからです。
- 新しい `live/` の記録は、`files.lock` の判定に関係しません。`classify` の順番（所有者のロック → 記録 → `lost.json` → `files.lock` → ビルド → 記録の照会）は変えておらず、記録を見るのはディレクトリがない場合だけです。テストも `files.lock` そのものを確かめます。

| 番号 | 内容 | 状態 |
| --- | --- | --- |
| T3-1 | `a_host_that_disappears_is_checked_against_its_records` に追加。所有者のロックが外れた後、`Completed` の前に、`files.lock` が持たれ、`classify` が「its atc process has not finished」で、`sweep` がセッション・`input`・`session.json` を消さないこと | 実装 |
| T3-2 | 新規 `the_files_stay_locked_until_the_session_is_removed`。受付の前・受付の後・2 回目の実行の間（`WithinAdapter` の Restart）・所有者のロックを放してホストが終わるまでの間・回収を確かめて削除のために `store.lock` を待つ間に、同じことを確かめる。完全回収の後は、ディレクトリも記録もなく、次の開始が成功すること | 実装 |
| T3-3 | 回収未確認の経路（既存の `files_are_kept_while_a_process_runs_and_removed_once_it_is_gone`）に、`Completed` の時点で `files.lock` が放されていることと、記録が残っていることを追加 | 実装 |
| T3-4 | T3-1・T3-2 に当たる Windows のテスト | **未実施の回帰テスト**。次に Windows 実機を使えるときに加えて確かめる。この Mac に Windows 向けの開発環境は導入しない（2 回目の回答の 5 章）。Windows の `files.lock` の保持は `remove_owned` の中で、変えていない |

所有者のロックと一緒に `files.lock` を放す変異（`finish` で放す M1、`ReleaseOwnership` で放す M1b）で、T3-1・T3-2 が失敗することを確かめました（15 章）。

### 8.4 最新の CI の失敗（Run 49971924912 の macOS）

- **失敗**: `a_forced_end_does_not_wait_for_the_editor`。`owner_tests.rs:350`「timed out waiting for an event」。CI のログは認証が要るので読んでおらず、報告された場所とコードから調べた。
- **何を待っていたか**: `until("the claim", …)` の中の `fixture.event()`（20 s）。テストは `claim()` → `host(1)` の順に書いてから `Claimed` を待つ。`Published` の後に `Claimed` が来ず、ほかに来る Event もない（実行を許可していない）ので、内側の `until` が時間切れになった [コード]。
- **原因**: 所有者の `collect` は、受付（`claim.json`）をホストの登録（`adapters/<a>.started.json`）より**前に**読んでいた。受付を読んだ直後にテストが受付と登録を続けて書くと、同じ確認の後半で登録だけが見える。`Session` は `Requested` のまま登録を受け取って `Attached` に進み（[session.rs](../../../src/debugger/session.rs) `adapter_started`）、次の確認で届いた受付を無視する（`Input::Claimed` は `Requested` のときだけ受け付ける）。`Event::Claimed` は出ない [コード]。
- **製品の問題か**: **製品の問題**。実際のホストも受付を確かめてから登録するので（macOS [host.rs](../../../src/debugger/platform/macos/host.rs) `run`、Windows [host.rs](../../../src/debugger/platform/windows/host.rs)）、同じ競合は実際にも起こり得る。窓は所有者の 1 回の確認の中のごく短い間で、実際にはエディタがホストを起動するのに時間がかかるので、起こる可能性は低い [推定]。影響は、CLI の「VS Code is starting the debugger」が出ないことと、DBG2-2 の Phase が `StartingDebugger` を飛ばすことだけで、回収と安全性には影響しない [コード]。以前の macOS 実機での同じテストの失敗も、この原因で説明できる [推定]。
- **修正**: 受付を、ホストの登録の**後に**読む（`Owner::collect_claim`）。見つけたら、同じ確認で集めたアダプタの入力より前に入れる。ホストは受付を見てからしか登録しないので、登録が見えた確認では受付も必ず見える。`session.rs` は変えていない。両 OS の共通の部分で、Windows の `hold_editor` も、同じ確認の中で終わり方の判定より前に行う。待ち時間は変えていない。
- **確かめたこと**: 同じ確認の中の 2 つの読み取りの間に書き込みを挟む必要があるので、決定的には再現できない。受付と登録を続けて書く手順を、同じプロセスの中で CPU に負荷をかけて（空回りのスレッド 12 本と、並列の手順 32 本）繰り返す一時的なテストで比べた。修正前は 2,560 回中 3 回 `Claimed` が来ず、修正後は 3,840 回中 0 回だった。負荷なしでは修正前も 1,440 回中 0 回。一時的なテストは残していない。
- 調査の途中で、ホストが受付の**前に**登録する順番のテストを書いたが、その順番は実際のホストでは起こらず、修正の対象でもないので取り除いた。

#### 追加の確認（2 回目の回答の 6 章）

- **`Claimed` が失われなくなる理由**: ホストは、受付（`claim.json`）が自分のセッション・ウィンドウのものだと読んでから、`started` を公開する（macOS `host::run`、Windows も同じ）[コード]。受付のファイルはセッションの間、消されない。公開は完全なファイルの rename なので、`started` が見えた時点で受付は既にある。所有者は 1 回の確認の中で、アダプタの記録を読んだ**後に**受付を読むので、アダプタを見つけた確認では受付も必ず見つかり、`Claimed` をアダプタの入力の前に入れる。`Session` は `Requested` のときに `Claimed` を受け取り、`Event::Claimed` を出す。受付が登録より先に見つかる場合は以前と同じ。
- **決定的な回帰テスト**: 小規模には追加できない。失われるのは、1 回の確認の中の 2 つの読み取りの間に受付と登録が書かれた場合だけで、外から書き込む今の模擬では、その間を狙えない。`collect` を手順ごとに呼べるように、所有者をスレッドの外で作る入口（テスト用の差し込み）を加えれば、「後で見つけた受付がアダプタの入力より前に入る」ことは決定的に確かめられるが、所有者の構築の変更になるので、今回は行わない。負荷をかけた一時的な比較（8.4）を根拠として残す。大規模な測定は再実行していない。
- **Windows のエディタの同定・保持と、ホストの終了の判定**: `hold_editor` は受付を見つけた確認の中で呼ばれ、その確認の後半（終わったアダプタの判定 `judge`）より前に済む。保持するエディタは、受付の名前の登録と、受付のファイルの更新時刻（読んだ時刻ではない）で決まるので、同じ確認の中で読む順番が変わっても、同定する相手は変わらない。エディタの状態を使うのは `judge` だけで、それは今までどおり受付の処理の後 [コード: [owner_windows.rs](../../../src/debugger/owner_windows.rs) `hold_editor`・`editor_state`、[owner.rs](../../../src/debugger/owner.rs) `judge`]。Windows の実機・CI では未確認（コミットの後の CI で確かめる）。
- **受付の前の拒否や異常終了を `Claimed` としない**: `Claimed` を入れる条件は変えていない（受付のファイルがあり、そのセッションの ID が一致する）。拒否（`replies/`）は受付がないときだけ読み、`Refused` にする。セッションが受付の前に終わった後は、所有者は確認をしない。別のセッションの受付は無視する。変えたのは、同じ確認の中で受付を読む位置と、入力の列に入れる位置だけ。

## 9. 変更・追加するファイル

DBG2-1・DBG2-2 とも実際に変えたファイルです（15・17 章）。

| ファイル | 変更 | 段階 |
| --- | --- | --- |
| `src/debugger/owner.rs` | 受付をホストの登録の後に読む（`collect_claim`。両 OS）。`live/` の記録の作成（`create`）・削除（`discard`）・掃除での確認（`sessions_without_files`）。拒否の文の組み立てを共通にした（`unconfirmed`・`Survey::add`。macOS） | DBG2-1（済） |
| `src/debugger/store.rs` | `Store::live`（`live/`。macOS） | DBG2-1（済） |
| `src/debugger/bridge.rs` | `SessionRecord::read_from`（名前を指定して読む。`read` はこれを使う） | DBG2-1（済） |
| `src/debugger/owner_tests.rs` | R3-2・R3-3 のテスト、`assert_everything_is_removed` に記録の確認、既存のテストの後片づけに記録の削除 | DBG2-1（済） |
| `docs/internal/debugger/DBG1_SPEC.md`、`INVARIANTS.md` 12 章、`DEVELOPMENT_ROADMAP.md`、`docs/internal/README.md` | `live/` の記録、R3-2 の制限の更新、R3-1 の状態 | DBG2-1（済） |
| `src/debugger/platform/macos/host.rs`・`reclaim.rs`、`owner.rs`、`store.rs`、`adapter/lldb_launch.py` | R3-1 の案 W（8.1） | DBG2-1（済） |
| `src/debugger/session.rs` | 正当な Stop を認識した後に新しい `go` を公開しない（5.7 の「DBG2-1 の独立レビューの後に決まった必須事項」の 6。`session.rs` の変更はこの対応に限る） | DBG2-2（済） |
| `src/debugger/types.rs` | Event の追加、`EndReason::NotPrepared`、`Reclaim::NotStarted`、`DebuggerError` の `Clone`・`Eq`、`SessionSnapshot`・`Phase`・`PrepareStep`・`RunStatus`・`RunEnd` と畳み込み、テスト | DBG2-2（済） |
| `src/debugger/owner.rs` | 非ブロッキングの `start`、セッションのスレッドで準備、取消の旗、Snapshot と通知用のスレッド、`Preparing`・`Note`・`Launching`・`Output`・`Reclaiming` の送信、`go` の公開に失敗した世代の `Started` を送らない、`request()`・`snapshot()` | DBG2-2（済） |
| `src/debugger/owner_windows.rs` | 準備の Event（Windows の確認の段階）、`Reclaiming` の送信、`windows::State::new` を要求の公開の前に移した（17.2）。**この Mac ではコンパイルしていない** | DBG2-2（済） |
| `src/debugger/output.rs` | `Output` の合図用に、保持量・破棄数・状態を安く読む関数 | DBG2-2（済） |
| `src/debugger.rs` | 公開する名前の追加 | DBG2-2（済） |
| `src/commands/debugger.rs` | 新しい `start`、`Preparing`・`Note` の表示、`NotPrepared` を `AppError` に戻す。**既存の表示と終了コードは今と同じ**。加えた表示は、ビルドの間の「building the program for debugging」と、`Reclaiming{awaits_launch: true}` の説明の 2 つ（17.1） | DBG2-2（済） |
| `src/debugger/adapter/lldb_launch.py`、`platform/macos/reclaim.rs`・`host.rs` | I-2（作成の前の `SHARED.ending`）、I-1（`launch_left` が起動中の世代の有無を返す。`LAUNCH_GRACE` を所有者から使う） | DBG2-2（済） |
| `src/debugger/prepare/cpp.rs` | `DebuggerError::Io` の形の変更への追従 | DBG2-2（済） |
| `tools/debugger-check/check.py` | I-2 の確認（`an_end_before_the_creation_creates_nothing`）、I-3 の確認（`the_editor_ends_the_adapter_during_a_slow_creation` の終わり方） | DBG2-2（済） |
| `src/debugger/owner_tests.rs`・`owner_windows_tests.rs`・`owner_windows_gdb_tests.rs` | 新しい入口への追従、Event の順序と Query の整合性のテスト | DBG2-2（済） |
| `docs/internal/ARCHITECTURE.md`、`INVARIANTS.md` 12 章、`DEVELOPMENT_ROADMAP.md`、`docs/internal/README.md` | Service の境界、Event と Query の契約、DBG2 の記録 | DBG2-2 で更新（17.8）。DBG2-3 で見直す |

`session.rs`・`requests.rs`・`prepare.rs`・拡張機能・ファイルの書式の版（`PROTOCOL`）・Windows の所有者は、DBG2-1 で変えていません。利用者向けの文書は、隠しコマンドの表示が変わらないので変えません。

## 10. 検証計画

### 10.1 実際のアダプタなしのテスト

| 対象 | 内容 | 場所 |
| --- | --- | --- |
| 畳み込み | 5.6 の表を 1 行ずつ。終端の後に戻らないこと。`Note`・`Output` は `phase` を変えないこと。`revision` | `types.rs`（両 OS） |
| Event の順序 | 通常の流れ（`Published` → `Claimed` → `Launching 1` → `Started 1` → `Output 1` → `Exited 1` → `Expired 1` → `Reclaiming` → `Completed`）、Restart（`Expired n` が `Launching n+1` より前）、終了の依頼と強制、受け手なし、アダプタのない終了で E1〜E7 | `owner_tests.rs`（macOS）、`owner_windows_tests.rs`（Windows） |
| Query の整合性 | 各 Event を受け取った後の `snapshot().revision` が受け取った数以上であること。`Completed` の後の Snapshot が Event 列の畳み込みと等しいこと | 同上 |
| 出力 | `Expired n` の後に `Output n` が来ないこと、`state` が最終であること。`Output` が 20 ms に 1 回を超えないこと | 同上 |
| 取消 | 準備の関数を差し込み、`end`・`force` で `NotPrepared(Cancelled)` になり、何も残らないこと。公開の後・受付の前の `end` が `Reclaiming(Requested)` → `Completed` になること。準備中の `Drop` がすぐ戻ること | 同上 |
| 準備の失敗 | 対象の誤り・使用中が `Completed(NotPrepared)` になり、`Published` が来ないこと | 同上 |
| 古いハンドル | 終わったセッション A の `EndHandle` が、次のセッション B に影響しないこと | 同上 |
| `wake` | Event ごとに呼ばれ、中で `snapshot()` を呼んでも止まらないこと | 同上 |
| 状態遷移 | 既存の `session.rs` の 56 件と `requests_tests.rs` の 14 件。変更しない | 両 OS |
| CLI | 既存の `Console` のテスト。`NotPrepared` を `AppError` に戻す関数のテスト | `commands/debugger.rs` |

### 10.2 R3 の回帰

| 項目 | テスト |
| --- | --- |
| R3-1 | 案 W（8.1）。所有者・ホスト・期限の計算の単体テストと、起動フックの作成を遅らせた実際の lldb-dap の模擬（8.1 の「検証（模擬）」）。実際の認証ダイアログでの確認（D-6）は DBG3 の正式配布の前に別に行う |
| R3-2 | 実装済み（15 章）。所有者が生きていてディレクトリが消えた直後、所有者も消えて `lost.json` がない場合、再起動の後、読めない・知らない版・別のセッションを指す記録、ディレクトリのある記録、終わったセッションの削除で記録も消えること |
| R3-3 | 実装済み（15 章）。8.3 の T3-1〜T3-3 と、壊した変更での失敗の確認。T3-4 は未実装 |

### 10.3 実機

| OS | 内容 | 状態 |
| --- | --- | --- |
| macOS（使える） | 全体の検証コマンド（AGENTS.md） | DBG2-1 で実施（15 章） |
| macOS | `check.py`・`vscode.py`（実際の lldb-dap・VS Code） | DBG2-1 で実施（15.4。`check.py` の既定の 47 件と `vscode.py` の代表 6 件）。独立レビュー R1 で R3-1 の模擬 4 件と既存の 1 件を再実行（16 章）。DBG2-2 で関係する代表を実施（17.7） |
| macOS | Developer mode が無効な実機での、実際の認証ダイアログの間の終了 | NOT RUN。D-6 のとおり、DBG3 の正式配布の前に、別途承認を得て行う |
| macOS | ゾンビを残す 6 件 | NOT RUN（DBG6） |
| Windows | CI の Check・Clippy・Test（`owner_windows_tests.rs` を含む） | CI で実施する |
| Windows | 実機 | NOT RUN（実機がない）。DBG2-1 の Windows への影響は、共通の `collect` の読む順番だけで、CI のテストで確かめる。Service の配線も共通のコード。次に実機を使えるとき、遅くとも DBG6 |

R3 の記録は「プログラムの作成が長引く状態を模して」とだけあり、模し方は残っていません [文書]。DBG2-1 では、起動フックの `create` の前（`SHARED.creating` の中）に待ちを入れた写しを、アダプタが読む前に置き換えて模しました（`check.py` の `slowed_creation`）。作成の中で待つので、終了用のスレッドも作成の終わりを待ちます。実際の認証ダイアログでの LLDB の内部の状態までは模していません。

### 10.4 不安定なテスト

この Mac では、全体の `cargo test` で `doctor::probe` と `a_forced_end_does_not_wait_for_the_editor` がまれに失敗し、単独では成功します [文書]。後者の原因は製品の競合で、DBG2-1 で直しました（8.4）。短い隔離した `TMPDIR` で実行し、失敗したものは単独で再実行して、結果を区別して記録します。過去の大規模な実測は繰り返しません。

## 11. 実装順序と完了条件

安全性の修正を先に、今の構造の上で既存のテストに守られた状態で行います。その後で、R3 のテストを回帰の守りにして Service の境界を整えます。R3-1 には DBG3 の正式配布の前という期限があり、先に片づけておくと、後の変更と切り分けやすくなります。各段階は報告で止まります。

| 段階 | 内容 | 完了条件 |
| --- | --- | --- |
| **DBG2-1: R3-1〜R3-3** | 8 章の修正とテスト、`DBG1_SPEC.md`・INVARIANTS 12 章の更新。**実装済み（R3-1 は案 W、R3-2・R3-3・CI の失敗）。独立レビュー R1 で承認され、コミットした**（15・16 章） | 10.2 のテストが成功し、壊した変更で失敗する（済）。macOS の全体の検証（済）。両 OS の CI（コミットの後。待っていない）。R3-1 の実際の認証ダイアログでの検証は DBG3 の正式配布の前 |
| **DBG2-2: Service の境界** | 5・6 章（非ブロッキングの `start`、Snapshot、Event の追加、`NotPrepared`、`wake`、CLI の移行）と、5.7 の「DBG2-1 の独立レビューの後に決まった必須事項」（正当な Stop の後に `go` を出さない、起動の途中の終了の待ちの理由を UI が知れる、など）。**実装済み。独立レビュー R1 の必須の修正 K-1 を直し、限定の再レビュー R2 で承認され、コミットした**（17〜19 章。CI は待っていない） | 10.1 のテストが成功する。CLI の表示と終了コードが変わらない（`check.py`・`vscode.py` の代表）。macOS の全体の検証と両 OS の CI が成功する |
| **DBG2-3: 記録と独立レビュー** | ARCHITECTURE・INVARIANTS・ロードマップの更新、検証の記録、独立レビュー、指摘への対応。**済。2026-12-17 に `bfc0edc` の CI の成功を確かめて、DBG2 の正式な完了を記録した**（20 章） | ロードマップの DBG2 の完了条件（実際のアダプタなしで状態遷移・失効・回収をテストでき、アダプタを使う統合テストは環境に依存するものとして分かれている）を満たし、レビューで承認される |

## 12. DBG3〜DBG6 への申し送り

| フェーズ | 事項 |
| --- | --- |
| DBG3 | 受け手のないときにエディタを開く操作（`OpenEditor`）。拡張機能の配布。Snapshot の `Phase` と `Launching` を、拡張機能の表示や待ち時間の説明に使うか。**R3-1 の実際の認証ダイアログでの検証**（D-6。正式配布の前。Developer mode の変更は別途承認を得る。修正は DBG2-1 の案 W。ダイアログに答える・取り消す・期限まで閉じない、の 3 通りを確かめる）。**エディタの Stop の直後の `go` の修正（DBG2-2 の必須事項。DBG2-2 で修正し、テストと模擬で確かめた）の、実際の VS Code での検証**も正式配布の前に済ませる。**2026-12-17 の方針変更（20.5・20.6）**: 一般の利用者向けの配布は延期し、DBG3 の「拡張機能の配布」は、利用者自身の Windows・macOS への導入と更新に改めた。上の 2 つの検証は、DBG3 で利用者自身が使い始める前の必須事項として残る |
| DBG4 | （**今は違う**: ハンドルは画面ではなく、Workspace の実行期間に 1 つの `DebugHub` が持つ。`wake` は使わず、`poll` ごとに Event を読む。[ARCHITECTURE.md](../ARCHITECTURE.md)）TUI の `App` がハンドルを持つ。`RunScope`・選択中のソース・Sample の番号を `StartRequest` に変える接続層。`wake` から TUI の Message への変換と、`next_event(ZERO)` の読み出し。出力の表示（`output()` と位置）。TUI の終了・Home・Contest の切り替えでの扱い（`force` と上限付きの待ち。プロセスの終了は安全側）。`Note` と準備の失敗の表示。O-M1（単独の CR の表示）は TUI の表示で扱う |
| DBG5 | 入力の種類（User Input・Stress の反例）を `StartRequest` と `prepare::resolve` に加える。Watch との共存の通知（ソースの変更・削除、Contest のデータの更新）を Snapshot と Event に加える。保存・削除・Refresh・Home の各ケース |
| DBG6 | 両 OS の総合検証。macOS のゾンビを残す 6 件と Developer mode が無効な実機（R3-1 の実際のダイアログを含む）。Windows の変更していない製品のバイナリでの実機の確認と、DBG2 の変更の Windows 実機での確認。利用者向けの文書 |
| 範囲外のまま | R3-4（既存の runner）。WF の O-1〜O-3（Windows 実機が要る）。C-8 と `REMOVES_AFTER_RESTART`。GDB 18.1・GCC 16.2 |

## 13. 将来のアーキテクチャ改善との関係

- **形は報告書の Command・Query・Event と同じ**です（[ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md) 11.2）。Command はハンドルの操作、Query は Snapshot と出力、Event は順序付きの待ち行列です。将来ハンドルの持ち主を TUI から Engine に移しても、変わるのは持ち主と `wake` の配送先だけで、セッションのスレッド・`session.rs`・`platform/` は変わりません（同 11.3）。
- **`wake` は、公開 API の購読に置き換えられる最小の形**です。トレイトや常駐の仕組みは今は作りません。
- **先に行わないもの**: Cargo workspace、常駐化、公開 API、`runner.rs`・Watch・Stress・デバッガのプロセス管理の共通化（ロードマップの「将来のアーキテクチャ改善の方針」のまま）。
- **改善のときに見直す候補**: `owner.rs` の大きさ（共通の部分と macOS の部分の分離）、`StartRequest` が `RunnerConfig` を持つこと（設定の所有）、`live/` の記録を含む状態ディレクトリの排他を共通のプロセス管理に寄せるか。

## 14. 判断の結果（2026-12-17）

判断を求めた事項への回答です。選択肢と推奨は、回答の前の版のとおりです（D-3・D-4・D-5 の評価は 8 章で改めた）。

| 番号 | 事項 | 回答 | 反映 |
| --- | --- | --- | --- |
| D-1 | Event の配送 | (a) 今の待ち行列 ＋ `wake`。`wake` が所有者の処理を妨げない契約を設ける | 5.7 の 1（通知用のスレッド） |
| D-2 | 準備の失敗の表し方 | (a) `EndReason::NotPrepared(DebuggerError)`。既存のエラーの情報・CLI の表示・終了コードを保つ | 5.4、5.7 の 7 |
| D-3 | R3-1 の方法 | A＋E を候補とするが、回収の証明の論証は未承認。2 回目の回答で、案 W を優先し、案 F は採らないと決定 | 8.1（A＋E の論証は取り下げ。案 W を実装） |
| D-4 | R3-1 で見つかったプログラム | 変更。実行ファイルの一致だけでは終わらせない。セッションへの所属を確認できた場合だけ対象にする | 8.1（案 W は起動フックの記録だけを所属の根拠にし、記録のないプロセスを探さない） |
| D-5 | R3-2 の排他 | (a) `active.lock` ＋ 早い `lost.json`。ただし異常終了の後にも残る記録を検討する | 8.2（残る記録 `live/` を採り、`active.lock` と早い `lost.json` は不要になった） |
| D-6 | R3-1 の実機の確認 | (b) 実際の認証ダイアログでの検証を、DBG3 の正式配布の前に行う。Developer mode の設定の変更は未承認で、DBG2 では模擬の検証まで。実際のダイアログの検証は別途承認を得て行う | 8.1、10.3、12 章 |
| D-7 | 置き場所 | (a) `owner.rs` と `types.rs` に加える | 4・9 章 |
| D-8 | 回収未確認のセッションを管理する操作 | (a) DBG2 では作らない | 4.3 |
| D-9 | `Output` の Event | (a) 合図。ただし出力の通知が際限なくたまらないようにする | 5.7 の 2 |

2 回目の回答（同日）では、R3-1 は案 W を優先し案 F を採らないこと、R3-2 の `live/<ID>.json` を採り `active.lock` は加えないこと、R3-3 の T3-4（Windows）は次に Windows 実機を使えるときの回帰テストとすること、DBG2-2 への追加の申し送り（5.7 の補足）が決まりました。

## 15. DBG2-1 の実装の記録（2026-12-17）

基準は `e89fcf4`。macOS（Darwin 25.6.0、Apple Silicon）だけで作業しました。実装担当の記録で、独立レビュー R1 の結果は 16 章にあります（この章の数字・結果は実装担当の実行によるもの）。

### 15.1 変更

| 事項 | 変更 |
| --- | --- |
| CI の失敗（8.4） | `Owner::collect` が受付を読む位置を、ホストの登録の後に移した（`collect_claim`）。見つけた受付は、その確認で集めたアダプタの入力より前に入れる。両 OS の共通の部分 |
| R3-2（8.2） | `Store::live`（`live/`）。`create` がディレクトリの公開の後に記録を公開し、`discard` がディレクトリより先に消し、`sweep` がディレクトリのない記録を `sessions_without_files` で調べる。macOS だけ |
| R3-3（8.3） | テストだけ。製品のコードは変えていない |
| 共通にした部分 | 回収未確認の拒否の文（`unconfirmed`）と、障害の選び方（`Survey::add`）を、セッションのディレクトリと記録の両方で使う。文は変えていない |
| 既存のテストの変更 | `a_session_is_refused_while_the_end_of_an_earlier_one_is_not_confirmed` の後片づけ（`forget`）が、ディレクトリと一緒に記録も消すようにした。ディレクトリだけを消すと、新しい記録が R3-2 として次の開始を拒否するため（保護が働いた結果で、テストの確認は弱めていない）。`assert_everything_is_removed` に記録の確認を加えた（完全回収で終わる既存のテストすべてが、記録の削除も確かめるようになった） |
| R3-1（8.1。2 回目の回答の後） | 案 W。`reclaim::launch_time_left`・`launch_left`（答えの時刻から数えた起動の期限の残り）、`Store::modified`、ホストの `wind_down`（起動中の世代の記録を、`LAUNCH_GRACE` と期限の残りの長いほうまで待つ。`PROGRAM_GRACE` をプログラムの記録の時点から数える）、`host::AFTER_LAUNCH`、所有者の `late_host_limit`（起動中の世代があるときだけ `finish` のホストの待ちを延ばす）、起動フックの `SHARED.ending`（ホストが終了を求めた後に作成が終わったプログラムを、`go` を待たずに終わらせる）。macOS だけ。`session.rs` は変えていない |
| 検証用のスクリプト | `check.py` に R3-1 の模擬 4 件（作成を遅らせた起動フックと実際の lldb-dap）を加えた。`common.py` の `expect_nothing_left` が `live/` も確かめる |

### 15.2 加えたテスト

| テスト | 確かめること |
| --- | --- |
| `a_session_whose_directory_disappears_stops_new_ones_until_a_restart` | 所有者がロックを持ちホストが動く間にディレクトリを消すと、所有者が気づく前でも開始が拒否される。所有者とホストが消え、`lost.json` がなくても拒否される。記録の起動の識別子を変えると（再起動の模擬）、始まり、記録が消える |
| `records_of_sessions_are_trusted_only_for_what_they_can_tell` | ディレクトリのある記録は見ず、終わったセッションの削除で記録も消える。`<ID>.json` の形でない名前は見ない。読めない・知らない版・別のセッションを指す記録は、回収未確認（待たない）で、記録の場所と、再起動の後に利用者が消す案内を示す |
| `the_files_stay_locked_until_the_session_is_removed` | T3-2（8.3） |
| `a_host_that_disappears_is_checked_against_its_records` に追加 | T3-1（8.3） |
| `files_are_kept_while_a_process_runs_and_removed_once_it_is_gone` に追加 | T3-3（8.3） |
| `a_session_whose_record_cannot_be_made_does_not_start` | 記録を作れなければ始めず、ディレクトリも記録も残らない。その後は始まる |
| `records_of_sessions_are_trusted_only_for_what_they_can_tell` に追加 | 記録の名前のリンクはたどらず、回収未確認にする |
| `the_time_for_a_launch_counts_from_the_answer`（reclaim.rs） | 起動の期限の残りを答えの時刻から数える。答えがない・期限を過ぎた・未来の時刻は 0。起動中の世代だけを数える |
| `a_launch_under_way_gets_the_rest_of_its_time`（host.rs） | 記録が終了の求めの 4 s 後に届いても待ち、プログラムの猶予は記録から数える |
| `a_launch_gets_no_more_than_its_time`（host.rs） | 期限の残りが 2 s なら `LAUNCH_GRACE` だけ、5 s なら 5 s で打ち切る。記録がなければ起動中のまま |
| `an_adapter_that_ends_during_a_launch_is_not_waited_for`（host.rs） | 待つ間にアダプタが消えたら、待たずに戻る |
| `the_owner_waits_for_a_host_whose_program_is_still_created` | 起動中の世代があれば、所有者は 5 s を超えてホストを待ち、完全回収になる |
| `the_owner_waits_as_before_for_a_host_without_a_launch` | 起動中の世代がなければ、所有者の待ちは今までどおりで、回収未確認になる |

CI の失敗の修正には、残すテストを加えていません。決定的な再現ができないためです（8.4）。

### 15.3 変異テスト

壊した変更は、確かめた後にすべて元に戻しました。

| 番号 | 壊した内容 | 結果 |
| --- | --- | --- |
| M1 | `finish` で、所有者のロックと一緒に `files.lock` を放す | T3-1・T3-2 が失敗（`files.lock is free`） |
| M1b | `ReleaseOwnership` で、所有者のロックと一緒に `files.lock` を放す | T3-1・T3-2 が失敗 |
| M2 | `sweep` で記録を調べない | R3-2 の 2 件が失敗 |
| M3 | `discard` で、ディレクトリを先に消し、記録を後に消す | `what_does_not_run_does_not_stop_a_new_session` が失敗（ディレクトリを消しきれないと、記録だけが残って次の開始を拒否する） |
| M5 | `create` で記録を作らない | R3-2 の 2 件と T3-3 が失敗 |
| MW1 | 所有者の `late_host_limit` が常に 5 s を返す | `the_owner_waits_for_a_host_whose_program_is_still_created` が失敗 |
| MW2 | ホストが起動中の世代を `LAUNCH_GRACE` だけ待つ（変更前） | host.rs の 2 件が失敗。実際の lldb-dap の `an_end_during_a_slow_creation_waits_for_it` も回収未確認で失敗 |
| MW3 | `PROGRAM_GRACE` を終了の求めの時点から数える | `a_launch_under_way_gets_the_rest_of_its_time` が失敗 |
| MW4 | 未来の答えの時刻を「今」とみなす（期限を数え直す） | `the_time_for_a_launch_counts_from_the_answer` が失敗 |
| MW5 | 期限の残りを答えの時刻によらず 60 s とする（終了の時点から新しい 60 s） | reclaim.rs の 1 件と host.rs の 1 件が失敗 |
| CI | 受付を読む位置を元に戻す | 負荷をかけた一時的なテストで 2,560 回中 3 回 `Claimed` が来ない（修正後は 3,840 回中 0 回。8.4） |

作成の順番（記録をディレクトリより前に作ると、作成の途中の中断で記録だけが残る）は、テストで中断を起こせないので、変異では確かめていません。順番の理由はコードの注記と 8.2 に残しました。

### 15.4 検証

2 回目の回答の後（案 W・追加のテストの後）の結果です。どれも短い隔離した `TMPDIR` で実行しました。

| 検証 | 結果 |
| --- | --- |
| 関係するテスト（`debugger::`） | 191 件成功（1 件は既存の無視） |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功（警告 1 件。触れていない `src/settings_store.rs` の既存のもの） |
| `cargo clippy --locked --all-targets --all-features` | 成功（警告は触れていないファイルの既存のものだけ。デバッガの警告はない） |
| `cargo test --locked --all-features --no-fail-fast` | 成功（単体テスト 2,638 件成功・18 件無視、ほかの統合テストもすべて成功） |
| `git diff --check` | 成功（未追跡の本書も行末の空白なし）。変更した文書の相対リンクに切れたものはない |
| `check.py`（実際の lldb-dap、`cargo build --locked` の後） | 既定の 47 件がすべて成功（R3-1 の模擬 4 件を含む）、ゾンビ 0。ゾンビを残す 5 件は実行していない |
| `vscode.py`（実際の VS Code。代表 6 件） | `debug_in_the_window`・`restart_in_the_window`・`stop_in_the_window`・`interrupt_ends_the_session_in_the_window`・`failures_while_the_window_starts_the_program`・`the_window_is_closed` がすべて成功。後にプロセス・ゾンビは残っていない |
| R3-1 の変更前の再現 | ホストの待ちを 3 s に戻した版で `an_end_during_a_slow_creation_waits_for_it` が回収未確認で失敗することを確かめ、元に戻した |
| R3-1 の前提の確認（1 回目） | 8.1 の「案 F を採らない理由」（使い捨てのプロセスだけ。残ったプロセスはない） |

### 15.5 NOT RUN

- Windows のコンパイル・テスト（この Mac に Windows のターゲットがなく、導入もしない）。共通の `collect` の変更は CI で確かめる。R3-3 の T3-4（Windows）は未実施の回帰テストで、次に Windows 実機を使えるときに確かめる。
- R3-1 の実際の認証ダイアログ（Developer mode が無効な実機）。模擬だけで、R3-1 の実機検証が済んだとは扱わない（DBG3 の正式配布の前に、別途承認を得て行う）。
- ゾンビを残す 6 件（`check.py` の 5 件と `vscode.py` の `stop_in_the_window_without_an_answer`。DBG6）。
- `vscode.py` のその他の確認と、過去の大規模な実測（Claimed の競合の負荷の比較を含む）の再実行。
- OS の再起動を伴う確認（再起動は起動の識別子を書き換えて模擬した）。
- CI（コミットしていない）。

### 15.6 残る問題

| 事項 | 状態 |
| --- | --- |
| R3-1 | 案 W で、起動の期限の中で作成が終わる場合を解決。期限までに作成が終わらない場合・待つ間に lldb-dap が消えた場合・ホストが `SIGKILL` された場合は回収未確認のまま（8.1）。実際の認証ダイアログでの検証は DBG3 の正式配布の前 |
| エディタの Stop の直後に作成が終わる場合の `go` | 所有者は `disconnecting` を終了と扱わないので `go` を出し得る。プログラムは再開の前に終わる見込み [推定]（8.1 の「残る隙間」）。**DBG2-2 の必須事項**（5.7 の「DBG2-1 の独立レビューの後に決まった必須事項」の 6。`session.rs` の変更はこの対応に限り認める）。DBG3 の正式配布の前に修正と検証を済ませる |
| 起動の途中の終了の待ち | 起動中の世代があると、所有者のホストの待ちが最長で許可から約 73 s まで延びる（今までの終了の上限とあわせた構成は 8.1 の「期限」。3 回目の Ctrl+C ですぐに終わる）。UI が待っている理由を知れることは **DBG2-2 の必須事項**（5.7 の同じ表の 7） |
| R3-3 の T3-4（Windows） | 未実施の回帰テスト（次に Windows 実機を使えるとき） |
| Claimed の競合の決定的なテスト | 所有者の構築を変えずには加えられない（8.4）。DBG2-2 で既存の作り方を整理するときに、小規模な追加でできるかを考え直す（5.7 の同じ表の 8） |
| `go` の公開に失敗しても `Started` を送る | 今の動作。DBG2-2 で直す（5.7 の 8） |
| R3-2 で保証しないこと | 8.2 の「保証しないこと」 |
| R3-4、WF の O-1〜O-3、C-8 | 範囲外のまま |
| 独立レビュー R1 の任意の改善 I-1〜I-4 | 16 章。どれも安全側で、製品のコードは変えていない |

## 16. DBG2-1 の独立レビュー R1（2026-12-17）

記録は [DBG2_1_REVIEW_R1.md](DBG2_1_REVIEW_R1.md) です。macOS 実機だけで行いました。

- **判定**: 製品の必須の修正なし。DBG2-1 をレビュー済みとし、3 つのコミット（`fix: preserve debugger claim event ordering`、`fix: retain debugger session records until safe reclamation`、`fix: allow pending macOS debugger launches to settle during shutdown`）に分けてコミット・push した。CI の完了は待っていない。
- **R3-1（案 W）**: 回収の証明は変わらず、記録のない世代は今までどおり回収の妨げになる。期限はホスト・所有者とも 1 回だけ決まり、延び続けない。残りが 3 s 未満のときに所有者がホストの最悪の場合より先に打ち切り得るが、結果は安全側の回収未確認（I-1。8.1 の「期限」）。エディタの Stop の直後の `go` は、案 W で悪化していない（8.1 の「残る隙間」）。
- **R3-2・R3-3・Claimed の競合**: 確認事項に問題なし。R3-3 の変異 M1・M1b はレビューでも再現し、T3-1・T3-2 が `files.lock is free` で失敗することを確かめた。
- **任意の改善**: I-1（残りが 3 s 未満・期限を過ぎた起動中の世代での所有者の待ち）、I-2（起動フックが作成の前にも `SHARED.ending` を確かめる）、I-3（起動中の Stop が起動の失敗として表示される）、I-4（DBG2-1 より前の開発用ビルドとの併用で `live/` の記録が残ること）。
- **レビューで直したもの**: `reclaim::launch_time_left` のコメント（時計を戻した場合の記述）、この文書の 8.1（期限の起点・時計・約 73 s の構成・フックの確認の後の小さな隙間）・10.3・11・12 章・状態の記述、[DBG1_SPEC.md](DBG1_SPEC.md) の同じ記述。製品の動作とテストは変えていない。
- **DBG2-2 の必須事項**: 5.7 の「DBG2-1 の独立レビューの後に決まった必須事項」。

## 17. DBG2-2 の実装の記録（2026-12-17）

基準は `f7aff68`（DBG2-1 のコミットの後）。macOS（Darwin 25.6.0、Apple Silicon）だけで作業しました。**未コミット**で、独立レビューを待っています（実装の時点の記録。その後、R1 の K-1 を直し、限定の再レビュー R2 で承認されてコミットした。18・19 章）。CI（Run 50001232999。`f7aff68`）は開始の時点で 1 回だけ見ました。そのときは実行中で、完了は待っていません。

### 17.1 Service の境界と使い方

新しい Service のモジュールやトレイトは作らず、`owner.rs` の `SessionHandle` を境界にしました。

| 種類 | API | 中身 |
| --- | --- | --- |
| Command | `debugger::start(request, wake) -> io::Result<SessionHandle>` | スレッドを作って返すだけで、ビルドや I/O を待たない。失敗するのはスレッドを作れないときだけ |
| Command | `EndHandle::end()`・`force()`（`SessionHandle::end_handle()` で複製し、別のスレッドに渡せる） | 取消の旗を立ててから、コマンドを送る。準備中は取消、公開の後は終了の依頼か強制 |
| Query | `snapshot()`・`request()`・`output(generation, stream, offset, max)` | 短いロックで複製する。`output` は既存 |
| Event | `next_event(timeout)`、`wake` | 順序付きの待ち行列。`wake` は問い合わせのきっかけで、件数ではない |

CLI（`commands/debugger.rs`）は次のように使います。

```rust
let session = debugger::start(request, None)?;   // すぐ戻る
let watch = InterruptWatch::start(&session)?;             // Ctrl+C を EndHandle に渡す（準備中も効く）
let completion = follow(&session, &mut console, &watch); // Completed まで Event を表示し、Published で watch に知らせる
if let EndReason::NotPrepared(error) = completion.reason {
    report_reclaim(&completion.reclaim, &mut console); // 消せなかったファイルだけを表示する
    return Err(error.into());                          // 今と同じ表示と終了コード
}
```

> **今は違う（DBG4 の後）**: TUI では `DebugHub` がハンドルを持ち、`wake` を使わずに `poll` ごとに Event を読みます。次の段落は DBG2 の時点の計画です。

TUI（DBG4）は、`wake` で自分の Message を送り、UI スレッドで `next_event(Duration::ZERO)` を空になるまで読み、`snapshot()` を見ます。実行中のハンドルを UI スレッドで捨ててはいけません（`Drop` は強制してから `join` するので、待つことがある。5.7 の 5）。

**CLI の表示**: 既存の文と終了コードは変えていません（`check.py`・`vscode.py` の代表で確認。17.7）。ただし、準備中の 3 回目の Ctrl+C の動作が変わっていました（独立レビュー R1 の K-1）。18.1 で直し、準備中は何回目でも取消にとどめて、今までと同じ文と終了コード 1 で終わるようにしました。3 回目ですぐに終わる（終了コード 130）のは、CLI が `Published` を受け取った後だけです。加えた表示は次の 2 つです。

- `Preparing(Building)`: 「building the program for debugging」。ビルドの間に何をしているかを示します。
- `Reclaiming{awaits_launch: true}`: 「the debugger was still starting the program; waiting until it is done with that, so that nothing of the program is left running」。起動の途中の終了で待ちが長くなり得る理由で、認証ダイアログとは言いません。

次の文は、今までのメモと同じです。`Preparing(WaitingForEarlier)` の「waiting for an earlier debug session to end」、`Note` の文、`NotStarted{files: Some}` の「the files of the session could not be removed: …」。`Preparing(Checking)`・`Launching`・`Output`・`Reclaiming{awaits_launch: false}` では何も表示しません。

**必須事項（5.7）との対応**

| 必須事項 | 対応 | 節 |
| --- | --- | --- |
| 1 非ブロッキングの `start` | 済 | 17.2 |
| 2 Snapshot・Event と `revision` | 済 | 17.6 |
| 3 `Output` の統合 | 済 | 17.6 |
| 4 準備中の取消と `Completed` の統一 | 済 | 17.2、5.4 |
| 5 `go` の公開に失敗した世代の `Started` | 済 | 17.4 |
| 6 正当な Stop の後の `go` | 済（`session.rs` を変更） | 17.3 |
| 7 起動の途中の終了の待ちの理由 | 済（`Reclaiming{awaits_launch}`） | 17.1、17.5 |
| 8 `Claimed` の競合の決定的なテスト | 済（所有者の見回りを 1 回分に切り出し、`collect_attachment` に間に差し込む口を加えただけ） | 17.7 |

### 17.2 非同期処理・所有権・取消

- `start` は `spawn(request, wake, Limits::default(), 準備)` を呼び、スレッド `debugger-session` を作って返します。このスレッドは、最初に見張り（`Departure`）を作り、`Preparing(Checking)` を送って準備（`prepare_at`。DBG2-1 の `start_with` の中身）を行います。成功すれば `Published` を送り、同じスレッドで所有者（`Owner::run`）になります。失敗すれば `Completed(NotPrepared(error), reclaim)` を送って終わります。
- 準備は `Preparation`（取消の旗と Event の送り口）だけを受け取ります。準備の中で長く待つ場所（GDB の確認、store lock、以前のセッションの終わり、ビルド、公開の直前）は、DBG2-1 と同じく取消の旗を見ます。
- **公開の境目**: 要求の公開は `prepare_session` の最後の手順で、`requests/` への名前を置き換えない改名（1 回のシステムコール）です。改名が失敗すれば何も公開されていないので、セッションを消して `NotStarted` にします（`unpublished`。macOS は `remove_session`、Windows は `remove_unused`）。改名が成功した後に失敗する手順はありません。
- **Windows の `windows::State::new`**（記録の読み取り、許可の台帳、Job の監視の開始）: DBG2-1 では、公開の後に所有者を起動するときに行っていました。失敗すると、公開した要求に所有者がいなくなるところでした。DBG2-2 で公開の前に移しました（この Mac ではコンパイルしていない）。
- **取消の取りこぼし**: `EndHandle` は、旗を立ててからコマンドを送ります。公開の直前の確認より前の取消は、旗で準備を止めます（`NotPrepared(Cancelled)`、`NotStarted`）。その後の取消は、所有者がコマンドとして読み、通常の終了（`Requested`）にします。`an_end_on_either_side_of_the_publication_is_not_lost` が両側を確かめます。
- **公開の後の失敗**は所有者の回収の判定にし、`NotStarted` にはしません。
- **古い `EndHandle`**: コマンドの送り先と旗はセッションごとに作るので、終わったセッションのハンドルは次のセッションに届きません（`an_old_end_handle_never_reaches_the_next_session`）。
- **1 セッションの排他**: 準備の中の `begin`（store lock の下）が、今までどおり排他を決めます。同時の `start` のうち 1 つだけが公開し、ほかは `NotPrepared(Busy)` になります（`starts_at_the_same_time_through_the_handle_make_one_session`）。
- **ロック**: 共有の状態のロックの中では、畳み込みと待ち行列の操作だけを行います。I/O、プロセスの待ち、`join`、`wake` の呼び出しはしません。
- **`Drop`**: 今までどおり、`force()` してからセッションのスレッドを `join` します。準備中は取消が効くので、ビルドの取消を待って戻ります。非ブロッキングは保証しません。

### 17.3 正当な Stop の後の `go`（必須事項 6）と I-3

**正当な Stop** は、現在のアダプタ（`Stage::Attached` のアダプタで、`start` が通知の `start` と同じもの）についての、拡張機能の `disconnecting` の通知です。拡張機能が `disconnecting` を書くのは、`restart: true` のない `disconnect`・`terminate` のときです。Restart は `restartRequested` で、`disconnecting` にはなりません。`restart: true` の後と、アダプタの失敗の後に届く要求も Stop として通知しません。Restart で始まった GDB のアダプタへの、Restart の言葉のない最初の `disconnect` は、拡張機能が最大 1 s 保留し（F-4）、Restart か Stop かが分かってから書きます（`receiver.js` の `hold`・`explain`）。この契約は変えていません。

所有者は、Stop を次の **2 段階**で扱います。

1. **読んだ時点（実行の許可を止める）**: 所有者は、1 回の見回りで読んだ通知（遅れて読んだものを含む）の中の `disconnecting` ごとに、`Input::StopNoticed{start}` を `Session` へ渡します。渡すのは、同じ見回りの起動フックの記録（`launched`・`guard`・ストリームの接続）より**前**です（`Owner::collect`）。
   - `Session::stopped` は、現在のアダプタについての通知なら、一度だけ `is_stopped` を立てます。作成済みで許可を待つ世代（`Created`）には `Deny` を書きます（`go` に `proceed: false`。メッセージは「the debug session is being stopped in the editor」）。前のアダプタの終わりを待つ世代（`Held`）には拒否を書き、どちらにも `is_denied` を付けます。
   - 以後、`proceed` は何もしません。`launched` の後も拒否し、新しい要求も拒否します（`refuse_stopped`。セッションは終えない）。
   - ストリームの接続とガードの期限は数えません（`tick`）。終わりは、`disconnect_by` の 10 s で決まります。
   - これで、同じ見回りの中で通知と最後の記録（ガードなど）を読んだ場合も、`go` を出しません（`a_stop_read_with_the_last_record_of_a_launch_lets_nothing_run`）。
2. **順番どおりの処理（終わり方を決める）**: 通知そのものは、今までどおり、その原因（起動フックの失敗、アダプタの終わり）の後に処理します。`disconnected` は、実行中でない世代がある間の Stop を `withheld` として覚えます。その後に届いた起動フックの失敗（ホストがパイプを閉じた後の「the debug adapter is ending」など）は、Stop の結果として無視します。アダプタが順当に終われば、`Finished`（「the debug session ended in the editor」、終了コード 0）にします（I-3。`stopped_on_its_way`）。

**区別すること**

| 場合 | 結果 |
| --- | --- |
| Stop の前に書かれた起動フックの失敗 | 失敗のまま（`LaunchFailed`）。VS Code は `launch` の応答の後にしか `disconnect` しないので、本物の失敗は通知より先に書かれ、先に処理される |
| エディタが開始に失敗した（`StartFailed`）、アダプタの異常終了（シグナル、0 以外の終了コード、監視できない）、ホストの消失、所有者のロックの喪失、ガードの消失（`Unguarded`）、プログラムの消失 | 失敗のまま。Stop で隠さない（`a_failure_is_not_taken_for_a_stop`） |
| 要求が 1 つもないうちの Stop | 失敗のまま。要求の前に失敗したアダプタと区別できない |
| 実行を許可した（`Active`）後の Stop | 今までどおり（`Stopped` を表示して `Finished`）。許可の後のフックの失敗は失敗のまま（`a_run_that_was_allowed_before_the_stop_stays_allowed`） |
| Restart（`restartRequested`） | Stop ではない。次の世代を許可する |
| Restart の直後の Stop（lldb-dap） | 次の世代の要求を拒否し、Restart の待ちを解いて `Finished`（`a_restart_is_no_stop_but_a_stop_after_a_restart_takes_the_next_run`） |
| 置き換えられたアダプタや、まだ見えないアダプタについての Stop | 現在のアダプタを止めない（`the_stop_of_another_adapter_does_not_stop_the_current_one`） |
| 前のアダプタの終わりを待つ世代のアダプタの Stop（GDB） | その世代をすぐに拒否し、前のアダプタの終わりが確かめられても何も動かさない（`a_held_run_of_a_stopped_adapter_is_refused_at_once`） |
| 次のアダプタが見える前の Stop（GDB） | その Stop を次のアダプタのために保ち、要求を拒否して何も動かさない（既存のテストを I-3 の契約に合わせて改めた） |

> **注記（2026-12-18、DBG3-B の独立レビュー R1）**: 表の 1 行目の「VS Code は `launch` の応答の後にしか `disconnect` しない」は、実際の VS Code 1.142.0 では成り立ちませんでした。DBG3-B の S-R の試行で、Stop を押すとすぐに `disconnect` が送られ、`launch` の応答はその後でした（3 回とも。[DBG3_DESIGN.md](DBG3_DESIGN.md) 12.6 の F-2）。今後の検証では、この推定を前提にしません。Stop の通知の後に書かれた本物の起動の失敗は、上の 2 段階目のとおり Stop の結果として扱われ得ます（「ended in the editor」と 0。プログラムは動かない側の違い）。DBG3-C の S-R で確かめます（[DBG3_B_REVIEW_R1.md](DBG3_B_REVIEW_R1.md) 7 章）。

**保証しないこと**: 利用者が Stop を押した時点と、所有者がそれを認識する時点は違います。間には、拡張機能の保留（上の F-4 の場合だけ。最大 1 s）、通知の書き込み、所有者の見回り（20 ms）があります。その間に公開した `go` は取り消せません。その場合は、今までどおり lldb-dap が `disconnect` でプログラムを終わらせ、ホストとガードが回収します [推定。実際の VS Code での検証は DBG3 の正式配布の前]。

`session.rs` の変更はこの対応だけです。加えたのは Stop の入力、アダプタの `is_stopped`・`withheld`、世代の `is_denied`、`deny`・`stopped`・`refuse_stopped`・`stopped_on_its_way` です。条件を変えたのは `proceed`・`launched`・`withdraw`・`settled`・`verdict`・`outcome`・`tick` です。`end` の拒否は共通の `deny` を使うように整理しました。違いは、Stop で既に拒否した世代に二度書かないことだけです（`go` と拒否の公開は名前を置き換えないので、二度目は失敗になる）。

### 17.4 `ready`・`go` と `Launching`・`Started`

- `Launching{n}` は、`Action::Prepare` が `ready` を公開できた後にだけ送ります。公開できなければ送りません。今までどおり、拒否して終わります（`a_permission_to_start_that_cannot_be_published_is_no_launch`）。
- `Started{n}` は、`Action::Proceed` が `go` を公開できた後にだけ送ります。`Owner::permit` は公開の失敗を `unpermitted` に覚え、`notify` はその世代の `Started`・`Exited`・`ExitUnknown`・`Stopped` を送りません。セッションは失敗の入力で終わりに向かい、その世代はフックの `go` の待ちが時間切れになって、`failed` で終わります。Snapshot に `Running` は現れません（`a_permission_to_run_that_cannot_be_published_starts_nothing`）。`session.rs` の中では、その世代は `Active` のままです。ただしセッションは終わりに入っているので、外に出る Event と矛盾し続けることはありません。
- `Started{n}` は許可の公開だけを示します。フックが `go` を読み、lldb-dap が続行したことは示しません。

### 17.5 I-1・I-2・I-3（I-4 は対応しない）

- **I-1**: `Owner::late_host_limit` は、起動中の世代があれば、`LATE_HOST_LIMIT.max(残り.max(LAUNCH_GRACE) + AFTER_LAUNCH)` だけホストを待ちます（`late_launch_limit`）。残りが 3 s 未満でも、ホストが `LAUNCH_GRACE` まで待ってから結果を書くまでを待ちます。
  - 残りは 1 回だけ数え、延ばしません。
  - 起動中の世代がなければ今までどおり 5 s で、通常の終了は変わりません。
  - `reclaim::launch_left` は、起動中の世代の有無も返すようにしました（`None` は起動中の世代がないこと）。
  - テストは `the_owner_waits_for_a_late_launch_as_long_as_its_host` です（期限の 1 s を過ぎた起動中の世代で、5 s を超えて待ち、完全回収になる）。
- **I-2**: 起動フックは、作成のロックの中で、作成の前にも `SHARED.ending` を確かめます。終了が求められていれば作成せず、`failed`（`launched: false`）を書きます。ホストと所有者は、既存の判定で、これを「何も作られていない」と読みます。作成の後の確認と、終了用のスレッドがロックを待つ仕組みはそのままです。`check.py` に `an_end_before_the_creation_creates_nothing` を加えました。
- **I-3**: 17.3。`check.py` の `the_editor_ends_the_adapter_during_a_slow_creation` は、終了コード 0 と「ended in the editor」も確かめるようにしました。
- **I-4**: 対応していません（指示どおり）。

### 17.6 Snapshot・Event・`wake`・出力の契約

- 共有の状態 `Shared { Mutex<Published>, Condvar }` が、Snapshot と待ち行列を持ちます。
  - `add`: `Completed` の後なら何もしません。`Output{n}` は、同じ世代の受け取られていない `Output` があれば入れません。それ以外は畳み込んで末尾に加え、`Condvar` で知らせます。
  - `take`: 先頭を取り、`Output{n}` なら旗を下ろします。
- 所有者は、`Started{n}` の後、見回りの終わりごと（20 ms）と `Expired{n}` の直前に、`OutputBuffer::progress()`（保持量・破棄数・状態）を前回と比べ、変わっていれば `Output{n}` を送ります。`Expired{n}` の後は見ません。UI が読まなくても所有者は待たず、待ち行列の `Output` は世代ごとに 1 つまでです。
- `wake` は `debugger-wake` スレッドから呼びます。セッションのスレッドは、容量 1 の口に `try_send` するだけです。`wake` の panic は `catch_unwind` で受け止め、そのスレッドは終わります（以後は呼ばない）。
- **設計上の制限**: 戻らない `wake` は、そのスレッドをプロセスの終わりまで残します（`join` しない）。持つのは `wake` と口だけで、セッションの終了・回収・次の開始は妨げません。テストは、外から放せる `wake` と panic する `wake` で、スレッドが残らないことまで確かめます（`a_wake_that_blocks_or_panics_holds_up_nothing`）。
- 6.7 の Q1〜Q5 はそのままです。Q2 は 5.7 の 3 のとおり `Output` を数えません。

### 17.7 テストと検証

**加えたテストと改めたテスト**（テストの数: `session.rs` 56 → 63、`owner_tests.rs` 44 → 60、`types.rs` 2 → 5、`output.rs` 3 → 4）

| 場所 | テスト | 確かめること |
| --- | --- | --- |
| `types.rs` | `the_state_follows_each_event`、`an_end_never_goes_back_to_an_earlier_phase`、`errors_keep_what_they_say_and_compare` | 5.6 の表、終わりの段階が戻らないこと、`DebuggerError` の比較と表示 |
| `output.rs` | `progress_changes_with_every_byte_count_and_state` | 合図の比較に使う値 |
| `session.rs` | `no_program_runs_once_a_stop_is_read_at_whatever_step_it_waits`、`the_notice_of_a_stop_alone_also_denies_the_run`、`a_run_that_was_allowed_before_the_stop_stays_allowed`、`a_restart_is_no_stop_but_a_stop_after_a_restart_takes_the_next_run`、`the_stop_of_another_adapter_does_not_stop_the_current_one`、`a_held_run_of_a_stopped_adapter_is_refused_at_once`、`a_failure_is_not_taken_for_a_stop`。I-3 の契約に合わせて 3 件を改めた（`a_session_whose_program_never_ran_is_a_failure_with_a_reason`、`a_stop_before_the_next_adapter_is_seen_is_kept_for_it`、`a_stop_and_an_exit_before_the_adapter_is_seen_never_show_a_normal_end`） | 17.3 |
| `owner_tests.rs` | `start_returns_at_once_and_an_end_cancels_the_preparation`（`end`・`force`・`Drop`）、`an_end_on_either_side_of_the_publication_is_not_lost`、`a_failed_preparation_removes_what_it_made_or_says_what_is_left`、`a_request_that_cannot_be_resolved_is_not_prepared`、`starts_at_the_same_time_through_the_handle_make_one_session`、`an_old_end_handle_never_reaches_the_next_session` | 17.2 |
| 同 | `a_permission_to_start_that_cannot_be_published_is_no_launch`、`a_permission_to_run_that_cannot_be_published_starts_nothing` | 17.4 |
| 同 | `a_panic_completes_the_session_once`、`output_hints_are_merged_and_none_is_missed`、`the_last_output_is_told_before_the_run_expires`、`a_wake_that_blocks_or_panics_holds_up_nothing` | 17.6。どの Event の後も `snapshot().revision` が受け取った数以上で、`Completed` の後は Event 列の畳み込みと等しく、その後は何も来ないこと（`follow_to_the_end`） |
| 同 | `a_claim_that_comes_with_the_host_is_never_lost` | 8.4 の競合を決定的に確かめる（受付と登録を、2 つの読み取りの間に書く場合と前に書く場合）。所有者を見回り 1 回ずつ動かせるように `Owner::look` を切り出し、`collect_attachment` に間に差し込む口を加えた。所有者の構築は変えていない |
| 同 | `a_stop_read_with_the_last_record_of_a_launch_lets_nothing_run`、`a_stop_in_the_editor_while_the_program_is_created_is_no_failure` | 17.3（所有者を通して） |
| 同 | `the_owner_waits_for_a_late_launch_as_long_as_its_host` | I-1 |
| 同 | 既存の Restart のテスト | 新しい Event を含む全体の順序と `revision == 12` |
| `owner_windows_tests.rs`・`owner_windows_gdb_tests.rs` | 新しい入口への追従（`Output` を読み飛ばす、`Preparing`・`Launching` の順序、`published` で公開か準備の失敗を待つ） | **この Mac ではコンパイルしていない** |

**変異テスト**（限定。変えた後に関係するテストを実行し、元に戻した）

| 変異 | 失敗したテスト |
| --- | --- |
| 所有者が Stop の通知を先に渡さない | `a_stop_read_with_the_last_record_of_a_launch_lets_nothing_run` |
| `Session` が `StopNoticed` を無視する | 同上、`no_program_runs_once_a_stop_is_read_at_whatever_step_it_waits`、`a_held_run_of_a_stopped_adapter_is_refused_at_once` |
| `proceed` が Stop と拒否を見ない | `no_program_runs_once_a_stop_is_read_at_whatever_step_it_waits`、`the_notice_of_a_stop_alone_also_denies_the_run` |
| I-3 の終わり方を戻す | 4 件（`a_stop_in_the_editor_while_the_program_is_created_is_no_failure` ほか） |
| `unpermitted` の除外をなくす | `a_permission_to_run_that_cannot_be_published_starts_nothing` |
| I-1 を戻す | `the_owner_waits_for_a_late_launch_as_long_as_its_host` |
| 受付を登録より先に読む | `a_claim_that_comes_with_the_host_is_never_lost` |
| `Output` をまとめない | `output_hints_are_merged_and_none_is_missed` |
| `Expired` の直前の出力の確認をなくす | `the_last_output_is_told_before_the_run_expires` ほか |
| 見張り（`Departure`）をなくす | `a_panic_completes_the_session_once`。初めは生き残ったので、ハンドルを通さずに状態を見る `wake` で、終わりの合図が届くことを確かめるように改めた |
| `end` が取消の旗を立てない | `start_returns_at_once_and_an_end_cancels_the_preparation` |
| I-2 を戻す（起動フック） | `check.py` の `an_end_before_the_creation_creates_nothing`（「the program was created」） |

**検証（macOS）**: すべて成功しました。

- `cargo fmt --all -- --check`
- `cargo check --locked --all-features`
- `cargo clippy --locked --all-targets --all-features`（デバッガに警告なし。ほかの既存の警告は対象外）
- `cargo test --locked --all-features --no-fail-fast`（本体 2665 件が成功し、18 件は無視。ほかの統合テストもすべて成功）
- `cargo build --locked --all-features`
- `node --test`（`extensions/vscode`。44 件が成功し、Windows だけの 6 件は省略）
- `git diff --check`

デバッガのテストは続けて 6 回実行し、すべて成功しました。

**実機（macOS）**: 次の 32 件がすべて成功しました。

- `check.py` の 24 件: `primary_source`、Restart の 2 件、`interrupt_while_stopped`、`stop_in_the_editor`、`a_second_interrupt_does_not_wait`、`termination_of_atc_by_signal`、`the_adapter_host_is_killed`、`a_session_waits_for_the_end_of_the_one_before`、`compile_errors`、`a_cancelled_build`、`a_second_session`、`reasons_of_the_host_and_the_editor_are_shown`、`an_adapter_that_ends_before_it_starts_anything`、`a_source_that_is_saved_after_the_build`、`a_forced_end_at_every_step_of_a_launch`、R3-1 の模擬 4 件、`an_end_before_the_creation_creates_nothing`、`a_busy_state_directory`、`atc_hangs_while_the_program_starts`、`an_interrupt_during_a_restart`
- `vscode.py` の 8 件: `debug_in_the_window`、`restart_in_the_window`、`stop_in_the_window`、`interrupt_ends_the_session_in_the_window`、`failures_while_the_window_starts_the_program`、`refusals_reach_the_terminal`、`a_source_that_is_saved_before_the_window_answers`、`an_adapter_that_the_window_cannot_start`

実行の前後で、デバッガに関係するプロセス、ゾンビ、検証用の場所、利用者の状態ディレクトリのセッションと `live/` の記録は、どれも 0 のままでした。ゾンビを残す 6 件は実行していません。

### 17.8 文書

この章のほか、0・5〜12 章を実装に合わせて改めました。次の文書も更新しました。

- [INVARIANTS.md](../INVARIANTS.md) 12 章（Service の境界、Stop の後の実行、保証しない範囲）
- [ARCHITECTURE.md](../ARCHITECTURE.md)（構成と処理の流れ）
- [DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md)
- [内部文書の索引](../README.md)

利用者向けの文書は、隠しコマンドなので変えていません。

### 17.9 NOT RUN と残る問題

| 項目 | 状態 |
| --- | --- |
| Windows のコンパイルとテスト（`owner_windows.rs`・`owner_windows_tests.rs`・`owner_windows_gdb_tests.rs`、共通の部分の Windows 向けの構成） | **NOT RUN**。この Mac に Windows のターゲットを入れていない。コードを読んで追従しただけで、次の CI で確かめる |
| Windows 実機 | NOT RUN |
| CI | 開始の時点の Run 50001232999（`f7aff68`）を 1 回見ただけで、実行中だった。待っていない。実装の時点では未コミットで、CI はなかった（コミットの後の CI も待っていない。19 章） |
| ゾンビを残す 6 件、実際の認証ダイアログ、OS の再起動 | NOT RUN（範囲外） |
| 実際の VS Code での、Stop の直後の `go`（Stop を押してから所有者が認識するまでの間） | 未検証。R3-1 の実際の認証ダイアログでの検証と同じく、DBG3 の正式配布の前に行う |
| 戻らない `wake` | 通知用のスレッドがプロセスの終わりまで残る（設計上の制限。17.6） |
| `Drop` | 非ブロッキングではない。TUI は実行中のハンドルを UI スレッドで捨てない（DBG4） |
| 通知を読む前に公開した `go` | 取り消せない（17.3） |
| R3-4、O-1〜O-3、O-M1、C-8、Windows の T3-4、I-4 | 範囲外のまま。`REMOVES_AFTER_RESTART = false` も変えていない |

## 18. DBG2-2 の独立レビュー R1（2026-12-17）

記録は [DBG2_2_REVIEW_R1.md](DBG2_2_REVIEW_R1.md) です。macOS 実機だけで行いました。

- **判定**: 製品の必須の修正が 1 件（K-1）。指示に従い、修正・コミット・push はせずに止めた。K-1 以外の範囲（非同期化・所有権・取消、Snapshot・Event・`Output`・`wake`、準備の失敗と回収、`ready`・`go`・`Started`、Stop・Restart・異常終了、I-1〜I-3、`Claimed`）に問題は見つからなかった。
- **K-1（必須）**: 準備中に割り込みが 3 回になると、CLI が準備の取消を待たずに終了コード 130 で終わる。`f7aff68` は準備を呼び出し側のスレッドで行い、監視を公開の後に作っていたので、準備中は何回でも取消を待ち、「cancelled before the debugger started」と終了コード 1 で終わっていた。実測で、ビルド中に 3 回をまとめて送るとコンパイラが取り消されずに動き続け、セッションのディレクトリが残った（デバッグ対象は動かず、次の開始が既存の契約で消す）。最小の修正案は、`commands/debugger.rs` の `InterruptWatch` が、`follow` が `Published` を受け取るまでは 3 回目以降も取消（`force`）にとどめること。17.1 と [DBG1_SPEC.md](DBG1_SPEC.md) 12 章の Ctrl+C の記述も、修正にあわせて直す。
- **任意の改善**: J-1（Stop が原因の起動フックの失敗を、Stop の通知と同じ見回りで読むと `LaunchFailed` と表示される。安全側で直さない）、J-2（`an_end_on_either_side_of_the_publication_is_not_lost` が変異で止まり続ける）、J-3（I-1 の所有者を通したテストは `LAUNCH_GRACE` の下限を区別しない）。
- **検証**: 全体の検証、代表の変異テスト 18 件（17 件を検出。生き残った 1 件が J-3）、`check.py` 12 件・`vscode.py` 3 件、K-1 の実測。Windows のコンパイル・テストは NOT RUN。
- **レビューで直したもの**: 文書だけ（この章、冒頭の状態、0 章、17.1 の注記、ロードマップ、索引）。製品のコードとテストは変えていない。

### 18.1 K-1・J-2 の対応（2026-12-17）

利用者が K-1 の修正（R1 の修正案）と J-2 の対応を承認しました。J-1 は対応しません。J-3 は後続の改善候補のままです。変えたのは [commands/debugger.rs](../../../src/commands/debugger.rs)（CLI）、[owner_tests.rs](../../../src/debugger/owner_tests.rs)（テスト）、[check.py](../../../tools/debugger-check/check.py) だけです。Service の公開境界とほかの製品コードは変えていません。

**K-1 の修正**

- `InterruptWatch` に「要求を公開した」旗を持たせ、`follow` が `Event::Published` を受け取ったとき（「waiting for VS Code」を表示する前）に立てます。
- 監視の判断を、I/O のない関数 `react(seen, count, published)` に切り出しました。
  - 旗が立つまでは、1 回目が `end`、2 回目からは数が変わるたびに `force` です。準備中はどちらも取消で、終わりません。
  - 旗が立った後は、数が 3 以上ならすぐに `exit(130)` します。旗が立つ前に 3 以上になっていた場合も、旗が立った後の最初の見回り（30 ms ごと）で終わります。
  - 1 回目・2 回目の動作、数え方（`SIGTERM`・`SIGHUP` は 2）、Windows のコンソールを閉じたとき（数は 2 まで、`done` まで最大 4 s 待つ）は変えていません。
- 準備中の割り込みは `NotPrepared(Cancelled)` になり、今までどおり「cancelled before the debugger started」と終了コード 1 で終わります。セッションを削除できなければ、今までどおり先に「the files of the session could not be removed: …」を表示します。資源を必ず消せるという保証は加えていません（R3-4 は対応しない）。
- **DBG2-2 より前との違いで残るもの**: CLI のメインスレッドが端末への書き込みで止まっていて `Published` を受け取れない間は、公開の後でも 3 回目で終わりません（1 回目・2 回目は効き、セッションは終わる）。DBG2-2 より前は監視がメインスレッドに依存しなかったので、この場合も 3 回目で終わりました [コード]。端末が書き込みを止める場合（フロー制御で止めた端末など）に限られます。指示どおり `follow` で旗を立てる方式にしたので、この違いは残します。

**テスト**

- 単体: `commands::debugger` の `interrupts_leave_at_once_only_after_the_request_is_published`。準備中は何回来ても終わらないこと、`SIGTERM` が先の場合、公開の後の 1・2・3 回目、公開の後にまとめて来た 3 回、公開が見える前に 3 回に達した場合（要求の公開と `Published` の受け取りの境目）、Windows のコンソールを確かめます。
- `check.py`（macOS）に 3 件を加えました。
  - `interrupts_while_it_builds_wait_for_the_cancellation`: ビルド中の割り込みを 4 通り試します（Ctrl+C と `SIGTERM`、`SIGTERM` と Ctrl+C、Ctrl+C 3 回と `SIGHUP`、Ctrl+C でビルドが取り消された後のセッションの削除中に `SIGTERM`）。種類の違う信号は統合されないので、届く順番によらず 3 以上になります。確認は store lock を持ってセッションの削除を待たせて行い、1 s 後も atc が動いていること、コンパイラが終わったことを見ます。lock を放すと、取消の文と終了コード 1 で終わり、何も残らないことも確かめます。
  - `a_cancellation_that_cannot_remove_the_session_says_so`: lock を放さない場合です。約 5 s 後に、消せなかったファイルの文・取消の文・終了コード 1 で終わり、次の開始が残りを消します。
  - `a_third_interrupt_leaves_at_once_once_the_request_is_published`: 公開の後（ブレークポイントで止まっていて、エディタは Stop に従わない）に Ctrl+C と `SIGTERM` を送ります。2 s 未満に終了コード 130 で終わり、ホストとガードがすべてを終わらせ（ゾンビ 0）、次の開始が残ったファイルを消して正常に終わります。
- 要求の公開と `Published` の受け取りの境目は、外から信号の時刻を合わせられないので、単体テストで確かめました。
- ビルド中の 1 回目は既存の `a_cancelled_build`、公開の後の 1 回目・2 回目は既存の `interrupt_while_stopped`・`a_second_interrupt_does_not_wait`・`termination_of_atc_by_signal` が確かめます。

**旧動作に戻した確認**: `react` を R1 の時点の動作（3 以上でいつでもすぐに終わる）に戻すと、次の結果になりました。

- 単体テストが失敗した。
- `check.py` の 2 件が失敗した。`interrupts_while_it_builds_wait_for_the_cancellation` は、コンパイラが取り消されずに時間切れになった。`a_cancellation_that_cannot_remove_the_session_says_so` は終了コード 130 になった。
- 削除中の 3 回目の場合だけを使い捨てのスクリプトで試し、終了コード 130 で失敗することを確かめた。
- 公開の後の確認は、動作が変わらないので成功した。

元に戻した後に `shasum` で確かめました。

**J-2**: `an_end_on_either_side_of_the_publication_is_not_lost` の準備のクロージャは、テストの合図を `recv_timeout(WAIT)`（20 s）で待ちます。テストが先に失敗しても、ハンドルの `Drop` の `join` が終わります。通常の動作と、確かめる内容は変わりません。`end` が取消の旗を立てない変異では、止まり続けずに 20 s で失敗しました。

**検証（macOS）**

- `cargo fmt --all -- --check`、`cargo check --locked --all-features`（既存の警告 1 件。変更していないファイル）、`cargo clippy --locked --all-targets --all-features`（変更したファイルに警告なし）、`git diff --check`
- `commands::debugger` 5 件、`debugger_cli` 5 件、所有者のテスト 60 件
- `check.py` の追加 3 件と `a_cancelled_build`・`a_second_interrupt_does_not_wait`・`termination_of_atc_by_signal`・`atc_is_killed_while_it_builds`・`interrupt_while_stopped`

全体のテスト、実機の全体、変異テストの全面的な再実行は、指示どおり行っていません。前後で、デバッガに関係するプロセスとゾンビは 0 でした。

**NOT RUN**: Windows のコンパイル・テスト（次の CI。`react` と単体テストは OS に依存しない。Windows の `close` の単体テストは変えていない）、Windows 実機、ゾンビを残す 6 件、Developer mode の変更、OS の再起動。DBG3 の正式配布の前の必須の検証（R3-1 の実際の認証ダイアログ、実際の VS Code での Stop の直後の `go`）は残ります。`REMOVES_AFTER_RESTART = false` は変えていません。

## 19. DBG2-2 の限定の再レビュー R2（2026-12-17）

記録は [DBG2_2_REVIEW_R2.md](DBG2_2_REVIEW_R2.md) です。R1 を担当したエージェントが K-1・J-2 も実装したので、別のエージェントが新しい会話で、コード・テスト・実行の結果から確かめました。範囲は K-1・J-2 とその影響だけで、R1 で確かめた Service・Snapshot・Event・Stop・Restart・回収の処理は再レビューしていません。macOS 実機だけで行いました。

- **判定**: K-1・J-2 は適切に直っている。新しい必須の修正はなく、R1 の判定を引き継いで **DBG2-2 全体を承認した**。利用者の承認に従い、1 つのコミットにして push した。Stop・実行の許可の修正は、`owner.rs` の Service の変更と同じ関数にまたがるので、別のコミットにはしなかった。
- **K-1**: 準備中（CLI が `Published` を受け取る前）は、何回目の割り込みでも取消にとどめ、ビルドの取消とセッションの削除を待って、今までどおりの文と終了コード 1 で終わる。消せなかったファイルの文も残る。公開の後は、1 回目が `end`、2 回目が `force`、3 回目以降が `exit(130)` で、`f7aff68` と同じ判定と副作用の順番である。公開の前に 3 回に達していた場合も、受け取った後の最初の見回りで終わる。`SIGTERM`・`SIGHUP` の数え方と、Windows のコンソールを閉じたときの扱いは変わっていない。`check.py` の 3 件は、種類の違う信号を組み合わせているので、信号の統合や届く順番に頼らない。コンパイラの取消（atc にしか信号を送らないので、コンパイラが消えるのは runner が取り消したときだけ）と、`store.lock` を持たせた後片付けの待ちを、実際に確かめている。公開の後の即時の終了では、ホストとガードがすべてのプロセスを終わらせ（ゾンビ 0）、次の開始が残りのファイルを消す。
- **J-2**: 変更は待ちを `recv_timeout(WAIT)` にしただけで、期待値は同じ。`end` が取消の旗を立てない変異では 20.26 s で失敗し、止まり続けない。テストが先に失敗した場合も、`Drop` の `join` が 20 s ほどで終わる。
- **Service の本体**: R1 の作業場所に残っていた控えと照合し、`owner.rs`・`session.rs`・`types.rs` が R1 の時点から変わっていないことを確かめた。`owner_tests.rs` の違いは J-2 だけ。
- **新しい任意の改善**: J-4（公開の後に数が 3 を飛ばして 4 以上になる場合の単体テストがない。`count == 3` にする変異が生き残る。コードは正しい）。
- **受け入れた制限**: 端末への書き込みが止まり、CLI が `Published` を受け取れない間は、公開の後でも 3 回目ですぐには終わらない（18.1）。追加の開発はしない。
- **検証**: `fmt`・`check`・`clippy`・`git diff --check`、`commands::debugger` 5 件、`debugger_cli` 5 件、J-2 の対象テスト 5 回、`check.py` の K-1 の 3 件（2 回）がすべて成功した。代表の変異 6 件のうち 5 件を検出し、生き残った 1 件が J-4。
- **NOT RUN**: Windows のコンパイル・テスト（後続の CI）、Windows 実機と T3-4、ゾンビを残す 6 件、全体のテスト。DBG3 の正式配布の前の必須事項（R3-1 の実際の認証ダイアログ、実際の VS Code での Stop の直後の `go`）は残る。Developer mode の変更・OS の再起動・ツールの更新はしていない。`REMOVES_AFTER_RESTART = false` は変えていない。
- **次の段階**: DBG2-3（記録と独立レビュー）の正式な完了処理、DBG3、merge、リリースには進んでいない。

## 20. DBG2 の正式な完了と今後の開発方針（2026-12-17）

利用者が、DBG2-2 の限定の再レビュー R2 を承認しました。J-4 は任意の改善として記録し、今回は実装しません。この章は DBG2-3（記録と完了の処理）の記録です。製品のコードとテストは変えていません。

### 20.1 CI

| 項目 | 内容 |
| --- | --- |
| 対象 | `bfc0edc23de6a1fe0fbd254ced9c96714c3057bf`（DBG2-2 のコミット。親は DBG2-1 の最後のコミット `f7aff68`） |
| 実行 | [Run 50072409729](https://github.com/toppoun/atc-rs/actions/runs/50072409729)（CI、push、1 回目の試行）。2026-12-17 14:11〜14:26 UTC |
| 結果 | **完了・成功**。3 つのジョブがすべて成功した |
| Validate release metadata | 成功。タグの検証はタグがないので省略された（ライセンスの一覧の検証は成功） |
| Windows x86_64 | 成功。`cargo fmt --check`、`cargo check`、`cargo clippy --all-targets`、`cargo test --all-features --no-fail-fast`、拡張機能の `node --test`、release の `cargo build`、バイナリの形式の確認。Package・Upload はタグがないので省略 |
| macOS Apple Silicon | 成功。手順は Windows と同じ |

確認は公開の GitHub API で 1 回だけ行い、待ってはいません。`f7aff68` までの DBG2-1 のコミットごとの CI は見ていませんが、`bfc0edc` はそれらの変更を含みます。

**CI で確かめられたこと**: DBG2-1・DBG2-2 で「この Mac では NOT RUN。次の CI」としていた、Windows 向けのコンパイル・clippy・通常のテスト（`owner_windows_tests.rs` などの共通の部分の Windows 向けの構成）が、Windows の CI で成功しました。macOS の全体のテストも CI で成功しました。

**CI で確かめられないこと**: `#[ignore]` のテストは実行されません。たとえば `owner_windows_gdb_tests.rs` の GDB を使うテストは、MSYS2 の g++・GDB と作った `atc.exe` が要ります。`check.py`・`vscode.py` も CI では実行されません。Windows 実機での確認（DBG2 の変更、T3-4）は NOT RUN のままです。

### 20.2 DBG2 の完了条件

ロードマップの DBG2 の完了条件は、「実際のアダプタなしで状態遷移・失効・回収をテストできる。アダプタありの統合テストは環境依存として分ける」です。現在のコードで確かめた結果、満たしています。

- **状態遷移・失効**: [session.rs](../../../src/debugger/session.rs) は I/O のない状態遷移で、単体テストで確かめる。
- **所有者と回収**: [owner_tests.rs](../../../src/debugger/owner_tests.rs) は、台本どおりに動くエディタ・ホスト・起動フックの代役を使う。実際のファイル・ロック・FIFO を使い、エディタとデバッガは使わない。Windows は `owner_windows_tests.rs`。
- **アダプタありの確認**: 環境に依存するものとして分けている。
  - macOS の [check.py](../../../tools/debugger-check/check.py)・`vscode.py`（実際の lldb-dap と VS Code。`cargo test` に含まれない）
  - Windows の GDB のテスト（`#[ignore]`）
- **実行の結果**: 上の 3 つのうち `cargo test` に含まれるものは、両 OS の CI で成功した（20.1）。

11 章の各段階の完了条件は、次のとおり満たしています。

| 段階 | 状態 |
| --- | --- |
| DBG2-1 | 済。15・16 章。両 OS の CI は `bfc0edc` で成功した。R3-1 の実際の認証ダイアログでの検証は残る（20.6） |
| DBG2-2 | 済。17〜19 章。10.1 のテスト、CLI の表示と終了コード（K-1 の修正の後は R2 で確認）、macOS の全体の検証（17.7。K-1・J-2 の後は限定の検証と、CI の macOS の全体のテスト）、両 OS の CI が成功した |
| DBG2-3 | 済。ARCHITECTURE・INVARIANTS・ロードマップの更新（17.8）、検証の記録（15・17〜19 章）、独立レビュー（[DBG2_1_REVIEW_R1.md](DBG2_1_REVIEW_R1.md)、[DBG2_2_REVIEW_R1.md](DBG2_2_REVIEW_R1.md)、[DBG2_2_REVIEW_R2.md](DBG2_2_REVIEW_R2.md)）、指摘への対応（K-1・J-2）、この完了の記録 |

**2026-12-17 に、DBG2-1・DBG2-2・DBG2-3 と DBG2 全体の正式な完了を記録しました。**

### 20.3 残る任意の改善と制限

| 種類 | 項目 |
| --- | --- |
| 任意の改善 | I-4・J-1 は対応しない。J-3・J-4 は後続の改善の候補。どれも製品の安全性に関係しない |
| 既知の設計上の制限 | 戻らない `wake` のスレッドが残る。実行中のハンドルの `Drop` は待つ。通知を読む前に公開した `go` は取り消せない。端末への書き込みが止まっている間は、公開の後の 3 回目の Ctrl+C ですぐには終わらない（19 章） |

### 20.4 今後の開発方針（利用者の判断）

利用者の判断で、インタラクティブデバッガの master への統合と、一般の利用者向けの正式な配布を延期しました。理由は次のとおりです。

- 今は、利用者自身が競技プログラミングで使いたい機能を完成させることを優先する。
- 開発者自身によるコードの理解と、日常の利用での検証がまだ十分ではない。
- 正式に配布した後に問題が起きるリスクを避けたい。
- デバッガを含めた、大規模なアーキテクチャの改修を予定している。

今後は次のように進めます。

- master は、現行の安定版として維持する。
- `feat/interactive-debugger` で機能の開発を続ける。DBG3〜DBG6 も、このブランチの中で進める。
- 完成の後は、利用者自身が日常的に使い、問題を確かめる。
- 大規模なアーキテクチャの改修で、コードの理解・責務の分離・Backend と Frontend の分離を進める。改修でも、承認された安全性の契約は保つ（[DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) の「将来のアーキテクチャ改善の方針」と同じ）。
- 正式な統合と配布は、アーキテクチャの改修の後に改めて判断する。

### 20.5 DBG3 の範囲の変更

DBG3 の目的は、VS Code との連携と、利用者自身の Windows・macOS で簡単に導入・更新できる状態にすることです。一般の利用者向けの配布、Marketplace への公開、自動のインストールなどの正式な配布の対応は延期します。具体的な導入の方法は、DBG3 の設計のときに決めます。12 章の DBG3 の「拡張機能の配布」も、この範囲に読み替えます。

### 20.6 安全性と検証（緩めない）

正式な配布の延期は、安全性の契約や検証を緩める理由にしません。次は引き続き必須です。

- R3-1 の、実際の認証ダイアログでの検証
- 実際の VS Code での、Stop の直後の `go` の検証
- 両 OS での、プロセスの回収とファイルの保護
- DBG6 の総合検証

R3-1 と Stop の直後の `go` の検証は、これまで「DBG3 の正式配布の前」の必須事項としていました。正式な配布を延期した後も、**DBG3 での個人利用の開始の前**の必須事項として残します。この章より前の記録と、ほかの文書の「DBG3 の正式配布の前」は、過去の記録として書き換えず、このように読みます。

Developer mode の変更と OS の再起動には、別に承認が要ります。そのほかの NOT RUN、既知の制限、範囲外の事項も変えません。

- NOT RUN: Windows 実機、T3-4、ゾンビを残す 6 件、Developer mode を切った実機の確認、OS の再起動を伴う確認
- 範囲外のまま: R3-4、O-1〜O-3、O-M1、C-8
- 変えないもの: `REMOVES_AFTER_RESTART = false`

DBG3 の実装、master への merge、タグの作成、リリースには進んでいません。
