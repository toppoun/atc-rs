# DBG2-2: 独立レビュー R1

開発者向け。2026-12-17 の DBG2-2（Debugger Service の境界と、DBG2-1 の独立レビューの後に決まった必須事項）の独立レビューの記録です。基準は `feat/interactive-debugger` の `f7aff68d47cac4c67194083c596bf021977d45bc` で、実装担当の変更（21 ファイル）は未コミットの状態で受け取りました。実装の記録は [DBG2_DESIGN.md](DBG2_DESIGN.md) 17 章です。macOS 実機（Darwin 25.6.0、Apple Silicon）だけで行いました。

**その後の状態（2026-12-17）**: この記録は R1 の時点の指摘です。利用者の承認を受けて、K-1 と J-2 を直しました（[DBG2_DESIGN.md](DBG2_DESIGN.md) 18.1）。J-1 は対応しません。J-3 は後続の改善候補です。同日の限定の再レビュー R2 で、K-1・J-2 の対応が確かめられ、新しい必須の修正なしに DBG2-2 全体が承認され、コミットしました（[DBG2_2_REVIEW_R2.md](DBG2_2_REVIEW_R2.md)）。

## 1. 結論

| 項目 | 判定 |
| --- | --- |
| 総合評価 | **製品の必須の修正が 1 件ある（K-1: 準備中の 3 回目の Ctrl+C）。** 指示に従い、ここで止めた。コミット・push はしていない（13 章） |
| 非同期化・所有権・取消 | 問題なし（3 章） |
| Snapshot・Event | 問題なし（4 章） |
| Output・`wake` | 問題なし（5 章） |
| 準備の失敗と回収 | 問題なし。DBG2-1 の `live/`・`files.lock`・`build.lock` の契約は保たれている（6 章） |
| `ready`・`go`・`Started` | 問題なし（7 章） |
| 正当な Stop と Restart | 問題なし。同じ見回りで読んだ Stop の結果の失敗の扱い（J-1）は安全側で、直さなくてよい（8 章） |
| I-1〜I-3、`Claimed` | 問題なし。`Claimed` のテストは、DBG2-1 より前の読み取り順序で失敗する（9 章） |
| CLI の互換性 | K-1 のほかは保たれている（10 章） |
| 任意の改善 | J-1〜J-3（11.2）。製品の安全性には関係しない |
| レビューで直したもの | 製品のコードとテストは変えていない。文書だけ（11.3） |
| NOT RUN | 14 章 |

指摘の番号は、DBG2-1 の I-1〜I-4、WF の O-1〜O-3 と区別するため、必須を K-、任意を J- としました。

## 2. 範囲と方法

範囲は今回の変更とその影響です。DBG1・DBG2-1 の確認済みの基盤は、今回の変更から使われる部分だけを見ました。

- 読んだもの: 差分の全体（21 ファイル）。照合のために、[owner.rs](../../../src/debugger/owner.rs) の `start`・`spawn`・`prepare_at`・`prepare_session`・`unpublished`・`begin`・`remove_session`・`SessionHandle`・`EndHandle`・`Shared`・`Publisher`・`Departure`・`waker`・`Owner::run`・`look`・`collect`・`collect_attachment`・`collect_launch`・`perform`・`permit`・`notify`・`look_at_output`・`late_host_limit`・`finish`、[session.rs](../../../src/debugger/session.rs) の `handle`・`proceed`・`stopped`・`deny`・`disconnected`・`withdraw`・`settled`・`notice`・`verdict`・`refuse_stopped`・`launched`・`ended`・`outcome`・`end`・`expire`・`tick`、[types.rs](../../../src/debugger/types.rs) の `SessionSnapshot::apply`・`Phase::stage`、[output.rs](../../../src/debugger/output.rs) の `progress`、macOS の [fifo.rs](../../../src/debugger/platform/macos/fifo.rs) の `Sink` の `Drop`、[lock.rs](../../../src/debugger/platform/macos/lock.rs) の `FileLock::wait`、[host.rs](../../../src/debugger/platform/macos/host.rs) の `AFTER_LAUNCH` と起動の待ち、[guard.rs](../../../src/debugger/platform/macos/guard.rs) の `unguarded`、[lldb_launch.py](../../../src/debugger/adapter/lldb_launch.py) の `end_with_host`・`start`、[store.rs](../../../src/debugger/store.rs) の `publish` と `safe_file::rename_noclobber_at`、[runner.rs](../../../src/runner.rs) のプロセスグループと取消、[owner_windows.rs](../../../src/debugger/owner_windows.rs) の `State::new`・`remove_unused`・`finish`、Windows の `Ledger`・`Grants`、[commands/debugger.rs](../../../src/commands/debugger.rs) の `start`・`follow`・`report`・`report_reclaim`・`interrupts`・`InterruptWatch`、[main.rs](../../../src/main.rs) のエラーの表示、`f7aff68` の `start`・`start_with`・CLI の `start`。
- 実行したもの: 12 章。過去の大規模な測定と、変異テストの全面的な再実行は行っていません。

