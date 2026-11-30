# rc14 最終レビュー・Windows 回帰検証

開発者向け。2026-12-01 時点のレビューと検証の記録です。現行の仕様ではありません。製品コードは変更していません。Windows の置換方式の設計と実装は[設計記録](rc14-windows-dacl-replacement-design.md)と[実装記録](rc14-windows-dacl-implementation.md)、macOS 側の修正は [macOS の回帰記録](rc14-macos-regression-and-saved-view.md)を参照してください。

- 対象コミット: `cfbe6381ece2e6ecd77108fdaf6f5c199cb1d7df`（`master`。作業ツリーは開始時点で clean）
- 比較元: `v0.1.0-rc.14` の `d0793e12d0e5dba8c15294851cb4b931658c1498`。失敗した Workflow は `actions/runs/46140981159`
- 環境: Windows 11 Home（build 26200）x86_64、C: と D: はともに NTFS、管理者でない Medium のトークン、rustc 1.97.1
- 検証ログとスクリプトは `target/rc14-final-review/` の一時ファイルです（Git 管理外）。判断に必要な値はこの文書に転記しています
- 根拠の区別: **実測**は今回の実行結果、**コード**はソースの記述、**推測**は未確認の解釈

## 結論

- ローカル検証の範囲では、rc14 の公開を妨げる重大な問題は見つからなかった。GitHub Actions 上では未検証
- 統合後の Windows の全回帰は、Claude Code の Bash から実行して単体 2,249 成功 / 4 失敗 / 15 ignored、統合テストの失敗 4 件。失敗 8 件は、既知の実行環境依存（コンソールの Ctrl+C 4 件、C++ の debug ビルド 4 件、`0xC0000139`）と同じ集合で、利用者のターミナルでの個別再実行ではすべて成功した（実測）
- CI で失敗した 8 件は、通常の `%TEMP%`、C: と D: の `legacy` の ACL、C: の `auto-inherited` の ACL のすべてで成功した（実測）
- macOS 側の修正は、Unix の `StageHandle` を除いてすべて `#[cfg(test)]` のテスト基盤で、Windows の製品動作に影響しない（コード）。SavedView の 5 件と実通知の 1 件は Windows で 20 回連続で成功した（実測）
- 新しい警告はない。clippy は本体 13 件・テスト 13 件（重複 10 件）、リリースビルドは 1 件で、いずれも今回の差分の外にある既存の警告（実測）
- 公開前の修正が望ましい問題はなし。公開後に対応可能な低重大度の問題を 2 件記録した（下記）

## 1. 差分の範囲

`d0793e1..cfbe638` は 30 ファイル、+3,654 / −217 行（コード）。

| 区分 | ファイル | Windows の製品動作への影響 |
| --- | --- | --- |
| Windows の置換方式（M2P） | `safe_file/windows_replace.rs`（新規）、`safe_file.rs`、`workspace_registry/store.rs`・`store/files.rs`、`settings_store.rs`、`Cargo.toml`（`Wdk_Foundation`） | あり（本レビューの主対象） |
| Windows のテスト | `safe_file/windows_acl_test_support.rs`、`windows_replace/tests.rs`、`store/tests/windows_acl.rs`、`settings_store/tests/windows_tests.rs`、`store/tests.rs`、`launcher_tests.rs` | なし（テスト専用） |
| macOS 側の修正 | `watcher.rs`、`workspace_watch.rs`、`watch_tui.rs`、`watch_tui/saved_view.rs` | なし。追加・変更はすべて `#[cfg(test)]` の内側（後述） |
| Unix の `StageHandle` | `store.rs`・`store/files.rs` の `#[cfg(unix)]` | なし（Windows ではコンパイルされない） |
| テストの差し込み点 | `tui/settings_screen.rs`、`settings_store/tests/macos_tests.rs` | なし（期待値は同じ） |
| 文書 | `docs/configuration.md`、`docs/troubleshooting.md`、`docs/tui.md`、内部資料 | なし |

## 2. M2P の安全性評価

[windows_replace.rs](../../src/safe_file/windows_replace.rs) と両ストアの呼び出しを全行読みました（コード）。

