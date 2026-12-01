# Windows Cross-Contest Watch 性能改善 P2

開発者向けの実装・検証記録です。2026-12-01、Windows 11 Home（build 26200）x86_64、Ryzen 7 9800X3D、ローカル NTFS（D:）、Microsoft Defender のリアルタイム保護が有効（設定は変更していない）、管理者でない Medium のトークン、rustc 1.97.1、Python 3.14.4。計測条件と手順は [P0・P1](windows-cross-contest-performance-p0-p1.md) の 2 章と同じです。

- 比較元: `444808f`（P1 を含む HEAD）
- 比較先: 比較元に P2 を加えた作業ツリー（未コミット）
- 根拠の区別: **実測**は今回の実行結果、**コード**はソースの記述、**推測**は未確認の解釈
- 計測ログと Workspace の複製は `target/perf-p2/` にあります（Git 管理外）

## 1. 結論

- **採用した方式**: Windows・Linux の監視初期化を「基準指紋 → 登録 → Ready 前の全ソースの再照合」から「関心の設定 → 登録 → 基準指紋」に変え、Ready 前の再照合をなくした。macOS（FSEvents）は変えていない
- **保存検出の契約**: 再照合は「基準指紋から登録までは通知の受付がまだ始まっていない」区間を埋めるための処理だった。新しい順序ではこの区間がなく、登録後の書き込みは、通知がアプリに届けば通常通知として受け付ける。通知の配送は保証されない（3 章）。基準指紋と同じ内容でも通常の保存通知は捨てない（5 章）
- **Ready 後の保存の保証は P1 と同じ**: Ready 後の書き込みは、通知が届けば通常通知で、届かなければ定期照合の内容比較で検出する（世代・所有・サンプル検査の条件は従来どおり）。定期照合の 15 秒は照合の周期で、回収までの上限ではない（6.2）
- **初期化中の保存の保証は P1 と P2 で異なり、どちらも他方を含まない**: 各ソースの基準指紋を読む時刻と登録の時刻が P1 と P2 で違うため、同じ実時間の保存でも、P1 だけが実行する場合と P2 だけが実行する場合がある（6.1）。初期化中の保存はどちらでも保証しない
- **変わる点**: (1) 登録から Ready までの保存は、回収（表示を切り替えない）ではなく通常通知として受け付け、自動表示の候補になる。(2) 基準指紋の後の初期化中の書き込みで通知が欠けた場合、Ready 前ではなく Ready 後の定期照合で回収する。(3) 登録から基準指紋までの書き込みで通知が欠けた場合は回収しない。notify 8 の Windows 実装はバッファのあふれを知らせないことをソースで確認した（3 章）
- **効果（実測、リリース版、ON）**: ウォームの Contest Open は 558 → 364 ms、Home からの再 Open は 555 → 357 ms、新規（初回アクセス）は 1,695 → 1,470 ms。性能調査の試作の上限（約 363 ms）とほぼ同じ。全ソースの読み込み（`source_read_and_sha256`）は 2,352 → 1,176 回、通常ファイルのオープンは 5,871 → 3,519 回
- **回帰**: fmt・check・clippy・全テスト・リリースビルド・`git diff --check` がすべて成功。新しい警告はない（9 章）。macOS での実行は未検証
- **P3 へ進めるか**: 進めてよい。初期化中の保存を自動表示の対象にする変更は確認を得た（2026-12-01）。P3 で維持する契約と設計上の注意は 11 章。残る待ちは基準指紋（ウォーム約 205 ms、新規約 1.1 秒）と、UI が全初期化を待つ構造で、P4・P5 の対象

## 2. 現行（P1）の初期化順序

`WorkspaceWatcher::start` は監視スレッドで `WatchIndex::initialize` を実行し、その完了（Ready）を UI が待ちます（コード）。

| 順序 | 処理 | 関数 |
| --- | --- | --- |
| 1 | Workspace ルートの実体照合、Contest の探索・配置の照合 | `reconcile`、`BatchWorkspace::scan_watch` |
| 2 | Contest ごとに診断、ソース候補の索引、`RunContext` の構築、実行世代の登録、**基準指紋** | `add_contest`（`diagnose_watch_contest`、`build_watched_sources`、`RunContext::from_watch_route`、`register_shared`、`source_stamp`） |
| 3 | 関心（パスと世代）の設定 | `WorkspaceFileWatcher::set_interests` |
| 4 | notify への登録（ルート、配置先の親、Contest 直下を非再帰） | `update_registrations` |
| 5 | **Ready 前の全ソースの再照合**（Windows・Linux のみ） | `initialize_after_registration` → `advance_recovery(SourceEvent::InitialRecovery)` |
| 6 | Ready を UI に通知 | `ready.send` |
| 7 | 表示する Contest への接続（Contest 単位のサンプル検査を含む） | `attach_registration` → `WatchIndex::open` |
| 8 | 初期化中に届いた通知の処理（150 ms の固定窓） | `run_turn` → `process` |

macOS は 2 の後に FSEvents を一括登録し（`replace_registrations`）、5 を行わず、登録後の回収を Ready 後の通常の照合で行います。FSEvents は登録前の書き込みを遅れて合体した通知で届けることがあるため、新しいソースは同じ内容・書込時刻の通知を保存とみなさない（`require_new_write`）状態から始めます（コード、rc14 の [SavedView 調査](rc14-macos-regression-and-saved-view.md)）。

### 2.1 Ready 前の再照合が担っていた保証

基準指紋（2）は notify の登録（4）より前に読みます。このため、あるソースの基準指紋を読んでから、そのディレクトリの登録が終わるまでの書き込みは、**通知が原理的に届きません**。5 の再照合は、この区間の書き込みを内容の比較で見つけて実行する、構造上必要な処理でした（`startup_recovers_a_save_between_registration_and_ready`、Phase 8B-1）。

