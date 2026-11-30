# atc-rs の動作契約

開発者向け。確認したコードは `a0048d8b4842`。現行の本番実装と既存の回帰テストから、変更時に守るべき契約と適用範囲を引くための索引です。判断は対象コミットのコードとテストを優先します。処理の入口は[構造マップ](ARCHITECTURE.md)、他の資料は[内部資料の索引](README.md)を参照してください。

「未確認」は根拠が及ばない範囲を示します。テストの参照はソースの確認箇所です。

| 変更する領域 | 確認する契約 |
| --- | --- |
| 問題の解決、サンプル、判定 | [1. Problem identity](#1-problem-identity)、[2. Verdict integrity](#2-verdict-integrity) |
| 反例、修復、ファイル更新 | [3. Stress case ownership](#3-stress-case-ownership)、[4. Contest / Stress recovery](#4-contest--stress-recovery)、[6. User file preservation](#6-user-file-preservation) |
| 監視、実行ワーカー、Refresh | [5. Watch / TUI consistency](#5-watch--tui-consistency) |
| 提出、認証、診断 | [7. Submission safety](#7-submission-safety)、[8. Credential secrecy](#8-credential-secrecy) |
| OS・ファイルシステムの違い | [9. Windows / macOS filesystem differences](#9-windows--macos-filesystem-differences) |
| Workspace・Contest の最近使用履歴 | [10. Workspace Registry](#10-workspace-registry) |
| OS フォルダ選択 | [11. Folder selection](#11-folder-selection) |

## 1. Problem identity

- **対象となる操作** — AtCoder の問題一覧取得、Contest メタデータの保存・読込、Test・Stress・Submit・`atc source` の問題選択。
- **保証する動作** — Contest ID はコンテスト、`index` は表示・ローカルパスの問題ラベル、`task_id` は AtCoder 上の問題を識別する。問題一覧ではラベルとタイトルのリンクが一致し、指定 Contest 配下の有効な task ID を指すことを確認する。確定したメタデータは `https://atcoder.jp/contests/<contest-id>/tasks/<task-id>` と文字列で一致する URL を持つ。CLI のラベル検索は ASCII 大小文字を区別せず、明示した Contest ID はメタデータと完全一致で照合する。
- `atc source` の task ID 検索は完全一致で行う。ローカルのファイル名は、見つかった問題の `index` と言語の拡張子から決まる。
- **拒否・失敗・中断時の動作** — 空の問題一覧、重複 task ID、安全なパス要素にならない ID・ラベル、ASCII 大小文字だけが異なるラベル、異なる Contest・task を指す URL を通常のメタデータとして受理しない。Test・Stress は開始時に現在のラベルと task ID の組を確認し、Submit は POST 直前にも Contest と task の対応を確認する。
- **保証しない範囲と例外** — task ID を Contest ID とラベルから合成しない。安全な形式の URL と task ID の不一致や重複 task ID は、修復用の検査では条件付きで扱う。所有の判定は[契約 4](#4-contest--stress-recovery)を参照。
- **関連する本番実装** — [src/atcoder.rs](../../src/atcoder.rs) の `parse_contest`、[src/workspace.rs](../../src/workspace.rs) の `validate_contest_paths`、`validate_contest_identity`、`ContestTaskSnapshot::problem`、[src/commands/test.rs](../../src/commands/test.rs) の `find_problem`、[src/commands/submit.rs](../../src/commands/submit.rs) の `verified_post_gate`。
- **関連する回帰テスト** — [src/atcoder.rs](../../src/atcoder.rs) の `parses_contest_from_tasks_fixture`、`malformed_tasks_fixture_is_a_parse_error`。[src/workspace.rs](../../src/workspace.rs) の `loaded_metadata_rejects_duplicate_task_ids_across_indices`、`contest_paths_reject_case_insensitive_problem_index_collisions`、`metadata_health_distinguishes_repairable_task_url_mismatch_from_unsafe_url`、`test_samples_use_the_live_count_and_reject_a_changed_task_binding`。[src/commands/submit.rs](../../src/commands/submit.rs) の `adt_request_uses_the_stable_metadata_task_id`、`metadata_change_at_post_gate_prevents_mock_send`。
- **未検証事項・プラットフォーム依存事項** — 未確認の問題一覧 HTML 形式への対応。ASCII 大小文字の検査はメタデータの規則であり、実際のパスの同一性は[契約 9](#9-windows--macos-filesystem-differences)を参照。

## 2. Verdict integrity

- **対象となる操作** — AtCoder からの公式サンプル取得、CLI の `atc test`・`atc stress`、Watch / TUI の Sample Test。
- **保証する動作** — 現在のメタデータの `sample_count` と、1 から連番の UTF-8 入出力ペアを照合する。取得時も、サンプル見出しがないだけでは 0 件と判断しない。公式サンプルを番号順に実行し、再実行可能な保存反例を最後に追加する。実行が正常終了し、stdout が UTF-8 で切り詰められておらず、比較が一致した場合に AC とする。比較は CRLF、行末空白、末尾改行の有無を吸収する。単発 CLI は失敗イベントを累積するので、後続の AC が先行の失敗を消すことはない。
- **拒否・失敗・中断時の動作** — 件数やペアの欠落、破損した保存反例などは実行前にエラーにする。タイムアウトは TLE、異常終了は RE、正常終了でも不正・切り詰め済みの stdout は WA。Stress の生成器・参照解の実行や stdout が不正な場合は比較を成立させずエラーにする。単発 CLI は判定失敗、コンパイル失敗、Test での反例の未検証スキップ、Stress の中断、操作エラーで非ゼロ終了する。
- **保証しない範囲と例外** — 通常のペアがなく、問題文の明示的な対話型宣言や、番号付き入出力例の節にある公式 ZIP 配布を確認できた場合は、通常サンプルを 0 件とする。ZIP 配布は取得時に表示し、ZIP 自体は取得しない。公式件数が 0 で再実行できる反例もなければ、コンパイルや解答の実行をせず `NoSamples` を通知する。このイベント自体は CLI の失敗に数えない。未検証スキップを伴う場合は非ゼロ。TUI では `NoSamples` が終端状態となる。判定をプロセス終了コードに変換する規則は単発 CLI に適用する。
- **関連する本番実装** — [src/atcoder.rs](../../src/atcoder.rs) の `parse_samples`、[src/workspace.rs](../../src/workspace.rs) の `load_test_samples`、[src/commands/test.rs](../../src/commands/test.rs) の `test_problem_with_debug_header_and_cancel`、`run_test_cases`、`judge_case`、[src/comparator.rs](../../src/comparator.rs) の `compare`、[src/stress.rs](../../src/stress.rs) の `run`、`candidate_failure_kind`、[src/main.rs](../../src/main.rs) の `run_verdict_command`。
- **関連する回帰テスト** — [src/atcoder.rs](../../src/atcoder.rs) の `statement_without_samples_or_positive_zero_evidence_is_a_parse_error`。[tests/verdict_exit_cli.rs](../../tests/verdict_exit_cli.rs) の `missing_one_official_sample_fails_before_running_solution`、`valid_saved_stress_case_runs_after_official_sample`、`a_later_ac_does_not_erase_an_earlier_failed_verdict`、`runtime_error_exits_nonzero`、`runtime_timeout_exits_nonzero`、`stress_counterexample_exits_nonzero_after_reporting_and_saving`。[src/commands/tests.rs](../../src/commands/tests.rs) の `invalid_utf8_candidate_output_cannot_be_accepted_as_replacement_text`、`truncated_candidate_output_cannot_be_accepted_as_displayed_prefix`、`no_samples_is_reported_without_starting_a_runner`。[src/tui/app.rs](../../src/tui/app.rs) の `no_samples_is_terminal_and_is_not_overwritten_by_completed`。
- **未検証事項・プラットフォーム依存事項** — AtCoder の本番ジャッジとの同値性は未確認。ここでの AC はローカルの実行と比較に対する判定。

## 3. Stress case ownership

- **対象となる操作** — 保存反例の Sample Test への追加、Stress 開始時の検査、新しい反例の保存。
- **保証する動作** — v1/v2 は Contest ID と問題ラベル（ASCII 大小文字を区別しない）で照合する。v3 は有効な task ID を必須とし、現在の task ID と完全一致させる。保存は v3。再実行には `failed.in` と `expected.out` を用いる。Stress 開始時に Contest ディレクトリの同一性・メタデータ・復旧状態を記録し、反例の保存中は問題単位の排他ロックと Contest 更新の共有ロックを使って、配置前などに再検証する。有限回の正常完了も報告前に Contest を再検証する。
- **拒否・失敗・中断時の動作** — 所有不一致、不正なバージョンや seed 情報、必須データの欠損、未解決の復旧状態をエラーにする。Contest の task 変更や中断した更新を検出したら反例の配置を拒否する。v1 の RE/TLE で `expected.out` がない場合、Sample Test は未検証と報告し、ケース数・AC 数に含めない。v2/v3 および v1 の WA では同ファイルが必須。
- **保証しない範囲と例外** — v1/v2 の task ID は不明で、ラベルの再割り当てを識別できない。v1 RE/TLE の期待出力欠損は当時の正常な保存と後からの欠損を区別できない。保存済みの RE/TLE でも期待出力が有効なら現在の解答を再判定する。取消を確定できるのは保存処理の切替前までで、切替開始後は復旧処理を含めて進める。
- **関連する本番実装** — [src/stress.rs](../../src/stress.rs) の `run`、`valid_failure_metadata`、`read_saved_case_snapshot`、`validate_failure_generation`、`persist_failure_inner`、[src/workspace.rs](../../src/workspace.rs) の `ContestTaskSnapshot::capture`、`ContestTaskSnapshot::revalidate`。
- **関連する回帰テスト** — [tests/verdict_exit_cli.rs](../../tests/verdict_exit_cli.rs) の `rc13_legacy_stress_cases_replay_and_v3_checks_the_task`、`historical_and_damaged_v1_runtime_failures_are_indistinguishable_on_disk`、`ambiguous_v1_stress_case_does_not_hide_an_official_sample_wa`、`v2_runtime_failure_without_expected_is_an_error_before_running_solution`、`rc13_stress_rejects_task_change_during_run`、`rc13_stress_rejects_contest_recovery_started_during_run`。[src/stress.rs](../../src/stress.rs) の `cancellation_before_persistence_commit_preserves_the_previous_generation`。
- **未検証事項・プラットフォーム依存事項** — ロックに協調しない書き手を含む全競合は未確認。スナップショット照合は対象のディレクトリ・メタデータ・復旧状態に限る。

## 4. Contest / Stress recovery

- **対象となる操作** — CLI / TUI の Contest 修復・Refresh、Stress 反例の世代置換、更新後の読込。
- **保証する動作** — Contest 修復はメタデータだけ、サンプルだけ、または両方を入れ替える。既存の `tests` は旧メタデータの所有情報と管理対象のディレクトリ・ファイル構造を確認してから移動する。正常な旧メタデータでは同一 Contest の新旧ラベルを使い、共通ラベルでは旧表記を優先する。修復可能な旧メタデータでは取得した公式 URL との照合が必要で、旧 task ID と URL が不整合なら同じラベルも要求する。Stress は保存先のメタデータと許可されたファイルを確認する。両経路とも旧データを退避してから no-clobber で配置し、完了した復旧領域には旧データが残り得る。
- **拒否・失敗・中断時の動作** — 既存メタデータの別 Contest、所有不明、未対応バージョンや未所有の `tests` 項目を拒否する。修復確認の取消や、準備後に検出した変更でも止まる。`--force` でも所有確認を行う。異常時は可能な場合に旧データを戻す。競合で戻せない場合や完了処理に失敗した場合は復旧データを保全する。復旧が必要な Contest staging や該当問題の Stress staging は読込・再更新を止める。Stress staging の所有を特定できない場合は他の問題にも影響する。
- **保証しない範囲と例外** — サンプル本文や件数の一致だけでは所有を立証できない。移動前の Contest staging に intent も旧データもなければ、存在だけでは読込を止めない。復旧・中断アーカイブ（Contest の `.atc-recovery-*` / `.atc-aborted-*`、Stress の `.stress-recovery-*` / `.stress-aborted-*`）は、識別と完了記録の検査を通れば読込を妨げない。新データ配置後のエラーもあり、エラーが旧状態への復帰を意味する保証はない。自動復元や複数ファイル全体の原子的な切替は保証しない。
- **関連する本番実装** — [src/commands/contest.rs](../../src/commands/contest.rs) の `plan_repair`、`repair_tests_health`、[src/commands/refresh.rs](../../src/commands/refresh.rs) の `prepare_refresh`、`apply_refresh`、[src/workspace.rs](../../src/workspace.rs) の `validate_existing_contest_identity`、`existing_owned_problem_indices`、`validate_refresh_owned_tests`、`contest_recovery_state`、`complete_contest_staging`、[src/stress.rs](../../src/stress.rs) の `persist_failure_inner`、`ensure_no_interrupted_generation`、`rollback_previous_generation`。
- **関連する回帰テスト** — [src/commands/contest.rs](../../src/commands/contest.rs) の `matching_official_samples_do_not_establish_ownership_for_either_update`、`unknown_metadata_owner_cannot_offer_repair_or_change_files`。[src/commands/tests.rs](../../src/commands/tests.rs) の `prepared_refresh_rejects_destination_metadata_changes_before_apply`。[src/workspace.rs](../../src/workspace.rs) の `refresh_install_and_rollback_race_preserves_competitor_and_recovery_data`、`completed_contest_refresh_retains_previous_metadata_and_tests`、`failed_contest_completion_record_preserves_staging_and_blocks_read`。[src/stress.rs](../../src/stress.rs) の `interrupted_replacement_blocks_a_new_stress_save_without_touching_recovery`、`installed_failure_with_blocked_staging_cleanup_is_not_reported_as_saved`（Windows）。
- **未検証事項・プラットフォーム依存事項** — 停電や任意の強制終了時点での耐久性、全ファイルシステムでの復旧可否は未確認。共有違反など OS による移動の失敗もあり得る。

### Contest のローカル診断と CLI Refresh

- `diagnose_contest` は解決済みのディレクトリを対象とし、ネットワークやファイルへの書き込みを行わない。Contest 直下の Recovery と管理対象のディレクトリ・ファイルを検査し、メタデータは 16 MiB までの UTF-8 を読む。上位の Workspace の経路解決と書き込み直前の再検査は呼び出し側が担当する。
- `Healthy` は、メタデータと既存 `tests` の所有情報が整合し、サンプル本文が UTF-8 で、ファイル名・連番・入出力の対・件数がローカルの定義に合う状態。全問題のサンプル数が 0 なら `tests` の欠損を許容する。サンプルは `StructureOnly` を返し、AtCoder の公式本文との一致は未確認。
- `RepairRequired` は、例えば所有権を妨げる既存 `tests` がない場合のメタデータ欠損や不正、所有を確認できるサンプルの欠損や件数違いを表す。ID 不一致、確認できない所有権、管理外の項目、リンク・reparse point などの不正な種類、確認を要する Recovery は `Blocked` を返す。修復可能な旧メタデータで既存の問題テストがある場合、所有の確定には公式の問題一覧との照合が必要。
- 対象ディレクトリの欠損は `MissingDirectory`。メタデータのルートに同じ Contest ID があり、バージョンが未対応なら `MigrationRequired(UnsupportedVersion)` を返す。未対応の形式では `tests` の照合を省略する。移行手段の有無は呼び出し側で判断する。診断は最初に検出した問題を返し、協調ロックを取得しない。
- CLI の `atc refresh` は、`Healthy` なら通信・staging 作成・ファイル更新なしで終了する。`--force` は `Healthy` でも取得を行い、`Blocked`・`MigrationRequired`・`MissingDirectory` では取得前に終了する。メタデータが欠けている場合、`-c` は既存の `.atc/` を要求し、`--force` はディレクトリ名で対象を指定できる。どちらの場合も既存の `tests/` の所有確認を行う。
- 単体と一括の CLI Refresh は、更新対象の診断結果・Contest ディレクトリの実体・メタデータ・`tests/` の構造と内容を取得前に記録する。`-c` と `--all` では Workspace の振り分けルールと解決した経路も記録する。既存更新ロックの種類はクライアント初期化前に読み取り専用で確認する。健全な対象をスキップする場合は更新用の `tests/` スナップショットを作らない。
- 取得後と適用前に記録した状態を照合し、差異があれば中断する。適用時には更新ロック下のスナップショットを使い、退避後も旧データを照合する。適用後に `Healthy` を確認してから成功を報告する。
- 実装と単体テストは [workspace/diagnosis.rs](../../src/workspace/diagnosis.rs) と [workspace/tests/diagnosis.rs](../../src/workspace/tests/diagnosis.rs) を参照。

### CLI 更新の Workspace 境界

- 単体の `-c` と一括更新は、起点の下にある経路の各ディレクトリと対象で、`.atc-workspace.toml` のエントリを共通の処理で検査する。リンクや reparse point をたどらず、マーカーの種類や内容によらず境界として扱う。エラーには内側のルートを表示する。起点自身のマーカーは設定として扱う。Contest ディレクトリから直接実行する場合も、その対象に Workspace マーカーがあれば拒否する。
- 大文字を含むディレクトリ名を使う CLI 更新では、実際のディレクトリエントリと現行メタデータを照合する。メタデータの Contest ID と問題 URL が一致し、ID とディレクトリ名の違いが ASCII 大小文字の範囲なら、メタデータの ID を使う。`abc`・`arc`・`agc`・`ahc` と数字からなるシリーズの ID は小文字。`-c` は指定 ID と既存メタデータを完全一致で照合する。現行メタデータで確認できない大文字の候補は、通信や書き込みを行わず拒否する。
- 振り分け設定と開いたディレクトリの実体を記録し、通信前、取得後と更新ロック下で経路を照合する。`--force` と `--yes` による例外はない。更新ロックに協調しない外部変更が最終照合の後に入る競合には、既存の所有確認と Recovery の契約が適用される。

### CLI Migrate

- `Healthy` はスキップする。欠損、旧形式、所有 ID を確認できる不正メタデータ、所有確認できない `tests` や管理外の項目は移行候補となる。通常の管理外サブディレクトリも移行候補となり、配下の安全性は再帰検査で確認する。既存メタデータがあれば、ルートの `contest_id` を TOML として曖昧さなく読み取れ、対象 ID と一致する必要がある。サンプルだけの修復は Refresh が扱う。
- 移行候補でも Recovery の中断、置換対象のリンク・reparse point、非通常ファイル、スナップショット失敗を拒否する。`tests` の全階層を、開いたディレクトリからリンクをたどらずに検査する。`.atc/` 内では `contest.toml` のみを対象とする。CLI はパスと ID を表示し、端末上の承認または `--yes` を得てから取得する。`--dry-run`、計画時の拒否、取得失敗ではファイルに書き込まない。
- 取得後と更新ロック取得後に、診断、対象ディレクトリと `.atc/` の実体、メタデータと全 `tests` のスナップショットを照合する。Recovery intent を記録してから旧データを同じファイルシステム内で no-clobber 移動し、両方の退避を確認してから公式データを配置する。`previous-tests` には管理外の項目や空ディレクトリも含まれる。完了した `.atc-recovery-migrate-*` と、要確認の `.atc-migrate-*` には既存の Recovery 判定を適用する。
- 途中で失敗したときは新旧のデータが別々の場所に残り得る。Recovery 領域を維持し、競合相手のファイルを上書きしない。成功報告には Recovery の完了と `Healthy` を要求する。取得中の照合は置換対象に限り、ソースやその他のユーザーデータは変更しない。

### Workspace 一括更新

- `--all` は現在の明示的な Workspace ルートを起点に、直下・設定済み経路・既知のシリーズ別フォルダの各直下を調べる。Workspace 直下からリンクや reparse point をたどらない。旧形式の大文字フォルダも診断対象に含める。同じ実体への経路の別表記はまとめ、ASCII 大小文字だけが異なる候補でも実体が別なら重複として拒否する。振り分けの曖昧さ、別の Workspace、割り当て先と異なる経路も拒否する。
- 全対象の診断・計画を先に作成し、dry-run と承認前は読み取り専用。計画の照合には相対パス・種類・ファイルサイズ・実体識別子・SHA-256 を使い、空ディレクトリを記録する。テスト本文のハッシュと UTF-8 検査はストリーミングで行う。ハッシュは変更の検出に使い、所有権の判定は既存の診断と検証で行う。置換・Recovery のバイト単位の照合は処理中の Contest に限って行う。
- 移行は一括で一度承認し、非対話の更新では `--yes` を要求する。最初の更新までクライアントを初期化しない。`--force` のない Refresh と Migrate は健全な対象を通信なしでスキップする。
- 更新対象は 1 件ずつ再診断し、経路・ディレクトリの実体・メタデータ・更新対象の `tests` を検証する。置換と Recovery は既存の処理を使う。個別の失敗や Recovery の要確認状態を集計し、別の対象への安全な更新は続ける。継続した 429 や Ctrl+C では新しい対象を開始しない。
- 探索前に中断ハンドラを登録し、探索と診断は対象間で中断を確認する。探索途中の候補数は暫定値として表示し、診断済み・未診断・更新予定の未実行を区別する。出力や承認入力がブロックしていれば、中断後に I/O ワーカーを待たずに終了できる。
- staging 作成前と適用前に中断を確認する。更新ロック下で Recovery intent の書き込みを開始する直前に、中断フラグを原子的に確認して置換開始を確定する。中断が先に確定した更新対象は `NOT RUN` とし、準備済み staging は保持する。置換開始が先に確定した対象は、既存の置換・復旧処理で終了する。
- 同じ HTTP クライアントの取得枠でリクエスト開始時刻を 1,000 ms 以上離す。429 の再試行も取得枠を使う。暗黙の再試行とリダイレクトを無効にする。未対応の形式やサンプルの修復待ちは案内として集計し、探索エラー・拒否・実行失敗は非ゼロ終了にする。中断は終了コード 130。
- 429 の GET 再試行では `Retry-After` の秒数と HTTP 日付を受け付ける。日時の基準は有効な応答 `Date`、なければ端末の UTC 現在時刻。経過済みの日時は追加待機 0 秒で、既存の取得枠を通す。不正・未指定は 2 秒。60 秒を超える有効な指定では、単体の取得も再試行せず、一括では以降の対象を `NOT RUN` とする。再試行は最多 3 回で、待機中の中断を受け付ける。
- CLI の回帰テストは [tests/batch_cli.rs](../../tests/batch_cli.rs)。計画後の変更とクライアントの初期化は [commands/batch.rs](../../src/commands/batch.rs)、取得枠と再試行は [atcoder.rs](../../src/atcoder.rs) のテストを参照。

## 5. Watch / TUI consistency

- **対象となる操作** — Plain Watch、TUI の監視・実行キュー、Contest 切替、TUI Refresh。
- **保証する動作** — Plain Watch は起動時の設定で各バッチを同期処理する。同じ Contest の有効なメタデータをバッチごとに取り込み、Test の読込時にも現在の対応を検証する。TUI は Contest ID・task ID・実行世代・`RunId` を照合して古い結果を捨てる。実行ワーカーは登録されていない世代の要求・取消・完了を無視する。採番は同一実行世代内で画面の再構築をまたいで続く。ソースリビジョンは同一世代の同一 task の User Input の結果照合と起動判定に使う。
- 最新要求が先頭で、待機中の Samples は FIFO で処理する。Workspace の物理 attempt は最大 1 件とし、中断を観測した有効な Samples だけを join 後に同じ対象・`RunId` で再キューする。先取りした Stress と User Input は取消状態を反映する。画面だけを終了する場合は購読を解除し、Workspace の状態更新は続く。単一 Contest モードの手動切り替えと Workspace Home への復帰では対象の旧世代も明示的に失効させる。
- 画面の購読開始と初回更新対象の確定は同じ同期境界で行う。画面は task ごとの最新状態を取得し、別世代や新しい要求より古い反映を拒否する。Cross-Contest Watch が有効な場合は、完了状態に Workspace 全体の件数・推計バイト数の上限と task ごとの User Input 件数上限を適用し、実行中と待機中の状態を保持する。無効時と Standalone は、現在の世代で各 task と各 User Input の最新結果を保持する。入力の編集・削除などによる画面からの結果の取り消しは引き続き適用される。世代失効でどちらの保持方針でも正本から対象を削除し、遅延イベントからの再作成を拒否する。
- 内部の Workspace 監視は正規のソースパスと通知受付時の登録世代を照合する。Refresh の適用前に対象世代を停止して join する。対象の移動・削除やメタデータ更新で失効した世代の保存通知は破棄し、他 Contest の有効な状態を保持する。マニフェストは診断と再照合の両方で 16 MiB を上限とし、超過した場合は対象世代を有効とみなさない。Workspace Home に戻ると監視を終了し、登録した全世代を失効させる。
- macOS の登録済み集合は開始成功を確認した集合を表す。バックエンドの開始や部分更新で状態が確定しない場合、通知を実行に使う前に登録を確認し直す。旧世代の通知は登録に付けた世代で拒否する。登録更新中も届いた通常通知には受付順を使う。更新後の照合で回収した書き込みと同じ実体・内容・書込時刻の後着通知は重複受付しない。新規対象は索引作成時の状態を起点とする。
- 通知の集約は 150 ms、最大 4,096 パス。Workspace のソース通知では、書込時刻を除く属性通知を集約対象から外す。macOS では、同じ実体・内容・書込時刻のまま状態変更時刻（ctime）だけが変わった場合も保存候補から外す。内容変更や実体の置換を伴う保存と、書込時刻が変わる同一内容の再保存は取り込む。管理パスの変更と Rescan は受け付ける。通知の欠落が疑われる場合は残った通知順を維持し、正規ソースの最終状態の差分をパス順で回収する。欠落した通知の順序と中間状態は復元できない。新世代で最初に観測した既存ファイルは比較の基準とする。ファイルシステムの通知から Git 操作とエディタ保存を区別する契約はない。
- 稼働中の指紋照合は分割し、処理単位の間で停止、監視コマンド、確定した通常通知を処理する。同じパス・世代の通常通知が固定窓にある間は、その通知で指紋を更新する。回収済みと同じ実体・内容・書込時刻の後着通知は重ねて受け付けない。途中の Rescan と登録変更に対応する回収は、現在の進捗を維持したまま次の照合にまとめる。登録が失効したパスや置き換わった世代を古い照合から受付に使わない。実行ワーカーは物理実行の直前にも所有権と正規ソースを検証する。時間予算は候補の処理後に確認する。個々の I/O、配置・マニフェスト照合、join の所要時間はこの予算の対象外。
- 自動表示は最新の通常保存通知だけを候補にする。再照合で回収した変更、実行の開始・完了・再キューでは表示を切り替えない。手動切り替えの確定時点までの候補は失効する。準備が失敗した場合は現在の画面を維持し、古い候補へ戻らない。自動表示によって実行要求を追加しない。
- `watch.cross_contest` が有効なときの通常の表示切り替えでは、表示の購読と詳細解析を終了してから新しい画面を開始する。既存の実行世代・キュー・結果は保持する。同じ有効世代へ戻った場合は最新の結果を取得する。編集やモーダルを保護するため、入力バッチを消化し、操作が完了した時点でのみ自動表示を確定する。
- 監視モードは Workspace の最初の Contest 起動から Workspace Home 復帰まで継続する。無効時は Workspace の監視索引・定期照合・監視登録を作らない。有効時は Home に戻る前に Workspace 監視と実行ワーカーを join する。開始済み提出は別のライフサイクルで追跡する。
- 対象世代の失効は新規受付と結果配送を止め、該当する active attempt を中断して join し、該当する foreground・pending・履歴を取り除く。他の世代のキューを保持する。Refresh は適用データを先に準備し、旧世代の join と監視・詳細解析の停止を終えてから、適用 → ディスクから再読込 → 新世代の登録と画面開始の順に進める。Workspace 終了は全対象の受付と再キューを止め、実行と画面のワーカーを join してから端末を復元する。
- **拒否・失敗・中断時の動作** — Plain Watch は一時的にメタデータを読めない場合も最後に確認できた対応を保持し、個別 Test の読込エラーを報告して監視を続ける。TUI は準備データと現在の Contest が異なる場合や旧セッションの停止に失敗した場合に適用を拒む。適用失敗時もディスクからの再構築を試み、成功すれば失敗表示を引き継ぐ。再読込・起動も失敗すればエラーで終了する。
- **保証しない範囲と例外** — TUI は Contest を新規に開く・切り替える際に設定・認証を読み込む。Refresh の再構築は直前の設定と同じ `SessionAuth` を使うため、外部の設定・認証ファイルを読み直す契機にはならない。HTTP 応答による認証更新は[契約 8](#8-credential-secrecy)の経路で起こる。提出ワーカーはワークスペース側が管理し、Contest セッションの停止対象から外れる。外部プロセスからの Migrate・削除・所有権変更は、次の物理実行前の検証で検出する。
- **関連する本番実装** — [src/commands/watch.rs](../../src/commands/watch.rs) の `watch`、`process_changed_paths_with`、[src/tui/app.rs](../../src/tui/app.rs) の `WatchApp::run_event`、`WatchApp::current_run_mut`、[src/tui/mod.rs](../../src/tui/mod.rs) の `handle_messages_with_destination`、[src/commands/watch_tui.rs](../../src/commands/watch_tui.rs) の `prepare_workspace_contest_entry`、`ContestSession::shutdown`、`rebuild_contest_session_after_refresh`、`rebuild_active_contest_session_after_refresh`。
- **関連する回帰テスト** — [src/commands/watch.rs](../../src/commands/watch.rs) の `watch_rechecks_contest_recovery_after_startup`。[src/tui/mod.rs](../../src/tui/mod.rs) の `old_session_messages_cannot_modify_a_new_session_app`、`stale_run_messages_in_the_same_drain_cannot_overwrite_a_newer_request`。[src/commands/watch_tui.rs](../../src/commands/watch_tui.rs) の `refresh_rebuild_orders_shutdown_apply_load_and_start`、`refresh_shutdown_failure_drops_prepared_data_without_applying`、`refresh_apply_failure_recovers_a_fresh_session_and_reopens_failed_modal`、`production_refresh_rebuild_preserves_the_active_contest_environment_snapshot`、`production_switch_starts_fresh_config_auth_and_workspace_routing_generations`。
- セッション世代の照合は [src/commands/run_scheduler.rs](../../src/commands/run_scheduler.rs) の `source_retirement_compares_revisions_only_within_the_target_and_generation`、[src/commands/watch_worker.rs](../../src/commands/watch_worker.rs) の `old_session_commands_cannot_preempt_or_cancel_a_reused_run_id`、[src/tui/mod.rs](../../src/tui/mod.rs) の `old_session_run_messages_with_the_current_run_id_are_ignored` で検証する。
- Workspace の実行は [src/commands/watch_worker.rs](../../src/commands/watch_worker.rs) の `workspace_executor_uses_each_registered_contest_and_rejects_changed_metadata`、`workspace_prefers_latest_then_fifo_and_requeues_after_view_detaches`、`scope_retirement_joins_matching_attempt_and_rejects_old_commands_and_completion`、`workspace_request_flood_keeps_one_physical_attempt`、`workspace_shutdown_joins_active_and_drops_other_contests_work` で検証する。画面の再構築後の採番とリビジョンは [src/tui/app.rs](../../src/tui/app.rs) の `rebuilt_watch_model_keeps_scope_ids_and_task_source_revision_monotonic` で検証する。
- 非表示状態の復元と先取りは [src/commands/watch_worker.rs](../../src/commands/watch_worker.rs) の `hidden_contest_restores_queued_running_progress_and_completed_results`、`hidden_one_shot_attempts_are_cancelled_by_cross_contest_preemption` で検証する。購読競合、失効、保持上限は [src/tui/run_results.rs](../../src/tui/run_results.rs) のテストで検証する。
- Workspace の実ファイル監視、動的登録、Refresh の停止境界と再照合は [src/commands/workspace_watch.rs](../../src/commands/workspace_watch.rs) のテストで検証する。集約順序と登録の部分失敗は [src/watcher.rs](../../src/watcher.rs) の Workspace 監視テストで検証する。
- 自動表示の競合と失効は [src/commands/watch_tui/saved_view.rs](../../src/commands/watch_tui/saved_view.rs) のテストで検証する。実ファイル保存からの表示遷移と元の世代の復元は [src/commands/watch_tui.rs](../../src/commands/watch_tui.rs) の `actual_saves_drive_workspace_view_transitions_and_restore_the_original_generation` を参照。
- **未検証事項・プラットフォーム依存事項** — すべてのエディタの保存方式で全通知が届くかは未確認。監視パスの対応は[契約 9](#9-windows--macos-filesystem-differences)を参照。

## 6. User file preservation

- **対象となる操作** — Contest・ソース作成、Workspace 初期化、Config・テンプレート・Stress 補助ファイルの初期化、Global Settings と TUI の User Input の保存。
- `atc source` は Workspace と Contest の管理ファイルを読み取り専用で開く。Workspace ルートの末端、その配下の振り分け先、Contest、`.atc` と対象ファイルはリンク・reparse point を拒否する。Contest メタデータは 16 MiB、ソースは 1 MiB までの UTF-8 を受理する。出力は `schema_version` が `1` の JSON オブジェクト1つと末尾の改行で、実行時のエラーは標準エラー出力へ出る。
- **保証する動作** — Contest 新規配置はステージ済みディレクトリの no-clobber 移動、ソース作成は `create_new` を使う。初期化で既存の有効な設定やテンプレートは内容を書き換えず、欠けたファイルだけを no-clobber で配置する。Global Settings の既存ファイル保存は、読込時のバイト列・ファイルの同一性・メタデータ契約（Windows では DACL を含む。[契約 9](#9-windows--macos-filesystem-differences)）を照合し、同じ親ディレクトリの一時ファイルから置換する。未作成の設定は no-clobber で公開する。既存の User Input の編集保存は問題単位のロック下で編集開始時の内容を照合し、差分や欠損があれば書き込まない。
- **拒否・失敗・中断時の動作** — ソース作成は同名の既存エントリを上書きしない。Workspace マーカーと Stress 補助ファイルの初期化は最終要素に `symlink_metadata` を使い、通常ファイルとして扱えない既存項目を拒否する。Contest の管理ファイルは操作ごとに通常ファイル・実ディレクトリを確認し、Windows の reparse point も検査する。Global Settings の構造化保存は末端の symlink / reparse point を拒否し、外部変更や同じ内容での差し替えを検出したら競合として扱う。
- **保証しない範囲と例外** — Global Config・テンプレートの初期化は、既存の有効なリンク先ファイルやディレクトリを許容する。壊れたリンクや種類が違う対象は拒否する。Global Settings もリンク先が通常ファイルなら閲覧できる場合がある。これらの規則は各操作の対象要素に適用される。複数ファイルの初期化や直接のソース書込に一括ロールバックはなく、Settings は置換後の同期・再検査の失敗で新しい内容が既に見える場合がある。
- **関連する本番実装** — [src/commands/new.rs](../../src/commands/new.rs) の `new_at_with_parent_preparation_and_hook`、[src/workspace.rs](../../src/workspace.rs) の `create_source_file`、`load_existing_workspace_config`、[src/commands/stress.rs](../../src/commands/stress.rs) の `inspect_stress_file`、[src/commands/config.rs](../../src/commands/config.rs) の `initialize_config_at_with`、[src/commands/template.rs](../../src/commands/template.rs) の `initialize_source_templates_at_with`、[src/user_config_fs.rs](../../src/user_config_fs.rs) の `read_optional_utf8_file`、[src/safe_file.rs](../../src/safe_file.rs) の `install_noclobber`、`rename_noclobber`、[src/settings_store.rs](../../src/settings_store.rs) の `SettingsStore::save_existing_with`、`SettingsStore::post_commit_error`、[src/user_input.rs](../../src/user_input.rs) の `save_user_input_if_unchanged`。
- **関連する回帰テスト** — [src/commands/tests.rs](../../src/commands/tests.rs) の `new_at_reports_a_racing_directory_without_replacing_it`。[src/workspace.rs](../../src/workspace.rs) の `creating_one_source_file_does_not_replace_a_directory_or_follow_a_symlink`、`workspace_initializer_rejects_a_symlink_target_without_following_it`。[src/commands/stress.rs](../../src/commands/stress.rs) の `preflight_rejects_file_and_dangling_symlinks_without_following_them`。[src/commands/config.rs](../../src/commands/config.rs) の `race_winner_valid_config_symlink_is_preserved_and_reported_as_existing`。[src/commands/template.rs](../../src/commands/template.rs) の `completed_first_install_remains_after_second_race_failure_and_rerun_converges`。[src/settings_store.rs](../../src/settings_store.rs) の `symlink_is_viewable_but_structured_write_is_refused`、`deletion_and_recreation_with_same_bytes_is_a_conflict`、`directory_sync_failure_reports_candidate_present_and_rereads_disk`。[src/user_input.rs](../../src/user_input.rs) の `checked_conflict_and_missing_never_enter_the_write_path`。
- **未検証事項・プラットフォーム依存事項** — 検査と置換の間に協調しない書き手が入る全競合や、全祖先パスの差し替えへの耐性は未確認。属性の保全範囲は[契約 9](#9-windows--macos-filesystem-differences)を参照。

## 7. Submission safety

- **対象となる操作** — CLI / TUI の 1 回の提出、送信前取消、受理後の提出 ID 特定と結果追跡。
- **保証する動作** — 選んだソースを一度読んだスナップショットと task ID を使い、取得したフォームの Contest、task、言語を検証する。1 回の提出操作の物理 POST は最大 1 回。専用クライアントは POST のリダイレクト追従と再試行を無効化する。フォーム取得の GET は最終 URL を照合し、429 の上限付き再試行がある。TUI では送信開始の判定より先に取消が成立した場合は POST しない。POST 直前に認証状態と問題の対応も確認する。
- **拒否・失敗・中断時の動作** — POST のタイムアウト・接続切断・5xx や想定外のリダイレクト等は受理不明（`Unknown`）となり、自動再送しない。受理は同一 Contest の提出一覧を示す正規の 302/303 で確認する。POST の 429 はレート制限、ログインへのリダイレクトは認証要求として扱う。受理後に ID 特定・結果追跡が失敗した場合は受理済み・追跡不能（TUI の `Untracked`）として扱い、CLI は提出成功を維持する。
- **保証しない範囲と例外** — 送信開始後の取消で POST を取り消せる保証はない。同一 TUI ワークスペースの履歴では Contest ID と task ID の組ごとに開始中・ID 特定中・`Unknown` の再提出を制限する。`Untracked` は再提出を妨げない。別プロセス・別ワークスペース・再起動をまたぐ重複防止は保証しない。結果追跡は送信前後の同一 task・言語の一覧差分を使い、観測期間中の新規 ID が一意のときだけ ID を採用する。他プロセスの提出だけが見えた場合の帰属までは保証しない。
- **関連する本番実装** — [src/atcoder.rs](../../src/atcoder.rs) の `build_submit_http_client`、`HttpSource::send_authenticated_once`、[src/atcoder/submit.rs](../../src/atcoder/submit.rs) の `HttpSubmitTransport::post_submit_form`、`fetch_fresh_submit_page_until`、`classify_submit_response`、[src/commands/submit.rs](../../src/commands/submit.rs) の `execute_prepared_with_client`、`execute_prepared_with_tracking_diagnostics`、[src/atcoder/submission_tracking.rs](../../src/atcoder/submission_tracking.rs) の `discover_submission_with_transport_until_observed`、[src/tui/submission.rs](../../src/tui/submission.rs) の `SubmissionCancellation::try_begin_post`、`SubmissionHub::ensure_start_allowed`。
- **関連する回帰テスト** — [src/atcoder.rs](../../src/atcoder.rs) の `transport_baseline_post_and_discovery_use_a_b_then_c_with_one_post`。[src/atcoder/submit.rs](../../src/atcoder/submit.rs) の `cancellation_at_the_post_gate_prevents_the_physical_post`、`post_timeout_is_unknown_and_is_never_retried`、`external_submit_redirect_is_unknown`。[src/commands/submit.rs](../../src/commands/submit.rs) の `tracking_failure_after_acceptance_keeps_success_exit_semantics`。[src/atcoder/submission_tracking.rs](../../src/atcoder/submission_tracking.rs) の `singleton_then_two_ids_is_ambiguous`。[src/tui/submission.rs](../../src/tui/submission.rs) の `production_worker_unknown_keeps_history_and_blocks_same_batch_resubmit`、`tracking_failure_keeps_the_accepted_generation_and_allows_resubmit`、`home_maintenance_preserves_unknown_lock_and_cross_contest_history`。
- **未検証事項・プラットフォーム依存事項** — 実サーバーやネットワーク中継による処理回数、将来の応答形式は未確認。回数の契約は atc-rs からの送信に適用する。

## 8. Credential secrecy

- **対象となる操作** — `REVEL_SESSION` の読込・保存・リセット、`atc login` / TUI の認証確認、HTTP 通信、提出診断。
- **保証する動作** — Cookie はプラットフォームの状態パスに置く。atc-rs 管理下の階層とファイルはリンクをたどらず検査し、保存は一時ファイルを書いてから置換する。Unix では新規ファイルを mode `0600` で開き、グループ・その他のアクセスビットを持つ Cookie は読込を拒否する。送信・更新受理は HTTPS の `atcoder.jp` の同一オリジンに限定する。通常の UI・エラー・診断や認証型の `Debug` に Cookie 値を出さず、送信ヘッダーを sensitive とする。
- **拒否・失敗・中断時の動作** — 欠損だけを未設定として扱い、不正な形式、非通常ファイル、管理下の危険なパスは拒否する。設定済みセッションではスコープが適合する `Set-Cookie` を応答の順に評価し、最後の有効な更新・削除を採用する。認証確認も同じ通信経路を通るため、`atc login` の結果とは別に保存 Cookie が更新・削除され得る。自動永続化はロック下で現在の保存値を照合し、外部の別の値や削除を検出したら上書き・再作成しない。実行中の認証状態にはサーバー側の変更が残り、保存失敗は秘匿された警告になる。
- **保証しない範囲と例外** — 状態ディレクトリのプラットフォーム基点には OS によるリダイレクトを許す。自動更新の値照合で同じ値への差し替えは区別できない。`ATC_SUBMISSION_TRACE_RAW` を有効にすると、追跡用 GET の応答本文（提出前一覧・ID 探索・判定状況）を加工せず、1 試行の合計上限まで保存する。通常の診断は構造化された記録を扱う。raw 本文はログイン中の私的データやトークンを含み得るため秘匿の対象外で、共有・コミット用の資料として扱えない。
- **関連する本番実装** — [src/paths.rs](../../src/paths.rs) の `cookie_location`、[src/auth.rs](../../src/auth.rs) の `open_state_directory`、`replace_cookie_file`、`SessionAuth::cookie_header`、`SessionAuth::observe_trusted_set_cookie_batch`、`SessionAuth::persist_pending`、`AuthStore::mutate_if_current`、[src/atcoder.rs](../../src/atcoder.rs) の `authentication_status`、`HttpSource::exchange_with_warning_sink`、`SessionCookieProvider::cookies`、`SessionCookieProvider::set_cookies`、[src/tui/authentication_modal.rs](../../src/tui/authentication_modal.rs) の `render_secret_input`、[src/atcoder/submission_diagnostics.rs](../../src/atcoder/submission_diagnostics.rs) の `AttemptDiagnostics::from_env`、`AttemptDiagnostics::capture_raw`。
- **関連する回帰テスト** — [src/auth.rs](../../src/auth.rs) の `credential_and_auth_snapshot_debug_are_redacted`、`group_or_other_readable_cookie_is_rejected`、`cross_process_change_wins_disk_cas_while_runtime_follows_server`、`server_deletion_does_not_remove_an_external_successor`。[src/atcoder.rs](../../src/atcoder.rs) の `transport_foreign_redirect_sends_no_cookie_and_ignores_foreign_mutation`、`verification_transport_reports_authenticated_username_and_rotation`、`verification_server_deletion_removes_store_without_changing_http_classification`。[src/tui/authentication_modal.rs](../../src/tui/authentication_modal.rs) の `secret_input_edits_without_debugging_or_rendering_secret_or_length`。[src/atcoder/submission_diagnostics.rs](../../src/atcoder/submission_diagnostics.rs) の `safe_trace_records_sequence_without_raw_or_sensitive_values`、`raw_capture_writes_exact_fixture_text_only_when_enabled`。
- **未検証事項・プラットフォーム依存事項** — Windows では Unix の mode 検査を行わない。保存先の実効 ACL、任意の raw 本文の秘密の有無、ロックに協調しない外部書き手との全競合は未確認。

## 9. Windows / macOS filesystem differences

- **対象となる操作** — no-clobber 移動、Global Settings と Workspace Registry の既存ファイル置換、サンプルの所有確認、Watch のパス対応。
- **保証する動作** — no-clobber 移動は Windows で `MoveFileExW`（置換フラグなし）、macOS で `renamex_np`（`RENAME_EXCL`）を使う。Windows の既存 Settings と Registry の置換は `safe_file::windows_replace` を使い、`ReplaceFileW` は使わない。候補は同じディレクトリのハンドルを基準に、作成者だけに許可した保護 DACL で新規作成する。内容を書いた後、名前付きストリーム、設定できる属性、作成日時、グループ、DACL の記述子（制御ビットを含む全バイト）を元のファイルから複製し、読込時の契約と一致することを照合する。DACL は継承を再計算しない低水準 API で設定し、`SE_DACL_AUTO_INHERITED` がある場合は `SE_DACL_AUTO_INHERIT_REQ` を付けて全バイトを一致させる。公開は保持した候補のハンドルからの置換 rename（POSIX セマンティクス、ディレクトリハンドル相対）で行う。直前に置換先を開き直して実体を照合し、rename 後に置換されたファイルが最後のリンクを失ったことを確認する。macOS では一時ファイルへメタデータをコピーし、mode・ACL・xattr が読込時の契約と一致するかを置換前後に検査する。macOS の Watch は監視登録先だけを canonicalize し、通知パスの該当プレフィックスを元のルートに戻してから、共通のソース対応でパスを照合する。
- **拒否・失敗・中断時の動作** — 移動の衝突、Windows の共有違反、macOS の属性の読込・コピー失敗や外部変更を検出したときはエラーにする。Windows の置換は、読み取り専用属性、設定できない属性（NTFS 圧縮・EFS 暗号化・スパース・reparse point など）、整合性ラベルなどの SACL エントリ、上限（16 本・各 1 MiB）を超えるか列挙できない名前付きストリーム、現在のユーザーと異なる所有者、候補と元のファイルの契約の不一致、置換先の実体の変化、必要な API に対応しないファイルシステムを、置換先を変更する前に拒否する。権限を広げ得る方式への切り替えは行わない。macOS では置換後に親ディレクトリを同期し、そこで失敗すれば新内容が残り得る。サンプル所有確認は大小文字違いのパスが同一ディレクトリを開けた場合に限って別表記を認める。別ディレクトリなら、表記が似ているだけで所有対象に含めない。
- **保証しない範囲と例外** — 大小文字の区別は実際のファイルシステムと対象ディレクトリに依存する。Watch の変換は監視ルート配下の通知を元の表記に戻す処理で、任意の別名の統合は行わない。Windows では Unix 相当の親ディレクトリ同期を実施しない。Windows の Archive 属性は置換自体が設定するため比較しない。短い名前（8.3）、オブジェクト ID、ハードリンクは保持しない。置換先の照合と rename の間に入る協調しない変更は rename 後に検出し、防止はしない。このメタデータ契約は Settings と Registry に限り、Cookie と User Input の置換には適用しない（親ディレクトリから継承した DACL になる）。
- **関連する本番実装** — [src/safe_file.rs](../../src/safe_file.rs) の `rename_noclobber_platform`、`replace_file`（Unix）、[src/safe_file/windows_replace.rs](../../src/safe_file/windows_replace.rs) の `WindowsMetadata::read`、`create_staged`、`preserve`、`publish`、[src/settings_store.rs](../../src/settings_store.rs) の `metadata_contract`、`stage_windows`、`Publication::publish`、`sync_parent`、[src/safe_file/macos_metadata.rs](../../src/safe_file/macos_metadata.rs) の `metadata_contract`、`preserve_metadata`、[src/workspace.rs](../../src/workspace.rs) の `matches_owned_problem_alias`、[src/watcher.rs](../../src/watcher.rs) の `watch_directory`、`EventPathMapper::map`、[src/commands/watch_source.rs](../../src/commands/watch_source.rs) の `resolve_watched_source`。
- **関連する回帰テスト** — [src/safe_file/windows_replace/tests.rs](../../src/safe_file/windows_replace/tests.rs)（DACL の形・属性・ストリーム・拒否・共有・リンク）。[src/settings_store/tests/windows_tests.rs](../../src/settings_store/tests/windows_tests.rs) の `windows_saves_keep_the_exact_dacl_and_never_widen_access`、`windows_unpreservable_settings_are_refused_before_commit`、`windows_dacl_change_after_load_is_a_conflict`。[src/settings_store.rs](../../src/settings_store.rs) の `windows_protected_attributes_survive_replacement`（Hidden）、`windows_custom_dacl_survives_replacement`。[src/settings_store/tests/macos_tests.rs](../../src/settings_store/tests/macos_tests.rs) の `atomic_replacement_preserves_mode_acl_and_binary_empty_and_resource_fork_xattrs`、`mode_acl_and_xattr_mutations_after_copy_are_conflicts`。[src/safe_file.rs](../../src/safe_file.rs) の `rename_noclobber_preserves_every_existing_file_or_directory_destination`。[src/workspace.rs](../../src/workspace.rs) の `refresh_ownership_distinguishes_case_aliases_from_distinct_directories`（実ボリュームの挙動で分岐）、`rc13_refresh_retries_after_first_move_sharing_violation`（Windows）。[src/watcher.rs](../../src/watcher.rs) の `maps_observed_backend_root_back_to_reported_root`（通知の写像）。テスト用の ACL は [windows_acl_test_support.rs](../../src/safe_file/windows_acl_test_support.rs) がテストのディレクトリにだけ設定し、ホストの `%TEMP%` の ACL に依存しない。
- **未検証事項・プラットフォーム依存事項** — 所有者が現在のユーザーと異なるファイル、EFS 暗号化、FAT・exFAT・ReFS・ネットワークファイルシステムでの置換と監視、停電時の耐久性は未確認。所有者の不一致と暗号化は、それぞれ照合と属性の検査で拒否する実装だが、実ファイルでは試していない。設計と実測は [rc14 の DACL 保全方式の設計記録](rc14-windows-dacl-replacement-design.md) と [実装記録](rc14-windows-dacl-implementation.md) を参照。

## 10. Workspace Registry

- **対象となる操作** — Registry v1 の TOML 読込と、登録・使用記録・削除のローカル保存。保存先は Windows では `%LOCALAPPDATA%\atc\state\workspaces.toml`、macOS では `${XDG_STATE_HOME:-~/.local/state}/atc/workspaces.toml`。
- **保証する動作** — 登録 ID と使用順には共通の `next_seq` を使い、登録を削除しても採番位置を維持する。未使用の登録の `last_used_seq` は `0`。Contest の使用記録は Workspace と同じ番号を持ち、履歴は Workspace ごとに新しい順で最大 20 件を取得できる。ルートの表記は UTF-8、Unix のネイティブバイト列、Windows の UTF-16 コード単位列のいずれかで保持する。ネイティブ形式は UTF-8 で表現できないルートに使う。
- **拒否・失敗時の動作** — 未対応バージョン、不正なパスや採番、重複した登録・履歴を読込時に拒否する。登録を対象とする更新では ID・ルート表記・保存済み実体 ID を照合する。オープン時は呼び出し側が確認した実体も照合し、別のルート表記を認めるには両方の現行ディレクトリの実体確認を要する。適用エラーは元のスナップショットに影響しない。
- **ランチャーでの適用** — Workspace Home の初回描画と端末の描画後処理が成功した場合に使用順を記録する。不正マーカーの修復用 Home は登録しない。履歴から開く場合は登録とディレクトリの実体を再照合し、使用記録に元の参照を使う。参照が古くなった場合に再登録へ切り替えない。自動記録の失敗は表示し、Workspace Home の利用は続行できる。一覧からの削除は Registry のみに適用し、ストアが保存を確認した場合に完了と表示する。
- **排他と保存** — 同じ親に置く `.workspaces.lock` を更新間で保持し、各更新は独立したファイルハンドルで最大 2 秒待つ。ロック下で最新の内容を読み、操作を適用する。初回は上書きなしで公開し、確認できた作成競合に限って一度読み直す。既存ファイルは内容・実体 ID・属性を比較し、同じ親に準備して同期した候補で原子的に置き換える。macOS は親ディレクトリの同期と mode・ACL・xattr の照合、Windows は `safe_file::windows_replace` によるメタデータの複製と、DACL（全バイト）・所有者・グループ・属性・作成日時・名前付きストリームの公開前後の照合を行う（[契約 9](#9-windows--macos-filesystem-differences)）。保持できないメタデータがある場合は公開前に `BeforePublish` で止まる。同じ登録の再適用はファイルを置き換えない。
- **拒否と復旧** — atc 所有の状態ディレクトリ、Registry、ロックのリンク・reparse point と不適切なファイル種別を拒否する。読込時に破損または未対応バージョンを検出したファイルは保全する。公開・同期・再検査でエラーが出た場合は、候補が見える、従来の状態が見える、結果不明のいずれかを返す。結果不明時は残存候補を保全し、置換用の候補が残った状態で Registry 本体が欠損していれば復旧が必要な状態として扱う。
- **適用範囲** — Registry は最近使用した対象の索引。Contest の相対パスは再開時の照合用で、ルーティングと所有確認は既存の処理が担う。Workspace と Contest の実体確認はロックを取得する前に呼び出し側が行う。プラットフォーム基点のリダイレクトは許容する。最終照合と置換の間に協調しない外部更新が入る競合、全祖先の差し替え、Registry と残存候補を外部からすべて削除した後の採番継続、停電時の耐久性は保証範囲外。Windows には Unix 相当の親ディレクトリ同期を行わない。
- **実装・テスト** — [モデル](../../src/workspace_registry.rs)、[ストア](../../src/workspace_registry/store.rs)、[ファイル操作](../../src/workspace_registry/store/files.rs)、[保存と排他のテスト](../../src/workspace_registry/store/tests.rs)。

## 11. Folder selection

- **対象となる操作** — OS フォルダ選択の共通 API と、既存 Explorer への切替判定。
- **保証する動作** — 選択は未検証の `PathBuf` を受け取る操作。Windows では Shell が返した UTF-16、macOS ではファイル URL のファイルシステム表現からパスを作る。初期ディレクトリは任意のヒントで、使えない場合は OS の既定位置を使う。Workspace マーカーや既存ファイルを変更せず、Registry にアクセスしない。Workspace 初期化・登録の可否とリンクや reparse point の検査は後続の操作が担う。OS ダイアログ内のフォルダ作成は利用者がダイアログ上で行う操作とする。
- **入力の切替** — ダイアログ中は TUI の入力処理を止める。復帰時は OS の入力を破棄して新しい Termina リーダーを作り、再生成後に残ったキューと読み取れる入力イベントを破棄する。呼び出し側が持つ入力バッチは、呼び出し側が破棄する。
- **検証の範囲** — ダイアログと端末の前面表示は OS と端末ホストの制御に従う。復帰中に新しい Termina リーダーが取り込んだ未完了の入力列を個別に消去する API はない。macOS で Foundation がファイル URL をファイルシステム表現に変換できない場合はエラーになる。
- **拒否・失敗時の動作** — 退避失敗時はアダプターを起動せず、端末の復帰を試みる。退避・復帰・残留入力の破棄でエラーが出た場合は TUI の端末エラーとして扱い、選択や Explorer への遷移を返さない。端末の復帰が成功した場合、GUI の利用不可では Explorer へ進み、キャンセルでは元の画面へ戻る。ダイアログ失敗時は利用者が Explorer への切替を選べる。
- **実装・テスト** — [フォルダ選択](../../src/tui/folder_selection.rs)、[端末ライフサイクル](../../src/tui/terminal.rs)、[Windows](../../src/tui/folder_selection/windows.rs)、[macOS](../../src/tui/folder_selection/macos.rs)。模擬アダプターで画面への結果と遷移を、OS 別のテストでスレッド、応答の分類、パス変換を検証する。