### ファイル操作

| 観点 | 評価 | 根拠 |
| --- | --- | --- |
| 候補の作成 | 問題なし | `create_staged` は親ディレクトリのハンドルを `RootDirectory` に、単一の名前で `NtCreateFile(FILE_CREATE)` を呼ぶ。`FILE_OPEN_REPARSE_POINT`・`FILE_NON_DIRECTORY_FILE` を指定する。名前の衝突は `STATUS_OBJECT_NAME_COLLISION` → `AlreadyExists` になり、`tempfile` の再試行に乗る |
| パス解決 | 問題なし | `single_component` が空、`.`、`..`、`/`、`\`、`:`、NUL を拒否する。`:` の拒否で、置換先・候補の名前としてストリームを指定できない。中間の経路は解決しない |
| `tempfile` の `make_in(".")` | 問題なし | 作業ディレクトリの相対パスは名前の生成にだけ使う。`disable_cleanup(true)` は tempfile 3.27.0 の `TempPath` に引き継がれ、作業ディレクトリ上の同名ファイルを消すことはない |
| 実体の確認 | 問題なし | `publish` は置換先をディレクトリハンドル相対で `FILE_OPEN_REPARSE_POINT` で開き直し、reparse 属性を拒否し、各ストアの照合（Registry はファイル実体、Settings は `file_identity`）を通す。rename 後に、開いておいた置換先のリンク数が 0 または削除保留であることを確かめる |
| symlink・reparse point・非通常ファイル | 問題なし | 基準の reparse 属性は `ensure_replaceable` が拒否し（`SETTABLE_ATTRIBUTES` 外）、`publish` 直前にも拒否する。両ストアは基準の読み込みで既にリンクを拒否する |
| 初回作成の no-clobber | 変更なし | Registry の初回作成は従来の `rename_noclobber_platform` と属性のみのガード（`StageHandle::Guard`）。Settings の新規作成経路は変更していない |
| 原子的な置換 | 問題なし | 同じディレクトリハンドル相対の `FileRenameInformationEx`（`REPLACE_IF_EXISTS \| POSIX_SEMANTICS`）。`ReplaceFileW` への退避経路はない |
| POSIX rename の使用条件 | 問題なし | `STATUS_NOT_IMPLEMENTED`・`INVALID_INFO_CLASS`・`INVALID_PARAMETER`・`NOT_SUPPORTED` は `Unsupported` として公開前に停止する。権限を広げる代替手段への切り替えはない |
| 共有モードとハンドルの寿命 | 問題なし | 候補は `READ \| DELETE` の共有だけを許し、第三者は書き込みで開けない。置換先の確認用ハンドルは `FILE_READ_ATTRIBUTES` だけで全共有のため rename を妨げない。Registry の候補ハンドルは `publish` の終了で閉じ、Settings の `StagedReplacement` は公開・失敗のどちらでも解放する |

### メタデータ保全

| 観点 | 評価 | 根拠 |
| --- | --- | --- |
| DACL の全バイト一致 | 問題なし | `GetKernelObjectSecurity` の記述子（制御ビットを含む）をそのまま `SetKernelObjectSecurity` で設定し、`SE_DACL_AUTO_INHERITED` があれば `SE_DACL_AUTO_INHERIT_REQ` を付ける。候補と公開後をともに全バイトで照合する |
| ACE の順序・継承・保護 | 問題なし | 記述子を再構成しないので順序・フラグ・保護ビットは変わらない。6 形 × 2 種類の親 × 3 回のテストが 3 条件の `TEMP` で成功（実測） |
| 所有者・グループ | 問題なし | 所有者は設定せず、候補と違えば公開前に拒否する。グループは違えば設定してから照合する |
| 属性・作成日時 | 問題なし | `FileBasicInfo` で `SETTABLE_ATTRIBUTES` と作成日時を複製し照合する |
| Archive | 意図どおり | 置換が設定する変更の印として比較から外す（`UNCOMPARED_ATTRIBUTES`） |
| ADS | 問題なし | 16 本・各 1 MiB の上限。列挙バッファは 4 KiB から 64 KiB まで倍増し、超えれば拒否。各ストリームは `size + 1` までしか読まず、SHA-256 で複製前後を照合する。列挙の解析は全オフセットを境界検査し、`NextEntryOffset` は単調増加なので無限ループしない |
| 圧縮・暗号化・整合性ラベル | 拒否 | 設定できない属性、SACL のラベル・resource attributes のエントリ、ラベルを問い合わせできないファイルシステムは公開前に拒否する |
| 非対応ファイルシステム | 安全に失敗 | ストリームの列挙・ラベルの問い合わせ・POSIX rename のいずれかが非対応なら公開前に停止する（コード。実機は未検証） |

### セキュリティと競合

| 観点 | 評価 | 根拠 |
| --- | --- | --- |
| 候補の作成時 DACL | 問題なし | 作成時に、現在のユーザー（`TokenUser`）だけに `FILE_ALL_ACCESS` を許可する保護 DACL を渡す。ACL の長さは `8 + 8 + SID 長`（SID 長は 4 の倍数）で正しい |
| 最終 DACL の設定から公開まで | 既知の非保証範囲 | 候補は置換先と同じ DACL を持つので、第三者の権限は置換先に対するものを超えない。書き込み共有は拒否される |
| 非協調的な外部書き手 | 既知の非保証範囲 | 実体の照合から rename までの差し替えは、rename 後のリンク数で検出して公開後のエラーにする（取り消さない）。内容だけの書き換えは検出できない。実装記録の「残存する競合可能性」と一致 |
| 公開前の再照合 | 問題なし | Registry は `same_baseline` と `is_current`、Settings は `inspect_writable` で、DACL を含む契約を比較する。Settings は DACL・所有者・グループ・作成日時・ストリームの外部変更も `Conflict` になった |
| 公開後の検証 | 問題なし | Registry は読み直して実体・内容・契約を照合し、Settings は `accept_saved_candidate` で契約を比較する |
| 公開前後のエラー分類 | 問題なし | `PublishFailure::renamed` で rename の前後を区別する。Registry は従来どおり読み直しで `CandidatePresent` / `BaselinePresent` / `Unknown` を判定し、Settings は `post_commit_error` で基準と同じなら `BeforeCommit` に戻す |
| 失敗時の候補の削除 | おおむね問題なし | Settings はハンドルの削除指定、Registry は名前と実体を照合してから名前で削除する。最終 DACL が読み取りと削除だけでも候補が残らないことをテストで確認済み。例外は後述の所見 2 |
| 既存のロックと復旧契約 | 変更なし | ロック、`verify_lock`、`staged.preserve()` による復旧用の保全の流れは従来どおり |

### Rust・Windows API

| 観点 | 評価 | 根拠 |
| --- | --- | --- |
| `unsafe` の妥当性 | 問題なし | すべての呼び出しに有効なハンドルと生存中のローカルを渡す。`NtCreateFile` の `UNICODE_STRING` と `OBJECT_ATTRIBUTES` は呼び出しの間だけ生きればよい |
| ポインタとアラインメント | 問題なし | 記述子・トークン・ストリーム列挙・rename の要求はすべて `Vec<u64>` の 8 バイト境界。`FILE_RENAME_INFORMATION` の `HANDLE` に足りる |
| バッファサイズ | 問題なし | rename 要求は `offset_of!(FileName) + (len + 1) * 2` を構造体サイズ以上に切り上げる。記述子は 128 KiB 上限 |
| 整数変換・オーバーフロー | 問題なし | 名前のバイト数は `u16::try_from` で検査し、`FileNameLength` もその範囲に収まる。`size + 1` は 1 MiB 以下 |
| Win32 エラーと NTSTATUS | 問題なし | `RtlNtStatusToDosError` で種類を保って変換する。同期ハンドルで `STATUS_PENDING` が返った場合は完了を待ち、待てなければ `abort` してバッファの解放後の書き込みを防ぐ |
| 要求するアクセス権 | 問題なし | 候補は `GENERIC_READ \| GENERIC_WRITE \| DELETE \| READ_CONTROL \| WRITE_DAC \| WRITE_OWNER \| SYNCHRONIZE`。作成時 DACL で作成者に許されるので常に取得できる。管理者権限や特権は要求しない |

### Registry と Settings での保証の成立

設計記録 §7 の 8 手順と実装記録の保証範囲は、両ストアの本番コードで成立していることを確認しました（コード）。置換直前と置換後に検出できる競合は次のとおりです。

| 時点 | 検出できるもの | 検出できないもの |
| --- | --- | --- |
| 候補の照合（`preserve` の最後） | 候補の DACL・所有者・グループ・属性・作成日時・ストリームの基準との差 | — |
| 各ストアの再照合 | 置換先の内容・実体・契約（DACL を含む）の変化、Registry の候補の名前の差し替え | 再照合から rename までの変化 |
| `publish` の直前 | 置換先の実体の差し替え、reparse point への差し替え | 同じ実体での内容・DACL の変化 |
| rename 後 | 照合した実体ではないファイルを置換したこと（リンク数） | 同じ実体での内容の変化（その書き込みは失われる。`ReplaceFileW` と同じ範囲） |
| 公開後の読み直し | 公開した候補が残っているか、契約が保たれたか | — |

意図しないアクセス権の拡大、文書と実装の不一致は見つかりませんでした。

## 3. 所見

| # | 重大度 | 内容 | 影響 | 対応案 |
| --- | --- | --- | --- | --- |
| 1 | 低（公開後に対応可能） | ハードリンクを持つ Registry・Settings のファイル。Windows の基準読み込みはリンク数を検査しない（Unix の Registry は `nlink() != 1` を拒否）。M2P の rename は名前だけを置き換え、もう一方のリンクは旧内容のまま残る。`publish` の rename 後の検査はリンク数が 0 でないため「照合したファイルではない」と判定し、公開後のエラー（Registry は `AfterPublish { Replace, CandidatePresent }`、Settings は `PostCommit { CandidatePresent }`）にする | 保存は完了しているのに失敗と表示する。データの消失や権限の拡大はない（コード。実測は未実施） | 基準の読み込みで Windows でもリンク数 1 を要求して公開前に拒否する、または公開後の判定でリンク数の減少を受け入れる。利用者がこれらのファイルにハードリンクを作ることは想定しにくい |
| 2 | 低（公開後に対応可能） | Registry の公開前の失敗では、候補を保持したハンドルではなく名前で削除する（`StagedFile::cleanup`）。基準の DACL が現在のユーザーに `DELETE` を許さず、親も `FILE_DELETE_CHILD` を許さない場合、名前での削除は失敗し候補が残り得る。この条件では rename 自体も失敗するので、保存のたびに候補が増える可能性がある（推測。実測は未実施） | 状態ディレクトリに一時ファイルが残る。置換先は変化しない | Settings と同じく、候補ハンドルの `dispose` を名前での削除より先に試す |

### 実環境で見つかった残存ファイル（参考）

Task B の準備で、利用者の Registry の状態ディレクトリ（`%LOCALAPPDATA%\atc\state`）を読み取り専用で確認しました（変更・削除はしていません）。`workspaces.toml` のほかに、2026-11-27 23:18 の `.workspaces-staging-replace-*`（78 KB）と、同時刻の 0 バイトの `workspaces.toml~RF*.TMP` が残っていました（実測）。後者は `ReplaceFileW` が作る一時ファイルの名前の形式で、M2P 導入前（`ReplaceFileW` を使っていた版）の保存が途中で失敗した跡と考えられます（推測）。M2P は `ReplaceFileW` を使わないので `~RF*.TMP` は作りません。ただし、既存の残存ファイルを自動で片付ける処理はありません。

また、同じ Registry には 285 件の Workspace が登録されていて、その多くは過去の性能計測で作った `target/phase8b/...` などの一時 Workspace でした（実測）。過去の ConPTY 計測ハーネスが `APPDATA` だけを隔離し、`LOCALAPPDATA`（Registry の場所）を隔離していなかったためです（ハーネスのコード）。今回の Task B のハーネスは両方を隔離しました。不要な登録は、利用者が Global Home の操作で一覧から外せます。

いずれも公開を妨げる問題ではありません。既知の制約（所有者が異なるファイル、圧縮・暗号化・ラベル付きのファイル、非対応ファイルシステムでの保存拒否）は実装記録の「従来方式からの仕様変更」に記載済みで、新しい不具合としては扱いません。

## 4. macOS 修正の Windows への影響

| 確認項目 | 結果 |
| --- | --- |
| `saved_view` の 5 件、`actual_saves_drive_workspace_view_transitions_and_restore_the_original_generation` | 6 件を 20 回連続で実行し、20 / 20 成功（実測。1 回 0.73〜0.8 秒） |
| 通知を直接渡すテストのパス表記 | `notify_for_test` は `watcher::watch_directory` で親を正規化してから名前を付ける。本番の通知バッチと同じ形で、Windows でも成功 |
| 監視準備完了の待機 | `settle_native_for_test` はプローブファイル（`.atc-test-probe`）の配送とバッチの消化、回収・登録作業の完了を待つ。Windows の `ReadDirectoryChangesW` でも配送され、実通知のテストが 20 回成功 |
| 通常通知と回収イベントの区別、後着通知の重複排除、最新保存先への切り替え | 本番コードの変更なし。上記 6 件で回帰なし |
| 実 FSEvents テスト用の変更 | `Isolate`・`Settled`・`Recover` のコマンド、`probe_delivered`、`describe_for_test` はすべて `#[cfg(test)]`。本番ビルドには含まれない |
| Unix の `StageHandle` | `#[cfg(unix)]` のみ。Windows は `StageHandle::Replacement` / `Guard` で別の経路 |

