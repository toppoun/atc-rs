# Cross-Contest Watch R1〜R3 修正後の独立レビュー

2026-12-02。開発者向けの独立レビュー記録。対象は R3 完了時点の `943d7e6f2b0ed88c2caabf24abcf1c7694047d65`、比較元は P4C 完了時点の `b1ed8cdcde4788a5d7e05caec5f8c5dce2843411`。統合レビューの 11 件はすべて解決済みと判定した。新たな High・Medium は見つからなかった。新規の指摘は Low 2 件（テストの同期不足、テストの網羅不足）と Informational 1 件。R3 で一度失敗した `same_problem_arrival_during_cancellation_prevents_old_requeue` はテストの同期不足で、本番実装の競合ではない。Windows の全回帰と、Windows・macOS の CI は成功した。Linux は未検証。**リリース保留の原因は解消した。P4D へ進んでよい。** [統合レビュー](windows-cross-contest-performance-integrated-review.md) [R1](windows-cross-contest-performance-review-r1.md) [R2](windows-cross-contest-performance-review-r2.md) [R3](cross-contest-performance-review-r3.md)

## 1. レビュー対象と方法

| 項目 | 内容 |
| --- | --- |
| 対象コミット | `943d7e6`（R3、`origin/master`）。親は `cff58cd`（R2）、`e5f2de2`（R1）、`b1ed8cd`（P4C） |
| 開始時の状態 | ローカルの `master` は `cff58cd` で、`origin/master` より 1 コミット遅れていた。作業ツリーはクリーン。レビュー中にユーザーが pull し、`master` は `943d7e6` になった |
| 検証環境 | Windows 11 x86_64 MSVC、rustc 1.97.1。対象コミットを `target/final-review/` 配下の切り離した worktree に展開し、ビルド成果物と APPDATA・LOCALAPPDATA もそこに隔離した。ユーザーの作業ツリー、実 Workspace、Global Config、Cookie、Registry は使っていない |
| 方法 | R1〜R3 の差分を中心にコードを追跡し、修正報告と回帰テストを照合した。再キュー競合は、本番の関数を同期点で並べる調査用テストを Git 管理外のコピーで作り、順序を固定して再現した。本番コードは変更していない |

## 2. 元の 11 件の最終判定