## 3. 非同期処理・所有権・取消

- **`start` は待たない。** `spawn` は通知用のスレッド（`wake` があるときだけ）とセッションのスレッドを作って返すだけです。ビルド・I/O は `debugger-session` スレッドで行います（`start_returns_at_once_and_an_end_cancels_the_preparation` で 1 s 未満）。
- **1 本のスレッドが準備から回収まで。** セッションのスレッドが `prepare` の後にそのまま `Owner::new(..).run()` になり、`finish` で `Completed` を送ります。
- **準備中の `end`・`force`。** `EndHandle` は旗（`AtomicBool`）を立ててからコマンドを送ります。準備の各待ち（`FileLock::wait` は毎回最初に旗を見る、以前のセッションの待ちは 100 ms ごとに `lock_store` を通る、ビルドは runner の取消、公開の直前の確認）が旗を見ます。公開の直前の確認の後に届いた取消は、コマンドとして残り、所有者の最初の `look` の `try_recv` が読んで `Requested` にします。境目で取りこぼしはありません（`an_end_on_either_side_of_the_publication_is_not_lost`）。
- **公開の境目。** 公開は `store.requests.publish` の名前を置き換えない改名で、その後に失敗し得る手順はありません（`rename_noclobber_at` は改名の 1 回のシステムコールで終わる）。`Prepared` を返した後、`Published` の送信と `Owner::new` は失敗しません。公開の後の失敗は所有者の回収の判定になり、`NotStarted` にはなりません。
- **Windows の `State::new`。** 記録（`session.json`）の読み取りと `Ledger::start`（完了ポートと読み手のスレッド）と `Grants::new`（メモリの上だけ）なので、公開の前に移しても依存する手順はありません。準備が失敗したときは `State` を捨ててから `remove_unused` が自分で記録を読み直して回収の記録を書きます。公開した要求に所有者がいなくなる隙間はなくなりました。妥当です（Windows ではコンパイルしていない）。
- **公開の後の panic。** 巻き戻しで `Owner` が捨てられ、所有者のロックと `files.lock` が外れます。ホストは所有者のロックの解放で終わり、セッションのディレクトリと `live/` の記録は残り、次の開始の `sweep` が既存の判定（所有者のいないセッション）で扱います。atc を強制終了したときと同じ契約です。`Departure` が加える `Completed` は失敗・回収未確認（`directory: None`、CLI は一般的な注意を表示）で、回収したとは言いません。
- **同時の `start`。** 排他は今までどおり store lock の下の `begin`（`sweep` の `Owned`）が決めます（`starts_at_the_same_time_through_the_handle_make_one_session`）。
- **古い `EndHandle`。** 送り先と旗はセッションごとに作ります。終わったセッションの受け手は捨てられているので、送信は失敗して無視されます（`an_old_end_handle_never_reaches_the_next_session`）。
- **ロック。** `Shared` のロックの中では、畳み込み・待ち行列の操作・複製だけを行います。`wake`・I/O・`join` はロックの外です。`Condvar` の待ちはロックを放します。
- **`Drop`。** `force()` の後に `join` します（非ブロッキングではない。指示どおり）。

## 4. Snapshot・Event

- **同じ順序。** `Shared::add` は、1 つのロックの中で `snapshot.apply` と `events.push_back` を行います。待ち行列に入らない Event（まとめた `Output`、`Completed` の後）は畳み込みません。
- **`revision`。** `apply` は `Output` 以外で 1 増やすので、k 番目に配送される `Output` 以外の Event と、`revision` を k にした Event は同じです。`follow_to_the_end` が、どの Event の後も `snapshot().revision` が受け取った数以上で、`Completed` の後は Event 列の畳み込みと等しいことを確かめています。
- **受け取った後の Snapshot。** `take` は待ち行列から取るだけで、Snapshot は追加の時点で更新済みです。Snapshot を取っても Event は減りません。
- **後戻りしない。** `Phase::stage` で `Ending{false}` < `Ending{true}` < `Reclaiming` < `Completed` の順にしか進みません（`an_end_never_goes_back_to_an_earlier_phase`）。`run` は終わりの段階でも更新します。
- **`Completed` はちょうど 1 回で最後。** `completed` の旗をロックの中で立て、その後の `add` は何もしません。
- **panic の見張りとハンドル。** `Departure` は `_departure` としてクロージャの最初に作るので、最後に捨てられます。通常の終わりでは `Completed` が先に入っているので、見張りとハンドル（`is_finished` を見て `abandon`）の追加は失敗し、重複しません。見張りが動かなかった場合だけハンドルが加えます。どちらが先でも、ロックの中の旗で 1 回になります。panic のときの `Completed` は失敗・回収未確認です。
- **`Mutex` の poison。** `apply` は panic しない作りで、ロックは `into_inner` で使い続けます。

