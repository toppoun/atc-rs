# Windows Cross-Contest Watch 性能改善 P4A

開発者向けの実装・検証記録です。2026-12-02、Windows 11 Home（build 26200）x86_64、Ryzen 7 9800X3D、ローカル NTFS（D:）、Microsoft Defender のリアルタイム保護が有効（設定は変更していない）、管理者でない Medium のトークン、rustc 1.97.1、Python 3.14.4。計測条件と手順は [P0・P1](windows-cross-contest-performance-p0-p1.md) の 2 章と同じです。

- 比較元: `a1cb3ce`（P3 を含む HEAD）
- 比較先: 比較元に P4A を加えた作業ツリー（未コミット）
- 根拠の区別: **実測**は今回の実行結果、**コード**はソースの記述、**推測**は未確認の解釈
- 計測ログと Workspace の複製は `target/perf-p4a/` にあります（Git 管理外）。計測順序は `target/perf-p4a/run_all.sh` と `run_rest.sh`

P4 は P4A（優先度付きの背景での初期化）、P4B（サンプル検査の監視スレッドからの分離）、P4C（表示準備の重複 I/O の削減）に分けました。本書は P4A だけを扱います。

## 1. 結論

- **採用した設計**: `WorkspaceWatcher::start` が待つのは、Workspace 全体の探索、Contest ごとの所有・経路・振り分けの衝突の確認と、ディレクトリの登録（Windows・Linux では全 Contest）までに縮めた。Contest の索引（診断、`RunContext`、世代の登録、ソースの関心）と基準指紋は、監視スレッドの上で背景で進める。開く Contest は、Open（`attach`）の処理の中で先に索引と基準指紋を済ませてから表示に接続する。画面は、開いた Contest の監視・実行の準備が済んでから描く。「画面は出たが操作できない」状態はない
- **処理の単位**: Contest 1 件の索引か、ソース 1 件の基準指紋。約 2 ms ごとに区切り、その間に UI のコマンド、確定した通知のバッチ、照合を処理する。新しいスレッドは作らない
- **未索引の Contest への保存**（Windows・Linux）: ディレクトリは Ready 前に登録済みなので、通知は届く。その Contest を索引するまで到着順のまま保留し（`WorkspaceInbox::early`）、索引の時点で通常通知として受付に回す。保留中の通知がある Contest は、次の通知のバッチより前に索引するので、受付順と最新保存先への自動切り替えは保たれる
- **効果（実測、リリース版、ウォーム、176 Contest）**: 初回 Open（Enter から Contest 画面の描画まで）は **395.5 → 72.7 ms**（5 回の中央値、すべて 80 ms 未満）。目標の 100 ms 以内を満たす。全 Contest の監視準備の完了は Enter から約 0.57〜0.66 s（P3 の初回 Open の完了より約 50 ms 遅い）。初めて開くファイルでは初回 Open が 2,716 → 90 ms。再 Open は 34.8 ms（目標 50 ms 以内を維持）
- **大規模 Contest**: 実 Workspace の `tessoku-book`（151 問）の初回 Open は 1,020 → 709 ms。残りの約 0.7 s は表示の準備（P4C の対象）。背景の初期化の 1 単位の最大は中央値 3.5〜5.7 ms（最大の観測値 16.4 ms）で、大規模 Contest の初期化が通知や UI の要求を長く待たせることはなくなった
- **新しい非保証**: 未索引・基準指紋待ちの Contest で通知が欠けた（あふれを含む）書き込みは、その Contest の開始状態になり実行しない。P2 の「基準指紋より前の欠落」と同じ境界だが、Ready 後も各 Contest の基準指紋まで残る（約 0.5 s、初めて開くファイルでは数秒）。macOS では、未索引の Contest は基準指紋の後に登録するので、登録より前の書き込みは実行しない（未検証）
- **P3 の最終確認**（2 章）: 5 秒のタイムアウトは停止の成功として扱われていない。追加の修正はしていない

## 2. P3 の最終確認: ハンドル解放待ちのタイムアウト

`WorkspaceFileWatcher::close` は、全登録の解除と `configure` による確認を補助スレッド（`atc-watch-release`）で行い、5 秒で `TimedOut` を返します（コード）。呼び出し側を追跡しました。

| 確認項目 | 結果（コード） |
| --- | --- |
| タイムアウトを成功として扱わない | `release_registrations` の `Err` は監視スレッドの結果（`result.and(cleanup).and(released)`）になり、`WorkspaceWatcher::stop` の `Err` になる。終了（`WorkspaceRuns::shutdown`）はアプリのエラーとして報告する。Home から開くときの作り直し（`prepare_home_entry` → `stop_workspace_runs`）は、その Open のエラーになり、`start_home_entry` が `enter_home` を呼ぶ（監視はもう `None`）。新しい監視はその Open では作らない |
| 古い基盤と新しい基盤の重複 | 監視スレッドは join 済みで、索引・世代・受付箱は破棄されている。残るのは補助スレッドが持つ notify のバックエンドだけで、その受付箱は誰も読まない。次の Open は新しい監視を作るが、古い通知が新しい索引に入る経路はない。残るのは古いハンドルによる祖先の rename の制限だけ |
| 解放を必要とする操作 | atc は監視中のディレクトリの祖先を rename しない（P3 12.3）。解放の確認を前提に進む atc の操作はない。外部の rename は失敗するだけで、データは変わらない |
| 補助スレッドの寿命 | detach される。notify のサーバースレッドが取り消した読み取りの完了を待ち続けると、補助スレッドとハンドルはプロセスの終了まで残る。Open の失敗のたびに 1 本ずつ増えうるが、利用者の操作の回数で上限がある。`spawn` の失敗はその場でエラーになる（バックエンドは `Drop` で停止を依頼するだけ） |
| 監視スレッドが既に終了していた場合 | `prepare_home_entry` は終了済みの監視の停止エラーを Open のエラーにしない（P3 の設計）。この場合も古い索引は使わない |