| ID | 判定 | 根拠 | 残る範囲 |
| --- | --- | --- | --- |
| H1 検証ワーカー切断と交換 | 解決済み | `submit` が `Ended` を返す経路と `Taken::Ended` の経路は、どちらも `resolve_ended_verifier` を通る。旧ワーカーが送信済みの判定を先に適用し、残った `Verifying` のトークンを失敗として確定してから、新しいトークンを公開する。生成失敗も同じ判定経路を使う。`r1_verifier_replacement_resolves_old_tokens`、`r1_worker_replacement_applies_verdicts_sent_before_its_failure`、`r2_verifier_spawn_failure_does_not_consume_capacity` が成功 | 未確定のトークンを再依頼せず、失敗として確定する（R1 の設計判断）。該当する保存は警告付きで実行しない |
| H2 旧登録の保留通知と新世代 | 解決済み | `WatchInterests::pending` と `HeldNotification` にディレクトリ実体を持たせた。`set_interests` は実体が一致する保留だけを残し、`index_sources` は登録の実体と一致する保留だけを昇格する。Home の吸収（`absorb_early`）も実体を照合する。`r1_held_old_directory_callback_cannot_run_its_replacement` が成功 | 同じパスを再登録した後に OS が配送した旧ハンドル由来のコールバックは区別できない。実体 ID の再利用も寿命全体を識別しない。どちらも OS 側の既知の非保証 |
| H3 無効化 version と正式受付の同期境界 | 解決済み | inbox がトポロジー通知・Rescan・バックエンドエラーの受信時に `sample_version` を進める。正式受付（`try_admit`）は、ファイル I/O の後、`with_current_samples` の inbox ロック内で version の一致と未処理の `reconcile`・`rescan` がないことを確認する。そのうえで、ソース選択、`RunId`、`Run` 送信、受付記録をまとめて確定する。判定の適用（`apply_verdict`）も同じ version で確定する。遅延受付は所有・マニフェスト・Recovery を再確認し、`tests` 実体も照合する。r1_ の H3 回帰 5 件が成功 | `tests/<問題>/` 内のファイル編集はトポロジー通知にならない。ロック後の外部変更には、実行直前の問題単位の再検証で対応する |
| H4 Home の受付再開境界 | 解決済み | `attach` は接続検証を終えてから、`take_before_resume` で通常通知と `early` を同じロックで切り出す。切り出した分は `suspended` のまま吸収し、接続先の世代が変わっていなければ受付を再開する。macOS は再開前に登録を確認する。`r1_reopen_absorbs_callbacks_received_during_attachment` が成功 | 境界の後に OS から届いた通知、あふれ・欠落、指紋で同定できない同じパスの後着通知 |
| M1 初回接続時のサンプル再検証 | 解決済み | `open` は、合格がない世代、`tests` 実体が変わった世代、version が進んだ世代を同期で検証する。検証後に `revalidate`、`tests` 実体、version を照合してから合格を記録する。`r1_samples_broken_after_view_preparation_are_rejected_at_first_attach` が成功 | 150 問の初回接続で監視側に約 80 ms の同期処理が加わる（R2 の Windows 計測） |
| M2 キューの容量制限 | 解決済み | 5 節を参照。予約、検証依頼、判定、RunWorker の自動保存の枠に上限がある。あふれた分は別のキューに積まず、ソースごとに観測済みの指紋 1 件だけを保持する。`r2_repeated_saves_have_a_bounded_reservation_queue` などの r2_ 回帰が成功 | 手動操作のコマンド、RunScheduler の対象ごとの待機、notify・OS 内部のキューは対象外（R2 に明記） |
| M3 終了未確認ワーカーの管理 | 解決済み | プロセス単位の監視枠（`WorkspaceWatchSlot`）の所有権を、監視スレッド、検証ワーカー、notify の通知ハンドラ、解放補助スレッドが共有する。期限切れの後も所有者が生きている間は、再構築が `WouldBlock` になる。`r2_stop_timeouts_share_a_slot_until_both_workers_exit` と macOS 側の `r3_mac_slot_stays_reserved_after_verifier_timeout` が成功 | TUI 側の再 Open・Config 変更の経路はテストで本番の枠を通らない（N2）。RunWorker の join、macOS の run loop の join、同期 I/O には期限がない（文書化済み） |
| M4 FSEvents の論理登録と再試行 | 解決済み | Open は対象の残りの基準指紋を読み、`sync_macos_registrations(Some(id))` で対象を登録し、`ensure_macos_ready` で現在の epoch の登録を確認してから接続する。失敗した登録はパス・実体・epoch ごとに 1 秒以上の間隔を空け、1 件ずつ再試行する。登録失敗を理由に `topology_dirty` を立て続ける経路はない。r3_ の macOS 回帰 3 件が macOS CI で成功 | このレビューでは macOS 実機を使っていない。実機の確認は R3 の記録（macOS 26.6.2、M2）に依拠する |
| M5 時間分割と通知順序 | 解決済み | 優先索引は 1 ターン最大 4 Contest で、2 ms の予算を確認する。受付の排出は最大 24 単位・約 2 ms。背景初期化も同じ上限を使う。固定窓内の保留、または保留より後の通知がバッチにある間は、`take_ready` がバッチを取り出さない。macOS の全基準指紋の同期取得は R3 で取り除かれた。r2_ の回帰 3 件が成功 | 1 Contest の索引、Open 時の同期検証、全体の配置照合、OS 登録は予算の外にある。統合レビューが「現行設計の制約」とした範囲 |
| L1 不要な Evidence | 解決済み | `CheckedContestSamples` と画面側の保持はコードから消えている。問題一覧の再利用は一回の表示準備の中だけ | — |
| L2 文書と実装の整合 | 解決済み | INVARIANTS・ARCHITECTURE の容量（1,024 件・4 MiB、8・8、128）、監視枠、macOS の論理登録、再キューの記述を実装と照合し、矛盾はなかった | — |