## 5. Output・`wake`

### 5.1 Output

- **まとめ。** 待ち行列に同じ世代の `Output` があれば入れません。`take` が取ったときに旗を下ろします。
- **最後の更新を失わない。** 所有者は進み具合（保持量・破棄数・状態）を前回と比べて変われば送ります。待ち行列にあってまとめられた場合は、UI がその `Output` を取った後に読むので、その後の内容も読めます。UI が取った後に増えた分は、旗が下りているので新しい `Output` になります。
- **`Expired` の前の最後の出力。** `Session::expire` は `Action::Expire` を `Notify(Expired)` より先に出します。macOS の `Action::Expire` は `Sink` を捨て、読み手を `join` して、終わりの状態（`Ended` か `Cancelled`）にします。その後の `notify(Expired)` が `look_at_output` で最後の変化を伝えてから `Expired` を送ります（`the_last_output_is_told_before_the_run_expires`）。`Expired` の後は読み手がなく、終わったバッファは追記を受け付けないので、同じ世代の出力は変わりません。Windows は読み手を最大 1 s で切り離して以後を捨てる既存の動作（コードを読んだだけ）。
- **上限。** 保持量と保持する世代の数（2）は変えていません。待ち行列の `Output` は世代ごとに 1 つまでで、ほかの Event は Restart の回数に比例するだけです。所有者は UI を待ちません。
- `Started` の直後の最初の比較は既定値（状態なし）とするので、出力がなくても 1 回 `Output` が来ることがあります。合図の契約（「変わったかもしれない」）の範囲で、問題ではありません。

### 5.2 `wake`

- 所有者は `try_send` だけで、`wake` を呼びません。容量 1 の口が埋まっていればまとめます。`wake` の実行中に入った合図は口に残るので、戻った後にもう一度呼ばれます。
- `wake` の panic は `catch_unwind` で受け止め、通知用のスレッドは終わります。以後の `try_send` は切断で失敗し、無視されます。
- 通知用のスレッドが持つのは受け取り側と `wake` だけです。送り側はセッションのスレッドの中（`Publisher` とその複製、`Departure`）にしかないので、通常の終わりでは、今の `wake` が戻った後にスレッドが終わります。`join` はしません。戻らない `wake` のスレッドが残ることは、設計上の制限のままです（`a_wake_that_blocks_or_panics_holds_up_nothing`）。

## 6. 準備の失敗と回収

- **`NotStarted` の使い分け。** `Unprepared::nothing`（セッションを作る前）と `unpublished`（作った後、公開の前）だけが `NotStarted` を作ります。公開の後は所有者の `finish` の判定（`Reclaimed`・`ReclaimedWithWarning`・`Unconfirmed`）だけです。
- **起動していないことと回収の区別。** `NotStarted` は要求を公開していないことだけを表します。拡張機能は `requests/` の要求がなければ受け付けず、ホストは受付と所有者のロックがなければ何も始めません。コンパイラの子孫が終わったことは保証しません（R3-4 は未解決のまま）。
- **削除の失敗。** `remove_session`・`remove_unused` の失敗は `files: Some(理由)` になり、CLI は今までと同じ文を出します。store lock を他のプロセスが持つ場合を実機で確かめました（12.3 の E4。「the files of the session could not be removed: the debugger is busy …」）。残ったセッションは次の開始が消しました。
- **停止を確かめられない場合。** 公開の後は今までどおりの判定で、`Unconfirmed` のままです。panic のときも `Unconfirmed` です。
- **DBG2-1 の契約。** `live/<ID>.json` の作成（`create`）と削除（`discard` の最初）、`files.lock` の保持（`Locks` は `Prepared` から `Owner` に移り、`finish` の `remove_session` まで）、`build.lock`（macOS はコンパイラに引き継ぐ）は、非同期化で順番も持ち主も変わっていません。セッションのスレッドが持つようになっただけです。`atc_is_killed_while_it_builds` が成功しました。