問題はなく、変更していません。実際にタイムアウトさせた確認は、P3 と同じくしていません（11 章）。

## 3. 現行実装の依存関係（P3 まで）

P3 までの `WorkspaceWatcher::start` は、監視スレッドの `initialize`（= `reconcile`）の完了を待っていました。`reconcile` は次を 1 回で行います（コード）。

1. Workspace ルートの実体の確認と探索（`BatchWorkspace::scan_watch`。配置ルールと所有の照合）
2. 経路（`watch_route`）の解決。衝突・所有の不一致はここで診断になる
3. 既存世代の経路・マニフェストの照合と失効
4. 新しい経路ごとに `add_contest`（`diagnose_watch_contest`、`build_watched_sources`、`RunContext::from_watch_route`、`register_shared`）
5. 関心の設定、notify の登録（Windows・Linux）
6. 全ソースの基準指紋（`take_baselines`）

UI は 1〜6 の完了を待ち、続く `attach_view` で表示する Contest を接続していました。全 Contest の完了が必要だったのは 4〜6 で、表示する Contest の接続に必要なのはその Contest の 4 と 6、Workspace 全体で先に必要なのは 1〜3 と 5（登録）だけです。1〜2 は Workspace 全体を見ないと衝突・所有を判定できないので、遅らせていません。

## 4. 初期化のアーキテクチャ

### 4.1 流れ

| 段階 | 処理 | スレッド | UI が待つか |
| --- | --- | --- | --- |
| Ready | 探索、所有・経路・衝突の確認、既存世代の照合、ルート・配置先の親・全 Contest ディレクトリの登録（Windows・Linux）、未索引の経路を `pending` に入れる | 監視スレッド | 待つ（`start`） |
| Open | 対象を索引（`index_pending`）し、残りの基準指紋を読む（`take_baselines_of`）。macOS はここで登録。所有・マニフェスト・サンプルを検査して接続 | 監視スレッド（`attach` コマンド） | 待つ（`attach_view`） |
| 表示 | Contest 画面の描画。この時点で対象は監視・実行の準備済み | UI | — |
| 背景 | 残りの Contest を ID 順に索引し、基準指紋を 1 ソースずつ読む。保留中の通知がある Contest を先に索引する | 監視スレッド（`advance_initialization`、`index_notified`） | 待たない |
| 全体完了 | 状態行の表示を消し、索引した Contest へ警告を送り直す（`publish_status`）。macOS は登録の照合を予約 | 監視スレッド | — |

`WorkspaceWatcher::start` の呼び出し元（`WorkspaceRuns::open_workspace_registration`）と `ContestSession`、`RunWorker`、`RunContext`、`SavedViewSwitch` の流れは変えていません。新しいコマンドもありません（テスト用の `Initialized` を除く）。

### 4.2 監視スレッドの 1 ターン

`run_turn` は次の順で処理します（コード）。

1. コマンドを最大 1 件（Open、Home 入り、Refresh の一時停止・再開）
2. 保留中の通知がある未索引の Contest の索引（`index_notified`）
3. 固定窓を過ぎた通知のバッチ
4. 期限に達した配置・マニフェストの照合
5. 背景の初期化の 1 単位（`advance_initialization`、約 2 ms）
6. 指紋照合の 1 単位（P2 から同じ、約 2 ms）

初期化の作業が残っている間は、コマンドの待ち受け（20 ms のタイムアウト）をせずに次のターンへ進みます。作業がなくなれば従来どおり待ち受けます（busy loop にならない）。

### 4.3 処理の単位と時間予算

- 単位は Contest 1 件の索引か、ソース 1 件の基準指紋。各単位の後に経過時間を確認し、2 ms（`INIT_SLICE_TIME`）に達していればターンを終える
- 区切れないもの: Contest 1 件の索引（診断、`RunContext` の作成、世代の登録）と個々のファイル I/O。150 問の Contest の索引は 1 単位で、計測では背景の 1 単位の最大は中央値 3.5〜5.7 ms、最大の観測値は 16.4 ms でした（7.3）。単一の I/O の停止（ネットワークドライブなど）は時間分割では解決できず、そのターンの間は UI のコマンドも待つ
- 基準指紋は 1 ソースずつ読むので、大規模 Contest の基準指紋（実 Workspace の `tessoku-book` は 302 候補）は多数のターンに分かれる

### 4.4 優先度・切り替え・キャンセル

