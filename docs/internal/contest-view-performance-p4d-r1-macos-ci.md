# P4D-R1 後の macOS CI 失敗の修正とリリース前確認

2026-12-09。対象は `master` の `840fa7ad426a5649795a464a1f2dd2f116843eba`（受付スライスの持ち越しの回帰を加えたテスト修正）。比較元は `4f70328f704f7a35132fec7de7c257ccf85d2519`（P4D-R1）。開始時の `master` は `origin/master` と一致し、作業ツリーはクリーンだった。修正は同じ `master` の作業ツリーに加え、ブランチは作っていない。本番ビルドのコードは変更していない。

比較元の再現と原因の計測には、`git archive` で取り出した複製（作業者のスクラッチ領域。リポジトリには含めない）を使った。計測用の出力と遅延は複製にだけ入れた。

環境: macOS 26.6.2（25G83）、Apple M2（8コア）、16 GiB、APFS（大小文字を区別しない）。テストの一時ディレクトリは `/var/folders/…/T/`。rustc・cargo 1.100.1（`aarch64-apple-darwin`。CI と同じ版）。ローカルの既定の stable は 1.97.1 のため、すべてのコマンドで `+1.100.1` を指定した。

## 判定

CI の失敗は、テストの同期不足による。テストが受け取った macOS の実際の FSEvents 通知が、Open の接続時のサンプル検査の途中で無効化の版を進め、検査が正当に接続を拒否した。本番の `attach` は再照合して1回再試行するが、テストはその境界を通らずに `prepare_and_open` を直接呼んでいた。テストだけを修正した。

| 区分 | 判定 | 根拠 |
| --- | --- | --- |
| 前回のテスト修正による退行 | 該当しない | `840fa7a` が本番ビルドに加えた変更はない（`verdict_hook` はテストビルドだけで、このテストでは `None`）。失敗したテストと、それが通る本番の経路は `4f70328` と同じ。`4f70328` でも同じエラーを再現した（3.1節）。 |
| 既存テストの同期不足 | 該当する（原因） | 状態遷移を検証するテストが、ネイティブ通知を受け付けたまま本番の受付境界（`attach`）を迂回していた。遅れて届いた、テスト自身のディレクトリ作成・削除の通知で失敗する（2章）。 |
| 本番実装の問題 | 該当しない | 拒否は R1 の契約どおり。本番の `attach` は再照合と再試行で回復する（2.3節）。 |
| 正当な安全性検査による一時的な拒否 | 該当する（エラーの意味） | 検査の途中でトポロジー通知を受信したため、検査結果を合格として記録しなかった。 |

| 重要度 | 発見事項 | 判定 |
| --- | --- | --- |
| 中・修正済み（テスト） | macOS で `initialized_index` を使い、`prepare_and_open` を直接呼ぶテストは、テスト自身のディレクトリ作成・削除の FSEvents 通知を遅れて受け取る。Open の検査中に届くと `Interrupted` で失敗する。CI で失敗した `retired_and_paused_contests_leave_the_queue_and_resume_reindexes` のほか、`opening_a_partly_baselined_contest_takes_its_remaining_baselines_first` でも同じ失敗を再現した。 | 合成通知で状態遷移を検証する4件だけ、macOS でネイティブ通知を隔離した。実通知を検証するテストは変更していない（3.2節）。 |
| 情報（既存の挙動） | 本番の `attach` の再試行は1回。最初の検査と再試行の検査の両方の途中でトポロジー通知が届くと、Open はこのエラーを返す。 | 検査結果を記録せずに明示的に失敗する。R1 からの挙動で、今回は変更しない（7.2節）。 |
| 情報（既存の不安定さ） | 監視スレッドと実際の FSEvents 通知を使う `native_chmod_does_not_run_or_offer_hidden_view_but_writes_do` は、高い負荷の下で修正前・修正後とも失敗し得る。 | 原因は未特定。今回の範囲外で変更しない。CI で失敗した場合の扱いは8章（4.1節）。 |

## 1. CI の失敗