## 5. 回帰テスト結果

### 通常の `%TEMP%`（Claude Code の Bash から実行）

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功 |
| `cargo clippy --locked --all-targets --all-features` | 成功。既存警告のみ |
| `cargo test --locked --all-features --no-fail-fast` | 単体 2,249 成功 / 4 失敗 / 15 ignored。統合テストは `batch_cli` 13 成功 / 3 失敗、`verdict_exit_cli` 32 成功 / 1 失敗、ほかはすべて成功 |
| `cargo build --locked --release` | 成功。既存警告 1 件 |
| `git diff --check` | 成功 |

単体の総数は 2,268 件で、Windows 修正時（2,252 成功 + 15 ignored = 2,267）から 1 件増えた（macOS 修正で追加したテスト）。

失敗した 8 件と、利用者のターミナル（PowerShell、通常の PATH とコンソール）での個別再実行の結果です。

| テスト | Bash での失敗 | ターミナルでの再実行 |
| --- | --- | --- |
| `commands::batch::tests::windows_console_ctrl_c_during_discovery_diagnosis_and_replacement` | コンソールの Ctrl+C | 成功 |
| `batch_cli` の `windows_interrupt::` 3 件 | 子プロセスが期限内に終了しない（Ctrl+C） | 3 件成功 |
| `commands::tests::debug_cpp_build_resolves_embedded_header_and_reports_debug_stderr_after_ac` | C++ debug ビルドの実行が `0xC0000139` | 成功 |
| `debug::tests::embedded_header_formats_acl_modints_in_both_include_orders` | 同上 | 成功 |
| `debug::tests::embedded_header_preserves_stream_state_and_formats_new_types` | 同上（`-1073741511`） | 成功 |
| `verdict_exit_cli` の `cpp_debug_assertion_is_reported_as_re_with_stderr_in_test_and_stress` | 同上（stderr が出ない RE） | 成功 |