## 7. `ready`・`go`・`Started`

- `Launching{n}` は `perform(Action::Prepare)` の `prepare` が `ready` を公開できたときだけ送ります。失敗すれば拒否を書いて `PreparationFailed` にします（`a_permission_to_start_that_cannot_be_published_is_no_launch`）。
- `Started{n}` は `permit` の失敗を `unpermitted` に覚え、`notify` がその世代の `Started`・`Exited`・`Stopped` を捨てます。同じ `handle` の中で `Proceed` の後に続く `Notify(Started)` も捨てられます。失敗の入力は先頭に戻され、次に `Session::end(Failed)` になり、`Stopping` と終了に進みます。Snapshot に `Running` と `run` は現れません（`a_permission_to_run_that_cannot_be_published_starts_nothing`）。
- `session.rs` の中ではその世代は `Active` のままですが、セッションは終わりに入っているので、外の Event と矛盾したまま続くことはありません。`Expired{n}` は送られ、後続の Event は失われません。
- 公開した `go` を取り消せないことは変わっていません（保証しない）。

## 8. 正当な Stop と Restart

### 8.1 実行の許可を止める

- `Owner::collect` は、その見回りで読んだ通知（ホストの終わりの後に読んだ `late` を含む）の `disconnecting` ごとに `Input::StopNoticed` を、受付・登録（`collect_attachment`）の後、`collect_settling`・`collect_launch` の前に入れます。登録と同じ見回りで読んだ Stop も、新しいアダプタに効きます。世代の要求は通知の後に読むので、同じ見回りの要求は拒否されます。
- `Session::stopped` は、現在のアダプタ（`Stage::Attached` で `start` が同じ、`is_replaced` でない）のときだけ `is_stopped` を立て、`Created` に `Deny`、`Held` に拒否を書きます。`Prepared` は、`launched` で作成が終わったときに `deny` します。以後、`proceed` は `is_stopped`・`is_denied` を見て何もせず、要求は `Verdict::Stopped` で拒否されます。`tick` は `disconnect_by` と `restart_by` を見た後で戻るので、接続とガードの期限を失敗として数えず、終わりは `disconnect_by`（10 s）で決まります。`is_stopped` を立てる見回りでは、同じ通知の順番どおりの処理が `disconnect_by` も決めます（通知は必ず同じ `inputs` に入る）。
- 作成待ち・接続待ち・ガード待ち・アダプタの交代待ちの各段階で `go` を出さないことは、`no_program_runs_once_a_stop_is_read_at_whatever_step_it_waits`・`a_held_run_of_a_stopped_adapter_is_refused_at_once` と、所有者を通した `a_stop_read_with_the_last_record_of_a_launch_lets_nothing_run` が確かめています。
- **現在と異なるアダプタ・次のアダプタの登録前の通知。** `StopNoticed` は無視され、順番どおりの通知が今までどおり `keep`（次のアダプタのために保つ）か無視になります。保った Stop は、登録（`adapter_started`）の時点で `disconnected` から `stopped` を呼ぶので、その後の記録より先に効きます。ある見回りで `StopNoticed` が無視され、同じ見回りの処理の途中で別のアダプタが現在になる経路も調べました。`collect_launch` が読む世代は収集の時点の現在のアダプタのものなので、その見回りで新しいアダプタの世代に `go` を出すことはありません。
- **Stop と Restart の重なり。** Restart（`restartRequested`）は Stop ではありません。lldb-dap の Restart の直後の Stop は次の要求を拒否し、Restart の待ちを解きます（`a_restart_is_no_stop_but_a_stop_after_a_restart_takes_the_next_run`）。GDB（NewAdapter）の置き換えられたアダプタの Stop は、現在のアダプタを止めません（`the_stop_of_another_adapter_does_not_stop_the_current_one`）。F-4 の保留（拡張機能の 1 s）は変わっていません。
- **Windows の NewAdapter。** 状態遷移は OS に依存しない `session.rs` にあり、`Driver::between` のテスト（上の 2 件と、I-3 に合わせて改めた `a_stop_before_the_next_adapter_is_seen_is_kept_for_it`・`a_stop_and_an_exit_before_the_adapter_is_seen_never_show_a_normal_end`）はこの Mac でも実行されています。Windows の所有者は `collect` を共有し、`collect_launch` の前に `StopNoticed` が入る順番は同じです。

### 8.2 終わり方（I-3）

