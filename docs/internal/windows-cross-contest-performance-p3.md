# Windows Cross-Contest Watch 性能改善 P3

開発者向けの実装・検証記録です。2026-12-01、Windows 11 Home（build 26200）x86_64、Ryzen 7 9800X3D、ローカル NTFS（D:）、Microsoft Defender のリアルタイム保護が有効（設定は変更していない）、管理者でない Medium のトークン、rustc 1.97.1、Python 3.14.4。計測条件と手順は [P0・P1](windows-cross-contest-performance-p0-p1.md) の 2 章と同じです。

- 比較元: `3b11f19`（P2 を含む HEAD）
- 比較先: 比較元に P3 を加えた作業ツリー（未コミット）
- 根拠の区別: **実測**は今回の実行結果、**コード**はソースの記述、**推測**は未確認の解釈
- 計測ログと Workspace の複製は `target/perf-p3/` にあります（Git 管理外）。計測順序は `target/perf-p3/run_all.sh`

## 1. 結論

- **採用した設計**: `WorkspaceWatcher`（監視スレッド、notify の登録、索引、基準指紋、診断）と `RunWorker` を Workspace の実行時間の間保持し、Workspace Home では停止しない。Home 復帰は「実行セッション」だけを終える。監視スレッドの上で受付を締め切り、全世代を失効・join（実行中の attempt の中断、待機の破棄、結果の破棄）してから、同じ登録を新しい `RunScope` で登録し直す。監視の世代（epoch）と実行の世代（`RunScope`）を分け、新しい識別子は追加していない
- **Home 中の保存**: Home にいる間は実行しない。監視スレッドが Home 中に処理した保存は、実行も受付記録も作らず、基準指紋だけを現在の内容に更新する（吸収）。再 Open では、それまでに届いた通知を固定窓を待たずに吸収してから受付を再開し、再開時点の受付番号より後の保存だけを自動表示の候補にする。Home 中の保存を再 Open 後にも実行しないことは、再開までに吸収した保存に限る（次項）
- **非保証の範囲**（4.3）: 再開より後にアプリへ届いた、まだ吸収していない Home 中の書き込みの通知は実行し、自動表示の候補にもなる（配送の時刻しか分からない）。Home 中に通知が欠け、Home 中の定期照合がまだ読んでいない書き込みは、再開後の照合で回収して実行する（表示は切り替えない）。再 Open で全ソースを読み直す方式はとらなかった。読み直しても両方を完全には解決できない（4.3）
- **Windows の監視ハンドル**: notify 8 のサーバースレッドが要求を順に処理することを使い、`unwatch` の後に応答付きの要求（`configure`）を送って、その応答で `CloseHandle` まで済んだことを確認する。確認は監視の停止（終了、作り直し）だけで行い、別スレッドで最大 5 秒待つ。稼働中の登録の解除（Refresh の一時停止など）は P2 と同じく解放を待たない（12.3 で見直した）。Home 中はハンドルを保つので、監視中のディレクトリの祖先は atc を開いている間 rename できない（Contest 表示中は P2 以前から同じ。4.5）
- **効果（実測、リリース版、ON、ウォーム）**: Home からの再 Open は **381.7 → 34.4 ms**（目標 50 ms 以内）。Home 復帰は 72.9 → 3.5 ms。再 Open の通常ファイルのオープンは 3,519 → 227 回、ソースの読み込みは 1,176 → 0 回、`RunContext` の作成は 172 → 0 回。初回 Open は 394.8 → 414.1 ms（計測版では 391.2 → 386.1 ms。ばらつきの範囲、7.1）
- **資源**: Home 中のハンドルは 122 → 477、スレッドは 1 → 4、Private Bytes は約 +8〜10 MiB（Contest 表示中と同じ水準）。Home 中のアイドル CPU は 15 秒ごとの定期照合の分だけ増える（10 秒窓で 0.2% → 0.6〜3.9%）。30 回の Home・再 Open の繰り返しでハンドル・スレッドは増えず、メモリの増加は P2 と同じ（+1.1 MiB）
- **回帰**: fmt・check・clippy・全テスト（本体 2,285 件成功・15 件 ignored・失敗 0）・リリースビルド・`git diff --check` が成功。新しい警告はない（8 章）。macOS での実行は未検証
- **最終確認**（12 章）: 別プロセスの `atc migrate`・`atc refresh`（成功と失敗）を Home 中に実行し、ConPTY 上の実際の TUI で Open・保存・Home・Home 中の保存・再 Open・自動表示・終了・Workspace の移動を確認した（3 回）
- **P4 へ進めるか**: 進めてよい。4.5 の「Home 中も祖先ディレクトリを rename できない」は採用の方針を得た。P4 は初回 Open（約 390 ms、うち基準指紋 約 210 ms）と、大規模 Contest の表示の準備とサンプル検査（10 章）が対象

## 2. 修正前後のライフサイクル

### 2.1 P2（修正前）

コードで確認した、各操作で作る・保つ・捨てるものです。ON は Cross-Contest Watch 有効、OFF は無効。

| 操作 | 監視基盤（`WorkspaceWatcher`、索引、登録、基準指紋） | 実行基盤（`RunWorker`、`RunScheduler`） | 世代・結果（`RunScope`、`RunResultStore`） | 表示（`ContestSession`、`SavedViewSwitch`） |
| --- | --- | --- | --- | --- |
| Workspace Home への初回進入 | なし | なし | なし | なし |
| Contest Open（ON） | 開始。初期化（全 Contest の診断・`RunContext` 作成・登録・基準指紋）の完了を待つ | 開始 | 全 Contest の世代を登録 | 作成。`SavedViewSwitch` を `handled_through = 0` で作成 |
| Contest 切り替え | 保つ | 保つ | 保つ | 旧画面を終了、新しい画面を作成。`SavedViewSwitch` は保つ |
| Home 復帰 | 停止要求 → join（全世代を失効、Watcher を破棄。ハンドルの解放は待たない） | 停止・join（キュー・結果を破棄） | すべて破棄 | 終了、`SavedViewSwitch` を破棄 |
| Home からの再 Open | 初回と同じく開始・初期化 | 開始 | 全 Contest を新しく登録 | 作成 |
| Refresh（表示中） | 対象を一時停止（登録を外す。解放は待たない）→ 適用 → 再開 | 保つ | 対象の世代を失効、再登録 | 作り直し |
| Config の変更 | 次の Home からの Open で採用 | 同左 | — | — |
| 終了 | 停止・join | 停止・join | 破棄 | 終了 |

OFF では監視基盤を作らず、`ContestSession` が単一 Contest の監視スレッドを持ちます。実行ワーカーは Home をまたいで保たれ、Home 復帰で対象の世代を失効させます（P2 から変更なし）。Workspace Home の出口は `q`（終了）と Contest を開くことだけで、Workspace の切り替えは Global Home から別の起動として行うため、Workspace の離脱・切り替えは終了と同じ経路（`WorkspaceRuns::shutdown`）です（コード）。

### 2.2 P3（修正後、ON）