8 件は実装記録に記録した実行環境依存の集合と同じで、今回の差分とは無関係です（実測）。長い `TEMP` パスによる描画テストの失敗（調査記録の A）は、通常の `%TEMP%` では発生しませんでした。

### 専用の一時ディレクトリの ACL（Claude Code の Bash から実行）

`TEMP` と `TMP` を、`target/rc14-implementation/acl_dir.py` で作った専用ディレクトリに向けて、関連するテストを実行しました。`%TEMP%` 自体とユーザーの ACL は変更していません。各ディレクトリは実行後に削除し、残っていないことを確認しました。

| 条件 | 親の制御ビット | `workspace_registry::` | `watch_tui::tests::launcher` | `safe_file::` | `settings_store::` | `tui::settings_screen` |
| --- | --- | --- | --- | --- | --- | --- |
| C: の `legacy`（`%TEMP%` の子） | `0x8004` | 45 成功 | 13 成功 | 25 成功 | 25 成功 | 29 成功 |
| D: の `legacy`（`target/` 配下） | `0x8004` | 45 成功 | 13 成功 | 25 成功 | 25 成功 | 29 成功 |
| C: の `auto-inherited` | `0x8404` | 45 成功 | 13 成功 | 25 成功 | 25 成功 | 29 成功 |