| 5 が見つける書き込み | 性質 |
| --- | --- |
| 基準指紋 → 登録の区間 | 通知が届かない。5 がなければ失われる（**必須**） |
| 登録 → 5 がそのソースを読むまでの区間 | 通知も届く。5 が先に回収し、後着の通知は重複排除する（**重複**。通知が欠けた場合の保険にもなる） |

5 で回収した書き込みは `SaveOrigin::Reconciliation` で、表示を切り替えません（調査の 9 章の「初回照合中」）。

## 3. notify の登録とイベント受付の確認

Windows・Linux は notify 8.2.0 を使います（`Cargo.toml`、macOS は 9.0.0）。Windows の `ReadDirectoryChangesWatcher` について、ソースで確認しました（コード）。

| 確認事項 | 結果 |
| --- | --- |
| `watch()` の完了とイベント受付の開始 | `watch()` はサーバースレッドの応答を待つ。サーバーは `add_watch` でディレクトリを開き、`start_read` で最初の `ReadDirectoryChangesW` の発行を試みてから応答する。**発行に成功していれば、`watch()` が戻った時点で以後の変更の受付（カーネルによる記録）は始まっている**。受付の開始は、アプリへの配送を保証しない（下の行） |
| 最初の `ReadDirectoryChangesW` の失敗 | `start_read` は失敗を呼び出し元に返さない。`watch()` は成功を返し、そのディレクトリの通知は届かない。アプリからは区別できない |
| バッファのあふれ（16 KiB、0 バイトの完了） | 0 バイトの完了を通常の完了として扱い、Rescan を出さない。**通知は黙って失われる**（notify 9 は Rescan を出す） |
| 不明なエラー | ログに出して監視を外す。アプリには届かない |
| 読み取り時の通知 | 通知フィルタに `FILE_NOTIFY_CHANGE_LAST_ACCESS` を含まない。基準指紋の読み込みは通知を起こさない（実測、9 章のテスト） |
| 1 回の書き込みの通知 | `fs::write` 1 回で更新通知が 2 回届くことがある（実測、テストの作成中）。同じ固定窓に入れば 1 件にまとまる |
| `unwatch()` と Watcher の破棄 | どちらもサーバースレッドへの依頼を送るだけで、ハンドルを閉じるのを待たない（`unwatch` に応答はない。`Drop` は `Stop` を送るだけ）。**戻った時点でディレクトリのハンドルが閉じているとは限らない**（11 章） |

したがって Windows では、「登録が成功した」ことは「以後の通知がアプリに届く」ことを意味しません。通知の欠落はアプリから検出できず、欠落を補うのは定期照合（内容の比較）だけです。Linux の inotify も `watch()` が登録を同期で終えてから戻ります（推測、未確認）。

## 4. P2 の設計

### 4.1 採用した順序

Windows・Linux の `reconcile` を次の順序にしました。macOS は変更していません。

| 順序 | 処理 |
| --- | --- |
| 1 | 探索・配置の照合（変更なし） |
| 2 | Contest ごとに診断、ソース候補の索引、`RunContext` の構築、実行世代の登録。**基準指紋は読まず**、索引に加えたソースを `unstamped` に記録する |
| 3 | 関心（パスと世代）の設定 |
| 4 | notify への登録 |
| 5 | **基準指紋**（`take_baselines`。`unstamped` を順に 1 回ずつ読む） |
| 6 | Ready（初期化では再照合を要求しない） |
| 7 | 表示への接続 |
| 8 | 初期化中に届いた通知の処理 |

関心と世代はソースの索引（2）で決まるので、登録（4）より前に設定できます。通知の受付箱（`WorkspaceInbox`）は登録直後から、索引にあるパスの通知をその世代で保持します。保持した通知の処理は Ready 後の監視ループで行います（固定窓 150 ms）。

### 4.2 Ready 前の再照合をなくせる理由と、なくせない場合

新しい順序では、どのソースも「登録が戻った後」に基準指紋を読みます。2.1 の「基準指紋 → 登録」の区間がなくなり、登録後の書き込みはすべて通知の受付の対象になります（配送は保証されない。3 章）。

| 条件 | 再照合の要否 |
| --- | --- |
| 初期化。全ディレクトリの登録が成功 | 不要。登録後の書き込みは通知で受け付ける |
| 初期化。一部の登録が失敗 | Ready 前には不要。そのディレクトリは通知が届かないので、基準指紋の後の書き込みは定期照合で回収する（P1 と同じ。P1 の 5 は登録失敗のディレクトリも Ready 前に 1 回だけ照合していたが、その後は定期照合に頼っていた）。再登録に成功した照合で回収を要求する（従来どおり） |
| 稼働中の照合で登録が変わった（新しい Contest、再登録） | **必要（従来どおり）**。既存のソースの登録が外れていた間の書き込みを拾う。新しい Contest も登録 → 基準指紋の順になったが、照合の要求は変えていない |
| Rescan、定期照合 | 従来どおり |

基準指紋と照合は内容（SHA-256）の比較のままで、属性だけの比較には変えていません。定期照合の範囲も変えていません。

### 4.3 選ばなかった案

| 案 | 理由 |
| --- | --- |
| Ready 前の再照合を Ready 後に回す（性能調査の試作） | Open は短くなるが、全ソースの 2 回目の読み込みは残る。登録前の区間も残る |
| 登録前に属性だけの基準を取り、通知の欠落時に属性を比べる | 指紋を属性で置き換える範囲が生じる。属性を戻す書き込みを見落とす。依頼の対象外 |
| 再照合を基準指紋より前の区間だけに限る | 区間はファイルごとに異なり、内容の比較には登録前の内容が要るので、結局 2 回読む |

## 5. 初期化中の保存の契約