- 対象: `840fa7a` の push に対する CI の macOS ジョブ（[run 48089114856](https://github.com/toppoun/atc-rs/actions/runs/48089114856/job/147559643672)）。Rust 1.100.1、arm64。Windows とライセンス検査は成功した。
- 失敗: `commands::workspace_watch::tests::retired_and_paused_contests_leave_the_queue_and_resume_reindexes`。`src/commands/workspace_watch.rs:5611:14`（修正前の行）で `Custom { kind: Interrupted, error: "contest samples changed while attaching its Workspace view" }` の `unwrap` が失敗した。本体は2,319件成功、1件失敗、17件 ignored。
- CI のログは、ローカルの `gh` が未認証のため取得していない。テスト名、位置、エラー、件数は失敗の報告による。

## 2. 原因

### 2.1 拒否の経路

`WatchIndex::open` は、合格を保持していない世代を接続するとき、次の順で検査する。

1. `synchronize_sample_checks` で、inbox の無効化の版（`sample_version`）を自分の版にする
2. `verify_watch_samples` で全問題のサンプルを読む（ファイル I/O）
3. `revalidate` と `tests` の実体を照合する。実体が違えば同じメッセージで拒否する
4. `with_sample_version` で、inbox の版が手順1から変わっていないことを inbox のロック内で確かめてから、合格を記録する。変わっていれば `Interrupted`（`contest samples changed while attaching its Workspace view`）

inbox は、トポロジー通知（ルートなどの監視中の親の下で Contest ID の名前を持つ項目の作成・削除・名前の変更、索引済みの Contest の `.atc` と `tests` の変更、Contest 直下の staging の名前）、Rescan、バックエンドのエラーを受信した時点で版を進める。手順4は、統合レビューの M1（接続時のサンプル再検証）と、R1 の無効化の版の契約にあたる。版の確認を省くと、検査の途中に置き換えられた `tests` を合格として記録し得る。 [動作契約](INVARIANTS.md#5-watch--tui-consistency) [R1〜R3 の最終レビュー](cross-contest-performance-final-review.md)

本番の Open は `WatchIndex::attach` を通る。`prepare_and_open` が失敗すると、macOS の登録待ち（`WouldBlock`）を除いて、`reconcile(None)` の後に `prepare_and_open` を1回だけ再試行する。再試行の `open` は手順1で進んだ版を取り込んでから検査する。

### 2.2 テストが受け取った通知

テストの補助関数 `initialized_index` は、`WorkspaceWatcher::start` と同じ初期化の後の `WatchIndex` を返し、ネイティブ通知を受け付けたままにしていた。Windows・Linux には、ネイティブ通知を待つテストがあるため。

macOS では Workspace のルートを再帰の FSEvents アンカーとして登録し、ルートの下の Contest ディレクトリの作成・削除をトポロジー通知として受け付ける。FSEvents の配送は非同期で、遅れることがある。さらに `prepare_and_open` は `sync_macos_registrations(Some(id))` で開く Contest を登録し、notify 9 は登録の更新でストリームを作り直す。新しいストリームは前のストリームが最後に配送したイベント ID から再開するため、まだ配送されていない通知は更新の後に届く。

`retired_and_paused_contests_leave_the_queue_and_resume_reindexes` は、`abc900`〜`abc903` を作って初期化し、`abc900` を開き、`abc901` を削除し、照合、`abc902` の Pause と Resume の後に、`prepare_and_open` で `abc902` を直接開く。

### 2.3 計測による確認

`840fa7a` の複製に、inbox の版が進むたびに受信したイベントを出力する処理と、`open` の開始と拒否を出力する処理を加えた。監視テスト群（`commands::workspace_watch::`、63件、既定の並列度）を60回実行し、1回、CI と同じテストが同じ箇所・同じエラーで失敗した。そのテストの出力は次のとおり（時刻は `open(abc902)` の開始から）。

| 時刻 | 出来事 | 版 |
| ---: | --- | --- |
| 0 | `open(abc902)` の開始。手順1で版を取り込む | 0 |
| +0.5 ms | FSEvents から `abc901` の `Create(Folder)` と `Remove(Folder)` が届く（テストの準備での作成と、テストでの削除） | 0 → 2 |
| +2.1 ms | 手順4で版の変化を検出し、`Interrupted` を返す | — |

`tests` の実体の不一致（手順3）ではなかった。失敗の後にも同じ2件がもう一度届いた（版3、4）。

次に、同じ複製のテストビルドでだけ、`open` の手順3と4の間に500 msの待機を入れた。`abc900`〜`abc902` で初期化し、`abc900` を開いた後、`abc902` を開く処理の開始から50 ms後にルートへ `abc950` ディレクトリを作る確認用テストを、3つの方法で各20回実行した。

| `abc902` の開き方 | 結果 |
| --- | --- |
| `prepare_and_open` を直接呼ぶ（失敗したテストと同じ） | 対象の呼び出しに達した18回すべてで `Interrupted`（版 0 → 1） |
| 本番の `attach` | 対象の呼び出しに達した19回すべてで成功。どれも1回目が同じ理由で拒否され、再照合後の再試行で成功した |
| ネイティブ通知を隔離して `prepare_and_open` | 20回すべてで成功。拒否は0回 |

隔離していない2つの方法の計3回（直接呼ぶ方法の2回、`attach` の1回）は、その前の準備の `prepare_and_open(abc900)` が同じエラーで失敗し、対象の呼び出しに達しなかった（版 0 → 1）。テストの準備で作った Contest ディレクトリの通知が、遅れて届いた。削除をしない `opening_a_partly_baselined_contest_takes_its_remaining_baselines_first` の失敗（3.1節）は、この経路にあたる。

## 3. 修正前の再現と修正

### 3.1 修正前の再現

| 対象 | 条件 | 結果 |
| --- | --- | --- |
| `840fa7a` | 対象テストだけを200回 | 200回とも成功 |
| `840fa7a` | 監視テスト群63件を既定の並列度で30回 | 1回失敗。`opening_a_partly_baselined_contest_takes_its_remaining_baselines_first` の `prepare_and_open` が同じ `Interrupted` |
| `4f70328`（複製） | 監視テスト群62件を40回 | 3回失敗。3回とも `opening_a_partly_baselined_contest_takes_its_remaining_baselines_first` が同じ `Interrupted` |
| `840fa7a`（計測用の複製） | 監視テスト群63件を60回 | 1回失敗。CI と同じテスト・箇所・エラー（2.3節） |

`4f70328` の40回は、ほかのビルドや反復と同時に実行した。負荷の条件がそろっていないため、失敗率の比較ではなく、比較元でも起きることの確認として扱う。修正前後の比較は 4章で同じ負荷の下で行った。

### 3.2 修正内容

`src/commands/workspace_watch.rs` のテストだけを変更した。

- テストの補助関数 `synthetic_initialized_index` を追加した。`initialized_index` と同じ初期化をするが、macOS に限り、初期化の前に `isolate_callbacks_for_test` を呼ぶ。既存の `stepped_index` と、P4D の独立レビューの修正（`background_initialization_continues_while_a_check_is_held`）が使っている、テスト専用の通知の隔離である。2つの補助関数が共有する `WatchIndex::new` の呼び出しは `uninitialized_index` にまとめた。`initialized_index` の動作は変わらない。 [P4D の独立レビュー](contest-view-performance-p4d-review.md)
- 次の4件を `synthetic_initialized_index` に切り替えた。どれも合成通知で状態遷移を検証し、ネイティブ通知を待たずに `prepare_and_open` を直接呼ぶ。テストの検査内容は変えていない。
  - `retired_and_paused_contests_leave_the_queue_and_resume_reindexes`（CI で失敗）
  - `opening_a_partly_baselined_contest_takes_its_remaining_baselines_first`（3.1節で失敗を再現）
  - `the_opened_contest_is_indexed_and_baselined_before_the_others`、`a_large_contest_does_not_hold_admission_while_its_baselines_are_read`（失敗は観測していない。初期化の直後に、準備で作った Contest を `prepare_and_open` で直接開くので、2.3節の準備段階の拒否と同じ経路にある）
- 隔離するのは notify のコールバックだけ。テストの合成通知（`record_source_for_test`、`record_callback_for_test`、`WorkspaceBatch` の直接処理）は従来どおり inbox と受付の本番処理を通る。実際のバックエンドへの登録（`sync_macos_registrations`・`ensure_macos_ready`）、基準指紋、サンプル検査、版の照合も従来どおり。
- 実際の FSEvents 通知を検証するテストは変更していない。`initialized_index` を使う R3 の macOS 回帰2件（[macos_regression.rs](../../src/commands/workspace_watch/tests/macos_regression.rs)）はプローブで起動時の通知を排出し、カーネルからの通知を待ち、本番の `attach` で開く。監視スレッドを起動するテスト（`discovers_new_and_moves_existing_contests_and_retires_deleted_scopes` など）と [macOS の登録](../../src/watcher/macos_workspace.rs)のテストも同じ。
- Windows・Linux では `synthetic_initialized_index` は `initialized_index` と同じで、4件の動作は変わらない（7章）。
- 版の確認、所有・安全性の検査、`Interrupted` の扱い、本番の受付境界は変更していない。テストの無効化、待機・再試行の追加、並列度の変更はしていない。

最初は `initialized_index` 自体で macOS の通知を隔離した。この案では、修正後の監視テスト群を `840fa7a` と同時に反復したところ、打ち切るまでに完了した9回すべてで、R3 の2件（`r3_open_registers_the_partly_baselined_contest_before_background_finishes`、`r3_failed_registrations_wait_independently_and_keep_healthy_notifications`）が `probe was not delivered` で失敗した。実通知を待つテストまで隔離したためで、この案は採らなかった。最初の呼び出し元の調査で、入れ子のテストモジュールを見落としていた。同じ反復の1回で、`native_saves_preempt_and_requeue_the_original_sample_run_then_join_on_stop` も8秒の待機の時間切れで失敗した。このテストは監視スレッドを起動し（`start`）、2秒かかる最初の実行の間に、次の保存の実通知が届くことを前提にする。補助関数の隔離の影響を受けない。最終の修正と修正前の各140回の反復では失敗していない。

[テストの補助関数](../../src/commands/workspace_watch.rs) [通知の隔離](../../src/watcher.rs)

## 4. 修正後の反復

デバッグビルドのテストバイナリ（Rust 1.100.1）を直接実行した。「同時」は、修正前（`840fa7a`）と修正後のバイナリを別プロセスで同時に反復し、同じ負荷の下で比べたもの。

| 対象 | 条件 | 修正前（`840fa7a`） | 修正後 |
| --- | --- | --- | --- |
| `retired_and_paused_contests_leave_the_queue_and_resume_reindexes` | 単独で反復 | 200回とも成功（3.1節） | 300回とも成功 |
| `opening_a_partly_baselined_contest_takes_its_remaining_baselines_first` | 単独で反復 | — | 300回とも成功 |
| 監視テスト群63件（既定の並列度） | 同時に140回（60回と80回） | 5回失敗。すべて同じ `Interrupted`（`opening_a_partly_baselined_contest_takes_its_remaining_baselines_first` 4回、`retired_and_paused_contests_leave_the_queue_and_resume_reindexes` 1回） | `Interrupted` は0回。1回、別のテスト `native_chmod_does_not_run_or_offer_hidden_view_but_writes_do` が失敗（4.1節） |
| `r1_worker_replacement_applies_verdicts_sent_before_its_failure`、`r1_worker_replacement_admits_verdicts_left_by_an_expired_slice_on_the_next_turn`（`840fa7a` で追加した受付スライスの持ち越しの回帰） | 2件を単独で反復 | — | 200回とも成功。監視テスト群の140回でも成功 |
| `discovers_new_and_moves_existing_contests_and_retires_deleted_scopes`（P4D-R1 の独立レビューで Windows の並列反復中に1回失敗） | 単独で反復 | — | 200回とも成功。監視テスト群の140回でも成功 |
| `home_during_initialization_absorbs_saves_of_contests_indexed_later`（同上） | — | macOS ではコンパイルされない | 同左 |
| `native_chmod_does_not_run_or_offer_hidden_view_but_writes_do` | 単独で、別プロセスの監視テスト群の反復を負荷にして同時に250回 | 1回失敗（4.1節） | 250回とも成功 |

修正前の失敗の位置は、`retired_and_paused_contests_leave_the_queue_and_resume_reindexes` が最初の `prepare_and_open(abc900)`（`abc901` の削除より前）、`opening_a_partly_baselined_contest_takes_its_remaining_baselines_first` が1回目（`abc901`）2回、2回目（`abc900`）2回だった。どの位置でもテストはまだ何も削除していないので、届き得るトポロジー通知はテストの準備で作った項目のものに限られる（これらの実行には計測を入れていない）。2.3節の準備段階の拒否と同じ経路で、CI の失敗（`abc902` を開く2回目の呼び出し）とは位置が違う。

R3 の macOS 回帰2件（実通知）は、修正後の監視テスト群の140回にすべて含まれ、すべて成功した。

### 4.1 `native_chmod_does_not_run_or_offer_hidden_view_but_writes_do`

監視スレッドを起動し、実際の FSEvents 通知で、権限の変更では実行も表示の候補もできず、書き込みではできることを確かめるテスト。この修正で変えたテストではなく、本番の経路も修正前後で同じ。

| バイナリ | 条件 | 結果 |
| --- | --- | --- |
| 修正後 | 監視テスト群、同時に140回 | 1回失敗。権限を変えた後に元と同じ内容を書き込むと、最初の通常保存の受付番号が1でなかった（`assert_eq!(same_content.sequence, 1)`）。この実行の詳しい出力は保存していない |
| 修正前（`840fa7a`） | 単独、負荷ありで250回 | 1回失敗。2回目の書き込み（権限の変更と新しい内容）の通常保存が8秒以内に受け付けられなかった（`wait_for` の時間切れ） |
| 修正後 | 単独、負荷ありで250回 | 250回とも成功 |

修正前のバイナリでも失敗するので、既存の不安定さと判断した。原因は特定していない。[rc14 の macOS 回帰の記録](rc14-macos-regression-and-saved-view.md)は、このテストが指紋照合の要求の直後に書き込むため、照合が通知より先に書き込みを受け付ける順序になり得ると、コードから推測していた。修正前の失敗はこの推測と矛盾しない。修正後の失敗（受付番号が2以上）は、1回の `fs::write`（切り詰めと書き込み）が2回の保存として受け付けられた可能性があるが、確認していない。今回の範囲外として変更していない（7.4節）。

## 5. macOS 全回帰

最終の作業ツリー（`840fa7a` に、3.2節のテストの変更と `docs/internal/` の文書の変更を加えたもの。コミットしていない）に対して、リポジトリのルートで順に実行した。すべて `cargo +1.100.1`。ログは作業者のスクラッチ領域に保存し、リポジトリには含めない。

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features --all-targets` | 成功。bin で警告3件（bin test は同じ3件の重複）。6章 |
| `cargo clippy --locked --all-targets --all-features` | 成功。bin で16件、bin test で16件（うち13件は重複）。6章 |
| `cargo test --locked --all-features --no-fail-fast` | 成功。本体2,320件成功、失敗0件、17件 ignored。統合テストは13バイナリで83件成功。ほかに、テストが子プロセスとして起動した3件が成功 |
| `cargo build --locked --release` | 成功。警告4件（6章）。生成物は Mach-O 64-bit arm64 |
| `git diff --check` | 成功（文書の最終更新の後にも実行した） |

本体の件数（成功2,320、17件 ignored）は、CI の失敗した実行（成功2,319、失敗1、17件 ignored）と合計が一致する。統合テストの83件は、P4D-R1 の独立レビューが記録した macOS の CI と一致する。

## 6. 警告

新しい警告はない。修正前（`840fa7a` を取り出した複製）を同じ Rust 1.100.1 でビルドし、警告の種類と箇所を比べた。

| コマンド | 警告 | `840fa7a` との比較 |
| --- | --- | --- |
| `cargo check --all-targets` | `settings_store.rs` の `permissions` の未使用、`tui/message.rs` の `fetch_update` の非推奨2件 | 同じ |
| `cargo clippy --all-targets` | bin 16件（上の3件、`watch_tui.rs` の enum の大きさの差3件、引数の多い関数6件など） | 同じ |
| `cargo build --release` | 上の3件と、`folder_selection.rs` の `OpenExplorer` の未使用フィールド | 同じ |

`fetch_update` の非推奨は Rust 1.100 系で出る。1.97.1 で記録した過去の macOS の回帰（`permissions` と `OpenExplorer` だけ）との差は、ツールチェーンの差による。テストの変更は `#[cfg(test)]` のモジュール内だけで、リリースビルドには入らない。

## 7. 影響と残る範囲

### 7.1 Windows・Linux への影響

- 本番ビルドのコードは変わらない。テストでは、Windows・Linux の `synthetic_initialized_index` は `isolate_callbacks_for_test` の行がコンパイルされず、`initialized_index` と同じ処理になる。切り替えた4件の動作も、`initialized_index` を使う残りのテストの動作も変わらない。`initialize` は `&mut self` を取り、隔離の関数はテストビルドの全 OS にあるため、警告は増えない（コードからの確認。Windows・Linux ではビルドしていない）。
- Windows・Linux では、テストの準備で作ったファイルは監視の登録より前なので通知されない。CI で失敗したテストの `abc901` の削除は登録の後なので、その通知が `abc902` の検査中に届けば同じ拒否が起き得る。P4D-R1 の独立レビューの Windows の並列反復と全回帰では起きておらず、Windows で検証できないため、この4件の Windows・Linux での入力は変えていない。 [P4D-R1 の独立レビュー](contest-view-performance-p4d-r1-review.md)
- Windows の並列反復で不安定だった `home_during_initialization_absorbs_saves_of_contests_indexed_later` は macOS ではコンパイルされない（`#[cfg(not(target_os = "macos"))]`）。この修正の対象外で、変更していない。

### 7.2 本番の Open の再試行

本番の `attach` は、`prepare_and_open` の失敗の後に1回だけ再照合して再試行する。最初の検査と再試行の検査の両方の途中でトポロジー通知が届くと、Open は `contest samples changed while attaching its Workspace view` で失敗する。検査結果は合格として記録されない。失敗後の TUI の表示と再操作は、今回確認していない。2.3節の確認では、検査の途中に1回だけ通知が届いた19回は、すべて再試行で成功した。Workspace のルートの下で Contest ディレクトリの作成・削除が続く間の Open の失敗頻度は測っていない。R1 からの挙動で、安全性の契約どおりの明示的な失敗なので、今回は変更しない。

### 7.3 既知の Low 指摘

P4D-R1 の独立レビューの「低・対象外（既存）」の指摘（Stress の保存経路 `persist_failure_inner` で、Contest をパスから開き直してからロックを作るため、非協調の置換が入ると置換先に空のロックファイルが残り得る）は、今回の対象外で変更していない。保存自体は再照合で拒否される。リリースは妨げない。 [P4D-R1 の独立レビュー](contest-view-performance-p4d-r1-review.md)

### 7.4 未検証事項

- Linux の全回帰と inotify の実機検証は未実行。この修正で Linux のテストの動作は変わらない。
- 修正後のコミットに対する CI（Windows・macOS）は未実行。コミットと push はしていない。
- Windows では、この修正をビルド・実行していない。
- CI ランナー（macOS 26 arm64）の FSEvents の配送遅延の大きさ。CI の失敗した実行での通知の到着順は、ログに記録がなく確定できない。ローカルの計測で同じテスト・箇所・エラーを再現し、その原因を記録した（2.3節）。
- notify 9 がストリームを作り直した後に、同じイベントがもう一度届いた理由（2.3節の版3、4）。拒否の判定には影響しない。
- `native_chmod_does_not_run_or_offer_hidden_view_but_writes_do` の不安定さの原因（4.1節）。修正前のバイナリでも負荷の下で失敗する。CI で失敗すれば、リリース前 CI の再実行が必要になり得る。テストの同期を見直す作業は、今回の範囲外の後続とする。
- 実通知の時間に依存する `native_saves_preempt_and_requeue_the_original_sample_run_then_join_on_stop` は、高い負荷の下で1回失敗した（3.2節）。修正前のバイナリでの再現は試していない。

## 8. リリース判定

今回の CI の失敗の原因は、macOS の実際の FSEvents 通知を受け付けたまま、本番の受付境界を通らずに Open の検査を呼ぶテストの同期不足だった。本番の実装の問題ではなく、検査は R1 の契約どおりに拒否していた。テストだけを修正し、修正前に失敗していた条件で `Interrupted` は起きなくなった（同じ負荷の下で修正前5回、修正後0回）。macOS 実機の全回帰は成功し、新しい警告はない。

今回の範囲に、リリースを妨げる問題は見つからなかった。リリースの前に残っているのは次のとおり。リリースの操作は [RELEASE.md](RELEASE.md) に従い、ユーザーが行う。

- この修正はコミットしていない。コミットして `master` に push し、そのコミットの CI（Windows・macOS）の成功を確認する
- Linux の全回帰と inotify の実機検証（7.4節）
- 既存の不安定なテスト `native_chmod_does_not_run_or_offer_hidden_view_but_writes_do`（4.1節）が CI で失敗した場合は、RELEASE.md の手順で失敗を調べ、再実行で成功しただけなら不安定性として記録する
- 既知の Low 指摘（7.3節）は後続の作業で扱う

参照資料は [AGENTS.md](../../AGENTS.md)、[RELEASE.md](RELEASE.md)、[動作契約](INVARIANTS.md#5-watch--tui-consistency)、[P4D-R1 の独立レビュー](contest-view-performance-p4d-r1-review.md)、[P4D の独立レビュー](contest-view-performance-p4d-review.md)、[R3 の記録](cross-contest-performance-review-r3.md)。