| 場合 | 扱い |
| --- | --- |
| 初回 Open | `start` が返った直後の `attach` で対象を索引する。背景のターンが先に 1 単位（約 2 ms）進むことはある |
| 準備済みの Contest への切り替え | 従来どおり（索引も基準指紋も済んでいる） |
| 未索引の Contest への切り替え | `attach` で索引し、全基準指紋を読んでから接続する |
| 基準指紋の途中の Contest への切り替え | 残りの基準指紋だけを読んでから接続する（`take_baselines_of`）。他の Contest の待ちは残す |
| 大規模 Contest の初期化中の切り替え | 背景の 1 単位の終わりで切り替えのコマンドを処理する。大規模 Contest の残りは後回しになる |
| 連続した切り替え | UI は `attach` の応答を待ってから次の切り替えに進むので、同時に未処理の要求は 1 件だけ。古い要求が新しい要求を上書きする経路はない |
| 保存による自動切り替え（`SavedViewSwitch`） | 保存を受け付けた Contest は索引済みで、その世代で表示を準備する。基準指紋の残りは背景で読む（接続時に読み切らない） |
| キャンセル・世代失効 | 停止要求は各単位の前に確認する。照合で消えた経路は `pending` から外れ、失効した世代のソースは基準指紋を読まない（世代と epoch で照合）。Refresh の一時停止は対象を `pending` からも外す |

優先度の明示的な変更（例: 最近使った Contest を先にする）はしていません。背景は Contest ID 順で、保留中の通知がある Contest だけを先にします。

## 5. Contest ごとの準備状態

| 状態 | 実体 | 登録（Windows・Linux） | 通常通知 | 定期照合 | 実行の受付 | 状態行 |
| --- | --- | --- | --- | --- | --- | --- |
| 未索引（未登録） | `pending` にある経路 | 登録済み（macOS は未登録） | 到着順のまま保留（`early`）。索引の時点で通常通知になる（macOS は届かない） | 対象外 | 索引の後 | 準備中に数える |
| 索引中 | `index_pending` の中（1 単位） | 登録済み | — | — | — | — |
| 基準指紋取得中 | `contests` にあり、`baseline_pending` のソースが残る | 登録済み | 受け付けて実行（登録から基準指紋までの書き込みと同じ） | そのソースの基準指紋の後だけ | 受け付ける | 準備中に数える |
| 実行受付可能 | 全ソースの基準指紋が済んだ | 登録済み | 受け付ける | 対象 | 受け付ける | 準備済みに数える |
| 初期化失敗 | 索引の失敗（診断・所有の不一致・`RunContext` の失敗） | 登録は残る | 保留中の通知を捨てる | 対象外 | しない | 全体から外れる。警告を状態行に出す（従来の診断と同じ） |
| 世代失効 | 照合・Refresh・移動・削除 | 外す・付け替える | 古い世代の通知は拒否 | 古い世代は拒否 | しない | — |

「未登録」の段階は、Windows・Linux では Ready より前（探索と登録の間）にしかありません。macOS では未索引の間ずっと未登録です。

状態行は初回の初期化の間だけ `Initializing watches: 42/172`（基準指紋まで済んだ Contest / 探索で見つかった Contest）を表示します。値は背景の 1 単位ごとに更新します。既存の `SavedViewSwitch` の状態（`saved_view_status`）を使い、保存先の切り替えの準備や失敗の表示がある間はそちらを優先します。モーダルや進捗画面は追加していません。

## 6. 初期化中の保存受付の契約

### 6.1 Windows・Linux

| 保存の時点 | 扱い | 根拠のテスト |
| --- | --- | --- |
| Ready より前（探索と登録の間） | 従来どおり、その Contest の開始状態（基準指紋）に含まれ、実行しない | P2 の `startup_` テスト |
| 開いた Contest（表示前に準備済み） | 通常どおり | `the_opened_contest_is_indexed_and_baselined_before_the_others` |
| 準備済みの Contest | 通常どおり | 同上、`a_large_contest_does_not_hold_admission_while_its_baselines_are_read` |
| 未索引の Contest（通知あり） | 保留し、索引の時点で通常通知として受付。自動表示の候補になる | `saves_to_a_contest_not_indexed_yet_run_in_arrival_order` |
| 基準指紋取得中の Contest（通知あり） | 通常通知として受付。そのソースの基準指紋は読み直さない | `a_save_while_a_contest_is_baselined_runs_once_and_passes_wait_for_the_baseline` |
| 未索引・基準指紋取得中の Contest（通知の欠落） | 開始状態に含まれ、実行しない（**非保証**） | `a_lost_notification_before_a_background_baseline_leaves_the_write_as_the_start_state` |
| 複数の Contest への連続保存 | 受付番号は処理順。保留中の通知がある Contest は次のバッチより前に索引するので、到着順が保たれ、最後の保存が自動表示の候補になる | `saves_to_a_contest_not_indexed_yet_run_in_arrival_order` |
| 索引に失敗した Contest | 保留中の通知を捨てる。次の照合で見つかれば再試行 | `a_contest_that_fails_to_index_is_reported_and_its_held_saves_are_discarded` |
| Home 中（初期化の途中） | 吸収。初期化は Home 中も続ける。再 Open は保留中の Contest を索引してから受信済みの通知を吸収する | `home_during_initialization_absorbs_saves_of_contests_indexed_later` |

維持した契約: 通常通知と回収の区別（回収では表示を切り替えない）、受付順（監視スレッドの処理順）、最新保存先への自動切り替え、手動切り替えの優先（`SavedViewSwitch` は変えていない）、後着通知の重複排除（`require_new_write`）、古い世代の拒否（epoch と `RunScope`）、通知欠落時の内容ベースの回収（基準指紋の後の書き込み）、所有・実体の確認（索引時の診断、受付前の `revalidate`・サンプル検査、物理実行前の検証）。未準備の Contest に対して、これらの確認を省いた実行はしません。