- `withheld` は順番どおりの `disconnected`（作成中・許可待ちの世代があるとき）と `refuse_stopped` だけが立てます。`stopped_on_its_way` は `is_disconnected` も要るので、順番どおりの通知より前に処理した起動フックの失敗は失敗のままです。`outcome` は、記録された失敗、アダプタの異常終了（シグナル・0 以外の終了コード・監視できない）、ホストの消失、ロックの喪失を `stopped_on_its_way` より先に返します。ガードの消失（`Unguarded`）と `ProgramLost` は `end` で理由を決めるので、Stop で隠れません（`a_failure_is_not_taken_for_a_stop`、`a_session_whose_program_never_ran_is_a_failure_with_a_reason`）。
- 実行を許可した後の Stop は今までどおりで、許可の後の失敗は失敗のままです（`a_run_that_was_allowed_before_the_stop_stays_allowed`）。
- 安全のための許可の拒否と、正常な終わりとしての扱いは別の条件で決まっています。前者は `StopNoticed`（読んだ時点）、後者は順番どおりの `disconnected` と、その後の失敗の除外です。
- **J-1（任意）**: Stop が原因の起動フックの失敗（「the debug adapter is ending」など）が、Stop の通知と同じ見回りで読まれると、順番どおりの通知より先に処理されて `LaunchFailed` になります。失敗の記録は通知の後にしか書かれませんが、間が 1 回の見回り（20 ms 程度）に収まるときだけ起きます。結果は DBG2-1 までと同じ失敗の表示で、異常終了を Stop として隠す側には倒れないので、直さなくてよいと判断しました。

## 9. I-1〜I-3 と `Claimed`

- **I-1**: `late_launch_limit` は `LATE_HOST_LIMIT.max(残り.max(LAUNCH_GRACE) + AFTER_LAUNCH)` で、ホストの待ち（`max(開始 + LAUNCH_GRACE, 今 + 残り)` と、その後の `AFTER_LAUNCH` の内訳）を覆います。所有者がこれを計算するのは所有者のロックを放した後なので、ホストが待ちを決めるのと同時かその後です。`AFTER_LAUNCH` の 1 s の余裕もあります。残りは `finish` で 1 回だけ数え、延ばしません。起動中の世代がなければ 5 s のままです。DBG2-1 の式（残りが 0 なら 5 s）に戻す変異は `the_owner_waits_for_a_late_launch_as_long_as_its_host` が検出しました。
- **I-2**: 起動フックは `SHARED.creating` の中で、作成の前に `SHARED.ending` を確かめ、立っていれば作成せずに `failed`（`launched: false`、`pid` なし）を書きます。作成は呼ばれていないので、「作られていない」は事実です。終了用のスレッドは `ending` を立ててからロックを待つので、作成の前の確認と作成の後の確認のどちらかが必ず見ます。回収未確認や誤った完全回収にはなりません（`an_end_before_the_creation_creates_nothing` が成功）。
- **I-3**: 8.2。`the_editor_ends_the_adapter_during_a_slow_creation` が終了コード 0 と「ended in the editor」で成功しました。
- **`Claimed`**: 受付を登録より先に読む順番（DBG2-1 より前の実装）に戻す変異で、`a_claim_that_comes_with_the_host_is_never_lost` が失敗することを確かめました（受付が見つからず、先頭が `AdapterStarted` になる）。`Owner::look` の切り出しと `collect_attachment` の `between` は、所有者の構築を変えていません。
- I-4 は対象外のままです。

## 10. CLI の互換性

- 既存の文（環境の警告、「waiting for an earlier debug session to end」、「the files of the session could not be removed: …」、準備の失敗の `error: …`）と、準備の失敗・取消の終了コード（1）は変わっていません。`NotPrepared` は `AppError::Debugger` に戻され、`main` が今までどおり `error: {error}` と表示します。消せなかったファイルの文は、今までどおりエラーより先に出ます。世代ごとの出力と CR LF の扱い（`Shown`）は変わっていません。
- 承認済みの追加は 2 つです（「building the program for debugging」と `Reclaiming{awaits_launch: true}` の文）。後者は認証ダイアログに触れていません。
- `DebuggerError::Io` の `source()` がなくなりましたが、`main` は `source` をたどらないので、表示は変わりません。
- Windows のコンソールを閉じたときの待ちは、準備の取消の後に `interrupts::done()` が呼ばれるようになったので短くなり得ます。結果は同じで、互換性の問題ではありません。
- **準備中の 3 回目の Ctrl+C は変わっています。これが K-1 です（11.1）。**