| 操作 | 監視基盤 | 実行基盤 | 世代・結果 | 表示 |
| --- | --- | --- | --- | --- |
| Contest Open（初回） | P2 と同じ | 同じ | 同じ | 同じ。`SavedViewSwitch` は `saves_from`（0）から |
| Home 復帰 | **保つ**。受付を停止（`suspend`）。受付記録を消す | **保つ**。全世代を失効・join（中断、待機と結果の破棄） | 全世代を失効し、同じ登録を新しい `RunScope` で登録（`RunContext::renewed`）。サンプル検査の合格を破棄 | 終了、`SavedViewSwitch` を破棄 |
| Home 中 | 通知・照合・配置とマニフェストの照合を続ける。保存は吸収 | 待機 | Home 中に見つけた Contest は新しく登録、消えた Contest は失効 | なし |
| Home からの再 Open | Config とスレッドの生存を確認して**再利用**。受信済みの通知を吸収してから受付を再開 | 再利用 | Home 復帰で作った世代に接続（所有・マニフェスト・サンプルを検査） | 作成。`SavedViewSwitch` は再開時の受付番号から |
| Home からの Open の失敗 | 受付停止に戻す（`enter_home`） | 同じ処理で失効 | 同じ処理で更新 | なし |
| OFF への変更、`[runner]` の変更、監視スレッドか実行ワーカーの終了 | Home から開く時点で停止・join（ハンドルの解放を確認）し、初回と同じく作り直す | 停止・join、作り直す | すべて破棄 | — |
| 終了 | 停止・join（ハンドルの解放を確認） | 停止・join | 破棄 | 終了 |

Contest 切り替え・Refresh・OFF・Standalone・Plain Watch の経路は変えていません。

## 3. 責務の分離

| 責務 | 持ち主 | 寿命 |
| --- | --- | --- |
| 監視（notify の登録、関心、受付箱） | `WorkspaceFileWatcher` | `WorkspaceWatcher` と同じ |
| 監視の索引・基準指紋・診断・登録の epoch | `WatchIndex`（監視スレッド） | Workspace の実行時間。Config の変更・終了で作り直す |
| 実行（物理 attempt 最大 1 件、キュー） | `RunWorker`、`RunScheduler` | Workspace の実行時間 |
| 実行セッション（`RunScope`、`RunId` の採番、User Input のゲート、結果） | `RunGeneration`、`RunResultStore` の scope | Contest を開いてから Home 復帰まで。Refresh などで個別に失効 |
| 実行に使う所有・マニフェストの束縛 | `RunContext` の `RunBinding`（`Arc` で共有） | 監視の登録と同じ。世代の更新では共有したまま |
| 表示 | `ContestSession`、`WatchApp`、`SavedViewSwitch` | 表示中だけ |

実行セッションの隔離は既存の `RunScope`（`Arc` の同一性で比較する世代トークン）で足ります。Home 復帰で全 Contest の `RunScope` を作り直すので、旧セッションの要求・完了・取消・結果は、ワーカーと `RunResultStore` に登録されていない scope として拒否されます（既存の契約。`scope_retirement_joins_matching_attempt_and_rejects_old_commands_and_completion`）。監視側の epoch はそのまま保つので、受付箱に残った通知はソースの索引と照合でき、吸収に使えます。「監視世代」と「実行セッション」の識別子を新しく分ける必要はありませんでした。

`RunContext::renewed` は同じ束縛を共有し、`RunGeneration` だけを新しくします。ファイルは読みません。新しい世代を使う前には従来どおり再検証します（表示への接続で `revalidate`・`matches_view`・`admit_samples`、保存の受付で `revalidate` とサンプル検査、物理実行の直前で所有とソースの検証）。P0 で約 40 ms かかった `RunContext` の作成（`run_context_create`、172 回）は再 Open からなくなりました（7.2）。

## 4. 状態と契約

### 4.1 状態遷移

| 状態 | 実体 | 通常通知 | 定期照合 | 基準指紋 | `RunScheduler` への投入 | 自動表示 | 世代 | 結果 | 監視登録 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 未初期化 | `workspace_watcher` が `None` | — | — | — | — | — | — | — | なし |
| 初期化中 | `WorkspaceWatcher::start` の監視スレッドが `initialize` 中 | 受付箱に貯める | 初期化の終わりに要求を消す（P2） | 登録の後に読む（P2） | なし | — | 登録 | — | 登録する |
| 実行受付中 | `suspended == false` | 受付 | 回収 | 受付・回収で更新 | する | 通常通知の最新 | 登録・失効 | 保持 | 維持・更新 |
| 実行受付停止中（Home 入り） | `Suspend` の処理中 | — | — | — | 失効させた世代の分を中断・join | 候補を消す | 全世代を失効し、新しく登録 | 破棄 | 維持 |
| Home 滞在中 | `suspended == true` | 吸収 | 吸収 | 吸収で更新 | しない | なし | 新規 Contest は登録、消えた Contest は失効 | なし | 維持・更新 |
| 再 Open 準備中 | `Open`（`attach`）の処理中 | 受信済みを吸収 | — | 吸収で更新 | しない | 再開時の受付番号を返す | 接続先を再検証 | 新しい scope | 維持 |
| Refresh・Migrate による変更中 | 表示中の Refresh は対象を一時停止。Home 中の外部の変更は通常の照合 | 対象の世代を拒否 | 同左 | 新しい世代は登録後に読む | 対象はしない | — | 対象を失効、再登録 | 対象を破棄 | 対象を外し、解放を確認 |
| 完全停止中 | 停止要求 → `run` を抜ける → `retire_all` → `release_registrations` | 処理しない | 処理しない | — | しない | — | 全世代を失効（ワーカー停止中は省略） | 破棄 | すべて外し、解放を確認 |

状態はすべて監視スレッドの上で変わります。`Suspend` と `Open` は監視スレッドへのコマンドで、通知のバッチ・定期照合・配置の照合と同じスレッドで順に処理されます。このため「受付を締め切った後に処理した通知はすべて吸収する」「受付を再開する前に処理した通知はすべて吸収する」が、書き込みの時刻ではなく処理の順序で決まります（P2 の手動切り替えの締め切りと同じ考え方）。UI スレッドは各コマンドの応答を待つので、Home の描画の前に締め切りと失効は終わっています。

### 4.2 Home 滞在中の保存の契約

| 場合 | 扱い | 根拠 |
| --- | --- | --- |
| Home 復帰の直前の保存（通知はまだ固定窓） | Home 入り後のバッチで吸収。復帰前に受け付けていた場合は、Home 入りで実行を中断して破棄 | `native_callbacks_received_before_reopen_are_absorbed_whatever_their_window`、`suspend_cancels_the_running_attempt_and_discards_queued_work_and_results` |
| Home 復帰の後に配送された古い通知 | 吸収 | 同上 |
| Home 中の保存（通知あり） | 吸収 | `home_saves_are_absorbed_and_only_saves_after_reopen_run` |
| Home 中の Atomic Save | 吸収（rename の通知は新しい実体の指紋で吸収） | 同上 |
| Home 中の通知欠落 | Home 中の定期照合で吸収 | 同上 |
| Home 中の定期照合 | 吸収（実行も表示の候補も作らない） | 同上 |
| 再 Open の直前の保存（通知は受付箱にあり、固定窓の期限前） | 再開前にまとめて吸収 | `native_callbacks_received_before_reopen_are_absorbed_whatever_their_window`（`take_received`） |
| 再 Open の直後に届いた Home 中の通知（吸収済みの書き込み） | 同じ実体・内容・書込時刻なので重複として捨てる | `home_saves_are_absorbed_and_only_saves_after_reopen_run` |
| 再 Open の直後に届いた Home 中の通知（吸収していない書き込み） | **非保証**。通常通知として実行し、自動表示の候補にもなる | 4.3 |
| 再 Open の後の新しい保存 | 通常どおり受け付ける。吸収した内容と同じバイトの再保存も、書込時刻が違えば受け付ける | `home_saves_are_absorbed_and_only_saves_after_reopen_run`、`suspend_cancels_…`（実際の Sample Test） |

吸収では `require_new_write` を立てます。これは P2 の回収（`Reconciliation`）が使っているのと同じ「同じ実体・内容・書込時刻の後着通知は重ねて受け付けない」規則で、新しい比較は加えていません。基準指紋と同じ内容でも書込時刻が違う通常の保存は捨てません（P2 の 5 章の契約を維持）。

### 4.3 通知の時刻と非保証の範囲