**保留の順序の限界（コード）**: 保留中の通知がある Contest の索引は、各ターンでバッチを取る前に行います。索引が固定窓（150 ms）より長くかかっても、索引してから同じターンのバッチを取るので順序は保たれます。例外は、そのターンの保留の確認とバッチの取得の間（同じスレッドの連続した処理で、索引をしなければ数 µs）に保留中の通知が届き、同じバッチに後から届いた別の Contest の通知が入る場合で、保留中の保存は次のターンに回り、受付番号が後になります。自動表示がその保存へ移ることがあります。索引に失敗した場合は、その保存は実行されません。

### 6.2 macOS（未検証）

FSEvents の登録は世代を付けて基準指紋の後に行う（P2 から同じ）ため、未索引の Contest は登録しません。背景で索引と基準指紋を済ませた Contest は、初期化の終わりの照合でまとめて登録します（`topology_dirty`。登録の更新は FSEvents のストリームの作り直しを伴うので、Contest ごとには行わない）。開く Contest は Open の中で照合して登録します。このため、Ready 後でも、ある Contest の登録より前の書き込みは、その Contest の開始状態になり実行しません。登録後の回収は従来どおり登録の更新が要求します。

## 7. 性能

比較元 `p4a_before.exe`（`a1cb3ce` を別の worktree でビルドし、名前だけ変えた）と比較先 `atc.exe` を、同じ複製で交互に計測しました（実測）。計測版は [instrument.py](../../tools/cross-contest-perf/instrument.py) で作った `p4a_before_probe.exe`・`p4a_after_probe.exe`。Workspace は実 Workspace の複製（176 Contest、1,464 問、1,261 ソース。実際の `typical90`（90 問）と `tessoku-book`（151 問）を含む）と、P3 の合成 Workspace（大規模 Contest 2 つと小さい Contest 1 つ、各問題 3 サンプル）です。全 Contest の準備完了は、新しい `bench.py init` で状態行から `Initializing watches` が消えるまでを計りました（P3 は表示の時点で完了しているので、表示の直後に消える）。

### 7.1 通常の Contest（ウォーム、リリース版、ON、中央値）

| 指標 | P3 | P4A | 回数 |
| --- | ---: | ---: | --- |
| 初回 Open: Enter から描画（= 操作可能 = 開いた Contest の監視準備完了） | 395.5 ms（387〜410） | **72.7 ms**（71〜80） | `open` 5 回 |
| 同上（`init`） | 528.1 ms | 103.8 ms（85〜110） | `init` 5 回 |
| 同上（`cycles`、`runtime`） | 433.8 / 448.3 ms | 82.4 / 90.5 ms | 各 3 回 |
| Enter から全 Contest の監視準備完了 | 592.6 ms（表示と同時） | 642.2 ms（567〜658） | `init` 5 回 |
| 同上（計測版のイベント `init-complete`） | — | 662.4 ms（511〜848） | 3 回 |
| 初期化中の手動切り替え（描画の直後、未索引の `abc084` へ） | 34.6 ms（初期化は完了済み） | 51.1 ms（37〜52） | 3 回。3 回とも初期化中 |
| 初期化中の Home 復帰 → 再 Open（別の Contest） | 10.1 → 35.6 ms | 12.9 → 36.8 ms | 3 回。3 回とも初期化中 |
| 初期化中の保存（描画の直後、未索引の `awc0153`）から受付まで（固定窓 150 ms を含む、計測版） | 176.9 ms（初期化は完了済み） | 160.5 ms（157〜165） | 3 回 |
| 手動切り替え（`open`、初期化の完了前後は区別しない） | 33.9 ms | 34.6 ms | 5 回 |
| Home からの再 Open | 33.9 ms | 34.8 ms | 5 回。目標 50 ms 以内を維持 |
| Home からの再 Open（`cycles`、5 周の各周の中央値） | 34.1〜35.5 ms | 33.4〜35.2 ms | 3 回 |
| Home 復帰（`open`） | 19.5 ms | 29.9 ms | 5 回（下記） |
| Home からの終了 | 40.5 ms | 40.4 ms | `init` 5 回 |
| OFF の Open / 再 Open | 33.8 / 33.4 ms | 33.7 / 33.6 ms | 5 回。変化なし |

- 初回 Open の 100 ms の目標は、`open` の 5 回（71〜80 ms）、`cycles`、`runtime` で満たしました。`init` の 5 回は中央値 103.8 ms で、2 回が 100 ms を超えました（109.8、110.1 ms）。`init` だけ遅い理由は確認できていません（同じ画面の判定。計測の順序、`init` は直前の実行の後に背景の初期化の CPU が重なる可能性。推測）
- 初期化中の手動切り替えの +16 ms は、切り替え先の索引と基準指紋、背景の 1 単位の待ち、背景との CPU の競合と考えます（推測）。P3 の初回 Open（約 400 ms）の間は、そもそも操作できませんでした
- `open` の Home 復帰が 10 ms 遅いのは、`open` が描画の直後に切り替えと Home 復帰を行い、まだ初期化中だったためと考えます（推測。Home 入りのコマンドは背景の 1 単位の後に処理する）。`init --during home`（12.9 vs 10.1 ms）と `cycles`（12.8〜25.8 vs 15.0〜26.1 ms）では差がありません
- 全 Contest の準備完了は P3 の初回 Open より約 50 ms 遅くなりました。同じ作業を UI と並行して 2 ms ずつ進めるためです。合計の処理時間（背景の単位の合計、計測版 536 ms）は P3 の `workspace_initialize`（474 ms）と同じ程度で、作業量は増えていません