この範囲に、CI の 8 件、Windows の新規メタデータ保全テスト（Registry・Settings・モジュール）、Registry と Settings のアクセス権拡大防止のテストが含まれます。

## 6. CI で失敗した 8 件の確認結果

| テスト | 通常の `%TEMP%` | `legacy`（C:・D:） | `auto-inherited` |
| --- | --- | --- | --- |
| `watch_tui::tests::launcher::` の 3 件（`displayed_recent_order_...`、`removed_entry_is_never_recreated_...`、`remove_from_list_confirms_only_after_success_...`） | 成功 | 成功 | 成功 |
| `workspace_registry::store::tests::` の 5 件（`idempotent_register_...`、`initial_noclobber_collision_...`、`missing_read_is_side_effect_free_...`、`native_workspace_paths_round_trip_...`、`processes_serialize_register_...`。`registry_child_process` は最後の 1 件の子プロセス） | 成功 | 成功 | 成功 |

修正後のテストはルートに `legacy` の DACL を自分で設定するので、ホストの `TEMP` に依存しません。

## 7. 新規警告

なし。clippy の本体 13 件（`watch_tui.rs` の 523・532・671・1017・1356 行、`tui/view.rs`、`stress.rs`、`workspace.rs`、`commands/stress.rs`）とリリースビルドの `tui/folder_selection.rs:108` は、いずれも今回の差分が触れていない箇所で、実装記録の件数と同じです。