アプリが知るのは通知を受け取った時刻（コールバックの時刻）だけで、書き込みの時刻は分かりません（notify のイベントに時刻はない。コード）。区別できないものを推測で捨てると、再 Open の直後の正当な保存を落とすので、境界を次のように置きました。

- 受け取り済みの通知は書き込み済み。再開の前に受付箱を空にして吸収する（固定窓の期限を待たない）
- 再開より後に受け取った通知は、再開後の保存として受け付ける

残る範囲は次の 2 つで、どちらも契約として明記しました（INVARIANTS）。

1. **カーネルからの配送の遅れ**: Home 中の書き込みの通知が再開より後に届き、かつ Home 中の照合がその書き込みを吸収していない場合、実行する。配送の遅れは通常ごく短いが上限はない（P2 の 11 章と同じ認識）
2. **Home 中の通知欠落**: Home 中に通知が欠け、Home 中の定期照合（15 秒周期）がそのソースを読む前に再開した場合、再開後の照合で回収して実行する。回収なので表示は切り替えない（`a_lost_home_notification_before_any_home_pass_is_recovered_without_a_view_candidate`）。Home をまたいで進んでいた照合は、再開前に通過した部分を吸収し、残りを回収する

通知欠落時の回収の保証（「Ready 後の書き込みは通知か定期照合で検出する」）は弱めていません。Home 中の書き込みを再 Open 後にも実行しないことは「吸収できた範囲で保証し、残りは実行する」で、P2（Home 中は監視していないので、再 Open の基準指紋に含まれて実行しない）より弱い範囲があります。

**再開時に全ソースを読み直す場合（採らなかった案。コードからの分析で、実装・計測はしていない）**: 再開の前に全ソースの指紋を読んで吸収すると、Home 中に終わった書き込みはすべて基準指紋に入ります。

- 2（通知欠落）は解決する。再開後の照合で差分にならない
- 1（配送の遅れ）は、後着の通知が「吸収した書き込みと同じ実体・内容・書込時刻」なら重複として捨てられるので、ほとんどは解決する。ただし次が残る
  - 読み直しの時点で書き込み途中だったソース。書き込みの終わりの通知は再開後の保存として受け付ける（Home 中に始まり再開後に終わった書き込みとも言え、区別する手段はない）
  - 重複の判定は実体・内容・書込時刻の一致で、書き込みの時刻ではない。再開後の正当な保存が、吸収した書き込みと実体・内容・書込時刻のすべてで一致する場合（書込時刻の分解能が粗いファイルシステム、書込時刻を保つツールによる同じ内容の書き戻し）は、後着通知と区別できず捨てられる。これは P2 から続く回収済みの書き込みの重複排除と同じ規則で、新しい欠点ではないが、「確実に解決する」とは言えない
- 費用は P2 で減らした全ソースの読み込み（ウォーム約 200 ms、新規の複製では約 1 秒）が再 Open ごとに戻ること

このため、読み直しは 2 の解決策として有効で、1 については上記の範囲を残します。今回は追加していません。

### 4.4 停止・再開の境界と世代

- **締め切り**: `WatchIndex::suspend` の最初に `suspended = true`。以後の受付はすべて吸収になる。続いて受付記録（`latest_save`、`latest_notification`、`pending_notification`）を消す。これらは旧世代の `RunContext` と `RunResults` を持ち、残すと再 Open の直後に古い保存へ自動で切り替わる
- **実行の停止**: `RunWorker::invalidate_scopes_and_join` で全世代を失効させる。実行中の attempt を中断して join し、待機中の要求と結果を捨てる。中断した Samples の再キューは失効した scope なので起きない。物理実行は最大 1 件のまま
- **世代の更新**: 各 Contest の `RunContext` を `renewed` で作り直してワーカーに登録し、ソースの索引の `RunTarget` を新しい scope に付け替える。epoch は変えない。サンプル検査の合格を破棄する（Home 中に `tests` が変わっても、トポロジー通知が届けば破棄されるが、通知の欠落に備える）
- **Refresh の一時停止**: Home 入りの時点で残っていれば解除して再照合する（Refresh の再構築は失敗するとアプリを終えるので、通常は残らない）
- **再開**: `WatchIndex::attach` は受信済みの通知を吸収し、対象の世代を表示に接続してから `suspended = false` とし、その時点の受付番号（`resumed_through`）を返す。接続に失敗した場合は受付停止のまま（`home_topology_changes_are_reconciled_and_reopen_rejects_retired_contests`）
- **`SavedViewSwitch` の受付境界**: `WorkspaceRuns::saves_from` が `resumed_through` を保持し、`SavedViewSwitch::new` の `handled_through` に渡す。初回の Open（新しい監視）では 0 で、P2 の「初期化中の保存を Ready 後の自動表示の候補にする」を保つ。受付記録を Home 入りで消すことと二重の防御で、片方だけでも Home より前の保存は候補にならない（`a_reopened_view_never_offers_saves_from_before_or_during_home`）
- **古い表示**: Home 入りで `ContestSession` と `SavedViewSwitch`（準備中のスレッドを含む）を破棄する。準備済みの候補は旧世代の `RunResults` を持ち、`is_registered` と `validate` で拒否される

### 4.5 Windows の監視ハンドル

notify 8.2.0 の Windows 実装（`ReadDirectoryChangesServer`）をソースで確認しました。

- `unwatch` は `Action::Unwatch` を送ってサーバーを起こすだけで、応答はない。`Drop` は `Action::Stop` を送るだけ（P2 の 3 章と同じ）
- サーバーは要求を到着順に処理する。`Unwatch` と `Stop` の処理（`stop_watch`）は `CancelIo` → `CloseHandle` → 完了の待機の順で、ハンドルはここで閉じる
- `configure` は `Action::Configure` を送り、サーバーの応答を待つ

そこで、外した登録の後に `configure` を送り、その応答を待つことで、それより前の `Unwatch` の `CloseHandle` が済んだことを確認します（`WorkspaceFileWatcher::confirm_released`）。固定の待ち時間は使いません。`configure` はサーバーを起こさないので、サーバーが待機に戻った後に届くと最大 100 ms 待ちます（サーバーの待機の周期。コード）。確認するのは監視スレッドの終了時（`release_registrations` → `WorkspaceFileWatcher::close`）だけで、全登録を外して確認してから Watcher を破棄します。終了と、Config の変更による作り直しは、ハンドルを閉じた後に戻ります。成立の条件と失敗時の扱いは 12.3 にまとめました。

Linux（inotify）は `inotify_rm_watch` が同期的で、監視は rename を妨げないので確認しません。macOS（FSEvents）はディレクトリハンドルを持たず、変更していません。

**実ファイルでの確認（実測）**

| 確認 | 結果 |
| --- | --- |
| 登録したディレクトリの親を rename する | 失敗（共有違反）。`FILE_SHARE_DELETE` でも祖先は rename できない（`confirmed_release_allows_renaming_the_ancestor_at_once` が毎回確認） |
| 登録を外して `confirm_released` の直後に親を rename する（200 回） | すべて成功 |
| 停止の直後に配置先の親（監視中の Contest の祖先）を rename する（5 回） | すべて成功（`stop_closes_every_directory_handle_before_returning`） |
| Home 中に Contest ディレクトリを Workspace の外へ移動し、戻す | 成功。監視は索引から外し、戻すと再登録する |
| Home 中に Contest ディレクトリを削除する（`remove_dir_all`） | 成功 |
| Home 中に `tests` を rename で置き換え、マニフェストを rename で置き換える（Refresh・Migrate と同じ操作） | 成功。置き換えた `tests` は次の接続でサンプル検査に失敗する（合格を保持していない） |

`confirm_released` を外して同じテストを実行しても、200 回すべてで直後の rename が成功しました。サーバースレッドが先に `CloseHandle` を終えるためで、確認がない場合の失敗はこの環境では再現できませんでした（未再現。確認がなくても失敗しうることはコードから言える）。