### 7.2 初回 Open の内訳（計測版、ウォーム、中央値、3 回）

| 処理 | P3 | P4A |
| --- | ---: | ---: |
| Enter から描画 | 509.9 ms | 78.9 ms |
| 監視の開始を UI が待つ時間（`workspace_start_ui_wait`） | 474.0 ms | 41.7 ms |
| └ notify の登録（`notify_registration_batch`） | 25.8 ms（176 件） | 19.2 ms（176 件、全 Contest のディレクトリを含む） |
| 基準指紋（`baseline_fingerprint`） | 2,856 回、265.0 ms | 8 回、1.2 ms（開いた Contest だけ） |
| 索引（`add_contest`） | 172 回、138.1 ms | 2 回、1.5 ms（開いた Contest と、背景の 1 単位） |
| 診断（`diagnose_owner`） | 172 回、73.8 ms | 2 回、0.9 ms |
| 通常ファイルのオープン（`regular_open_nofollow`） | 3,519 回 | 248 回 |
| 表示の準備・読込・接続の検証 | P3 と同じ（約 10 ms） | 同じ |

計測版は計測の分だけ遅く、リリース版より P3 で約 110 ms、P4A で約 6 ms 長くなります。P4A の描画までに残る主な処理は、探索（約 15 ms）、ディレクトリの登録（約 19 ms）、表示の準備と読込（約 10 ms）です。

### 7.3 監視スレッドの占有（計測版、背景の 1 単位の所要時間）

| 環境 | 単位の数 | 1 単位の最大（中央値、3 回の値） | 単位の合計 |
| --- | ---: | --- | ---: |
| 通常（`abc083` を開く） | 220 | 5.7 ms（5.7、3.5、6.0） | 535.6 ms |
| 通常、描画の直後に保存 | 238 | 5.4 ms（16.4、5.4、4.7） | 578.5 ms |
| 大規模（`tessoku-book` を開く） | 147 | 3.5 ms（5.0、3.5、3.3） | 326.2 ms |

各単位には、計測のイベントの書き込み（ファイルへの追記 2 回）が含まれます。16.4 ms の 1 回は原因を特定していません（大規模 Contest の索引か、OS のスケジューリング。推測）。P3 では同じ作業（約 474 ms）が 1 つのコマンドの処理として監視スレッドを占有していました。

保存の受付（計測版、ウォーム、3 回、固定窓 150 ms を含む）は、非表示の Contest への最初の保存 192.2 → 173.3 ms、2 回目 167.2 → 165.5 ms、表示中の Contest 176.0 → 162.5 ms で、悪化していません（`runtime`。保存は Open の 5 秒後で、初期化は完了済み）。

### 7.4 大規模 Contest（ウォーム、リリース版、ON、中央値、3 回）

| 指標 | P3 | P4A |
| --- | ---: | ---: |
| 実 Workspace で `tessoku-book`（151 問、147 ソース）を開く | 1,020.1 ms | 709.1 ms |
| 続けて `typical90`（90 問）へ切り替え（P4A は初期化中） | 401.3 ms | 391.6 ms |
| 全 Contest の監視準備完了（Enter から） | 1,638.5 ms | 1,328.8 ms |
| 合成 Workspace（3 Contest）で `tessoku-book` を開く | 593.9 ms | 567.5 ms |
| 同、`typical90` への切り替え | 286.1 ms | 311.3 ms |
| 同、Home からの再 Open | 536.2 ms | 528.3 ms |

P4A で大規模 Contest の Open から外れたのは、他の 175 Contest の初期化（約 300 ms）だけです。残りは表示の準備（サンプルの検査と読込）で、合成 Workspace では P3 と同じです。これは P4C の対象です。

### 7.5 初めて開くファイル（新しい複製を毎回作る、リリース版、ON、3 回）

| 指標 | P3 | P4A |
| --- | ---: | ---: |
| 初回 Open | 2,715.9 ms（2,591〜2,861） | **89.7 ms**（85〜100） |
| 全 Contest の監視準備完了 | 2,757.4 ms | 2,934.7 ms（2,803〜4,265） |

初めて読むファイル（Defender の検査を含む）の基準指紋は背景に移り、Open は待たなくなりました。その代わり、全 Contest の準備には約 3 秒かかり、その間の未準備の Contest は 6 章の扱いになります。

### 7.6 資源（中央値）

| 指標 | P3 | P4A |
| --- | ---: | ---: |
| 描画の直後の Private Bytes / ハンドル（`open`） | 11.5 MiB / 471 | 7.7 MiB / 473（初期化中） |
| 全 Contest の準備完了後（`init`） | 11.5 MiB / 471 / スレッド 8 | 11.3 MiB / 471 / スレッド 8 |
| Contest 表示中のアイドル CPU（`cycles`、Open の直後の 10 秒） | 0.9% | 4.4% |
| Home 中（`cycles`、5 周） | CPU 1.1〜4.4%、12.4 MiB、ハンドル 470、スレッド 4 | CPU 0.6〜4.7%、12.3 MiB、ハンドル 470、スレッド 4 |

Open の直後の 10 秒の CPU は、背景の初期化（約 0.5 s の CPU）がその窓に入るので増えます（`runtime` の 5 秒窓では 0.9 → 12.1%）。作業量は P3 の Open と同じで、P3 では Open の前に消費していました。スレッドとハンドルは増えていません（背景の初期化は監視スレッドで行う）。