## 8. 公開判断

| 分類 | 内容 |
| --- | --- |
| 公開を妨げる重大な問題 | なし |
| 公開前の修正が望ましい問題 | なし |
| 公開後に対応可能な問題 | 所見 1（ハードリンクの誤報）、所見 2（Registry の候補が残り得る条件） |
| 既知の制約 | 所有者が異なるファイル、圧縮・EFS・整合性ラベル・ストリーム上限超過のファイル、POSIX rename 非対応のファイルシステムでは保存を拒否する。非協調的な書き手との競合は検出のみ。Cookie と User Input の置換は親の DACL を継承する（別課題） |
| 未検証事項 | 下記 |

ローカル検証に基づく判断: **rc14 の内容（`cfbe638`）は公開可能**。ただし、GitHub Actions の Windows・macOS ランナーでは、統合後の状態をまだ実行していません。CI の結果を確認してからタグを打つことを勧めます。

## 9. 未検証事項

- GitHub Actions での統合後の Windows・macOS の全回帰（今回の検証はすべてローカル）
- CI ランナーの `TEMP` の DACL（修正後のテストはホストに依存しないので、結果への影響はない見込み。推測）
- 所見 1・2 の実ファイルでの再現
- 所有者が異なる実ファイル、EFS、FAT・exFAT・ReFS・ネットワークドライブでの挙動（実装記録から継続）
- 停電・強制終了時の耐久性

## 10. CI で追加確認すべき事項

- Windows ジョブで、CI の 8 件と `safe_file::windows_replace::`、`workspace_registry::store::tests::windows_acl`、`settings_store::tests::windows` がすべて成功すること
- Windows ジョブの Ctrl+C 系 4 件と C++ debug 系 4 件。ローカルでは実行環境で結果が変わったので、CI のコンソールとツールチェーンで成功することを確認する
- macOS ジョブで `saved_view` の 5 件と実 FSEvents の 1 件が成功すること（ランナーの負荷で通知が遅れる場合の安定性）
- 両 OS で clippy の警告数が変わらないこと