**利用者に見える変化**: Home 中も監視ハンドルを保つので、Workspace のルート、配置先の親、Contest 直下より上位のディレクトリ（監視中のディレクトリの祖先）は、atc を開いている間は名前の変更・移動ができません。P2 では Contest 表示中だけの制限で、Home に戻れば（解放を待たずに）できました。atc の Refresh・Migrate・Contest の作成と修復は Contest ディレクトリの中の項目か、Contest ディレクトリ自体を rename し、祖先は rename しないので影響はありません（コード：`workspace/migration.rs`、`commands/contest.rs`）。外部のツールやエクスプローラーでの祖先の操作は、atc を終了してから行う必要があります。Testing ガイドに記載しました。

### 4.6 Refresh・Migrate との整合性

- 表示中の Refresh は変更なし（対象を一時停止 → 旧世代を失効・join → 適用 → 再開 → 新しい世代）
- Workspace Home には Refresh・Migrate の操作はありません。Home で起こる管理データの変更は、Contest の作成・修復（Open の確認から）と、外部プロセス（`atc refresh`、`atc migrate`、エディター、Git など）です（コード）。作成・修復は P2 でも Contest 表示中の切り替えで監視が動いている間に行っており、経路は同じです
- Home 中の外部の変更は、通常の配置・マニフェストの照合（1 秒ごとのマニフェスト属性、15 秒ごとの全体）とトポロジー通知で反映します。消えた Contest は失効、新しい Contest は登録（基準指紋を読み、受付は吸収）、マニフェストが変わった Contest は旧世代を失効して新しく登録します。再 Open では接続の再検証が古い世代を拒みます
- Home 中にマニフェストの変更があった場合、Home 入りの後に登録した世代を使うので、旧世代の `RunContext` を使うことはありません

### 4.7 完全停止と作り直し

| 契機 | 処理 | 確認 |
| --- | --- | --- |
| 終了（Home・Contest 表示中） | `WorkspaceRuns::shutdown`: 停止要求 → 監視の join（`retire_all`、`release_registrations`） → ワーカーの join | `return_home_keeps_the_watcher_and_worker_and_reopen_starts_a_new_session` |
| Workspace の離脱・切り替え | Workspace Home には他の Workspace へ移る出口がなく、終了と同じ | コード |
| Cross-Contest Watch の OFF | Home から開く時点で `prepare_home_entry` が両方を停止・join し、OFF の経路で開く | `cross_contest_config_applies_at_entry_from_home_and_keeps_the_active_watcher` |
| `[runner]` の変更 | 同上。新しい設定で監視を開始する | `home_entry_rebuilds_for_a_changed_runner_or_an_ended_watcher_or_worker` |
| 監視スレッドの終了（Workspace ルートの置換、エラー、パニック） | Home から開く時点で `is_finished` を検出し、停止して作り直す。終了済みの基盤は再利用しない。終わったスレッドのエラーは新しい監視が改めて検出するので、この Open のエラーにはしない | 同上（停止要求で終了させて確認） |
| 実行ワーカーの終了 | 監視スレッドもワーカーの停止で終わる。同上で両方を作り直す | 同上 |
| Home 入り（`suspend`）の失敗 | 両方を停止・join し、エラーを返す（P2 の Home 復帰で監視の join が失敗した場合と同じく、アプリのエラーになる） | コード |
| Home からの Open の失敗 | `enter_home` で受付停止に戻す。新しく開始した監視の初期化中の保存もここで中断・破棄 | `a_failed_home_entry_leaves_the_watcher_suspended` |

停止の順序は P2 と同じで、監視スレッドを join してから実行ワーカーを join します（監視スレッドがワーカーの `Arc` を持つため）。チャネルの寿命も変えていません。Home 中の監視スレッドは UI からのコマンドを待ちながら通常のループを回し、UI は Home 中にコマンドを送りません。

## 5. 実装

| ファイル | 変更 |
| --- | --- |
| [workspace_watch.rs](../../src/commands/workspace_watch.rs) | `WatchIndex::suspended`、`suspend`、`attach`（吸収と再開）、`source_event` の吸収、`release_registrations`（停止時の解放の確認。追補で `WorkspaceFileWatcher::close` を使うように変更、12.5）。`WorkspaceWatcher::suspend`、`attach_view`（`Attached` に再開時の受付番号）、`is_finished`、`config` |
| [watcher.rs](../../src/watcher.rs) | `WorkspaceFileWatcher::take_received`（固定窓を待たずに受付箱を空にする）、`confirm_released`（Windows）、`close`（追補） |
| [attempt_executor.rs](../../src/commands/attempt_executor.rs) | `RunContext::renewed`。`RunBinding` を `Arc` で共有 |
| [watch_tui.rs](../../src/commands/watch_tui.rs) | `WorkspaceRuns::return_home`（監視を止めず `enter_home`）、`prepare_home_entry`、`stop_workspace_runs`、`saves_from`、`start_home_entry`（Home からの Open と失敗時の受付停止） |
| [saved_view.rs](../../src/commands/watch_tui/saved_view.rs) | `SavedViewSwitch::new` に受付境界 |
| [bench.py](../../tools/cross-contest-perf/bench.py) | `cycles`（Home 中のアイドル、Home と再 Open の繰り返し、終了時間） |

## 6. 回帰テスト

### 6.1 追加・変更したテスト

固定の sleep で順序を決めず、監視の処理をテストから直接進める（`stepped_index`）か、通知の受信やプローブの配送を待ちます。

| テスト | 確認内容 |
| --- | --- |
| `home_ends_the_execution_session_and_keeps_the_index_and_baselines` | Home 入りで受付記録を消し、旧セッションの結果を破棄し、新しい scope に付け替える。登録と基準指紋は保つ。サンプル検査の合格を破棄。再 Open で再開時の受付番号を返し、通常の Open は再開しない |
| `home_saves_are_absorbed_and_only_saves_after_reopen_run` | Home 中の通知・通知欠落（定期照合）・Atomic Save を吸収し、再 Open 後の照合と後着通知でも実行しない。再 Open 後の同じ内容の再保存は通常通知で受け付け、自動表示の候補になる |
| `a_lost_home_notification_before_any_home_pass_is_recovered_without_a_view_candidate` | 非保証の範囲（4.3 の 2）。回収で実行し、表示の候補にならない |
| `native_callbacks_received_before_reopen_are_absorbed_whatever_their_window` | 実際の notify の通知で、Home 復帰の直前の保存と、再 Open の直前の保存（固定窓の期限前）を吸収。再 Open 後の保存は受け付ける |
| `home_topology_changes_are_reconciled_and_reopen_rejects_retired_contests` | Home 中の削除・追加を反映。新しい Contest の保存も吸収。削除した Contest への再 Open は失敗し、受付停止のまま |
| `suspend_cancels_the_running_attempt_and_discards_queued_work_and_results` | 実際の Python の Sample Test（20 秒の sleep）で、実行中と待機中がある状態の Home 入りが 10 秒未満で戻る（中断と join）。結果を破棄し、再 Open 後は Idle、新しい保存は実行して Accepted |
| `stop_closes_every_directory_handle_before_returning`（Windows） | 停止の直後に監視中の Contest の祖先を rename できる（5 回） |
| `home_keeps_handles_that_allow_moving_deleting_and_replacing_contest_data`（Windows） | 4.5 の Home 中の実ファイル操作 |
| `confirmed_release_allows_renaming_the_ancestor_at_once`（Windows、watcher.rs） | 登録中は祖先を rename できず、`confirm_released` の直後はできる（200 回） |
| `a_reopened_view_never_offers_saves_from_before_or_during_home`（saved_view.rs） | 本番の `return_home` と `start_home_entry` を通り、Home より前の保存と Home 中の保存で自動表示しない。再 Open 後の保存では切り替わる |
| `workspace_home_lifecycle::return_home_keeps_the_watcher_and_worker_and_reopen_starts_a_new_session` | 監視スレッドとワーカーが同じ（初期化を繰り返さない）、索引数が同じ、新しい scope、Home 中は実行しない、終了で両方を join |
| `workspace_home_lifecycle::home_entry_rebuilds_for_a_changed_runner_or_an_ended_watcher_or_worker` | `[runner]` の変更、監視スレッドの終了、ワーカーの終了で作り直す |
| `workspace_home_lifecycle::a_failed_home_entry_leaves_the_watcher_suspended` | Home からの Open が失敗しても受付停止のまま。次の Open で再開 |
| `cross_contest_config_applies_at_entry_from_home_and_keeps_the_active_watcher`（変更） | Home 復帰後も監視とワーカーが残ることを確認するように変更。OFF への変更は Home からの Open（`start_home_entry`）で両方を作り直す。P2 の「Home 復帰で監視とワーカーがなくなる」のアサーションは P3 の設計そのものの変更 |