### 7.7 目標との対応

| 目標 | 結果 |
| --- | --- |
| 通常 Contest のウォームの初回 Open 100 ms 以内 | 達成（`open` 72.7 ms。`init` の 5 回では 2 回が 100 ms を少し超えた） |
| 通常 Contest の再 Open 50 ms 以内を維持 | 達成（34.8 ms） |
| 準備済み Contest の保存受付が著しく悪化しない | 達成（7.3） |
| 初期化中も UI 要求を処理できる | 達成（初期化中の切り替え 51 ms、Home 復帰・再 Open 13 / 37 ms。背景の 1 単位は通常数 ms） |

## 8. P3 との整合性

| 操作（初期化の途中） | 扱い（コード） | 確認 |
| --- | --- | --- |
| Home 復帰 | 索引済みの Contest に P3 の受付停止を適用（全世代の失効・更新）。未索引の Contest はそのまま。初期化は Home 中も続け、索引した Contest の世代は Home 中の世代として登録する。保存は吸収 | `home_during_initialization_absorbs_saves_of_contests_indexed_later` |
| Home からの再 Open | 保留中の Contest を索引し、受信済みの通知を吸収してから、対象を準備して接続し、受付を再開する | 同上、`home_rebuild_and_quit_during_background_initialization` |
| Workspace 離脱・アプリケーション終了 | 停止要求で背景の単位の前に抜け、全世代を失効し、全登録（未索引の Contest のディレクトリを含む）を外して解放を確認する | `stop_during_background_initialization_retires_and_releases_everything`、`home_rebuild_and_quit_during_background_initialization` |
| Config の変更 | Home から開く時点で両スレッドを停止・join して作り直す（P3 と同じ）。初期化の途中でも停止は単位の前で抜ける | `home_rebuild_and_quit_during_background_initialization` |
| Refresh・Migrate（表示中） | 一時停止で対象を `pending` からも外し、再開後の照合で `pending` に戻り、続く `attach` で索引する | `retired_and_paused_contests_leave_the_queue_and_resume_reindexes`、既存の `a_resumed_pass_rejects_refreshed_deleted_and_moved_registrations` |
| Contest の移動・削除 | 照合で `pending` から外れ、保留中の通知は関心の置き換えで捨てる。索引済みは従来どおり失効 | `retired_and_paused_contests_leave_the_queue_and_resume_reindexes` |
| Workspace ルートの変化 | 照合が監視スレッドを終える（従来どおり）。Home から開く時点で作り直す | 既存のテスト |
| 停止・失効後の古い初期化 | 停止後は単位を処理しない。失効した世代・epoch のソースは基準指紋を読まず、通知は拒否する | 上記 |

Home 中も初期化を続けることにしました。理由は、(1) P3 は Home 中も監視基盤を保つ方針で、止めると再 Open の準備が遅れる、(2) 初期化は 1 ターン約 2 ms に分かれ、Home の操作を待たせない、(3) 一時停止の状態を増やすと停止・再開の境界が複雑になる、ためです。Home 中の実行受付は P3 と同じく禁止です。

## 9. P4B・P4C への配慮

- **P4B（サンプル検査の分離）**: 受付番号は監視スレッドが受付を決めた時点で付ける（P4A でも保留中の通知は索引の時点で受付番号を得る）。検査を別スレッドに移す場合は、(a) 受付番号を通知の処理順で予約し、検査の完了を待ってから実行キューに入れるか、(b) 検査の完了時に番号を付けるかを決める必要がある。UI のコマンドと通知の処理（監視スレッド）と、実行キューの順序（`RunScheduler`）は別のものとして扱うこと。P4A の 1 単位の上限は検査を含まない（索引ではサンプルを読まない）
- **P4C（表示準備の重複 I/O）**: 表示の準備（`inspect_contest_target`、`load_watch_data`）と接続時の検査（`verify_watch_samples`）は P4A で変えていない。再利用する場合は、同じ世代・ディレクトリ実体・マニフェストに限ること。P4A の索引は `RunContext` を作るだけでサンプルを読まないので、索引の結果を表示のキャッシュに使うことはできない

## 10. 実装

| ファイル | 変更 |
| --- | --- |
| [workspace_watch.rs](../../src/commands/workspace_watch.rs) | `WatchIndex::pending`（未索引の経路）、`unstamped` を順序付きのキューに、`SourceEntry::baseline_pending`、`initializing`。`reconcile` は新しい経路を索引せず `pending` に入れ、Windows・Linux ではディレクトリを登録して保留の関心を設定する。基準指紋は読まない。`index_pending`、`index_notified`、`advance_initialization`、`take_baseline`、`take_baselines_of`、`prepare_and_open`（`attach` から）、`finish_initialization_if_done`、`publish_progress`。`source_event` は基準指紋前のソースを照合で読まない。`WatchStatus::initialization`、`SaveReceipts::initialization` |
| [watcher.rs](../../src/watcher.rs) | `WatchInterests::pending`、`WorkspaceInbox::early`（保留中の通知。上限 4,096 パス、超えたら Rescan）、`index_sources`（関心の追加と保留中の通知の移動を 1 つのロックで行う）、`notified_pending`。`set_interests` は保留の対象から外れたディレクトリの通知を捨てる |
| [saved_view.rs](../../src/commands/watch_tui/saved_view.rs) | 状態行に `Initializing watches: n/N`（ほかの状態がないとき） |
| [bench.py](../../tools/cross-contest-perf/bench.py)、[instrument.py](../../tools/cross-contest-perf/instrument.py) | `init` シナリオ、背景の単位と `init-complete` のイベント |
| 文書 | INVARIANTS（基準指紋の境界、背景での初期化、未索引の Contest への保存）、ARCHITECTURE、Testing ガイド、内部資料の索引、計測ツールの README、本書 |