「通常通知」は自動表示の候補になる受付（`SaveOrigin::Notification`）、「回収」は候補にならない受付（`SaveOrigin::Reconciliation`）です。Windows・Linux の P2 後の契約です。

| 書き込みの時点 | 検出 | 実行の受付 | 表示の切り替え | 重複排除 |
| --- | --- | --- | --- | --- |
| 監視登録前 | しない（基準指紋に含まれる） | しない | しない | — |
| 監視登録中（そのディレクトリの `watch()` が戻る前） | 最初の `ReadDirectoryChangesW` の後なら通知、前なら検出しない。どちらも内容は基準指紋に含まれる | 通知があれば Ready 後に通常通知 | 通知があればする | 下の行と同じ |
| 登録後・基準指紋の取得前 | 通知。内容は基準指紋に含まれる | Ready 後に通常通知として受け付ける | する | 通知は基準指紋との一致を理由に捨てない（同じ内容の再保存と同じ）。固定窓で同じパスの通知は 1 件にまとめる |
| 基準指紋の取得中 | そのソースを読む前なら上と同じ。読んだ後なら通知。どちらも内容は比較しない | Ready 後に通常通知 | する | 同上 |
| 基準指紋の取得後・Ready 前 | 通知 | Ready 後に通常通知 | する | 同上。後の定期照合は、通知で更新した指紋と一致するので受け付けない |
| Ready 直後 | 通知（固定窓 150 ms の後） | 通常通知 | する | 同上 |
| 通常監視中 | 通知、欠落時は定期照合 | 通知は通常通知、照合は回収 | 通知のみ | 回収済みと同じ実体・内容・書込時刻の後着通知は受け付けない（従来どおり） |

P1 との違いは「登録後から Ready まで」の書き込みです。P1 では Ready 前の再照合が先に回収し（表示を切り替えない）、後着の通知を重複排除していました。P2 では通知で受け付け、表示を切り替えます。自動表示は「最新の通常保存通知だけを候補にする」（INVARIANTS）という契約どおりで、性能調査の代替案 B の想定です。`SavedViewSwitch` は受付番号 0 から候補を見るので（`handled_through = 0`）、初期化中に受け付けた保存も Ready 後の最初の候補になります（コード）。

### 5.1 個別の場合

| 場合 | 扱い | テスト |
| --- | --- | --- |
| 基準指紋の取得中に変更 | 読む前の変更は内容を基準指紋に含めたうえで通知で実行。読んだ後の変更も通知で実行 | `startup_runs_saves_made_before_and_during_baselines_as_notifications` |
| 保存した内容が既に基準指紋に反映されている | 通知で実行する（一致を理由に捨てない） | 同上、`startup_runs_same_content_atomic_and_recreated_saves_once` |
| 同じ内容の再保存 | 通知で実行 | `startup_runs_same_content_atomic_and_recreated_saves_once` |
| Atomic Save（一時ファイルの rename） | 1 回だけ実行 | 同上 |
| 削除と再作成 | 削除時は基準指紋も「なし」。再作成の通知で 1 回実行 | 同上 |
| 複数 Contest の連続保存 | 通知の到着順に受付番号を付け、最後の保存が自動表示の候補 | `startup_saves_keep_their_order_and_the_latest_is_the_view_candidate` |
| 通知の遅延 | Ready 後の固定窓で処理。照合は固定窓にある同じパス・世代を通知に任せる | `startup_notification_is_left_to_its_batch_by_an_earlier_pass` |
| 通知の欠落（基準指紋の後の書き込み） | 定期照合で回収（表示は切り替えない）。後着の通知は重複排除。その後の同じ内容の再保存は実行 | `startup_notification_lost_after_the_baseline_is_recovered_without_switching` |
| 通知の欠落（登録から基準指紋までの書き込み） | **回収しない**（6 章） | `startup_notification_lost_before_the_baseline_leaves_the_write_as_the_start_state` |
| 通知と回収の順序逆転 | 照合が先なら固定窓の通知に任せ、通知の後の照合は一致するので受け付けない。回収が先なら後着の通知を重複排除 | 上の 2 件 |
| 初期化中の Refresh・Migrate・世代変更 | 初期化中は UI が待つので Refresh・Pause は届かない。外部プロセスによるマニフェストの変更は、通知の受付時の `revalidate` で旧世代の通知を捨て、次の照合で新しい世代を登録する。新しい世代の基準指紋はその時点の内容 | `startup_notification_of_a_replaced_generation_is_rejected` |
| 監視登録の失敗 | 警告を出し、Contest の索引は保つ。そのディレクトリの書き込みは定期照合で回収。再登録に成功した照合で回収を要求し、以後は通知 | `startup_registration_failure_is_reported_and_recovered_by_the_periodic_pass` |
| 初期化中の停止 | 基準指紋の読み込みを各ソースの前で打ち切る。Ready の後の監視ループは開始直後に終わり、全世代を失効させる | `stop_during_baselines_ends_initialization_and_releases_generations` |
| サンプルに異常がある Contest への初期化中の保存（P1） | 通知の受付で Contest 単位の検査を行い、実行しない。健全な Contest の保存は実行 | `startup_saves_still_pass_the_deferred_sample_check` |

## 6. 残る競合と保証しない範囲

### 6.1 同じ実時間の保存に対する P1 と P2 の比較

初期化を始めた時刻を 0 とし、Contest のディレクトリ d にあるソース f への書き込みの時刻を t とします。

| 記号 | P1 | P2 |
| --- | --- | --- |
| f の基準指紋を読む時刻 | `add_contest` の中。診断と交互に、Contest の順に読む | 全 Contest の診断と全ディレクトリの登録の後に、まとめて読む |
| d の登録が戻る時刻 | 全 Contest の基準指紋の後 | 全 Contest の診断の後、全基準指紋の前 |
| Ready 前に内容を比較する時刻 | 登録の後に f をもう一度読む | なし |