既存のテストのうち、Workspace 監視のテストは呼び出しを `attach_view` に合わせるため、テスト用の `attach_registration`（`attach_view` の結果から登録だけを返す）を使います。アサーションは変えていません。

監視・SavedView・Home のライフサイクルのテスト 59 件を 5 回続けて実行し、すべて成功しました。

### 6.2 依頼の項目との対応

| 項目 | テスト |
| --- | --- |
| Home 復帰後に監視基盤が維持される | `return_home_keeps_the_watcher_and_worker_…`、`home_ends_the_execution_session_…` |
| 再 Open で全 Contest の初期化が繰り返されない | `return_home_keeps_the_watcher_and_worker_…`（同じスレッド）、計測版の再 Open の内訳（7.2） |
| Home 中に Sample Test が実行されない | `home_saves_are_absorbed_…`、`return_home_keeps_…`、`a_failed_home_entry_…` |
| Home 復帰で実行中・待機中の処理が止まる | `suspend_cancels_the_running_attempt_…` |
| 実行結果が再 Open 後に残らない | `suspend_cancels_…`、`home_ends_the_execution_session_…`、`return_home_keeps_…` |
| 古い保存候補による自動切り替えが起きない | `a_reopened_view_never_offers_saves_from_before_or_during_home`、`a_lost_home_notification_…` |
| 再 Open 後の新しい保存が正常に実行される | `suspend_cancels_…`（Accepted）、`home_saves_are_absorbed_…`、`a_reopened_view_…` |
| Home 前後の遅延通知 | `native_callbacks_received_before_reopen_…`、`home_saves_are_absorbed_…`（後着の重複） |
| Home 中の通知欠落・定期照合 | `home_saves_are_absorbed_…`、`a_lost_home_notification_…` |
| Refresh・Migrate、Contest の移動・削除・置換 | `home_keeps_handles_that_allow_…`、`home_topology_changes_…`。表示中の Refresh の既存テスト（`refresh_pause_blocks_old_generation_and_keeps_other_contest_live` ほか）は変更なしで成功 |
| Config の変更、Cross-Contest Watch の ON/OFF | `home_entry_rebuilds_…`、`cross_contest_config_applies_…` |
| Workspace の切り替え・アプリの終了 | `return_home_keeps_…`（Home からの `shutdown`）。切り替えは終了と同じ経路（4.7） |
| 監視スレッドの異常終了 | `home_entry_rebuilds_…`（停止要求による終了で代用。パニックや Workspace ルートの置換による終了は未確認） |
| Windows の監視ハンドル | `stop_closes_every_directory_handle_…`、`confirmed_release_…`、`home_keeps_handles_…` |

## 7. 性能

### 7.1 画面遷移（リリース版、ON、中央値）

比較元 `p3_before.exe`（`3b11f19` の `git archive` を名前だけ変えてビルド）と比較先 `atc.exe` を、同じウォームの複製（176 Contest）で交互に計測しました（実測）。

| 指標 | P2 | P3 | 差 |
| --- | ---: | ---: | ---: |
| Home からの再 Open、ウォーム（`open`、5 回） | 381.7 ms（369.7〜411.7） | **34.4 ms**（34.0〜35.0） | −347 ms |
| Home からの再 Open、ウォーム（`cycles`、3 回 × 5 周の各周の中央値） | 417〜435 ms | **34.0〜35.0 ms** | |
| Home からの再 Open、新規の複製（3 回） | 366.2 ms | **34.2 ms** | |
| Home 復帰（`open`、5 回） | 72.9 ms（62.5〜75.4） | **3.5 ms**（1.9〜32.3） | −69 ms |
| Contest Open、ウォーム（5 回） | 394.8 ms（379.2〜398.7） | 414.1 ms（384.1〜429.1） | ばらつきの範囲（下記） |
| Contest Open、ウォーム（計測版、3 回） | 391.2 ms | 386.1 ms | |
| Contest Open、ウォーム（`cycles`、3 回） | 439.4 ms | 422.7 ms | |
| Contest Open、新規（3 回） | 1,641.6 ms（1,564〜1,985） | 1,629.3 ms（1,598〜1,695） | |
| 手動切り替え | 34.1 ms | 34.0 ms | 変化なし |
| OFF の Contest Open / 再 Open | 33.8 / 33.8 ms | 33.9 / 33.3 ms | 変化なし |
| Home からの終了（`q` からプロセス終了、ON、3 回） | 6.4 ms | 24.5 ms | +18 ms |

初回 Open の経路は変えていません（コード）。リリース版の 5 回では P3 が 19 ms 遅く、計測版と `cycles` では P3 が速いので、ばらつきと考えます（推測）。P2 の記録（364 ms）より両方とも約 30 ms 遅いのは、日や計測順序の違いと考えます（推測）。比較は同じ条件の交互計測だけで行います。

Home 復帰の P3 の値のうち 32.3 ms と 14.6 ms の回は、Home 入りの時点で定期照合の処理単位か通知のバッチを処理中だったためと考えます（推測。監視スレッドは 1 ターンに 1 コマンドを処理する）。

Home からの終了は、P2 では Home に監視がないので何も止めません。P3 では監視スレッドの停止（登録 176 件を外し、解放を確認）と、ワーカーの停止を含みます。Contest 表示中からの終了（P2 でも監視の停止を含む）はこの計測にはありません。

### 7.2 再 Open の内訳（計測版、中央値、3 回）

| 処理 | P2 | P3 |
| --- | ---: | ---: |
| Enter から操作可能まで（`confirm_to_usable`） | 382.9 ms | 33.8 ms |
| セッションの開始（`session_start`） | 351.5 ms | 2.5 ms |
| 監視の初期化（`workspace_initialize`） | 348.8 ms | なし |
| 基準指紋（`baseline_pass`） | 208.1 ms | なし |
| 通常ファイルのオープン（`regular_open_nofollow`） | 3,519 回 | 227 回 |
| ソースの読み込み（`source_read_and_sha256`） | 1,176 回 | 0 回 |
| ソースの指紋（`source_stamp`） | 2,856 回 | 0 回 |
| Contest の診断（`diagnose_owner`）、索引への追加（`add_contest`） | 172 回、172 回 | 0 回、0 回 |
| `RunContext` の作成（`run_context_create`） | 172 回（38.1 ms） | 0 回 |
| notify の登録 | 176 件（13.3 ms） | 0 件 |
| 表示の準備（`prepare_display_background`） | 6.6 ms | 7.1 ms |
| 表示の読込（`load_display_input`） | 9.4 ms | 9.7 ms |
| 接続の検証（`attach_validation`、サンプル検査を含む） | 2.4 ms | 2.4 ms |

