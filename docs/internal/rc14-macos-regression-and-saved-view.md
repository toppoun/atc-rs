# rc14 の macOS 回帰確認と SavedView テストの修正記録

開発者向け。2026-11-30 時点の調査・修正・検証の記録です。現行の仕様ではありません。前提は [CI 失敗の調査記録](rc14-ci-failure-investigation.md) と [Windows の DACL 保全の実装記録](rc14-windows-dacl-implementation.md) を参照してください。

- 対象: `61273e2` に対する作業ツリーの変更
- 環境: macOS 26.6.2（build 25G83）arm64、8 コア、rustc 1.97.1
- 根拠の区別: **実測**はこの環境で実行した結果、**コード**はソースの記述、**推測**は未確認の解釈

## Windows 修正の macOS 互換性

| 確認対象 | 結果（コード） |
| --- | --- |
| Settings の `save_existing_with` | Unix の手順と順序は修正前と同じ（書込 → メタデータ複製 → 同期 → 一時ファイルの照合 → 置換先の再照合 → 置換 → 親の同期 → 保存後の照合） |
| `Publication` | macOS では `safe_file::replace_file`（同一ディレクトリの `rename`）を呼ぶ。一時ファイルの `TempPath` は関数の終わりまで保持し、失敗時の削除も変わらない |
| `metadata_contract` の引数 | macOS は `macos::metadata_contract` を使い、変更の影響を受けない |
| Registry の `publish` | Unix の置換は `rename`、初回作成は `hard_link` のまま |
| mode・ACL・xattr | `safe_file::macos_metadata` は未変更。複製と公開前後の照合の経路も同じ |
| ロックと復旧 | ロックの取得・再確認、公開後の状態の分類、候補の保全は未変更 |
| `Cargo.toml` | 追加した機能は `cfg(windows)` の依存だけ |
| テストの差し込み点 | `macos_tests.rs` と `settings_screen.rs` の書き換えは型の変更への追従で、期待値は同じ |

### 見つかった差と修正

Registry の `StageHandle` は、Unix で候補を開いたハンドルを公開の直後に閉じるようになっていました。修正前は、候補の後始末と公開後の照合が終わるまで開いたままでした。この間は候補の実体 ID で照合するため、ハンドルを閉じると、その ID が再利用されないという保証がなくなります。

- 実害は再現していない。ロックに協調しない外部の削除・作成が重なる必要がある（推測）
- Unix だけで複製ハンドルを反復の終わりまで保持し、従来の寿命に戻した（[store.rs](../../src/workspace_registry/store.rs) の `_identity_pin`）。複製に失敗した場合は公開前の `BeforePublish`
- 変更は `cfg(unix)` の中だけで、Windows の生成コードは変わらない
- ハンドルの寿命そのものを検出する回帰テストは追加していない

修正前の HEAD で、`settings_store`（29 件）、`workspace_registry`（36 件と子プロセス用）、`tui::settings_screen`（29 件）、`safe_file`（14 件）のフィルターは成功しました（実測）。

## SavedView テストの失敗

### 原因（実測）

一時的な計測を本番コードに入れ、初回指紋照合、FSEvents のコールバック、受付の `SaveOrigin`、重複排除、表示準備、Switch を時刻つきで記録しました。計測は調査後に取り除いています。

失敗した実行は、次の順序でした。

1. 監視の登録が回収を要求する
2. テストがソースを書き込む
3. 150 ms の固定窓が満了する。この時点で書き込みの通知は届いていない
4. 指紋照合が書き込みを `Reconciliation` として受け付け、実行要求を出す
5. FSEvents のコールバックが届く。同じ実体・内容・書込時刻なので重複として捨てる
6. 通常通知の受付がないので、テストの待機が時間切れになる

- 単体の `newest_save_...` を 400 回実行して失敗した 42 回は、すべてこの順序で、**最初の** `save()` で止まった。2 回目の保存、表示準備、Switch の段階で止まった実行はなく、監視の警告と準備の失敗もなかった
- 失敗した実行で、書き込みから最初のコールバックまでは最小 170 ms、中央値 450 ms、最大 1.6 秒。成功した実行の一例では約 10 ms
- 監視開始より前にテストが作ったファイルの通知が、この時期に遅れて届く実行があった。配信が遅れる理由は未特定
- `watch_tui::tests::actual_saves_drive_workspace_view_transitions_and_restore_the_original_generation`（実 FSEvents の end-to-end）も、同じ順序で失敗した。CI では失敗していないが、この環境では再現した

CI の実行がこの順序だったかは、CI のログに受付の記録がないため確定できません（推測）。

### 本番コードの判断

動作は [INVARIANTS](INVARIANTS.md) の契約 5 のとおりで、製品コードの不具合とは判断せず、監視と表示の処理は変えていません。

利用者への影響はあります。監視の登録直後や登録の更新中に保存し、通知より照合が先になると、テストは実行されても表示は自動で切り替わりません。実際の利用でこの順序になる頻度は測っていません。

### テストの修正