| 書き込みの時刻 t | P1 | P2 |
| --- | --- | --- |
| f の基準指紋（P1）より前 | 実行しない | d の登録より前なら実行しない。登録の後なら、通知が届けば実行 |
| f の基準指紋（P1）の後、d の登録（P2）より前 | **実行する**（Ready 前の比較で回収） | **実行しない**（P2 の基準指紋に含まれる） |
| d の登録（P2）の後、f の基準指紋（P1）より前 | 実行しない（P1 の基準指紋に含まれる） | **通知が届けば実行する** |
| 両方の基準指紋の後、Ready より前 | 実行する（通知が欠けても Ready 前の比較で回収） | 実行する（通知が欠ければ Ready 後の定期照合で回収） |
| Ready の後 | 実行する（通知、欠ければ定期照合） | 同じ |

P1 は Contest の順に基準指紋を読むので、先に処理する Contest ほど基準指紋が早く、P2 の登録（全診断の後）より前になります。そうした Contest では、P1 の基準指紋から P2 の登録までの書き込み（ウォームで最大約 100 ms、新規で最大約 300 ms。計測版の `add_contest` の合計からの推測）を、P1 は実行し、P2 は実行しません。逆に後に処理する Contest では、P2 の登録から P1 の基準指紋までの書き込みを、P2 だけが通知で実行します。

**したがって、初期化中の書き込みについて、P2 の検出範囲は P1 を含みません**（P1 も P2 を含まない）。報告書の初版の「基準指紋の位置で比べると P2 は P1 を含む」という記述は、ファイルごとの基準指紋の時刻が P1 と P2 で同じと仮定した比較で、実時間の保証としては誤りでした。正確な契約は次のとおりです。

- **Ready の後の書き込み**は、P1 と P2 で同じ保証です（6.2 の条件で検出する）
- **初期化中（Contest を開いている途中）の書き込み**は、P1 でも P2 でも検出を保証しません。どちらでも、実行されるかはファイルごとの処理の時刻で決まります。Testing ガイドの「Contest を開いている途中に保存した場合は、タイミングによってテストされないことがあります」は両方に当てはまります
- P2 で、そのソースの基準指紋の後の書き込みは、通知が届かなくても定期照合で検出します。登録から基準指紋までの書き込みは、通知が届いた場合だけ実行します

### 6.2 定期照合による回収の時期

定期照合を「最大 15 秒後」とした初版の記述は不正確でした。15 秒（`RECONCILE_INTERVAL`）は照合の周期です（コード）。

- 最初の期限は監視ループの開始（Ready の後）から 15 秒、以後は直前の定期照合の配置・マニフェスト照合が終わってから 15 秒です。期限は監視ループの各回（待機中は最長 20 ms ごと）に確認します
- 期限に達すると、配置・マニフェストを照合してから、ソースの指紋照合を要求します。指紋照合はパス順に最大 24 候補または約 2 ms ずつ進み、その間にコマンドと確定した通知を処理します。対象のパスに達するまでの時間が加わります
- すでに指紋照合が進行中なら、新しい要求は次の照合 1 回にまとまります。進行中の照合が対象のパスを通過済みなら、回収はその次の照合になります
- 対象のパスに同じ世代の通知が固定窓にある間は、照合はそのパスを通知に任せます
- 回収しない、または遅れる場合: 読み取りの失敗（次の照合で再試行）、世代の失効（新しい世代はその時点の内容を基準にするので回収しない）、所有の再検証の失敗、Contest 単位のサンプル検査の不合格（書き込みを基準にして実行しない）、停止。内容が基準指紋と同じに戻っていれば変化とみなさない

したがって、通知が欠けた書き込みの回収は「その後の定期照合がそのパスに達したとき」です。通常は書き込みから 15 秒前後ですが、厳密な上限はありません。照合 1 回の時間は 1,176 本のソースでウォーム約 200 ms です（P1 の Ready 前の照合の計測値からの推測）。

### 6.3 その他の残る競合

| 範囲 | 扱い | 影響 |
| --- | --- | --- |
| 登録から基準指紋までの書き込みで通知が欠けた場合 | 回収しない | 欠けるのはバッファのあふれ（1 ディレクトリで 16 KiB を超える変更が 1 回の読み取りの間に起きる）と読み取りの発行の失敗。Contest 直下の非再帰の監視なので起きにくい（推測、未計測） |
| 1 回の書き込みの重複通知が固定窓をまたいだ場合 | 通知は同じ内容でも保存として受け付けるので、もう一度実行する | P1 以前からある。初期化中の通知は Ready 後の最初の固定窓でまとめて処理する |
| 手動切り替えの確定より後に受け付けた、確定より前の書き込みの通知 | 自動表示の候補になる | 手動切り替えは確定時点の受付番号で候補を締め切る（書き込みの時刻ではない）。P1 以前からある。初期化中の保存は Ready 後の最初の固定窓（最長 150 ms）で受け付けるので、その間に手動切り替えを確定した場合に当たる |
| 初期化中の保存の表示切り替え | P1 は切り替えない（回収）、P2 は切り替える（通常通知） | INVARIANTS の自動表示の契約どおり。確認済み |

## 7. 実装

- [workspace_watch.rs](../../src/commands/workspace_watch.rs):
  - `add_contest` は基準指紋を読まず、ソースを `unstamped` に記録する
  - `take_baselines` を追加。`unstamped` を順に読み、停止を各ソースの前で確認する。世代が一致しないソースは読まない
  - `reconcile` は macOS では関心の設定と FSEvents の登録の前に、Windows・Linux では `update_registrations` の後に `take_baselines` を呼ぶ
  - `initialize` から Windows・Linux の Ready 前の再照合（`SourceEvent::InitialRecovery`）を削除し、初期化の照合要求を取り消す
  - テスト用: `StartupPoint`（`Registered`、`Baseline(path)`、`BaselineTaken`）のフックと、登録を失敗させる `refused_registrations`