[保存と受付](../../src/commands/workspace_watch.rs#L1459) [正式受付](../../src/commands/workspace_watch.rs#L1645) [旧ワーカーの解決](../../src/commands/workspace_watch.rs#L1877) [Home の再開](../../src/commands/workspace_watch.rs#L1079) [初回接続](../../src/commands/workspace_watch.rs#L1284) [受信と version](../../src/watcher.rs#L120) [受付境界](../../src/watcher.rs#L459) [macOS の登録](../../src/commands/workspace_watch/macos.rs#L54)

## 3. 新たな発見事項

| 重要度 | ID | 内容 | 推奨 |
| --- | --- | --- | --- |
| Low | N1 | `same_problem_arrival_during_cancellation_prevents_old_requeue` は、別々のチャネルに送った Run 3 と Run 1 の完了の処理順を仮定している。本番の不具合ではない（4 節） | リリース前の CI 安定化として修正を推奨。リリースを止める問題ではない |
| Low | N2 | 本番の監視枠 `WORKSPACE_WATCH_SLOT` は `#[cfg(not(test))]` で、テストでは新しい `Arc` に置き換わる。枠そのものと `WorkspaceWatcher` 単位の挙動はテストされているが、`WorkspaceRuns` の `ensure_available`（再 Open、Config 変更、OFF への移行）を期限切れの後に通す経路はテストを通っていない。コードを読む限り、`ensure_available` が `RunWorker` の生成より先に評価されるので、再生成は起きない | 枠を `WorkspaceRuns` に注入できるようにし、停止期限を超えた後の再 Open と Config 変更で、スレッドを作らず `WouldBlock` になることを検査する |
| Informational | N3 | Home からの再 Open で、`take_before_resume` が切り出したバッチを `process` で処理する途中に配置照合の I/O エラーが起きると、`attach` はエラーで戻る。切り出した Home 側の通知は吸収されずに失われる。次の再開後の定期照合が、その書き込みを回収として実行し得る（自動表示はしない） | 結果は INVARIANTS にある Home の非保証の範囲に収まる。発生は配置照合のエラー時に限られる。記録のみ |

[テスト](../../src/commands/watch_worker.rs#L2194) [監視枠](../../src/commands/workspace_watch.rs#L60) [TUI の再構築判定](../../src/commands/watch_tui.rs#L583) [枠の既存テスト](../../src/commands/workspace_watch.rs#L7070)

## 4. 再キュー競合の調査

### 処理順

RunWorker のループは各周回の先頭で `process_ready_completion`（完了）を処理し、次に `drain_commands`（要求）を処理する。物理試行の生成はその後。物理試行がある間は `recv_timeout` で要求チャネルだけを待つ。

テストは Run 1（問題 A）を開始し、Run 2（問題 B）で先取りさせ、取消要求を確認してから Run 3（問題 A）を送る。続けて Run 1 を終了させる。ワーカーが Run 2 の処理を終えて次の周回の先頭に戻る前に、Run 3 と Run 1 の完了の両方がチャネルに入ると、完了が先に処理される。

| 順序 | ワーカーの処理 | 公開されるメッセージ |
| --- | --- | --- |
| Run 3 が先（通常） | Run 3 の到着で A の旧要求を `Obsolete` にする。完了時は `is_latest` が偽で再キューしない | Run 1 の論理メッセージなし |
| 完了が先（競合） | Run 1 の時点で最新なので `requeue_retired` が真になり、`pending` に戻す。直後の `drain_commands` で Run 3 が `remove_pending_problem` により Run 1 を取り除く。生成は Run 3、Run 2 の順 | `RunRequeued { run_id: 1 }` |

テストの `assert_no_logical_message(…, 1)` は `RunRequeued` も禁止しているので、後者の順序で失敗する。同じファイルの `pending_problem_update_runs_only_the_latest_request` は、この種の別チャネル間の順序を「意図的に未規定」と明記して両方を許している。

### 明示的な同期点による再現

調査用コピーで、本番の `WorkerControl`・`RunScheduler`・`drain_commands`・`process_ready_completion`・`spawn_with`・`run_attempt` を、ワーカーのループと同じ順で直接呼ぶテストを 3 本作った。反復実行ではなく、チャネルへの投入順と処理順を固定した。3 本とも成功した。テストのパッチは Git 管理外の `target/final-review/logs/requeue-probe.patch`。

| 再現 | 固定した順序 | 観測結果 |
| --- | --- | --- |
| 完了が先 | Run 3 を要求チャネルに入れ、Run 1 を終了させ、完了を先に処理してから `drain_commands` | `RunRequeued(1)` が 1 件だけ。物理開始は `[3, 2]` で、Run 1 は再実行されない |
| Run 3 が B の実行中に到着 | Run 1 の再キュー後に B が開始。その後に Run 3 が到着 | 新しい到着は実行中の B を先取りし、B を再キューする。Run 1 は Run 3 の到着時に `pending` から除かれる。開始は `[3, 2]` |
| `RunResultStore` | `admitted(1)` → `RunStarted(1)` → `RunRequeued(1)` → `admitted(3)` の後に、Run 1 の後着メッセージと `admitted(1)` を送る | 対象は `run_id` 3、待機中、`requeued` 0。Run 1 のメッセージと再受付は無視される |

### 判定

- **古い Run の再実行。** Run 3 が Run 1 の再キュー後、次の物理生成の前にワーカーへ届けば、Run 1 は生成されない。再キュー後は先に前景の Run 2 が開始するので、Run 3 が Run 2 の完了前に届く限り Run 1 は動かない。それより遅く届く場合、Run 1 は再開して Run 3 の到着で `Obsolete` として中断され、再キューされない。これは Run 3 の保存が実際に遅れた場合と同じで、正しい振る舞い。
- **`RunId` の関係。** `latest_seen` は対象ごとに単調で、古い `run_id` の要求は `IgnoredStale` になる。再キューは同じ `RunId` を保ち、新しい `RunId` を作らない。
- **公開と表示。** Workspace の `RunResultStore` は `admitted` で大きい `run_id` に置き換え、他の `run_id` のメッセージを捨てる。単一 Contest の画面も、現在の実行の `run_id` が一致しない `RunRequeued` を無視する（`run_requeued_message_updates_state_and_only_marks_real_changes_dirty`）。
- **Sample Test の保全契約。** 「中断を観測した有効な Samples だけを join 後に同じ対象・`RunId` で再キューする」に合う。ワーカーの処理順で見れば、Run 1 は完了処理の時点で最新だった。

**結論：テストの同期不足（N1）であり、本番実装の競合ではない。** 修正は次のどちらか、または両方を推奨する。

1. 完了が先の順序をスケジューラ水準で決定的に検査するテストを追加する（上の再現と同じ構成）。
2. 既存テストは別チャネル間の順序を許容し、`RunRequeued(1)` を許したうえで、Run 1 の `RunStarted`・`RunCompleted`・`RunFailed` がないこと、開始順が Run 3、Run 2 であることを検査する。

[ループ](../../src/commands/watch_worker.rs#L385) [完了後の処理](../../src/commands/watch_worker.rs#L711) [到着と置き換え](../../src/commands/run_scheduler.rs#L104) [再キュー条件](../../src/commands/run_scheduler.rs#L254) [結果ストア](../../src/tui/run_results.rs#L439)

## 5. 過負荷と停止失敗の契約

| 資源 | 実装の上限 | あふれたとき |
| --- | --- | --- |
| 保存の予約 `admissions` | 1,024 件かつ推計 4 MiB。各削除経路（受付、判定失敗、失効、Home、停止）で推計バイトを減算している | 受付番号、`RunId`、ソース選択、自動表示候補を更新しない。ソースの基準指紋を据え置き、観測した指紋を `overflow_stamp` に 1 件だけ残す。警告を出し、予約が空になると回収を要求する |
| 検証依頼 | 未処理 8 件、処理中 1 件。投入時に取消済みを除く | `Full` のときはトークンを発行しない。後のターンで FIFO の先頭から補う |
| 検証判定 | 有界チャネル 8 件と、送信待ち 1 件 | ワーカーが送信で待つ。停止は受信側を閉じて待ちを解除する |
| RunWorker の自動保存 | 許可 128 件。コマンドの処理後、または破棄時に返る | 許可がなければ正式受付の前で予約を保持する。ロック内では待たない |

- **別のキューへの移し替えはない。** あふれた分はソースごとの 1 枠だけを使う。これは現在のソース数で抑えられる。inbox の `paths`・`early` は各 4,096 パス。
- **Home での吸収。** `suspend` は予約を破棄して `require_new_write` を立て、`overflow_stamp` を基準指紋に移す。過負荷の警告が残っていれば回収を要求し、Home 中の回収は基準指紋の更新だけを行う。`r2_home_absorbs_overload_rejections_before_reopening` が成功。
- **回収と後着通知。** 回収は `Reconciliation` として受け付けるので、自動表示の候補にならない。同じ書き込みの後着通知とは、指紋の比較で一度だけ受け付ける。
- **ロックの順序。** 正式受付は inbox ロックの中で status ロックと結果ストアのロックを取り、無制限チャネルに送る。逆順でロックを取る経路は見つからなかった。

**停止期限の超過後。** 監視スレッドは、検証ワーカー（5 秒）と登録解放（Windows・Linux、5 秒）の期限が切れると終了し、`Arc<RunWorker>` を手放す。生き残ったスレッドと通知ハンドラは監視枠の所有権を持ち続ける。そのため、`prepare_home_entry` と `open_workspace_registration` の `ensure_available` は `WouldBlock` を返し、`RunWorker` や監視スレッドは作られない。繰り返しの Open や Config 変更で並存数は増えない（N2 のとおり、TUI 経路はコードでの確認）。

R2 のプロセス単位の監視枠の到達範囲は次のとおり。

| 対象 | 対応 |
| --- | --- |
| notify の通知ハンドラの破棄 | ハンドラのクロージャが枠を保持する。Windows・Linux は解放補助スレッドが `backend_ended` を待ち、ハンドラの破棄を確認する。macOS は notify 9 の `Drop` が run loop を join する |
| スレッドの終了 | 検証ワーカーと解放補助スレッドは、期限切れでも枠を持ったまま切り離される。監視スレッドのパニック時も、各所有者がそれぞれ枠を保持する |
| OS リソースの解放 | Windows は全登録の解除と `configure` の応答で `CloseHandle` 済みを確認する。期限切れや、パニックで確認を通らなかった場合は解放を保証しない。ハンドラが生きている間は枠も解放されない |

[予約と過負荷](../../src/commands/workspace_watch.rs#L1604) [排出](../../src/commands/workspace_watch.rs#L1922) [Home](../../src/commands/workspace_watch.rs#L1181) [検証キュー](../../src/commands/workspace_watch/verifier.rs#L135) [解放](../../src/watcher.rs#L531)

## 6. R1〜R3 の相互作用

| 組み合わせ | 確認結果 |
| --- | --- |
| 検証ワーカーの異常終了とキュー飽和 | `submit` は満杯の判定より前に終了を確認するので `Ended` を返す。旧キューの依頼は旧ワーカーと一緒に破棄され、そのトークンは `resolve_ended_verifier` で失敗として確定する。新ワーカーは空のキューで始まる |
| 判定の送信待ちと停止 | `request_stop` が受信側を外すので、送信は失敗してスレッドが終わる。`r2_full_verdict_queue_can_be_stopped_without_draining` が成功 |
| 無効化 version と容量不足による保留 | 許可がなければロック内で `Ok(false)` を返し、予約を保持する。version の不一致でも同じく保持し、次のターンで同期して再検証する。どちらも受付の効果を公開しない |
| Home 復帰と過負荷の指紋回収 | 5 節のとおり |
| Home の再開境界と未索引通知 | `take_before_resume` が `early` も切り出す。`absorb_early` は実体が一致する保留ディレクトリだけを索引して吸収する |
| 優先索引の時間分割と保存順序 | 先着の保留が残る間は後続のバッチを出さない。索引に失敗した Contest の保留は `index_sources(&dir, &[])` で破棄するので、取り出しが止まり続けることはない |
| 世代失効と検証ジョブの取消 | `retire_many` が取消フラグを立て、待ち列から除き、予約と `unstamped` を消す。旧トークンの判定は該当する `Verifying` がないので捨てられる |
| 監視枠と各バックエンドの寿命 | 5 節のとおり |
| FSEvents の部分失敗と再登録 | 最初の追加が稼働集合を変える前に失敗した場合は、既存のストリームを維持する。それ以外は、確認済みの集合を復元してから不足分を個別に再試行する。失効した世代の待ち時間は `failed.retain` で新世代に引き継がない |
| FSEvents の cutoff と現在の epoch | inbox は `user_data` の epoch が関心の epoch と一致しない通知を捨てる。`source_event` も現在の epoch の登録を要求する。R3 は通知回収の要求を外したが、登録失敗中のソースは定期照合の回収対象になる |
| macOS の再試行と背景初期化 | 背景の対象は基準指紋がそろった後にまとめて登録する。Open の対象は先に登録する。再試行は 1 秒ごとに 1 件 |

**OS の通知欠落・任意の I/O 停止と、アプリ内部の競合の区別。** 今回確認した残存事項のうち、アプリ内部の競合は N1（テストのみ）と N3（エラー時のみ）。それ以外は、OS からの配送の遅延・欠落、同一パスの再登録後の旧コールバック、実体 ID の再利用、カーネル I/O の停止に由来し、既存の非保証として文書化されている。

## 7. 残存する非保証範囲

- 通知の遅延・欠落、固定窓をまたぐ重複、指紋に差のない保存。回収は最終状態の差だけを扱う。
- `tests/<問題>/` 内の内容変更はトポロジー通知にならない。合格後の変更は、実行直前の問題単位の検証で検出する。
- 同期 I/O、RunWorker の join、macOS の run loop の join、表示準備の join には期限がない。停止期限を超えた旧資源が残る間は、Cross-Contest Watch が OFF の Open も含めて再構築を拒む。旧資源が終わらなければ atc の再起動が必要になる（意図した明示的な失敗）。
- 1 Contest の索引、Open 時の同期検証、全体の配置照合、OS 登録は時間予算の外にある。
- 手動操作のコマンド、RunScheduler の対象ごとの待機、未完了結果のメモリ、notify・OS の内部キューは、自動保存の上限の対象外。

## 8. 全回帰と CI

対象は `943d7e6`。ログは Git 管理外の `target/final-review/logs/`。

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features --all-targets` | 成功、警告なし |
| `cargo clippy --locked --all-targets --all-features` | 成功。bin・bin test とも 13 件（うち共有 10 件）。P4C・R1・R2 の記録と同じ件数で、種類は既存のもの |
| `cargo test --locked --all-features --no-fail-fast`（PowerShell） | 成功。ユニット 2,331 件成功・15 件 ignored、統合 13 ターゲット 92 件成功、失敗 0。合計 2,423 件で R2 の記録と一致。R3 で増えた 3 件は macOS 専用 |
| 同上（Git Bash） | 8 件失敗。C++ の Debug ビルド系 4 件は、ネイティブの子プロセスが異常終了した（うち 1 件は終了コード `0xC0000139`、DLL のエントリポイント不一致）。Ctrl+C 系 4 件は、ハンドラが `CTRL_C_EVENT` を受け取らないか、子プロセスが期限内に終了しなかった。統合レビューで「Git Bash の C++・Ctrl+C」として記録した環境差と同じ症状で、同じビルドを PowerShell で実行すると成功した。判定には PowerShell の結果を採用した。いずれも監視・実行ワーカーとは無関係のテスト |
| `cargo build --locked --release` | 成功。既存の `OpenExplorer` の未使用フィールドの警告 1 件 |
| `git diff --check b1ed8cd 943d7e6` | 成功 |

| CI（[run 46893219997](https://github.com/toppoun/atc-rs/actions/runs/46893219997)、push、`943d7e6`） | 結果 |
| --- | --- |
| Verify / Windows x86_64（rustc 1.100.1） | Format、Check、Clippy、Test、Build、バイナリのアーキテクチャ確認が成功。ユニット 2,331 件・統合 92 件 |
| Verify / macOS Apple Silicon（rustc 1.100.1） | 同じステップが成功。ユニット 2,285 件成功・17 件 ignored、統合 83 件。`r3_` の 3 件と `same_problem_arrival_during_cancellation_prevents_old_requeue` が成功。R2 時点の Clippy 失敗は解消 |
| Validate release metadata | 成功 |

追加の性能計測は行っていない。R3 の共通コードの変更は、進捗計算の整理と戻り値の型変更だけで、Windows・Linux の処理経路はほぼ変わっていない。Windows の性能は R2、macOS の性能は R3 の計測を採用する。

## 9. 未検証事項

- **Linux** の実行環境がなく、コンパイル・テストともに未実行。inotify の同一パス置換、未索引通知の世代帰属、`max_user_watches`・`max_queued_events`、fd とスレッドの解放は、R3 の手順で実機確認が必要。
- **macOS** はこのレビューでは CI だけを確認した。実機での FSEvents の部分失敗・回復、cutoff、資源の推移は R3 の記録に依拠する。
- OS スレッドの生成失敗、5 秒を超えるカーネル I/O の停止は実際には発生させていない（R1・R2 と同じく同期点で模擬）。
- N2 の TUI 経路での再構築拒否は、コードでのみ確認した。
- 再キュー競合が実運用で起きる頻度は測っていない。起きても結果は正しいので、判定には影響しない。

## 10. リリース可否と P4D

**リリース可否：保留の原因は解消。Windows・macOS の公開判断に進める。** H1〜H4・M1〜M5・L1・L2 は解決済みで、新たな High・Medium はない。Windows のローカル全回帰と、両 OS の CI が対象コミットで成功した。公開前に、次を判断材料に加える。

1. N1 のテスト修正（推奨）。低頻度とはいえ CI が不安定になり得る。本番コードの変更は不要。
2. Linux を未検証として扱うか、実機で R3 の手順を実施するか。
3. 公開手順は [RELEASE.md](RELEASE.md) に従い、ユーザーが実施する。

**P4D：進めてよい。** P4D（表示準備の Stress 読み込みで、照合済みの Contest スナップショットを共有する）は監視・受付の経路と独立している。統合レビュー 6 節の条件（問題ごとのロック、Stress の世代読み込み、事後の `revalidate` を維持する）を前提にする。N1・N2 は P4D と並行して対応できる。