## 11. 指摘

### 11.1 製品の必須の修正

#### K-1: 準備中の 3 回目の割り込みで、準備の取消を待たずに終わる

**根拠**

- `f7aff68` の CLI は `debugger::start(&request, &|| interrupts::count() > 0, …)` で、準備（確認・以前のセッションの待ち・ビルド・公開）を呼び出し側のスレッドで行っていました。割り込みのハンドラは数えるだけで、`InterruptWatch` は `start` が戻った後（公開の後）に作られていました。そのため、準備の間は何回の割り込みでも準備を取り消し、その終わり（コンパイラのプロセスグループの `SIGKILL`、セッションの削除）を待って、「error: cancelled before the debugger started」と終了コード 1 で終わっていました。
- DBG2-2 の CLI は `debugger::start(request, None)` の直後に `InterruptWatch` を作ります（[commands/debugger.rs](../../../src/commands/debugger.rs) の `start`）。準備中でも、数が 3 以上になると `std::process::exit(130)` します（`InterruptWatch::start` の `_ => std::process::exit(130)`）。macOS では `SIGTERM`・`SIGHUP` が 2 と数えられるので、Ctrl+C の後の `SIGTERM` 1 回でも 3 になります。
- 実装の記録（[DBG2_DESIGN.md](DBG2_DESIGN.md) 17.1）は「既存の文と終了コードは変えていません」としていて、この変更を記録していません。[DBG1_SPEC.md](DBG1_SPEC.md) 12 章の Ctrl+C の記述も準備中の 3 回目に触れていません。

**影響**（12.3 の実測）

| 場合 | `f7aff68` の動作（コードから） | DBG2-2 の動作（実測） |
| --- | --- | --- |
| ビルド中に 3 回をまとめて（監視の 20 ms の間に 3 になる） | コンパイラを取り消し、セッションを消して、取消の文と終了コード 1 | すぐに終了コード 130。文はない。**コンパイラは取り消されずに動き続け**、`build.lock` を持ったセッションのディレクトリが残る。次の開始は「an earlier debug session was kept (its build still runs)」と表示する（3 回中 3 回） |
| 取消の後片付け（store lock の待ち、最大 5 s）の間に 3 回目 | 待ってから、消せなかったファイルの文と取消の文、終了コード 1 | すぐに終了コード 130。文はなく、セッションのディレクトリが残る |
| ビルド中に 0.1 s おきに 3 回 | 同上 | 取消が 3 回目より先に終わり、今までと同じ（取消の文、終了コード 1） |

デバッグ対象が動くことはなく、残ったものは既存の契約（atc が強制終了されたときの `build.lock` と所有者のいないセッション）で次の開始が扱います。実測でも、コンパイラの終了の後に次の開始が残りを消し、何も残りませんでした。安全性の契約は破れていませんが、利用者に見える動作（文・終了コード・コンパイラの取消・後片付け）が変わり、Windows・macOS ともに承認されていない仕様の変更です（Windows はコンパイラを runner の Job が atc とともに終わらせるが、文・終了コード・後片付けは同じく変わる [コード]）。

**最小の修正案**（`commands/debugger.rs` だけ。Service と製品のほかの部分は変えない）

- `InterruptWatch` に「要求が公開された」旗（`Arc<AtomicBool>`）を持たせ、`follow` が `Event::Published` を受け取ったときに立てる。
- 監視の動作を次のようにする。数が 3 以上でも、旗が立つまでは `end.force()`（取消。旗とコマンドは既に立っている）にとどめ、終わらない。旗が立った後は、数が 3 以上なら今までどおり `exit(130)`。

```rust
let count = interrupts::count();
// While the session is prepared, every interrupt cancels it, and its end is waited for, as when
// the preparation ran on this thread (DBG2_2_REVIEW_R1.md K-1).
if count >= 3 && published.load(Ordering::SeqCst) {
    // The session ends without this process, but nobody waits for it.
    std::process::exit(130);
}
if count != seen {
    match count {
        1 => end.end(),
        _ => end.force(),
    }
    seen = count;
}
```