- [watcher.rs](../../src/watcher.rs): テスト用の `wait_received_for_test`、`wait_probe_for_test`、`lose_received_for_test`（関心を保ったまま受信済みの通知を捨てる）
- [tools/cross-contest-perf](../../tools/cross-contest-perf/README.md): `instrument.py` を P2 の前後の両方に対応させ（`baseline_pass` を追加、`initial_reconcile_sources` は P2 より前だけ）、`bench.py summary` に `baseline_pass`、`source_read_and_sha256` などを追加

本番コードの差分は `workspace_watch.rs` の約 80 行です。RunWorker、RunScheduler、RunResultStore、SavedView、`watch_tui.rs` は変更していません。

## 8. 修正前後の性能比較

### 8.1 画面遷移（リリース版、ON、中央値）

比較元 `p2_before.exe`（`444808f` の `git archive` を名前だけ変えてビルド）と比較先 `atc.exe` を、同じウォームの複製で交互に計測しました（実測）。

| 指標 | P1 | P2 | 差 |
| --- | ---: | ---: | ---: |
| Contest Open、ウォーム（交互に 5 回） | 558 ms（553〜566） | **364 ms**（360〜374） | −194 ms |
| Contest Open、新規（3 回） | 1,695 ms（1,673〜1,741） | **1,470 ms**（1,468〜1,545） | −225 ms |
| Home からの再 Open（ウォーム 5 回） | 555 ms（537〜561） | **357 ms**（353〜362） | −198 ms |
| 手動切り替え | 33.5 ms | 34.2 ms | ばらつきの範囲 |
| Home への復帰 | 78.9 ms | 66.7 ms | ばらつきの範囲 |
| OFF の Contest Open（ウォーム 5 回） | 34.1 ms | 34.2 ms | 変化なし |

新規の P1 の値は、P0・P1 の記録（2,600〜2,998 ms）より小さい値でした。複製の直後の Defender の検査時間が日や回によって異なるためと考えます（推測）。比較は今回の同じ条件の交互計測だけで行います。新規は 3 回ずつで、ばらつきが大きいので差は目安です。

### 8.2 内訳と読み込み回数（計測版、中央値）

| 処理 | P1 ウォーム | P2 ウォーム | P1 新規（1 回） | P2 新規（1 回） |
| --- | ---: | ---: | ---: | ---: |
| 確定 → 表示 | 561 ms | 382 ms | 1,784 ms | 1,529 ms |
| 監視の初期化（UI が待つ） | 526 ms | 347 ms | 1,749 ms | 1,494 ms |
| 基準指紋の取得時間（2,856 候補） | 194 ms（`add_contest` の中） | 205 ms（`baseline_pass` 全体）、うち `source_stamp` 194 ms | 1,121 ms | 1,124 ms |
| Ready 前の再照合 | 195 ms | **なし** | 211 ms | **なし** |
| `add_contest`（172 回） | 293 ms | 103 ms | 1,499 ms | 328 ms |
| notify の登録（一括） | 13.6 ms | 15.4 ms | 14.8 ms | 18.5 ms |
| **ソース内容の読み込みと SHA-256**（`source_read_and_sha256`） | **2,352 回**・22.9 ms | **1,176 回**・12.3 ms | 2,352 回・33.0 ms | 1,176 回・21.9 ms |
| 通常ファイルの no-follow オープン | 5,871 回・71 ms | 3,519 回・44 ms | 5,871 回・1,185 ms | 3,519 回・1,113 ms |

- 存在するソース 1,176 本の内容を、P1 は基準指紋と Ready 前の再照合で 2 回ずつ、P2 は基準指紋で 1 回ずつ読みました。候補 2,856 件のうち残りはまだ作られていないソースです
- 通常ファイルのオープンの減少 2,352 回は、再照合でのソースのオープン（1 本あたり 2 回）に相当します
- 新規では、時間の大半が基準指紋のファイルの初回オープン（約 1.1 秒）です。再照合は 2 回目の読み込みでキャッシュに載っているので約 0.2 秒で、P2 で減るのはこの分です。新規の Open の短縮（約 225 ms）と合います
- 性能調査の試作（P1 相当とサンプル検査の省略に加え、再照合を Ready 後に回したもの）はウォーム約 363 ms でした。P2 は再照合を後に回すのではなく不要にしたので、Ready 後の 2 回目の読み込みもありません

### 8.3 保存から実行まで（計測版、ウォーム、中央値）

| 保存の種類 | P1 受付 | P2 受付 | P1 Sample Test 開始 | P2 Sample Test 開始 |
| --- | ---: | ---: | ---: | ---: |
| 非表示 Contest への最初の保存（9 回） | 175.8 ms | 171.2 ms | 176.0 ms | 171.5 ms |
| 同じ Contest への 2 回目（3 回） | 179.6 ms | 183.0 ms | 179.8 ms | 183.3 ms |
| 表示中の Contest（6 回） | 176.1 ms | 170.6 ms | 176.3 ms | 170.8 ms |

保存から受付までは 150 ms の固定窓が大半で、差はばらつきの範囲です。P2 は Ready 後の通知処理を変えていません（コード）。非表示 Contest の最初の保存の Contest 単位のサンプル検査は 3.0 → 2.4 ms でした。

### 8.4 資源（ウォーム）

| 指標 | P1 | P2 |
| --- | ---: | ---: |
| アイドル CPU（ON、30 秒、1 論理 CPU を 100%） | 1.7% | 1.5% |
| Private Bytes（表示直後） | 11.0 MiB | 11.5 MiB |
| Private Bytes（アイドル） | 11.4 MiB | 12.1 MiB |
| ハンドル数（表示中 → Home 復帰後） | 471 → 115 | 471 → 115 |
| スレッド数（アイドル） | 5 | 5 |