## 11. 回帰テスト

### 11.1 追加・変更したテスト

| テスト | 確認すること |
| --- | --- |
| `the_opened_contest_is_indexed_and_baselined_before_the_others` | Ready では索引しない。全ディレクトリは登録済み。Open は対象だけを基準指紋まで済ませる。状態行の値（0/6 → 1/6 → なし）。背景は開いた世代を変えない。索引では何も実行しない |
| `opening_a_partly_baselined_contest_takes_its_remaining_baselines_first` | 90 問の Contest の基準指紋の途中で別の Contest を開き、大規模 Contest に戻ると残りを読み切る |
| `a_large_contest_does_not_hold_admission_while_its_baselines_are_read` | 150 問の Contest の初期化中も、毎ターン準備済みの Contest の保存を受け付ける。初期化は複数のターンに分かれる |
| `saves_to_a_contest_not_indexed_yet_run_in_arrival_order` | 実際の通知で、未索引の Contest への保存と、その後の準備済みの Contest への保存が到着順に受け付けられ、後者が自動表示の候補になる |
| `a_save_while_a_contest_is_baselined_runs_once_and_passes_wait_for_the_baseline` | 基準指紋の前は照合で読まない。通知は 1 回だけ受け付け、基準指紋で上書きしない |
| `a_lost_notification_before_a_background_baseline_leaves_the_write_as_the_start_state` | 非保証の範囲（6.1）の固定 |
| `a_contest_that_fails_to_index_is_reported_and_its_held_saves_are_discarded` | 索引の失敗で保留中の通知を捨て、初期化は完了する |
| `retired_and_paused_contests_leave_the_queue_and_resume_reindexes` | 削除と Refresh の一時停止で `pending` から外れ、再開と Open で索引する |
| `home_during_initialization_absorbs_saves_of_contests_indexed_later` | Home 中の初期化と吸収、未索引の Contest への再 Open、後着通知の重複排除 |
| `stop_during_background_initialization_retires_and_releases_everything` | 背景の基準指紋の途中の停止。世代の失効と全ハンドルの解放（直後に親を rename できる） |
| `the_status_line_shows_watch_initialization_until_every_contest_is_ready` | 本番の監視スレッドと `SavedViewSwitch` で、状態行の表示と消去 |
| `home_rebuild_and_quit_during_background_initialization` | 60 Contest を足した Workspace で、`WorkspaceRuns` の Home 復帰・再 Open・Config による作り直し・終了 |

Ready の時点で全 Contest が索引済みであることを前提にしていた既存のテストは、次のように合わせました。アサーションは弱めていません。

- 監視スレッドを使うテストの補助（`start`、`SavedViewSwitch` のフィクスチャ、`return_home_keeps_…`）は、初期化の完了を明示的な同期点（テスト用コマンド `Initialized`）で待つ
- `WatchIndex` を直接使うテストは、`initialize` の後と照合を直接呼んだ後に `complete_initialization`（背景の単位を最後まで処理する）を呼ぶ。テスト用の `Reconcile` コマンドも同じ。`index.open` は本番の経路の `prepare_and_open` に置き換えた
- `wait_received_for_test` は保留中の通知も受信済みとみなす
- `a_resumed_pass_rejects_refreshed_deleted_and_moved_registrations` は、Open が新しいソースの関心を設定するようになったので、通知を捨てる位置を Open の後にした（照合だけで受け付けることを確かめるテストのため）

`discovers_new_and_moves_existing_contests_and_retires_deleted_scopes` は、作業中に 1 回、Contest の接続で共有違反（OS エラー 32）により失敗しました。比較元（`a1cb3ce`）でも 8 回中 2 回、同じ行で失敗する既存の不安定さです（Defender などによるファイルの一時的な使用と推測）。P4A の最終版では 12 回連続で成功しました。

### 11.2 依頼の項目との対応

| 項目 | テスト |
| --- | --- |
| 選択中 Contest の優先初期化 | `the_opened_contest_is_indexed_and_baselined_before_the_others` |
| 全体初期化完了前の操作 | 同上、`a_large_contest_does_not_hold_admission_while_its_baselines_are_read`、`home_rebuild_and_quit_during_background_initialization` |
| 準備済み・未準備・初期化途中の Contest への保存 | `a_large_contest_…`、`saves_to_a_contest_not_indexed_yet_run_in_arrival_order`、`a_save_while_a_contest_is_baselined_…` |
| 初期化中の手動切り替え | `opening_a_partly_baselined_contest_takes_its_remaining_baselines_first` |
| 複数 Contest への連続保存、最新保存先への自動切り替え | `saves_to_a_contest_not_indexed_yet_run_in_arrival_order` |
| 大規模 Contest 初期化中の通常通知処理 | `a_large_contest_does_not_hold_admission_while_its_baselines_are_read` |
| 初期化失敗 | `a_contest_that_fails_to_index_is_reported_and_its_held_saves_are_discarded` |
| Home 復帰と再 Open | `home_during_initialization_absorbs_saves_of_contests_indexed_later`、`home_rebuild_and_quit_during_background_initialization` |
| 初期化中の Workspace 離脱・アプリケーション終了 | `stop_during_background_initialization_retires_and_releases_everything`、`home_rebuild_and_quit_during_background_initialization` |
| Refresh・Migrate | `retired_and_paused_contests_leave_the_queue_and_resume_reindexes`、既存の Refresh・Home のテスト |
| Config 変更 | `home_rebuild_and_quit_during_background_initialization`、既存の `home_entry_rebuilds_for_a_changed_runner_or_an_ended_watcher_or_worker` |
| 世代失効 | `retired_and_paused_…`、既存の `startup_notification_of_a_replaced_generation_is_rejected` |
| Cross-Contest OFF、Standalone Watch | 経路は変えていない。既存のテスト（`cross_contest_config_applies_at_entry_from_home_and_keeps_the_active_watcher` ほか）と計測（OFF の Open / 再 Open） |
| 実際の Windows 通知の E2E | 既存の `native_` で始まるテストと、上の保留のテスト（実際の通知を使う） |