- 表示準備の競合テスト（[saved_view.rs](../../src/commands/watch_tui/saved_view.rs) の既存 4 件）は、実 FSEvents を切り離し（`isolate_from_backend`）、本番の通知バッチ処理にパスを直接渡す（`notify_for_test`）。受付、`SaveReceipt`、表示準備は本番の経路のまま
- `recovered_write_runs_without_switching_even_when_its_notification_arrives_later` を追加した。実 FSEvents を切り離したまま指紋照合だけを要求して（`recover_for_test`）CI で疑われた順序を固定し、回収が `Reconciliation` になること、実行結果が届くこと、表示を切り替えないこと、後着通知を重ねて受け付けないことを確認する
- 通常通知で最新の保存先に切り替えることは、既存の `newest_save_supersedes_...` と end-to-end のテストで確認する
- end-to-end のテストは実 FSEvents のまま。保存の前に `settle_native_for_test` で、監視対象外のプローブファイルの通知が届き、固定窓と指紋照合が残っていないことを待つ。同じストリームは発生順に配信するという前提に依存する
- 待機の失敗には、段階、最後の表示更新、受付数、最新の受付と `SaveOrigin`、保留中の通知、監視の警告を出す。待機時間（8 秒）は変えていない。`ignore` の追加とアサーションの緩和はしていない

追加した `isolate_from_backend`、`recover_for_test`、`notify_for_test`、`settle_native_for_test`、プローブの受信記録は、すべて `cfg(test)` です。

## 修正前後の再現率（実測）

分母は実行回数、分子は 1 件以上失敗した回数です。モジュールは `saved_view` の全テストで、修正前は 4 件、修正後は 5 件です。

| 実行方法 | 修正前 | 修正後 |
| --- | --- | --- |
| `newest_save_...` 単体 | 7 / 200 | 0 / 400、最終コードで 0 / 100 |
| モジュール、直列（`--test-threads=1`） | 12 / 50 | 0 / 100、最終コードで 0 / 100 |
| モジュール、既定の並列 | 16 / 50 | 0 / 200、最終コードで 0 / 200 |
| end-to-end 単体 | 26 / 100 | 0 / 300、最終コードで 0 / 100 |
| 全ユニットテスト、既定の並列 | `newest_save_...` 0 / 10、end-to-end 3 / 10 | 最終コードで 0 / 4 |

- 修正前は HEAD のテストバイナリ（計測なし）の値です。計測を入れたバイナリでは `newest_save_...` が 42 / 400、end-to-end が 63 / 100 で、出力の有無で頻度が変わりました
- 修正前のモジュール実行では、`save()` を共有する 4 件すべてが失敗することがありました
- 「最終コード」より前の修正後の値は、回収経路のテストを `recover_for_test` に変える前のバイナリです。このときの全ユニットテストの反復は途中で打ち切りました。失敗は記録されていませんが、完了回数は残していないので表に含めていません
- 追加した回収経路のテストは、作成の途中で受信側を先に破棄する不備があり、モジュールの並列で 41 / 100 失敗しました。直した後の値が上の表です
- 実 FSEvents の経路は、end-to-end のテストと `workspace_watch` の実通知テストで確認しました。修正前の `workspace_watch` モジュールは 0 / 15 でした

## 全回帰（実測）

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 終了コード 0 |
| `cargo check --locked --all-features` | 終了コード 0 |
| `cargo clippy --locked --all-targets --all-features` | 終了コード 0 |
| `cargo test --locked --all-features --no-fail-fast` | 2318 成功、0 失敗、17 ignored |
| `cargo build --locked --release` | 終了コード 0 |
| `git diff --check` | 終了コード 0 |

- 比較基準の Phase 9C-1（2317 成功、17 ignored）との差は、追加したテスト 1 件
- clippy の警告は 14 件。`check` の 1 件（`permissions`）と release ビルドの 2 件（`permissions`、`folder_selection.rs`）を含め、指摘位置はすべて今回変更していない行で、新しい警告はない

## 未検証事項

- Rust 1.100.1。この環境には 1.97.1 だけがあり、ツールチェーンは追加していない
- CI ランナー（`macos-26-arm64`）での実行と、CI の失敗がこの記録の順序だったこと
- FSEvents の最初の配信が遅れる理由と、高負荷時の遅れの上限。`settle_native_for_test` は 8 秒で失敗する
- `workspace_watch` の実通知テストのうち、`native_chmod_does_not_run_or_offer_hidden_view_but_writes_do` は指紋照合の要求直後に書き込むため、同じ順序になる余地がある（コードからの推測）。今回の反復では失敗しておらず、変更していない
- 実際の利用で自動切り替えが起きない頻度
- ハンドルの寿命を戻した理由になる ID の再利用は、再現していない

### Windows で追加確認が必要な範囲

Windows ではビルドしていません。製品コードの変更は `cfg(unix)` の中だけですが、次のテストとテスト用コードは Windows でもコンパイルされ、実行されます。

- `saved_view` の 5 件。`notify_for_test` は、監視側が持つソースのパスと表記が一致しないと監視スレッドが panic する。Windows の `watch_directory` は canonicalize しない
- `actual_saves_drive_...`。`settle_native_for_test` のプローブ通知が届くこと。Windows はディレクトリごとの監視なので、プローブ（ルート直下）の受信は、ほかのディレクトリの通知が配信済みである保証にならない。Windows は初回の指紋照合を Ready の前に行うため、今回の順序は起きない想定（コード）
- 上記を含む全回帰