- 公開から `follow` が `Published` を受け取るまでのごく短い間は 3 回目でも待ちますが、公開の後の取消は通常の終了なので、待つ時間は今までの上限の中です。旧実装でも、公開と監視の開始の間の割り込みは監視の開始まで待っていました。
- 公開の後の 1 回目・2 回目・3 回目、Windows のコンソールを閉じたとき（数は 2 まで）は変わりません。
- **確かめること**: 上の表の 3 つの場合で、取消の文と終了コード 1 になり、コンパイラが取り消され、何も残らないこと（`check.py` に、割り込みをまとめて 3 回送る確認を加えるのがよい）。公開の後の 3 回目がすぐに 130 で終わること（今は確認がない）。`a_cancelled_build`・`a_second_interrupt_does_not_wait`・`termination_of_atc_by_signal`・`atc_is_killed_while_it_builds`。あわせて 17.1 と DBG1_SPEC 12 章の Ctrl+C の記述を直す。

### 11.2 任意の改善

| 番号 | 内容 | 判断 |
| --- | --- | --- |
| J-1 | Stop が原因の起動フックの失敗が、Stop の通知と同じ見回りで読まれると `LaunchFailed` と表示される（8.2） | 安全側で、DBG2-1 までと同じ表示。直さなくてよい |
| J-2 | `an_end_on_either_side_of_the_publication_is_not_lost` は、`end` が取消の旗を立てなくなる変異で、失敗せずに止まり続ける。準備のクロージャが `at_session.recv()` で待ち、テストのスレッドは巻き戻しの中でハンドルの `Drop`（`join`）を待つため。変異は `start_returns_at_once_and_an_end_cancels_the_preparation` が検出する | テストの頑健さだけ。`recv_timeout` にするか、`follow_to_the_end` の前に `to_session` を手放すとよい |
| J-3 | I-1 の所有者を通したテストは、待ちが 6 s を超えることだけを見る。`LAUNCH_GRACE` の下限を外す変異（12.8 s になる）は、`late_launch_limit` の値の単体の確認だけが捉える（所有者が `late_launch_limit` を使わなくなる変異は生き残った） | 式は単体の確認で守られている。必要なら、残りが 0 のときに 13 s を超えて待つことを確かめる |

### 11.3 レビューで直したもの

製品のコードとテストは変えていません。文書だけです。

- この記録を加えた。
- [DBG2_DESIGN.md](DBG2_DESIGN.md): 冒頭の状態、0 章、17.1 に K-1 の注記、18 章（この記録の要約）。
- [DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) と [内部文書の索引](../README.md)。

[DBG1_SPEC.md](DBG1_SPEC.md) 12 章の Ctrl+C の記述は、K-1 の修正の内容に合わせて直すべきものなので、修正と一緒に直すことにして変えていません。

## 12. 検証

### 12.1 静的な確認とテスト

| 検証 | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功（既存の警告 1 件。`settings_store.rs`。変更したファイルではない） |
| `cargo clippy --locked --all-targets --all-features` | 成功。変更したファイルに警告なし（既存の 13 件はほかのファイル） |
| `git diff --check` | 成功 |
| `cargo test --locked --all-features debugger`（短い `TMPDIR`） | 本体 220 件が成功 |
| `cargo test --locked --all-features --test debugger_cli`、`commands::debugger` | 5 件・4 件が成功 |
| `cargo test --locked --all-features --no-fail-fast` | 成功（12.4） |

### 12.2 変異テスト（代表。変えた後に関係するテストを実行し、元に戻して `shasum` で確かめた）

| 変異 | 結果 |
| --- | --- |
| 受付を登録より先に読む（DBG2-1 より前の順序） | `a_claim_that_comes_with_the_host_is_never_lost` が失敗 |
| 所有者が `StopNoticed` を入れない | `a_stop_read_with_the_last_record_of_a_launch_lets_nothing_run` が失敗 |
| `StopNoticed` を起動の記録の後に入れる | 同上が失敗 |
| `proceed` が `is_stopped`・`is_denied` を見ない | `no_program_runs_once_a_stop_is_read_at_whatever_step_it_waits`・`the_notice_of_a_stop_alone_also_denies_the_run` が失敗 |
| `Session` が `StopNoticed` を無視する | `session.rs` の 2 件と所有者の 1 件が失敗 |
| どのアダプタの `StopNoticed` でも現在のアダプタを止める | `the_stop_of_another_adapter_does_not_stop_the_current_one` が失敗 |
| `outcome` が `start_failure` を見ない | `a_failure_is_not_taken_for_a_stop` が失敗 |
| 読んだ時点で `withheld`・`is_disconnected` を立てる（Stop の前の失敗を隠す） | `a_session_whose_program_never_ran_is_a_failure_with_a_reason` ほか 3 件が失敗 |
| `Output` をまとめない | `output_hints_are_merged_and_none_is_missed` が失敗 |
| `Expired` の直前の出力の確認をなくす | `the_last_output_is_told_before_the_run_expires` ほか 1 件が失敗 |
| `Departure` をなくす | `a_panic_completes_the_session_once` が失敗 |
| `Completed` の後の追加を許す | 同上ほか 11 件が失敗 |
| `unpermitted` の除外をなくす | `a_permission_to_run_that_cannot_be_published_starts_nothing` が失敗 |
| `end` が取消の旗を立てない | `start_returns_at_once_and_an_end_cancels_the_preparation` が失敗（`an_end_on_either_side_of_the_publication_is_not_lost` は止まり続けた。J-2） |
| `phase` が戻ることを許す | `an_end_never_goes_back_to_an_earlier_phase` が失敗 |
| `revision` が `Output` も数える | `the_state_follows_each_event`・Restart のテストが失敗 |
| I-1 を DBG2-1 の式に戻す | `the_owner_waits_for_a_late_launch_as_long_as_its_host` が失敗 |
| I-1 の `LAUNCH_GRACE` の下限を外す（所有者が `late_launch_limit` を使わない） | **生き残った**（J-3） |