定期照合（15 秒ごと）は変えていないので、アイドル CPU の差はばらつきと考えます（推測）。メモリの差（約 0.5 MiB）は 3〜5 回の計測のばらつきの範囲で、`unstamped`（照合中だけ使い、照合の終わりに空になる）では説明できません（推測）。ハンドル数は同じです。

## 9. 回帰テスト

### 9.1 追加・変更したテスト

[workspace_watch.rs](../../src/commands/workspace_watch.rs) の Windows・Linux 用（`#[cfg(not(target_os = "macos"))]`）。本番の `WatchIndex::initialize`、`process`、`advance_recovery` と実際の notify の通知を使い、テスト用のフック（`StartupPoint`）で書き込みの時点を決めます。通知の到着は、対象パスの受信（`wait_received_for_test`）か、同じディレクトリに後から書いたプローブの受信（1 つのディレクトリの変更は順に届く）で待ち、固定の sleep に頼りません。

| テスト | 確認内容 |
| --- | --- |
| `startup_reads_each_source_once_and_runs_nothing_without_a_save` | 各ソースの基準指紋を 1 回だけ読む。Ready 前の照合を要求しない。保存がなければ通知も実行もない（基準指紋の読み込みが通知を起こさない） |
| `startup_recovers_a_save_between_registration_and_ready`（変更） | 基準指紋の後・Ready 前の保存を 1 回だけ受け付ける（受付番号 1、対象 Contest）。**受付の種類を `Reconciliation` から `Notification` に変更**し、自動表示の候補になることと、定期照合で重ねて受け付けないことを加えた |
| `startup_runs_saves_made_before_and_during_baselines_as_notifications` | 登録直後の保存、基準指紋を読む直前の保存、読んだ直後の保存を、それぞれ通常通知で受け付ける |
| `startup_runs_same_content_atomic_and_recreated_saves_once` | 同じ内容の再保存、Atomic Save、削除と再作成を 1 回ずつ受け付ける |
| `startup_saves_keep_their_order_and_the_latest_is_the_view_candidate` | 2 Contest の保存の受付順と、最後の保存が自動表示の候補であること |
| `startup_notification_lost_after_the_baseline_is_recovered_without_switching` | 基準指紋の後の保存の通知を落とすと、定期照合で回収し、表示を切り替えない。後着の通知は重複排除、その後の同じ内容の再保存は受け付ける |
| `startup_notification_lost_before_the_baseline_leaves_the_write_as_the_start_state` | 登録から基準指紋までの保存の通知を落とすと回収しない（6 章の境界）。次の保存は受け付ける |
| `startup_notification_is_left_to_its_batch_by_an_earlier_pass` | 照合が固定窓にある通知より先に来ても受け付けず、通知で 1 回だけ受け付ける |
| `startup_notification_of_a_replaced_generation_is_rejected` | 初期化中にマニフェストが変わると、旧世代の通知を受け付けず、旧世代を失効させ、新しい世代はその内容を基準にする |
| `startup_registration_failure_is_reported_and_recovered_by_the_periodic_pass` | 登録の失敗を警告し、定期照合で回収する。再登録で照合を要求し、以後は通知で受け付ける |
| `stop_during_baselines_ends_initialization_and_releases_generations` | 基準指紋の途中の停止で残りを読まず、監視ループが終わり、全世代を失効させる |
| `startup_saves_still_pass_the_deferred_sample_check` | 初期化中の保存も Contest 単位のサンプル検査を通る。異常な Contest は実行せず警告し、健全な Contest は実行する |

`startup_recovers_a_save_between_registration_and_ready` は、P1 で保証していた「登録から Ready までの保存を 1 回だけ実行する」ことを引き続き確認します。変えたのは受付の種類だけで、これは P2 の設計そのもの（5 章）です。ほかの既存テストのアサーションは変えていません。テストを作る過程で、Windows は 1 回の書き込みで更新通知を 2 回出すことがあり、最初の通知だけを捨てても欠落を再現できないことを確認しました。欠落の模擬は、同じディレクトリのプローブが届くのを待ってから捨てます（`lose_directory_notifications`）。

新しいテスト 14 件（`startup_` の 13 件と停止の 1 件。うち 1 件は既存の置き換え）を 5 回続けて実行し、すべて成功しました。

### 9.2 初期化中の保存と自動表示（追加確認）

[saved_view.rs](../../src/commands/watch_tui/saved_view.rs) に、本番の経路（`WorkspaceWatcher` の監視スレッドでの初期化 → `ContestSession::start_entry` による表示への接続 → `SavedViewSwitch` による準備と切り替え）を使うテストを追加しました。監視の開始だけをテスト用の `WorkspaceWatcher::start_with_startup_hook_for_test` に置き換え、初期化中のフックで実際にファイルを書きます。実際の通知は切り離しません。

| テスト | 確認内容 |
| --- | --- |
| `saves_during_startup_switch_to_the_latest_contest_after_ready` | 初期化中に abc482、abc483 の順に保存すると、Ready 後に両方を通常通知で受け付け、最新の受付先 abc483 に自動で切り替わる。通知の配送が落ち着いた後も受付は 2 件のまま |
| `a_manual_switch_after_ready_fences_saves_made_during_startup` | 初期化中の保存を受け付けた後に手動切り替えを確定すると、その保存では切り替わらない。その後の保存では切り替わる |
| `a_startup_save_recovered_after_a_lost_notification_runs_without_switching` | 基準指紋の後の初期化中の保存の通知を落とすと、照合で回収し（`Reconciliation`）、切り替えない。後着の通知でも重ねて受け付けず、切り替えない |

依頼の 5 項目との対応です。