P3 の 227 回のオープンは、表示する Contest の準備と読込（マニフェスト、サンプル、Stress、User Input）と接続の検証で、P2 の再 Open にも同じ分が含まれます。世代の更新（`renewed` と登録 172 件）は Home 入りの処理で、計測版の区間には含めていません。Home 復帰の時間（7.1）に含まれます。

### 7.3 保存から実行まで（計測版、ウォーム、中央値、3 回）

| 保存 | P2 受付 / Sample Test 開始 | P3 受付 / Sample Test 開始 |
| --- | ---: | ---: |
| 非表示の Contest への最初の保存（9 回） | 180.7 / 181.0 ms | 178.5 / 178.7 ms |
| 同じ非表示の Contest への 2 回目（3 回） | 178.8 / 179.1 ms | 175.0 / 175.5 ms |
| 表示中の Contest への保存（6 回） | 176.9 / 177.2 ms | 181.7 / 182.0 ms |

固定窓（150 ms）を含みます。差はばらつきの範囲です（受付の経路は変えていない。コード）。

### 7.4 資源（ON、ウォーム、`cycles`、中央値、3 回）

アイドルは 10 秒の窓、CPU は 1 論理 CPU を 100% とする値です。

| 指標 | P2 | P3 |
| --- | ---: | ---: |
| Home（Contest を開く前） | CPU 0.2%、2.1 MiB、ハンドル 122、スレッド 4 | 同じ |
| Contest 表示中 | CPU 0.8%、11.6 MiB、ハンドル 478、スレッド 8 | CPU 0.9%、11.6 MiB、ハンドル 478、スレッド 8 |
| Home 中（1〜5 周目） | CPU 0.0〜0.2%、2.5〜4.2 MiB、ハンドル 122、スレッド 1 | CPU 0.6〜3.9%、12.1〜13.0 MiB、ハンドル 477、スレッド 4 |
| 再 Open の直後（1〜5 周目） | 11.9〜12.4 MiB、ハンドル 478 | 12.1〜13.1 MiB、ハンドル 478 |
| Contest 表示中のアイドル（`runtime`、30 秒） | CPU 1.9%、12.1 MiB、スレッド 5 | CPU 1.8%、11.6 MiB、スレッド 5 |

Home 中の増加は、監視スレッド・notify のサーバー・実行ワーカーと、Contest 表示中と同じ索引・登録を保つ分です。CPU の増加は 15 秒ごとの定期照合（全ソースの指紋、1 回あたり約 200〜400 ms の CPU）で、10 秒の窓に照合が入るかどうかで 0.6% と 3.9% に分かれます。30 秒平均では Contest 表示中の約 1.8% と同じ水準と考えます（推測。Home 中の 30 秒窓は計測していない）。

**繰り返しによるリーク（30 周、アイドル 1 秒、ON、各 1 回）**

| 指標 | P2 | P3 |
| --- | ---: | ---: |
| 再 Open（1 → 30 周目） | 405.8 → 510.7 ms | 34.7 → 33.6 ms |
| 再 Open の直後の Private Bytes（1 → 30 周目） | 12.0 → 13.1 MiB | 11.5 → 12.6 MiB |
| Home 中のハンドル（1 → 30 周目） | 122 → 122 | 477 → 477 |
| 再 Open の直後のハンドル | 478 → 478 | 478 → 478 |
| 終了時間 | 9.0 ms | 17.3 ms |

ハンドルとスレッドは増えません。メモリは両方とも 30 周で約 1.1 MiB 増え、P3 に固有の増加はありません。P2 では Home 中の Private Bytes が周ごとに増えて 11.5 MiB に達し、確保したメモリをアロケーターが OS に返さないことによると考えます（推測）。

### 7.5 OFF

OFF の Open・再 Open・Home 復帰・終了は変化なし（7.1、`cycles` の OFF 各 1 回: 再 Open 33.1〜34.8 ms、Home 中ハンドル 123、スレッド 2）。OFF では監視基盤を作らない契約を保っています。

## 8. 全回帰（Windows、PowerShell）

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功。警告 1 件（`folder_selection.rs` の未使用フィールド。P2 と同じ既存の警告） |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告 13 件（重複を除く）。`3b11f19` の `git archive` の複製で実行した clippy と、ファイルと種類が完全に一致（新しい警告なし）。作業中に P3 で 1 件（`useless_conversion`）を出したが修正した |
| `cargo test --locked --all-features --no-fail-fast` | 成功。本体 2,285 件成功・15 件 ignored・失敗 0。統合テストもすべて成功 |
| `cargo build --locked --release` | 成功 |
| `git diff --check` | 成功（改行コードの変換の通知のみ） |

## 9. macOS への影響

- 変更は監視スレッドの状態（`suspended`、吸収、再開）と `WorkspaceRuns` のライフサイクルで、プラットフォームに依存しません（コード）。FSEvents の経路（`replace_registrations`、`require_new_write` の既定値、ctime だけの変化の除外）は変えていません。吸収は macOS の ctime の除外より後で行うので、属性だけの通知で基準指紋が書込時刻ごと変わることはありません
- `confirm_released` は Windows・Linux だけで、`release_registrations` は macOS では何もしません（FSEvents はディレクトリハンドルを持たない）
- Home 中も FSEvents のストリームを保つので、Home 中のアイドル CPU とメモリが増えます（未計測）。FSEvents の合体した後着通知は、吸収で `require_new_write` を立てるので、同じ書込時刻なら再 Open 後に実行しません
- 追加したテストのうち、通知の欠落を模擬するもの（`a_lost_home_…`、`native_callbacks_…`）は Windows・Linux だけ、ハンドルのテスト 3 件は Windows だけです。ほかは macOS でも実行されます
- **未検証**: macOS での型検査と全回帰。P2 と同じく、この環境では `aws-lc-sys` のビルドに Apple のツールチェーンが必要で実行できません。macOS では少なくとも `commands::workspace_watch`、`commands::watch_tui`（`workspace_home_lifecycle`、`saved_view`）を実行し、[検証手順](cross-contest-watch-validation.md) の Home 復帰・再 Open を確認する必要があります

## 10. P4 への引き継ぎ

### 10.1 残っている初回 Open の内訳（ウォーム、176 Contest、計測版の中央値。7.2 の P2 列と同じ経路）

| 処理 | 時間 | 回数 | 実行するスレッド |
| --- | ---: | ---: | --- |
| Enter から操作可能まで | 約 390 ms | | |
| 監視の初期化（UI はこの完了を待つ） | 約 350 ms | 1 | 監視スレッド |
| └ 基準指紋（`baseline_pass`） | 約 210 ms | 2,856 候補、1,176 読み込み | 同上 |
| └ 索引への追加（`add_contest`）: 診断 約 54 ms、`RunContext` の作成 約 38 ms ほか | 約 103 ms | 172 | 同上 |
| └ 探索（`workspace_discovery`）、notify の登録 | 約 15 ms、約 14 ms | 1、176 | 同上 |
| 表示の準備・読込・接続の検証 | 約 20 ms | | 準備スレッド、UI、監視スレッド |

新規の複製（初めて開くファイル）では基準指紋が約 1.1 秒になり、Defender の検査が大半と考えます（P2 の記録。推測）。

### 10.2 大規模な単一 Contest（実測、合成、各 3 回または 2 回）

典型90（90 問）と鉄則（約 150 問）の規模の合成 Contest（各問題 3 サンプル、全問題に Python のソース）を、小さい Contest 1 つと同じ Workspace に置いて計測しました（`target/perf-p3/e2e/large.py`、計測版 `p3_after_probe.exe`）。問題名・サンプルは合成で、実際の Contest の内容ではありません。