同期には、テスト用のフック（`StartupPoint`）、受信の確認（`wait_received_for_test`）、状態の待機（`Initialized`、`Settled`）を使い、固定の sleep には頼っていません（状態を待つ間の短い間隔だけ）。

### 11.3 全回帰（Windows、PowerShell）

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功。警告 1 件（`folder_selection.rs` の未使用フィールド。既存） |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告 13 件（重複を除く）。`a1cb3ce` の worktree で実行した clippy と種類・件数が一致（新しい警告なし） |
| `cargo test --locked --all-features --no-fail-fast` | 成功。本体 2,297 件成功・15 件 ignored・失敗 0（P3 から 12 件増）。統合テストもすべて成功 |
| `cargo build --locked --release` | 成功 |
| `git diff --check` | 成功（改行コードの変換の通知のみ） |

監視・TUI のテスト（`commands::workspace_watch`、`commands::watch_tui`、`watcher::`）190 件は、全回帰の前に 5 回連続で成功しました。

## 12. macOS・Linux への影響

- Linux（inotify）は Windows と同じ経路です（全ディレクトリの先行登録、保留、背景の基準指紋）。inotify の登録は同期的で、rename の制限はありません。未検証
- macOS（FSEvents）は、未索引の Contest を登録しない経路を `cfg!` と `#[cfg]` で分けました（6.2）。背景の索引と基準指紋、Open での先行の準備は共通です。初期化の終わりと Open で照合し、FSEvents の登録を更新します。登録の更新はストリームの作り直しと全体の回収を伴うので、新しく索引した Contest を開くたびに 1 回増えます（コード。所要時間は計測していない）
- macOS では、未索引の Contest の `.atc`・`tests` のトポロジー通知も、その Contest の登録までは届きません。この間の変更は配置先の親の通知と 15 秒の照合で反映します
- **未検証**: macOS の型検査と全回帰。少なくとも `commands::workspace_watch`、`commands::watch_tui`（`saved_view`、`workspace_home_lifecycle`）を実行し、[検証手順](cross-contest-watch-validation.md) の初回 Open と初期化中の保存を確認する必要があります。追加したテストのうち、実際の通知を使うもの（保留・Home 中の吸収・通知の欠落）は Windows・Linux だけです

## 13. 残存する非保証範囲

- 未索引・基準指紋待ちの Contest で通知が欠けた書き込みは実行しない（6.1）。期間は Ready から各 Contest の基準指紋まで（ウォームで最大約 0.6 s、初めて開くファイルで約 3 s）
- 保留の確認とバッチの取得の間に届いた保留中の通知は次のターンに回り、受付番号が後になることがある（6.1）
- macOS では、Ready 後でも未登録の Contest への書き込みは実行しない（6.2、未検証）
- 単一の I/O の停止（Contest 1 件の索引を含む）は時間分割できない（4.3）
- P2・P3 の非保証（Ready 前の書き込み、Home 中の書き込みの遅延通知と欠落）は変わらない

## 14. P4B・P4C へ引き継ぐこと

- **P4B**: 大規模 Contest への最初の保存の受付（P3 で約 578 ms、うち Contest 単位のサンプル検査約 400 ms）は変わっていない。検査は監視スレッドで行い、その間は他の保存と UI の要求も待つ。9 章の受付番号の扱いを決める必要がある
- **P4C**: 大規模 Contest の Open・再 Open・切り替え（7.4、約 0.3〜0.7 s）は表示の準備が大半。実 Workspace の `tessoku-book` の Open は 709 ms
- 初回 Open の残り（計測版で約 40 ms）は探索（約 15 ms）とディレクトリの登録（約 19 ms）。探索は衝突・所有の判定に必要で、登録は保存の検出範囲を保つために Ready 前に置いた。どちらかを背景に移すと、6 章の契約（登録後の書き込みは通知で検出）が変わる
- 背景の順序は Contest ID 順。最近使った Contest を先にするなどの優先度は付けていない

## 15. 未検証事項

- macOS・Linux での実行。macOS の登録の時点の変更（6.2）は型検査もしていない（`aws-lc-sys` のビルドに Apple のツールチェーンが必要）
- 実際のバッファのあふれによる保留中の通知の欠落（テストでは受信済みの通知を捨てて模擬）
- ネットワークドライブなど、単一の I/O が長く止まる環境
- 5 秒のタイムアウトの実際の発動（2 章。P3 から同じ）
- 計測は 3〜5 回。初めて開くファイルの計測は各 3 回