### 12.3 実機（macOS）

- `check.py` の 12 件がすべて成功しました: `primary_source`、`restart_gives_the_same_input_to_the_same_binary`、`stop_in_the_editor`、`a_second_interrupt_does_not_wait`、`a_cancelled_build`、`compile_errors`、`a_second_session`、`a_session_waits_for_the_end_of_the_one_before`、`atc_is_killed_while_it_builds`、`an_end_during_a_slow_creation_waits_for_it`、`the_editor_ends_the_adapter_during_a_slow_creation`、`an_end_before_the_creation_creates_nothing`。
- `vscode.py` の 3 件がすべて成功しました: `debug_in_the_window`、`stop_in_the_window`、`interrupt_ends_the_session_in_the_window`。
- K-1 の確認（`check.py` の仕組みを使い、作業用の場所に置いた使い捨てのスクリプト。リポジトリには加えていない）:
  - E1: ビルド中に 1 回。取消の文と終了コード 1、コンパイラは終わり、何も残らない。
  - E2: ビルド中に 0.1 s おきに 3 回。E1 と同じ（取消が先に終わる）。
  - E3: ビルド中に 3 回をまとめて（3 回実行）。3 回とも終了コード 130、文なし、コンパイラは動き続け、セッションが残り、次の開始が「kept (its build still runs)」と表示。コンパイラを終わらせると、次の開始が残りを消した。
  - E4: 取消の後片付けの間（store lock を別のプロセスが持つ）に 3 回目。終了コード 130、文なし、セッションが残る。2 回目までなら約 4 s 待ってから、消せなかったファイルの文・取消の文・終了コード 1。どちらも次の開始が残りを消した。
- 実行の前後で、デバッガに関係するプロセスとゾンビは 0 のままでした。ゾンビを残す 6 件は実行していません。

### 12.4 全体のテスト

`cargo test --locked --all-features --no-fail-fast`（短い `TMPDIR`）を 1 回実行し、本体 2665 件が成功、18 件は無視、失敗 0 でした。統合テストもすべて成功しました。

## 13. 判定とコミット

K-1 は製品の必須の修正なので、指示（製品の必須の修正が見つかったら、根拠・影響・最小の修正案を報告して止まる）に従い、修正・コミット・push はしていません。K-1 の修正の後、その部分（CLI の割り込み）の限定の再レビューを経てコミットするのがよいと考えます。K-1 以外の範囲（Service・Stop・I-1〜I-3・`Claimed`）は、このレビューで問題を見つけていません。

## 14. NOT RUN と残る問題

| 項目 | 状態 |
| --- | --- |
| Windows のコンパイルとテスト | NOT RUN（この Mac に Windows のターゲットを入れていない）。`owner_windows_gdb_tests.rs` が使う `owner::tests_support` は `owner` の子孫から見えることなど、読んで確かめただけ。次の CI で確かめる |
| Windows 実機、Windows の T3-4 | NOT RUN |
| R3-1 の実際の認証ダイアログ、実際の VS Code での Stop の直後の `go` | NOT RUN。DBG3 の正式配布の前の必須事項のまま |
| ゾンビを残す 6 件、Developer mode を切った確認、OS の再起動を伴う確認 | NOT RUN（範囲外） |
| R3-4、O-1〜O-3、O-M1、C-8、I-4 | 範囲外のまま。`REMOVES_AFTER_RESTART = false` も変えていない |
| 戻らない `wake` のスレッド、`Drop` が待つこと、通知を読む前に公開した `go` | 既知の設計上の制限のまま |