| 項目 | テスト |
| --- | --- |
| 初期化中の通常保存通知が Ready 後の自動切り替えにつながる | `saves_during_startup_switch_to_the_latest_contest_after_ready`（本番経路）、`startup_recovers_a_save_between_registration_and_ready`（受付） |
| 複数 Contest への保存で最新の受付先が優先される | `saves_during_startup_switch_to_the_latest_contest_after_ready`、`startup_saves_keep_their_order_and_the_latest_is_the_view_candidate`。準備中の候補を新しい保存が置き換えることは既存の `newest_save_supersedes_a_view_prepared_for_an_earlier_contest` |
| より新しい手動切り替えを古い保存通知が上書きしない | `a_manual_switch_after_ready_fences_saves_made_during_startup`。準備中の候補の締め切りは既存の `manual_commit_fences_in_flight_preparation_and_only_a_later_save_can_switch` |
| 定期照合による回収では自動切り替えしない | `a_startup_save_recovered_after_a_lost_notification_runs_without_switching`、`startup_notification_lost_after_the_baseline_is_recovered_without_switching`。稼働中は既存の `recovered_write_runs_without_switching_even_when_its_notification_arrives_later` |
| 後着通知による二重実行が発生しない | 上の 3 件と `startup_notification_is_left_to_its_batch_by_an_earlier_pass` |

`saved_view` と `workspace_watch` のテスト 45 件を 5 回続けて実行し、すべて成功しました。

### 9.3 rc14 の SavedView と P1 のテスト

[saved_view.rs](../../src/commands/watch_tui/saved_view.rs) の既存のテストは、受付と準備の順序を決めるために `isolate_from_backend` で実際の通知を切り離しています（rc14 の通知順序の修正）。このテストは初期化の順序に依存せず、変更なしで成功しました。フィクスチャの構築を共通化し、切り離す理由のコメントを「初期化または定期の照合」に直しました。実際の保存から表示が移るテスト（`actual_saves_drive_workspace_view_transitions_and_restore_the_original_generation`）、P1 のサンプル検査のテスト 5 件も成功しました。

### 9.4 全回帰（Windows、PowerShell）

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功。警告 1 件（`folder_selection.rs` の未使用フィールド。P1 と同じ既存の警告） |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告 13 件（重複を除く）はすべて変更していないファイルの既存の警告で、P1 と同じ |
| `cargo test --locked --all-features --no-fail-fast` | 成功。本体 2,269 件成功・15 件 ignored・失敗 0（P1 の 2,257 件から 12 件増）。統合テストもすべて成功 |
| `cargo build --locked --release` | 成功 |
| `git diff --check` | 成功 |

全回帰は PowerShell から実行しました。Git Bash から関連モジュール（`workspace_watch`・`watch_tui`・`watcher`）の 162 件も実行し、成功しました。全回帰は 9.2 のテストを追加する前の結果です。追加後は対象のテストと fmt・clippy・`git diff --check` を再実行しました（報告で示す）。

## 10. macOS への影響

- `take_baselines` を、従来の `add_contest` の中と同じく関心の設定と FSEvents の登録より前に呼びます。順序、`require_new_write`、Ready 後の回収は変わりません（コード）
- 新しいテストとテスト用の登録失敗は Windows・Linux だけでコンパイルします。macOS のテストビルドで未使用になる `StartupPoint::Registered` には `allow(dead_code)` を付けました
- この環境では macOS 向けの型検査ができませんでした（`aws-lc-sys` の C ビルドに Apple のツールチェーンが必要）。**macOS での全回帰は未実施**です

## 11. P3 への引き継ぎ

P3 では Workspace Home に戻っても監視基盤（`WorkspaceWatcher` と notify の登録、索引、基準指紋）を保つ予定です。P2 時点の Home 復帰は、監視の停止要求 → 表示の終了 → 監視スレッドの join（全世代の失効、Watcher の破棄）→ 実行ワーカーの停止と join（キュー・結果の破棄）の順です（`WorkspaceRuns::return_home`、コード）。以下は設計上の注意で、P3 では未着手です。

### 11.1 P3 で維持する契約

- Home 滞在中は保存を実行しない。Home 中の書き込みを再 Open 後に実行しない
- 物理実行は最大 1 件。Home に入る前に実行中の attempt を中断して join する
- `RunScope`・`RunGeneration`・`RunId` の照合、古い世代の結果と通知の拒否
- 受付順、最新の受付先への自動表示、手動切り替えによる候補の締め切り、回収では切り替えない
- 回収済みの書き込みの後着通知を重ねて受け付けない
- ファイル実体と所有の確認、Recovery 状態、symlink・reparse point の拒否、P1 の Contest 単位のサンプル検査
- Cross-Contest Watch OFF、Standalone、Plain Watch は監視基盤を作らない
- 利用者向けの「Workspace Home に戻ると、監視と実行を停止し、保持していた結果を破棄します」（Testing ガイド）と INVARIANTS の「Workspace Home に戻ると監視を終了し、登録した全世代を失効させる」は、P3 で変えるなら文書も同時に直す

### 11.2 設計上の注意