| 指標 | 値 |
| --- | ---: |
| 150 問の Contest の初回 Open（中央値、3 回） | 691.8 ms |
| └ 表示対象の検査（`inspect_display_target`。サンプルを含む） | 121.0 ms |
| └ 表示のサンプル読込（`load_display_samples`、300 回） | 114.1 ms |
| └ 接続時の Contest 単位のサンプル検査（`deferred_sample_check`、監視スレッド） | 67.2 ms |
| └ 監視の初期化（3 Contest、基準指紋 482 候補） | 50.5 ms |
| 150 問の Contest への Home からの再 Open | 571.5 ms |
| 150 問から 90 問への手動切り替え | 328.4 ms |
| 非表示の大規模 Contest への最初の保存: 受付まで（固定窓 150 ms を含む） | 577.7 ms |
| └ その間の Contest 単位のサンプル検査（初めて読むサンプル、監視スレッド） | 399.8 ms |
| 同じ Contest への 2 回目の保存: 受付まで | 167.4 ms |

- **P3 の再 Open の 50 ms は小さい Contest に限る**。大規模 Contest では再 Open の大半が表示の準備（サンプルの検査と読込）で、監視基盤の維持では短くならない。表示用の検査・読込と、接続時の Contest 単位の検査で、同じサンプルを 3 回読んでいる（コード：`inspect_contest_target`、`load_watch_data`、`verify_watch_samples`）
- **監視スレッドの直列化**: 監視スレッドはコマンド・通知のバッチ・照合を 1 つずつ処理する。大規模 Contest の Contest 単位のサンプル検査（初めて読む場合 約 400 ms）、初期化（約 350 ms）、`add_contest`（分割しない）、Home 入りの世代の更新の間は、ほかの保存の受付と UI からのコマンド（Open、Home 入り）が待つ。指紋の照合は 2 ms ごとに区切るが、これらは区切らない

### 10.3 P4（背景での初期化）の設計に必要な点

- **UI を初期化の完了で待たせない**: 表示する Contest を先に登録し（登録 → 基準指紋の順は保つ）、その世代で表示に接続する。残りの Contest は背景で順に登録する。Ready を「全 Contest の初期化の完了」から「表示する Contest の登録の完了」に分ける
- **処理の単位と優先度**: 監視スレッドの 1 ターンを、コマンド → 確定した通知のバッチ → 初期化の小さな単位 → 定期照合の順にする。初期化の単位は Contest ではなくソース（基準指紋）または一定の時間で区切る。150 問の Contest は基準指紋だけで数十 ms（上の 3 Contest で 46 ms）かかるので、Contest 単位では大規模 Contest が UI と保存を待たせる
- **Contest 単位のサンプル検査**: 大規模 Contest で数百 ms かかり、監視スレッドで行うと全体の受付が止まる。案は (a) 検査を別スレッドに移し、その Contest への保存だけを検査の完了まで保留する、(b) 問題ごとに区切って行う、(c) 表示の準備で検査したサンプルの結果を接続時の検査に使う（同じ世代・ディレクトリ実体・マニフェストの場合だけ）。(a) は受付順の契約（受付番号は監視スレッドの処理順）に関わる。保留した保存に通知の時点で番号を付けるか、検査の完了時に付けるかを決める必要があり、自動表示の候補の順序も変わりうる。(b) は P1 の「Contest 単位で拒否する」契約は保てるが、検査中の保存の扱いは (a) と同じ問題になる。契約を変える場合は確認が要る
- **初期化中のコマンド**: P3 の `Suspend`・`Open` は初期化の完了後にしか届かない（`start` が Ready を待つ）。背景化すると、初期化の途中（`unstamped` が残る、`add_contest` の途中）で届く。Home 入りは途中の索引で全世代を失効・更新し、残りの初期化を受付停止（吸収）のまま続ける必要がある。Open は、対象の Contest がまだ登録されていなければ、その Contest を先に登録する
- **初期化中の保存**: P2 の契約（登録より前の書き込みは基準指紋に含まれて実行しない。登録から基準指紋までの書き込みは通知が届けば実行）を Contest ごとに適用する。背景の初期化が長くなるほど「登録前」の期間が Contest ごとにずれ、まだ登録していない Contest への保存は実行されない。利用者に見える違いになるので、状態行で初期化中を示すかを決める
- **大規模 Contest の表示の準備**: 表示の準備（検査・読込）は Open の準備スレッドで行われるが、UI は完了を待つ。P4 で背景の初期化を進めても、大規模 Contest の Open と再 Open は約 0.5 秒残る。サンプルの読み込みの共有（上の (c)）か、表示を先に出して結果の欄を後で埋める方式を検討する
- **P3 で保つもの**: 受付停止・吸収・再開の境界（監視スレッドの処理順）、`RunScope` による実行セッションの分離、`saves_from` による自動表示の境界、停止時のハンドルの解放の確認
- **計測**: `bench.py open`・`runtime`・`cycles` と `large.py` の合成 Contest を使う。`runtime` は `A.py` を保存するので、大規模 Contest の最初の問題の番号を `A` にしている

## 11. 未検証事項

- macOS・Linux での実行（9 章）
- 実際のバッファのあふれによる Home 中の通知欠落（テストでは受信済みの通知を捨てて模擬）
- 監視スレッドのパニック・Workspace ルートの置換による Home 中の終了（停止要求による終了で代用）。Windows では監視中のディレクトリの祖先である Workspace ルートを atc の実行中に rename できない（12.2 で確認）ので、ルートの置換は Contest 表示中・Home 中とも起きにくい
- `confirm_released` がない場合のハンドルの競合（4.5。この環境では再現しなかった）と、notify のサーバースレッドが取り消した読み取りの完了を待ち続ける状況（5 秒の上限は実際には発動させていない）
- Global Home を経由して開いた Workspace の終了（12.2。Workspace Home から Global Home へ戻る操作はない）
- 再開時に全ソースを読み直す案（4.3。分析のみ）
- Home 中の 30 秒以上のアイドル CPU、長時間（数時間）の Home 滞在
- 計測は 3〜5 回で、リークの確認は各 1 回（30 周）。大規模 Contest の計測は合成データで 2〜3 回

## 12. 最終確認（追補）

方針（Home での監視基盤の維持、`RunWorker` の再利用、`RunScope` による実行セッションの分離、Home 中の資源の増加、Windows での祖先ディレクトリの移動の制限、Home 前後の限定的な非保証）を採用する前提で、以下を確認しました。

### 12.1 別プロセスの `atc refresh`・`atc migrate`（実測、3 回）

ConPTY 上で実際の TUI（リリース版、Cross-Contest Watch 有効、隔離した `APPDATA`・`LOCALAPPDATA`）を起動し、Contest を開いて Workspace Home に戻った状態（監視基盤を保持）で、別プロセスから CLI を実行しました。Workspace は一時ディレクトリに作り、配置ルール（`^abc` → `group`）、合成 Contest 2 つと、旧形式の `abc466`（migrate のテストと同じ、マーカーなし）を置きました。取得はオフラインの fixture（`ATC_FIXTURE_DIR`）です。手順は `target/perf-p3/e2e/scenario.py`。4 回実行し、最初の 3 回は部分的な解除の確認（12.3）を外す前のビルド、最後の 1 回は最終版のビルドで、結果はすべて同じでした。

| 操作（Home 中、別プロセス） | 結果（3 回とも同じ） |
| --- | --- |
| `atc migrate -c abc466 --yes` | 成功（終了コード 0）。バックアップを作り、`tests/A/sample-1.in` と `.atc/contest.toml` を配置。監視ハンドルによる rename の失敗なし |
| `atc refresh -c abc466 --force` | 成功。`tests` とマニフェストを置換 |
| `atc refresh -c abc466 --force`（fixture なし。取得の失敗） | 失敗（終了コード 1）。`.atc` と `tests` の全ファイルの SHA-256 が実行前と一致（データを保持） |
| `atc migrate -c abc466 --yes`（2 回目） | 成功。`local data healthy; migration skipped` |
| その後の再 Open と `abc466` への手動切り替え、保存 | 新しいマニフェストの 3 サンプルで Sample Test を実行（`0/3 AC`。ソースは入力を出力するだけなので WA が正しい） |

