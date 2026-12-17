# DBG1: Windows の有効化の最終独立レビュー R1

開発者向け。2026-12-17 の Windows の有効化（`adapter::select` が Windows の C++ に GDB を選ぶ変更と、文書の整理）の独立レビューの記録です。DBG1 の最後の実装レビューです。基準は `feat/interactive-debugger` の `975db0cddf2163853afecfb9252f97ab15ef1c98` で、実装担当の変更（15 ファイル）は未コミットの状態で受け取りました。実装の記録は [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 19 章です。前回の CI（run 49953896763、`975db0c`）は、Windows・macOS・メタデータの全ジョブの成功を利用者が確認済みです。

> 追記（2026-12-17）: この記録を含むコミット `7887cc8` の CI（[run 49965502920](https://github.com/toppoun/atc-rs/actions/runs/49965502920)）は、Windows・macOS・メタデータの全ジョブが成功しました。7 章で NOT RUN とした Windows 向けのコンパイル・`clippy`・テストはこの CI で確かめられ、DBG1 の正式な完了を記録しました（[DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 20 章）。変更していない製品のバイナリでの Windows 実機の確認は NOT RUN のままです（遅くとも DBG6）。下の 1 章・8 章の「CI の確認待ち」はその前の記述です。

## 1. 結論

| 項目 | 判定 |
| --- | --- |
| 総合評価 | **製品の必須の修正なし。コミット・push してよい。** Windows の有効化はレビュー済みで、CI の確認待ち |
| OS・言語ごとの分岐 | Windows の C++ は GDB、macOS の C++ は従来どおり `lldb-dap`、その他の OS と Python は拒否。`cfg` の構成は各 OS で閉じていて、Windows でだけコンパイルされる部分の型・import・`match` の網羅性にも問題は見つからない（3 章） |
| 公開の経路 | `atc debugger start` から WF の検証用ビルドと同じ処理に進む。アダプタの名前・内部コマンド・拡張機能・ホストの対応は揃っている（3.2・3.3） |
| 安全性の契約 | 変わっていない。製品のコードの差分は `select` の腕、到達しない腕の文言、Windows ではコンパイルしない `UNAVAILABLE` の文言、コメントだけ（4 章） |
| テスト | 期待値は弱めていない。Windows の CI のテストは GDB・VS Code の実機環境に依存しない（5 章） |
| 文書 | 実装と一致する。Windows では開始できないことを前提にしたコメントが 2 件残っていたので、レビューで直した（3.4） |
| NOT RUN | Windows 向けのコンパイル・`clippy`・テスト（次の GitHub Actions で確かめる）、変更していない製品のバイナリでの Windows 実機の確認（遅くとも DBG6）（7 章） |
| DBG1 の完了 | 記録しない。このコミットの CI の成功を確かめてから記録する（8 章） |

レビューで変えたものは、コメント 2 件（3.4）と文書（この記録、仕様 19.8、ロードマップ・索引・DBG1_SPEC.md の状態の記述）だけです。製品の動作とテストは変えていません。

## 2. 範囲と方法

範囲は今回変わった経路とその影響が及ぶところです。WA〜WF の確認済みの実装は、今回の変更から使われる部分だけを見ました。

- 読んだもの: 差分の全体。照合のために、開始の経路（`commands/debugger.rs` の `start`・`resolve`、`owner.rs` の `start`・`start_with`、`prepare.rs` の `resolve`・`tool_paths`、`platform/windows/tool_path.rs`、`paths.rs` の `debugger_state_location`）、`owner_windows.rs` のアダプタの名前の確認、`platform/macos/host.rs` の `from_name`、`commands/mod.rs` と `debugger.rs` の `cfg`、拡張機能の `extension.js`・`lib/adapters.js`、`tools/debugger-check/vscode.py` の `gdb_measure_ends_and_restarts`、`.github/workflows/verify.yml`、`owner_tests.rs` のフィクスチャ。
- 実行したもの: 6 章。macOS 実機だけで行いました。Windows 向けのターゲットは導入していません。全体テストは実装担当が 3 回実施済みなので、再実行していません。

## 3. Windows の有効化と OS・言語の分岐

### 3.1 `select` と `cfg` の構成

| OS | コンパイルされる `select` の腕 | 結果 |
| --- | --- | --- |
| macOS | `Cpp if cfg!(target_os = "macos")` → `LldbDap`、`#[cfg(not(windows))] Cpp` → `UNAVAILABLE`（条件付きの腕の後なので網羅性のために要り、実行時には到達しない）、`Python` → 拒否 | 以前と同じ |
| Windows | `Cpp if cfg!(target_os = "macos")`（条件は偽）、`#[cfg(windows)] Cpp` → `Gdb`、`Python` → 拒否 | C++ は GDB、Python は同じ文言で拒否 |
| その他の OS | macOS と同じ腕。条件が偽なので `UNAVAILABLE` | 拒否（`owner` もコンパイルされず、`commands/mod.rs` の `debugger` がすべてのサブコマンドを `UNAVAILABLE` で拒否する） |

Windows でだけコンパイルされる部分をコードで確かめました。

- `AdapterKind::Gdb` は `#[cfg(windows)]` で、それを作る腕も `#[cfg(windows)]`。`LldbDap` は Windows でも最初の腕で作られるので、使われない変種の警告は以前と変わらない。最初の腕は条件付きなので、後ろの `Cpp` の腕が到達しないとはされない。
- `UNAVAILABLE` は `#[cfg(not(windows))]` になった。参照は `select` の `#[cfg(not(windows))]` の腕、`debugger.rs` の再公開と `commands/mod.rs` の `debugger`（どちらも `#[cfg(not(any(target_os = "macos", windows)))]`）だけで、Windows には参照が残らない。
- `adapter.rs` の先頭の `use super::wording;` を消し、Windows の `system` の import から `wording` を外した。`adapter.rs` の中で `wording` を使うのは `select` の完全修飾の参照だけで、`adapter/gdb.rs` は `wording` を使わない。Windows でも `wording` は `SYSTEM` の再公開で使われるので、モジュールが使われなくなることはない。
- Windows の `check_environment` の `LldbDap` の腕は `select` が選ばないので到達しない。文言を専用のものにしただけで、`match` の形は同じ。
- テストの Windows の分岐は、`Restarts`（`Debug`・`PartialEq` を導出）と `name`・`restarts`（`pub(super)`、子のテストモジュールから見える）を使い、型は合う。

### 3.2 公開の経路

`atc debugger start` → `commands/debugger.rs` の `start`（Contest・問題・ソースの解決）→ `interrupts::install` → `owner::start` → `adapter::select` → `paths::debugger_state_location`（場所を決めるだけで、作らない）→ `start_with`。WF の検証用ビルドも同じ `start` から入り、違いは `select` の書き方だけで、Windows での結果は同じです。`start_with` の中の順番（4 章）は変わっていません。

### 3.3 名前・内部コマンド・拡張機能・ホスト

- 要求の `adapter` は `AdapterKind::name()` の `gdb`。拡張機能の `lib/adapters.js` は `gdb` を GDB の起動設定に対応させ、Windows のホスト（`owner_windows.rs` の 352 行目）は要求の名前が `gdb` でなければ起動しない。
- `AdapterKind::from_name` は macOS のホスト（`platform/macos/host.rs`）だけが使い、`lldb-dap` だけを読む。テスト `only_known_adapter_names_are_read` は `gdb` を読まないことも確かめていて、変わっていない。
- 拡張機能は `darwin`・`win32` で動く（`extension.js`）。`adapter-host`・`check`・`state` は Windows で動き、`group-guard` は Windows で拒否する。`cli.rs` に OS の条件はない。どれも今回変わっていない。

### 3.4 Windows は未対応という前提の文言

製品のコード・拡張機能・検証の道具を検索しました。次の 2 件は「Windows ではまだセッションを開始できない」という前提のコメントだったので、レビューで直しました（コメントだけ）。

| 場所 | 以前 | 今 |
| --- | --- | --- |
| `src/debugger/platform.rs` のモジュールの説明 | Its debug adapter comes with DBG1-WD, so no session can be started there yet. | 削除 |
| `src/debugger/platform/windows.rs` のモジュールの説明 | The debug adapter is still missing, so no session can be started yet. | The debug adapter, GDB, is in `adapter`. |

`platform/windows/host.rs` の「GDB comes with DBG1-WD」と `owner_windows_gdb_tests.rs` の「DBG1-WE brings the real one」は、段階の経緯を述べたもので、未対応を前提にしていないので残しました。ほかに見つかったものはありません。

## 4. 安全性の契約

差分は次の実装に触れていません（`git diff --stat` と各ファイルの差分で確認）。`owner.rs` の差分は `start_with` の説明のコメントだけです。

| 契約 | 実装 | 変更 |
| --- | --- | --- |
| 通常の利用者の権限での開始（S-9） | `owner_windows.rs` の `supported_account`・`check_account` | なし |
| 状態ディレクトリのアクセス制御 | `store.rs`、`platform/windows/access.rs`、`check_store_for_tools` | なし |
| GDB の機能の確認・実行ファイルの同一性・未検証の版の警告 | `adapter/gdb.rs` | なし |
| ASCII・パスの長さの制限 | `prepare::tool_paths`、`platform/windows/tool_path.rs` | なし |
| 入力・`main.exe` の保持 | `owner_windows.rs` の `HeldFiles` | なし |
| 起動フックと `go` による許可 | `adapter/gdb_launch.py`、所有者の `go` | なし |
| Job・台帳・証明による回収 | `platform/windows/job.rs`・`ledger.rs`・`reclaim.rs`、`owner_windows.rs` | なし |
| Stop・Restart の期限 | `session.rs` の `Limits`、`reclaim.rs`、`owner_windows.rs` | なし |
| 異常終了の判定 | `platform/windows/reclaim.rs`、Windows の `lost_its_program`（常に `false`） | なし |
| `REMOVES_AFTER_RESTART = false` | `platform/windows/reclaim.rs` の 80 行目。テストの `const { assert!(!REMOVES_AFTER_RESTART) }` も残っている | なし |

`start_with` の順番も同じです: 対象の解決（`prepare::resolve`）→ ツールが使えないパスの拒否（`tool_paths`）→ GDB の確認（`check_environment`、取消つき）→ 権限の構成（`supported_account`）→ 状態ディレクトリ（`Store::open_at`・`check_store_for_tools`）→ エディタの確認 → 以前のセッションの判定（`windows::begin`）→ ビルド・保持（`prepare_session`）→ 所有者。

## 5. テスト

| テスト | 確認 |
| --- | --- |
| `adapter.rs` の `the_adapter_depends_on_language_and_system` | macOS は以前の `LldbDap` に加え、名前 `lldb-dap` と `WithinAdapter` も確かめる。Windows は `gdb`・`NewAdapter`。その他の OS は文言に `macOS and Windows` を求める。Python の確認は `C++` から `only C++` になり、強くなった |
| `debugger_cli.rs` の `wrong_targets_are_refused_before_anything_is_created` | `mod macos` から macOS・Windows の共通に移しただけで、5 つの場合と期待値、状態ディレクトリがないことの確認は同じ。Windows では、問題・ソースの名前はコマンドの解決で、Python は `select` で、Sample・ソースの有無は `prepare::resolve` で、どれも `tool_paths` より前に拒否されるので、フィクスチャの非 ASCII のパスにも GDB にも左右されない |
| `debugger_cli.rs` の `a_contest_that_gdb_cannot_use_is_refused_before_anything_is_created`（新規、Windows） | フィクスチャの Contest は常に `work 日本語` の下にあるので、`tool_paths` の非 ASCII の拒否が GDB の確認より前に起きる。理由・案内の文言（`tool_paths` と `tool_path::Unfit` の文言と一致）、`\\?\` を見せないこと、状態ディレクトリ（`LOCALAPPDATA` の下）と `A.exe` を作らないことを確かめる。状態ディレクトリがなければセッションもない |
| `debugger_cli.rs` の `other_systems_say_that_there_is_no_debugger_and_create_nothing` | Windows を外し、その他の OS だけにした。以前 Windows で確かめていた「開始を拒否し何も作らない」は、Windows では上の新しいテストが受け持ち、「何も作らない」の確認はより細かくなった |

Windows の通常の CI（`verify.yml` の `windows-latest`）は `cargo test` と `node --test` を動かし、MSYS2・GDB・VS Code を導入しません。実際の GDB が要る `gdb_` のテスト（21 件）は `#[ignore]` のままです。新しいテストと移したテストは、どれも GDB の確認・権限の構成の確認・状態ディレクトリの作成より前に拒否されるので、実行環境の GDB・VS Code・権限の構成に依存しません。`owner_windows_gdb_tests.rs` の `a_contest_that_the_tools_cannot_use_is_refused_before_anything_is_made`（CI で動く）は変わっていません。

## 6. macOS での検証

macOS 実機（Darwin 25.6.0）で、レビューのコメントの修正の後に実行しました。一時ディレクトリは短いもの（`/private/tmp/claude-501/s/t.3XLy`）です。

| 対象 | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功。警告は以前からの `settings_store.rs:223` だけ |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告 13 件は以前と同じ（`watch_tui.rs`・`stress.rs`・`commands/stress.rs`・`tui/view.rs`・`workspace.rs`・`settings_store.rs`）で、デバッガのファイルにはない |
| `cargo test --locked --all-features --bin atc debugger` | 成功 183、失敗 0 |
| `cargo test --locked --all-features --test debugger_cli` | 成功 5、失敗 0（移した `wrong_targets_are_refused_before_anything_is_created` を含む） |
| `git diff --check` | 成功 |
| 全体の `cargo test` | 実行していない（実装担当が 3 回実施済み。仕様 19.4） |

**不安定な失敗との関係。** 実装担当の全体テストで 1 回ずつ失敗した `doctor::probe` の 8 件と `owner_tests.rs` の `a_forced_end_does_not_wait_for_the_editor` は、今回変わったコードを通りません。`doctor::probe` は `src/doctor/` にあり、デバッガを参照しません。`owner_tests.rs` のフィクスチャは `AdapterKind::LldbDap` を直接作って `Owner::spawn` を呼び、`select`・`wording` を通りません。macOS で動く製品のコードの動作も変わっていません。原因は確定していないので、解決済みとはしません（扱いは仕様 19.7 のまま）。

## 7. NOT RUN と残る制限

| 事項 | 状態 |
| --- | --- |
| Windows 向けのコンパイル・`clippy`・テスト | **NOT RUN**。この Mac に Windows のターゲットはなく、導入していない。3 章はコードの読解による確認で、次の GitHub Actions の Windows のジョブで確かめる |
| 変更していない製品のバイナリでの Windows 実機の確認 | **NOT RUN**。既存の Windows 実機の検証（WF。`select` だけを変えた検証用ビルド）とは別の未確認事項。次に Windows 実機を使えるとき、遅くとも DBG6 までに行う（仕様 19.5） |
| 全体の `cargo test` の再実行 | 実行していない（6 章） |

既知の制限として受け入れたもの（仕様 19.6）は変わっていません: Restart を続けて押した後に VS Code 自身がセッションを終えることがある、完全に固まった GDB の Restart の後にツールバーが残ることがある（Reload Window で戻る）、Step Into が libstdc++ に入る、GDB 18.1・GCC 16.2 は未検証、Windows の非 ASCII・長いパスなどの制限。

後続の事項も変わっていません（仕様 19.7、[ロードマップ](DEVELOPMENT_ROADMAP.md)）: O-1〜O-3、O-M1、R3-1〜R3-4、C-8 と `REMOVES_AFTER_RESTART = false`、変更していない製品のバイナリでの Windows 実機の確認、macOS のゾンビを残す 6 件、Developer mode が無効な実機の確認。

## 8. コミットと DBG1 の完了までに残る条件

このレビューの後、利用者の承認のとおり、実装担当の変更とレビューでの修正・この記録を 1 つのコミットにして push しました。CI の完了は待っておらず、ポーリングもしていません。

DBG1 の正式な完了の記録に残る条件は、**このコミットの CI（Windows・macOS・メタデータの全ジョブ）の成功の確認**です。変更していない製品のバイナリでの Windows 実機の確認は、DBG1 の完了の条件ではなく、遅くとも DBG6 までに行います。DBG2 には着手していません。