| 論点 | 注意点 |
| --- | --- |
| Home 滞在中の通知と基準指紋 | Home 中の通知は実行せず、`SaveReceipt` も作らず、そのソースの基準指紋だけを現在の内容に更新する「吸収」の受付が要る（`source_event` に停止中の扱いを加える）。定期照合も同じく吸収する。吸収しないと、再 Open 後の最初の照合が Home 中の書き込みを差分として回収し、実行してしまう。Home 中に通知が欠け、次の定期照合より前に再 Open した場合、その書き込みは再 Open 後の照合で回収されて実行される。防ぐには再 Open 時に全ソースを読み直す（P2 で減らした読み込みが戻る）か、この範囲を非保証として明記するかを選ぶ |
| Home 復帰前の書き込み、復帰後の配送 | 保存の直後に Home へ戻ると、通知は固定窓（150 ms）の後に届く。P2 では監視を止めるので実行されない。P3 では停止（Home 入り）の時点で受付を締め切り、それ以後に処理する通知はすべて吸収する。締め切りは書き込みの時刻ではなく処理の時刻で決まる（既存の手動切り替えと同じ考え方） |
| Home 中の書き込み、再 Open 後の配送 | 再 Open の時点で受付箱に残っている通知（固定窓の期限前を含む）はまとめて吸収してから受付を再開する。再開の直後に届いた、再開前の書き込みの通知は区別できない（カーネルからの配送の遅れ。通常はごく短いが上限はない）。非保証として明記する |
| `SaveReceipts` と自動表示 | `SavedViewSwitch` は再 Open のたびに `handled_through = 0` で作られる。監視基盤を保つと `latest_notification` が Home の前の保存を指したままになり、再 Open 直後に古い保存へ自動で切り替わる。再 Open の時点の受付番号から候補を見る（または停止時に候補を消す）必要がある |
| Home 復帰時の実行停止とキュー | 現在は実行ワーカーを停止して join し、キュー・実行中・完了結果を捨てる。ワーカーを保つ場合は、全世代の `invalidate_scopes_and_join`（実行中の中断と join、待機の破棄、結果の削除）で同じ結果にする。世代を保ったまま結果を残すと、利用者向けの「結果を破棄する」と矛盾する。中断した Samples の再キュー（表示の切り替えで使う規則）は Home では行わない |
| 再 Open 時の世代と表示 | 全世代を失効させた場合、再 Open では新しい世代を登録し、`RunContext` を作り直す（P0 の計測で 172 Contest 分 約 40 ms）。世代を保つ場合は、Home 中の Refresh・Migrate・マニフェストの変更で失効した世代を使わないよう、`attach_registration` の再検証（`revalidate`、`matches_view`、`admit_samples`）を維持する。`RunId` の採番は世代ごとなので、世代を作り直せば古い結果は届かない。どちらでも、Home 中も監視スレッドの配置・マニフェストの照合は続ける |
| Refresh・Migrate と Windows の監視ハンドル | Windows では、開いたハンドルの祖先のディレクトリを rename できない（`FILE_SHARE_DELETE` でも）。Home にある監視ハンドル（ルート、配置先の親、Contest 直下）が Home の Refresh・Migrate・削除の rename と衝突しうる。P2 の Contest 表示中の Refresh は対象を一時停止して登録を外してから適用しているが、notify 8 の `unwatch()` はハンドルを閉じるのを待たない（3 章）。Home の操作の前に、対象（または全体）の登録を外し、**ハンドルが閉じたことを確認してから** rename する仕組みが要る。Watcher を破棄して作り直す場合も `Drop` は待たないので同じ。失敗した場合は rename を中止し、既存の no-clobber と失敗時の扱いを保つ |
| Workspace の切り替え・終了・Config の変更 | 監視スレッドを止めて join し（全世代の失効、Watcher の破棄）、その後で実行ワーカーを止めて join する（監視スレッドがワーカーの `Arc` を持つため、この順序でないと `stop_worker` が失敗する）。Config の変更（`watch.cross_contest`、Runner の設定）は現在「次の Contest の起動時に採用」なので、監視基盤を保つ場合は再 Open の前に作成時の値と比べ、違えば作り直す。Workspace ルートの実体が変わると監視スレッドは `Workspace directory was replaced` で終わるので、Home でその終了を検出して再作成か停止にする |
| 停止とハンドルの解放 | Home 復帰の後のハンドル数（471 → 115）は計測で確認しているが、notify のサーバースレッドが閉じるまでの時間は待っていない。Home の操作の直前にハンドルが残っている可能性は P2 時点でもある（推測） |

### 11.3 その他

- 稼働中の照合で新しい Contest を登録したときも、P2 で登録 → 基準指紋の順になった。それでも登録が変わると全ソースの照合を要求している（4.2）。新しい登録だけが変わった場合に照合を省けるかは、既存の登録の欠落と区別できるかによる。P3・P5 で検討する
- notify 8 の Windows 実装は通知の欠落を知らせない（3 章）。notify 9 は Rescan を出し、`unwatch` はサーバーが登録を外すまで応答を待つ（Windows の実装の `UnwatchAck`。ハンドルが閉じるまで待つかは未確認）。Windows で notify 9 に上げると、欠落時に定期照合を待たず回収でき、Refresh・Migrate のハンドルの問題も扱いやすくなる（未検証）
- 計測は `tools/cross-contest-perf` と P0・P1 の手順をそのまま使える。P2 以降は `baseline_pass` が基準指紋の全体、`initial_reconcile_sources` は記録されない

## 12. 未検証事項

- macOS での型検査と全回帰（この環境では `aws-lc-sys` のビルドに Apple のツールチェーンが必要で実行できなかった）。変更は `take_baselines` の呼び出し位置で、順序は従来と同じ（コード）
- Linux（inotify）での実行。順序は Windows と同じ経路
- 実際のバッファのあふれや `ReadDirectoryChangesW` の再発行の失敗による通知の欠落。テストでは受信済みの通知を捨てて模擬した。初期化中にあふれが起きる頻度は未計測
- ConPTY 上で、初期化中に保存した Contest へ Ready 後に表示が自動で切り替わること。本番の監視・接続・`SavedViewSwitch` の経路はテストで確認したが（9.2）、端末の描画とキー入力の処理は確認していない
- 6.1 の P1 と P2 の差の区間の長さ（`add_contest` の合計からの推測で、ファイルごとの時刻は計測していない）
- 合成 Workspace（100〜1,000 Contest）、利用者の原本の Workspace、再起動後の新規状態での計測
- 新規状態の計測は各 3 回（計測版は各 1 回）で、Defender の検査時間のばらつきが大きい