古い登録と `RunContext` を再利用しないことは、次の経路で決まります（コード）。migrate の前の `abc466` はマニフェストがなく索引にない。migrate の後の照合で新しく登録し、refresh の置換でマニフェストの実体が変わると旧世代を失効させて新しく登録する。再 Open の接続は `revalidate`・`matches_view`・サンプル検査を通る。単体のテスト（`home_keeps_handles_that_allow_moving_deleting_and_replacing_contest_data`、`home_topology_changes_are_reconciled_and_reopen_rejects_retired_contests`）と合わせて確認しました。表示する前に失効した世代の結果は `RunResultStore` から消え、新しい世代の結果だけが表示されました。

### 12.2 実際の TUI での一連の動作（実測、3 回）

同じ実行で、次を画面の内容とプロセスの状態で確認しました。

| 手順 | 結果 |
| --- | --- |
| Contest Open（`abc900`） | 41 ms で表示 |
| 保存と実行 | `1/1 AC` を表示 |
| Home 復帰 | 31 ms |
| Home 中の保存（`abc901` の新しいソース、`abc900` の変更と Atomic Save） | 画面は Home のまま |
| Home 中の Workspace の移動 | `group`（配置先の親）の rename は失敗（Windows のエラー 5）、Workspace ルートの rename は失敗（エラー 32）。4.5 の制限どおり |
| 別プロセスの CLI | 12.1 |
| 再 Open（`abc900`） | 33 ms。3 秒後もヘッダーは `Idle`、問題の行に結果なし。Home 中の保存（WA になる内容）は実行されず、`abc901` へも切り替わらない |
| 再 Open 後の保存（`abc901` に Home 中と同じ内容を再保存） | 新しい書き込みとして受け付け、`abc901` に自動で切り替わって `1/1 AC` |
| Home に戻って `q` | 約 36 ms でプロセスが終了（終了コード 0） |
| 終了の直後の Workspace の移動 | `group` と Workspace ルートの rename がともに成功 |

**Global Home への復帰**: Workspace Home の出口は `q`（アプリの終了）と Contest を開くことだけで、Global Home へ戻る操作はありません（コード：`HomeExit`。TUI ガイド「Workspace Home の `q` は終了です」）。Global Home から Workspace を開いた場合も、Workspace の実行が終わるとアプリが終わり、同じ `WorkspaceRuns::shutdown` を通ります（コード：`run_application_locations_with`、`run_bare_application_with`）。Global Home を経由する起動は、フォルダ選択のダイアログが必要なため実機では確認していません。

### 12.3 Windows のハンドル解放の確認（最終確認、notify 8.2.0 のソース）

| 項目 | 確認内容 |
| --- | --- |
| `unwatch` と `configure` の処理順序 | どちらも同じ `Sender<Action>`（crossbeam の unbounded）でサーバースレッドに送られ、サーバーは `try_recv` で到着順に処理する。同じスレッドから `unwatch` の後に `configure` を送るので、`configure` の応答の時点で、それより前の全 `Unwatch` の `stop_watch`（`CancelIo` → `CloseHandle` → 完了の待機）は終わっている |
| 全対象のハンドルが閉じる条件 | (1) 登録に成功したパス（`installed` に記録）を、登録と同じ表記で `unwatch` する（notify の索引はパスの完全一致。一致しなければ何もせず、エラーも返さない）、(2) `configure` が `Ok` を返す。登録に失敗したパスは notify がハンドルを閉じて返している（コード）。notify が自分で外した登録（ディレクトリの削除などで `ERROR_ACCESS_DENIED` やその他のエラーを受けた場合）は、それより前に `stop_watch` 済みか、同じ順序の上で処理される |
| `configure` の失敗 | サーバースレッドが終了していると送信か応答の受信が失敗し、すぐにエラーになる。ハンドルの解放は保証せず、監視の停止の結果（`WorkspaceWatcher::stop`）としてエラーを返す。終了時はアプリのエラーとして報告し、Home から開く時点の作り直しではその Open のエラーになる（次の Open は新しい監視で始まる）。`unwatch` が失敗した場合は `configure` を送らずエラーにする |
| 無期限に待たないこと | サーバースレッドは `stop_watch` で取り消した読み取りの完了を期限なしで待つ（`WaitForSingleObjectEx(…, INFINITE, …)`）。ローカルのディスクでは取り消しはすぐ完了するが、上限はない。そこで P3 の最終版では、全登録の解除と確認を `WorkspaceFileWatcher::close` が別スレッドで行い、監視スレッドは最大 5 秒だけ待つ。超えた場合はエラー（`TimedOut`）にして停止を続け、補助スレッドは終わるかプロセスの終了で終わる。監視スレッドがパニックで終わった場合はこの処理を通らず、`join` はすぐ返る（解放は確認しない） |
| 完全停止と部分的な解除 | 完全停止（終了、OFF・`[runner]` の変更・異常の検出による作り直し）は上記の条件で解放を確認する。**稼働中の部分的な解除（Refresh の一時停止、Contest の移動・削除）では確認しない**ことにした。最初の P3 では確認していたが、(1) atc は部分的な解除の後に、外した登録の祖先を rename しない（Refresh・Migrate は Contest ディレクトリの中の項目だけ、12.1 で別プロセスも確認）ので、確認に使い道がない、(2) 確認すると、サーバースレッドの停滞が監視スレッドの停滞になり、UI の要求（Open、Home 入り）が期限なしで待つ。P2 では部分的な解除は待たなかったので、この確認は新しい無期限の待ちを持ち込むことになる。部分的な解除は P2 と同じ扱い（待たない）に戻した |

バリアなしでの失敗の再現は 200 回で行い、再現しませんでした（4.5）。今回は追加の反復はしていません。

### 12.4 Home 前後の保存の契約の表現

「Home 中の保存は実行しない」を、次のように分けて記載しました（1 章、4.2、4.3、INVARIANTS、Testing ガイド）。

- Home にいる間は Sample Test を実行しない（保証）
- Home 中の保存を再 Open 後にも実行しないのは、再開までに監視スレッドが吸収した保存に限る（保証）
- 吸収していない保存は、遅れて届いた通知なら実行して自動表示の候補にもなり、通知が欠けていれば回収として実行する（非保証。表示は切り替えない）

Testing ガイドの「Home にいる間の保存先は表示しません」は、遅れて届いた通知では表示しうるので、条件付きに直しました。再開時の全ソースの読み直しについては 4.3 に分析を書き、「遅延通知も確実に解決できる」とは記載していません。

### 12.5 追補での変更と回帰

| 変更 | 内容 |
| --- | --- |
| [watcher.rs](../../src/watcher.rs) | `WorkspaceFileWatcher::close`（全登録の解除と確認を別スレッドで行い、5 秒で打ち切る） |
| [workspace_watch.rs](../../src/commands/workspace_watch.rs) | `release_registrations` が `close` を使う。`update_registrations` の確認をやめた |
| 文書 | INVARIANTS の Workspace Home・非保証・Windows の監視ハンドル、ARCHITECTURE、Testing ガイド、本書 |

監視・TUI のテスト（`commands::workspace_watch`、`commands::watch_tui`、`watcher::`）178 件を 2 回実行し、すべて成功しました。clippy の警告は 13 件（重複を除く）で変わらず、新しい警告はありません。重大な問題はなかったので、全回帰と性能の再計測は繰り返していません（8 章と 7 章の結果は、部分的な解除の確認をやめた点を除いて同じ実装に対するもの）。
