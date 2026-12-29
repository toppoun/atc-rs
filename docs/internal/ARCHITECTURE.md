# atc-rs の構造マップ

開発者向け。変更したい機能から、現行コードの入口・主な呼び出し先・回帰テストをたどるための地図です。
作成時に確認したコードは `86d10697`。資料の分類は[内部資料の索引](README.md)を参照してください。

## 1. 全体構造

```text
atc → cli.rs / main.rs → commands/ → workspace.rs → Contest の管理データ
                  │           ├──→ atcoder.rs / atcoder/ → AtCoder
                  │           └──→ Test / Stress → runner.rs → コンパイラ・解答など
                  └──→ commands/watch_tui.rs ↔ tui/（Home・Contest）
                              ├──→ ファイル監視・実行ワーカー → Test / User Input / Stress
                              └──→ TUI の提出ワーカー → commands/submit.rs
```

コマンドと TUI は、設定に `config`、認証に `auth`、グローバルな保存先の解決に `paths` を使います。
Workspace・Stress・設定などのファイル更新は、それぞれの管理モジュールが担当し、`safe_file` の共通操作を必要に応じて使います。
CLI の進捗と Test・Stress の実行結果は `ui::Event` / `Reporter` で受け渡します。TUI の実行ワーカーは `ChannelReporter` でこれらの実行イベントをメッセージに変換します。

## 2. 主要モジュールの責務

テスト欄の「同ファイル」は実装と同居する単体テストです。`tests/` の `*_cli.rs` は `atc` バイナリを起動する統合テストです。

| 実装 | 責務と主な連携先 | テストの所在 |
| --- | --- | --- |
| [src/main.rs](../../src/main.rs)、[src/cli.rs](../../src/cli.rs) | `clap` の引数定義、コマンドの振り分け、CLI の終了コード。引数なしの起動は TUI の Home へ進む | `cli.rs`、[tests/help_cli.rs](../../tests/help_cli.rs)、[tests/verdict_exit_cli.rs](../../tests/verdict_exit_cli.rs) |
| [src/commands/](../../src/commands/)、[src/ui.rs](../../src/ui.rs) | 操作ごとの入力解決と処理の組み立て。`commands/mod.rs` は Contest 情報・サンプル取得を共有し、`ui.rs` は進捗イベントと端末出力を定義 | [src/commands/tests.rs](../../src/commands/tests.rs)、各コマンドの単体テスト、[tests/](../../tests/) |
| [src/app_context.rs](../../src/app_context.rs)、[src/workspace.rs](../../src/workspace.rs) | 起動場所の Workspace 判定、Contest の配置解決、メタデータ・サンプルの読み書きと置換。CLI と TUI の両方が利用 | 同ファイル、[tests/init_cli.rs](../../tests/init_cli.rs)、[tests/contest_owner_cli.rs](../../tests/contest_owner_cli.rs) |
| [src/workspace_registry.rs](../../src/workspace_registry.rs)、[store.rs](../../src/workspace_registry/store.rs) | Workspace と Contest の最近使用順を管理する索引。モデルは TOML の変換・検証と操作の適用を担当し、`RegistryStore` は専用ロック下で最新の Registry に操作を適用して保存する | [モデルのテスト](../../src/workspace_registry/tests.rs)、[保存と排他のテスト](../../src/workspace_registry/store/tests.rs) |
| [src/atcoder.rs](../../src/atcoder.rs)、[src/atcoder/](../../src/atcoder/) | `AtCoderClient` の HTTP・Cookie 連携と HTML 解析。Contest 情報・サンプル取得には fixture 経路もある。提出フォーム送信と結果追跡はサブモジュール | `atcoder.rs` の fixture・ローカル HTTP テスト、`atcoder/submit.rs` と `atcoder/submission_tracking.rs` の単体テスト |
| [src/child_process.rs](../../src/child_process.rs) | 子プロセスの起動の共通の入口。macOS で、別のスレッドが作りかけたパイプを子に引き継がせない。`runner`・`editor`・`doctor`・デバッガが使う | [fifo.rs](../../src/debugger/platform/macos/fifo.rs) の macOS のテスト |
| [src/runner.rs](../../src/runner.rs)、[src/comparator.rs](../../src/comparator.rs) | Test・Stress・User Input が使う C++ コンパイル、Python・実行ファイルの起動、出力取得、タイムアウト・中断。出力比較は `comparator` が担当 | 同ファイル、[tests/verdict_exit_cli.rs](../../tests/verdict_exit_cli.rs) |
| [src/stress.rs](../../src/stress.rs)、[src/user_input.rs](../../src/user_input.rs) | Stress の比較ループと反例の保存・再読込。User Input の永続化は `user_input`、実行はコマンド側 | 同ファイル、[src/commands/user_input_run.rs](../../src/commands/user_input_run.rs) |
| [src/source_name.rs](../../src/source_name.rs) | 同じ問題の複数ソース（`D.cpp`、`D.2.cpp`、`D.retry.cpp`）のファイル名の解析と、次に作る名前の計算。ファイルシステムに触れない純粋関数で、複数ソース対応の M1 として追加した。M2 から、通常 Watch・Plain Watch の保存の認識と、実行直前のソース名の再検証が解析を使う。名前の生成は未接続（M4）。規則と境界は [M1 の記録](multi-source-m1-source-name.md)、実行と Watch への接続は [M2 の記録](multi-source-m2-execution-and-watch.md) | [同モジュールのテスト](../../src/source_name/tests.rs) |
| [src/debugger.rs](../../src/debugger.rs)、[src/debugger/](../../src/debugger/)、[src/commands/debugger.rs](../../src/commands/debugger.rs)、[extensions/vscode/](../../extensions/vscode/) | macOS・Windows のインタラクティブデバッガ。Watch の `D`（`src/tui/debug_hub.rs` の `DebugHub` が始める。DBG4）と、ヘルプに出ない `atc debugger start` が使う。`debugger` は TUI・CLI・表示・DAP に依存しない。`owner.rs` が 1 セッションの正本で（`SessionHandle` が Service の境界。Snapshot の畳み込みと Event の型は `types.rs`。固定した入力・期待出力・ソースの `case` もここから使う。別のスレッドでソースの内容を読む `read_source` は、セッションがなくても使える。CLI はどちらも使わない）、状態遷移は I/O のない `session.rs`、世代の要求の読み取りと応答は `requests.rs`（読む番号は `session.rs` が決める。OS に依存しない）、言語ごとの準備は `prepare/`、アダプタは `adapter/`（Restart でアダプタを作り直すかどうかの性質 `Restarts` を含む。macOS の `lldb.rs`、Windows の GDB の発見・機能の確認・起動フックの `gdb.rs` と `gdb_launch.py`、変数を読む `gdb_values.py`（GDB の型・メモリ・停止の通知・パイプ）と、それが使う `values_core.py`（型の読み方と答えの組み立て。デバッガを知らず、macOS の LLDB でも使えるように Python 3.9 で動く）、画面に出す変数の値は `values.rs`（GDB とやりとりする 1 行の形、内容の確認、今出してよい値を持つ `ValueStore`。入るのは Windows だけで、OS に依存しない）、OS 固有の処理は `platform/`（Windows はアクセス制御・ロック・プロセスの同定・Job Object と終了の確認（`job.rs`）・Job の中でのプロセスの作成（`spawn.rs`）・名前付きパイプ（出力の `pipe.rs`、変数の `values_pipe.rs`）・権限の構成（`account.rs`）・Job の全員の終了の証明（`ledger.rs`。所有者の完了ポートの台帳とホストの照会の台帳）・アダプタホスト（`host.rs`。起動するアダプタは差し込みで、`owner_windows.rs` の `Gdb` が GDB を渡す。Windows だけの記録の型もここにある）・ツール用のパス（`tool_path.rs`。g++・GDB・要求に渡すパスを作り、使えないパスを開始の前に拒否する唯一の場所）・回収と終わり方の判定（`reclaim.rs`。所有者の世代の終了と次の世代の許可、`reclaimed.json`、以前のセッションの判定、`judge_end`、証明を要する削除、1 つの期限）まで。所有者の Windows の部分は `owner_windows.rs`（`reclaim` の関数で回収を証明する。`adapter-host`・`check`・`state` は Windows でも動く）。`adapter::select` は C++ に macOS では `lldb-dap`、Windows では GDB を選び（Windows は 2026-12-17 から）、その他の OS と Python は拒否する）、OS ごとの文言は `wording.rs`、エディタの確認は `editor.rs` に分かれる。拡張機能（`extensions/vscode/`）は macOS と Windows で動き、`lib/receiver.js` が状態ディレクトリ（Windows では `atc debugger state` が作って名前を返す）・登録・要求・受付・通知・停止を、`lib/adapters.js` だけがアダプタごとの違い（起動設定・ホストの cwd・ウィンドウのパスの条件）を、`lib/protocol.js` がファイルの読み書きを受け持つ（DBG1-WE）。通常の実行・`RunScheduler`・`RunResultStore` とは独立。仕様と構成は [DBG1_SPEC.md](debugger/DBG1_SPEC.md) | 同ファイル、[requests_tests.rs](../../src/debugger/requests_tests.rs)、[owner_tests.rs](../../src/debugger/owner_tests.rs)（macOS）、[owner_windows_tests.rs](../../src/debugger/owner_windows_tests.rs)（Windows）、[tests/debugger_cli.rs](../../tests/debugger_cli.rs)、[拡張機能のテスト](../../extensions/vscode/test/)（両 OS の CI で `node --test`）。実機は [tools/debugger-check/](../../tools/debugger-check/README.md)。個人利用の導入・更新は同じディレクトリの `install.py`（開発版を `atc-dev` として専用のディレクトリに置き、拡張機能を VSIX で入れる。DBG3-B） |
| [src/watcher.rs](../../src/watcher.rs)、[src/commands/watch_source.rs](../../src/commands/watch_source.rs) | ファイルイベントの集約と、変更パスから問題・ソース名への対応付け。`ContestSources` は Contest 直下のファイル名を命名規則で解析し、ファイルを `workspace::check_source_file` で確認する（Plain Watch と Cross-Contest 無効時の TUI Watch が共有）。`build_watched_sources` は Cross-Contest Watch の索引用の正規ソース一覧 | 同ファイル、[src/commands/watch.rs](../../src/commands/watch.rs)、[src/commands/watch_tui.rs](../../src/commands/watch_tui.rs) |
| [src/tui/](../../src/tui/)、[src/commands/watch_tui.rs](../../src/commands/watch_tui.rs) | `watch_tui` は画面間の遷移と Contest セッションの開始・終了を管理。`tui/mod.rs` は Contest のイベントループ、`app.rs` は状態遷移、`view.rs` は描画。Home と提出履歴は別モジュール | `watch_tui.rs`、`tui/mod.rs`、`tui/app.rs`、[src/tui/tests/](../../src/tui/tests/) |
| [src/tui/folder_selection.rs](../../src/tui/folder_selection.rs)、[src/tui/terminal.rs](../../src/tui/terminal.rs) | `FolderPicker` は同期で OS ダイアログの結果を返す。`select_folder` は端末の退避・復帰を介して、候補パス、キャンセル、Explorer への遷移、ダイアログの失敗を呼び出し側へ返す。`TerminaSession` は入力リーダーと端末モードを管理する | 同ファイルの模擬アダプターと端末ライフサイクルのテスト |
| [src/config.rs](../../src/config.rs)、[src/settings.rs](../../src/settings.rs)、[src/settings_store.rs](../../src/settings_store.rs)、[src/paths.rs](../../src/paths.rs) | 実行用設定の既定値と検証、Global Settings の TOML 編集と保存、OS 別のパス解決 | 同ファイル、[src/settings_store/tests/macos_tests.rs](../../src/settings_store/tests/macos_tests.rs)、[tests/config_init_cli.rs](../../tests/config_init_cli.rs) |
| [src/auth.rs](../../src/auth.rs) | Cookie の読込・更新・削除、`AuthSnapshot` から作る `SessionAuth`、HTTP 応答に伴う Cookie 更新の永続化。Home の Authentication と `AtCoderClient` が利用 | 同ファイル、[src/tui/authentication_modal.rs](../../src/tui/authentication_modal.rs)、[src/atcoder.rs](../../src/atcoder.rs) |
| [src/safe_file.rs](../../src/safe_file.rs)、[src/user_config_fs.rs](../../src/user_config_fs.rs) | 上書きしない配置、ファイル置換、スナップショット、復旧レコードの共通部品。Windows で既存ファイルのメタデータ（DACL など）を保って置き換える処理は [windows_replace.rs](../../src/safe_file/windows_replace.rs) が担当し、Global Settings と Workspace Registry が使う。ロック・再照合・公開後の状態の分類は各ストアに残る。`user_config_fs` は設定・テンプレート用のファイル調査などを担当 | 同ファイル、呼び出し元の `workspace.rs`、`stress.rs`、`settings_store.rs` |

## 3. 主要な処理フロー

### Workspace 初期化

- `atc init` → `commands::init` → カレントディレクトリを渡して `workspace::initialize_workspace`。既存設定の確認と既定の `.atc-workspace.toml` の作成はここで行う。
- 引数なしの `atc` → `run_application` → `AppContext::from_launch_root`。起動ディレクトリ直下の `.atc-workspace.toml` を検査し、通常ファイルとして開ければ Workspace Home、欠損していれば Global Home に進む。種類が不正な場合や、検査・オープンに失敗した場合はエラーになる。この分岐ではファイルの内容を解析しない。

### Workspace ランチャー

- `GlobalHomeState` は `RegistryStore::load` のスナップショットを使用順で表示する。行の描画では保存済みのパスを使う。履歴を開くときは現在のフォルダとマーカーを検証し、保存済みの実体 ID と最新の登録を照合する。履歴の選択から初期化には進まない。
- OS ダイアログと Explorer で明示選択した候補は `inspect_launcher_workspace` で検証する。マーカーがない場合は既定の配置を示して確認し、`initialize_workspace` を呼ぶ。確認時と初期化後のオープン時にフォルダの実体を再確認する。
- `run_application_locations_with` は Global Home の入力を破棄して Workspace Home に遷移する。Workspace Home の初回描画・端末の描画後処理が成功した時点で `record_workspace_home` を呼ぶ。直接起動は `RecordDirectWorkspaceOpen`、明示選択は `Register` の結果の `EntryRef`、履歴選択は元の `EntryRef` で使用順を更新する。保存の失敗は Workspace Home に表示する。直接起動時の修復用 Home は履歴の対象外。
- `Remove from List` は確認後に `RegistryMutation::Remove` を適用し、保存確認後に返ったスナップショットで表示を更新する。

### OS フォルダ選択

- `select_folder` の `SystemDialog` に `NativeFolderPicker` と任意の初期ディレクトリを渡す。端末内エディタと同じ `run_suspended_with` で、退避 → アダプター実行 → 端末の再生成と残留入力の破棄を行う。呼び出し側は処理前に入力バッチを打ち切り、結果に応じた画面を描画してから入力の受付を再開する。Global Home の Open Folder がこの経路を使う。
- [Windows](../../src/tui/folder_selection/windows.rs) は可視のウィンドウステーションで `IFileOpenDialog` を実行する。呼び出し元を STA として初期化できない理由が COM モードの不一致であれば、専用 STA スレッド上で開き、終了を待つ。前面の可視コンソールだけを親とし、ConPTY では OS にウィンドウ管理を任せる。
- [macOS](../../src/tui/folder_selection/macos.rs) はメインスレッドと Quartz GUI セッションを確認し、`NSOpenPanel` のモーダルループを実行する。必要な場合だけ一時的に AppKit のアクティベーションポリシーを変更する。通常の TUI は `main` から同期実行されるため、スレッド間ディスパッチを必要としない。
- `Unavailable` と明示的な `Explorer` 要求は、既存 Explorer を開く指示になる。`Cancelled` は元の画面に戻る。`Failed` では固定の表示メッセージと内部原因を分離し、画面側で利用者に Explorer への切替を提示できる。端末エラーは TUI の終了・後片付けの経路に返す。

実機では、専用のテスト用状態ディレクトリとワークスペースを用意し、マーカーのないディレクトリから `atc` を起動する。`o` または Open Folder でダイアログを開き、既存フォルダの選択、ダイアログでの新規作成と選択、キャンセルをそれぞれ試す。各回の終了後に端末の前面表示、結果の再描画、直前のキーの誤配送がないことを確認する。Workspace Home と Global Home は `q` で終了する。Windows Terminal、VS Code 統合端末、macOS の Terminal.app と統合端末を対象にする。

### Contest 作成・切替・修復

- `atc new` → `commands::new` → `workspace::contest_path` でカレントディレクトリ直下の作成先を決める。`fetch_contest_data` が問題一覧とサンプルを取得し、`new.rs` がソース・サンプル・メタデータを一時ディレクトリに組み立てて配置する。
- `atc contest` / `atc c` → `commands::contest` → 配置先を解決し、`inspect_contest_target` で状態を調べる。未作成なら作成し、要修復なら確認後に修復する。健全な Contest を `watch_tui_at` で開く。
- Workspace Home の Contest オープンと Contest 画面の切替は `watch_tui.rs` の `resolve_contest_open` → `prepare_workspace_contest_entry` をたどる。現在の Workspace 設定で行き先を解決し、作成・修復が必要なら確認を経て `contest.rs` の共通処理を呼ぶ。準備済みの入力で新しいセッションを開始し、切替時は先に旧セッションを終了する。
- 修復の分岐は `contest.rs` の `plan_repair`。健全なメタデータがあるときはそれを基準にサンプルを取り直す。欠損・不正などの場合は AtCoder の問題一覧とサンプルを取得する。計画に応じて、`workspace.rs` がメタデータのみ、サンプルのみ、または両方を置換する。
- [workspace/diagnosis.rs](../../src/workspace/diagnosis.rs) の `diagnose_contest` は、解決済みの Contest パスと期待する ID を受け取る内部 API。Recovery、メタデータ、既存 `tests` の所有権、サンプルの構造を順に調べる。検査の部品は `workspace.rs` の既存処理と共有し、操作の選択や更新は呼び出し側が担当する。CLI の `atc refresh` と `atc migrate` が取得の要否を決めるために使う。

### Refresh と Recovery

- CLI の `atc refresh` → `refresh_from` がパス・ID を解決し、`diagnose_contest` で判定する。単体と一括は [commands/refresh.rs](../../src/commands/refresh.rs) の `RefreshBaseline` と `execute_cli_refresh` を共有する。更新対象のロック項目と `tests/` を通信前に検査し、経路とローカルのスナップショットを取得後と適用前に照合する。問題一覧とサンプルの取得・準備は TUI と共通。`workspace::replace_refresh_data_with_snapshot` が更新ロック下で経路と旧データを照合して置換し、CLI は置換後に `Healthy` を確認する。
- Contest 画面の Refresh → `contest_refresh_task` がバックグラウンドで `prepare_refresh` → `rebuild_active_contest_session_after_refresh` が旧セッションを終了し、適用後にディスクから読み直す。適用失敗時も再読込・再起動を試み、成功すれば失敗表示を引き継ぐ。この組み直しには直前の設定・認証を使う。
- CLI の `atc migrate` → [commands/migrate.rs](../../src/commands/migrate.rs) が対象解決・計画表示・承認・公式データ取得を行う。取得と staging の組み立ては Refresh と共有する。[workspace/migration.rs](../../src/workspace/migration.rs) が診断結果と旧データのスナップショットを使って適用を判定し、Contest 更新ロック下で退避と配置を行う。Recovery を完了し、`Healthy` を確認してからバックアップ先を表示する。
- [workspace.rs](../../src/workspace.rs) の `open_workspace_update_parent` と `reject_nested_workspace` は、単体・一括の Refresh と Migrate で経路上の Workspace マーカーを検査する。経路の再照合は単体の `ExplicitContestRoute` と一括の `BatchWorkspace` が担当する。
- 単体と一括の CLI 更新は [workspace.rs](../../src/workspace.rs) の `infer_contest_id_from_metadata` で大文字を含むディレクトリ名と現行メタデータを照合する。一括の `BatchWorkspace` は ASCII 大小文字が一致する候補をまとめ、ディレクトリの実体で経路の別表記と重複を判定する。振り分けには照合後の ID を使う。
- CLI の `refresh --all` / `migrate --all` → [commands/batch.rs](../../src/commands/batch.rs) が [workspace/batch.rs](../../src/workspace/batch.rs) でルートと対象を確定し、全 Contest の診断と更新計画を通信前に作る。[safe_file.rs](../../src/safe_file.rs) は計画用の内容ハッシュと置換・Recovery 用のバイト単位のスナップショットを同じディレクトリ走査で読み取る。承認後は 1 件ずつ経路と計画を再照合し、更新ロック下で旧データを読み取って置換する。[atcoder.rs](../../src/atcoder.rs) が一括用の取得間隔と中断を扱い、[retry_after.rs](../../src/atcoder/retry_after.rs) が 429 の再試行時刻を解釈する。
- 一括処理は探索前に中断ハンドラを登録する。[commands/batch/terminal.rs](../../src/commands/batch/terminal.rs) は出力と承認入力を別スレッドで扱い、待機中も中断フラグを確認する。置換を開始するかどうかは既存の `UpdateCancellation::record_intent` が確定する。
- ディスク上の Recovery は `workspace.rs` の置換・ロールバック処理と `contest_recovery_state` を起点に追う。`safe_file` が復旧レコードを書き、完了した作業領域を退避先に移す。メタデータやテスト入力の読込でも、確認が必要な中断状態を検出する。Stress 側の対応箇所は `stress.rs` の `ensure_no_interrupted_generation`。

### 外部ツール向けのソース取得

- `atc source` → [commands/source.rs](../../src/commands/source.rs) → `workspace::open_local_contest`。既存の振り分け規則とメタデータの検証を使い、開いたディレクトリを基準に Contest をたどる。`safe_file` がメタデータと選択されたソースをサイズ制限付きで読み取り、`source.rs` が標準出力へ JSON を返す。[tests/source_cli.rs](../../tests/source_cli.rs) は実行ファイルを通してこの経路を検証する。

### Sample Test と User Input

- `atc test` → `commands::test` → `primary_source_path` で正規ソースを名前付けして `test_problem`。TUI の Sample Test は `AttemptExecutor` が要求のソース（`RunRequest.source`）を確認したパスで `test_problem_with_cancel` に入る。共通処理で `workspace::load_test_samples` と `stress::load_saved_case_for_task` を呼び、公式サンプルの後に再実行可能な保存済み反例を回す。`runner` が実行し、`comparator` が期待出力と照合する。
- TUI の User Input は `run_selected_user_input` → `WatchApp::enqueue_selected_user_input` → 実行ワーカー → `commands/user_input_run.rs` の `run`。保存済みの入力または編集中のバッファを標準入力にして一度実行し、実行状態・出力を返す。保存・削除は `user_input.rs` が担当し、保存成功時の実行も同じワーカー経路を使う。

### Stress Test と反例保存

- `atc stress init` と TUI の Stress 初期化は `commands/stress.rs` の `initialize_stress_files_at` で `<問題>_gen.py` と `<問題>_brute.py` を用意する。
- `atc stress` と TUI の `RunKind::Stress` → `build_request` → `stress::run`。seed ごとに生成器・解答・参照解を `runner` で動かし、実行結果と出力を比較する。反例は `finish_failure` → `persist_failure_for_task` で保存し、後続の Sample Test が保存データを読み込む。

### Plain Watch と TUI Watch

- `atc watch --plain` → `commands/watch.rs`。`FileWatcher::next_batch` で変更を集め、`ContestSources` でファイル名をそのバッチのメタデータのラベルで解析し、実行できるソースなら保存したファイルのパスで `test_problem` を同期実行する。
- `atc watch` → `watch_tui_at` → `ContestSession`。監視スレッドの `send_source_changes` が `ContestSources` で通知のパスを解析して `SourceChanged` / `SourceRemoved` を送り、`tui/mod.rs` がソース変更時に `WatchApp::source_saved` で選択を保存したファイルに切り替えて Sample Test をキューに入れる。`ContestSession` がファイル監視と詳細解析を管理し、`WorkspaceRuntime` が `WorkspaceRuns` を通じて 1 つの `RunWorker` を管理する。単体起動も同じ実行経路を使う。
- `RunContext::new` は Contest ID・ディレクトリ・メタデータ・Runner 設定を結び付け、新しい `RunScope` を作る。`RunWorker` は実行対象を `RunScope` で登録し、1 つの `RunScheduler` と最大 1 件の物理 attempt を持つ。実行直前に `AttemptExecutor` が対象の task ID を解決し、メタデータ・物理ディレクトリ・Workspace の振り分け先を確認する。続いて `RunContext::resolve_source` が要求のソース名を登録世代のラベルで読み直して一致を確かめ、ファイルを確認したパスで Sample Test・User Input・Stress を実行する。別のソースへのフォールバックはない。
- `RunScope` は Contest ID と登録したメタデータの実行世代を表す。`WatchApp` は実行コンテキストと共有する `RunGeneration` から全実行種別に共通の `RunId` を取得する。同じ世代で画面を再構築しても採番が続き、User Input のリビジョンと起動ガードも task ID ごとに引き継ぐ。要求・イベント・完了・再キューは `RunTarget`（`RunScope` と task ID）と `RunId` で照合する。
- `RegisteredGenerations`（`message.rs`）は、要求を受け付ける Contest の世代を記録し、`DebugHub` が対象の世代を確かめるのに使う。`WorkspaceRuns` が `DebugHub` を通じて持ち、`RunWorker` を作り直すときも同じものを渡す。ワーカーは世代の登録と失効を伝える。契約は [INVARIANTS.md](INVARIANTS.md#5-watch--tui-consistency) の「世代の登録」。
- [src/tui/debug_hub.rs](../../src/tui/debug_hub.rs) の `DebugHub` は、今のセッション・次の予約・前回の結果・回収の警告を持ち、`poll` ごとに進む。デバッガとの境は `DebugService`（始める・ソースの内容を読む）と `DebugSession`（セッションの操作）の 2 つの trait で、テストは [stand_in.rs](../../src/tui/debug_hub/stand_in.rs) の代役を使う。デバッガのない OS では、何もしない [unavailable.rs](../../src/tui/debug_hub/unavailable.rs) になる。`WorkspaceRuns` が Workspace の実行期間に 1 つ持ち、Contest の画面には `SessionFrontend::with_debug` で、Workspace Home のループには毎周期呼ぶ背景処理として渡す。`return_home`・`retire_contest`・`rebuild_active_contest_session_after_refresh` が世代の失効の前に終わりを頼む。atc の終了では、`end_debugging` が終わりを頼み、[src/tui/debug_exit.rs](../../src/tui/debug_exit.rs) の `wait_for_the_end` が完了まで待つ（待つ間の画面と、強制終了を頼む `q` の判定もここ）。残った回収の警告は、端末を戻した後に `commands/debugger.rs` の `report_warnings` が標準エラーに出す。保存と削除は、[src/tui/debugged_source.rs](../../src/tui/debugged_source.rs) の `DebuggedSource` を通じて監視から伝わる。`DebugHub` と、通常 Watch の `start_watcher` か Cross-Contest Watch の `WorkspaceWatcher` が同じ値を持ち、監視は印を付けるだけで、ソースを読んで比べるのは `DebugHub`。契約は同じ節の「デバッグの状態とソースの照合」と「デバッグ中の離脱と終了」。
- デバッグのキーと表示は、`DebugHub` の外に置く。[src/tui/debug_keys.rs](../../src/tui/debug_keys.rs) の `DebugInput` が、`tui/mod.rs` でほかの操作が受け取らなかった `D`・Esc を `DebugHub` への要求に直し、Tab とタブのクリックで、見ているタブを変える（デバッグできない理由と、押したままのキーの判定 `HeldKeys` もここ）。[src/tui/debug_view.rs](../../src/tui/debug_view.rs) の `DebugView` は、`DebugHub` の状態を表示の言葉に直した値で、描画の直前に作り直して `WatchApp` に渡し、変わったときだけ描き直す。[src/tui/debug_tabs.rs](../../src/tui/debug_tabs.rs) は、右の欄の上に固定する行（問題名・Test と Debug のタブ・Debug の状態）と、クリックできる場所、一番下の行に出すキーの案内を組み立てる。一番下の行の残りは `view.rs` の `render_footer` が描く。見ているタブとタブごとの位置は `WatchApp` が持つ。契約は同じ節の「デバッグのキーと表示」。
- Debug のタブの詳細は `DetailDocument` が、`DebugView` が持つ入力・期待値・理由と、[src/tui/debug_output.rs](../../src/tui/debug_output.rs) の `DebugOutput` が読んだ出力の末尾から組み立てる。`tui/mod.rs` の `show_debugging` が描画の直前に 1 回、対象の Sample の選び直し（`debug_keys::select_target`）、`DebugView` の更新、出力の更新、変数の更新をこの順に行う。
- 変数の表示（VIS1）は、Debug のタブの詳細の右か、その代わりに置く。[src/tui/debug_values.rs](../../src/tui/debug_values.rs) の `DebugValues` が、ソースごとに利用者が選んだ状態・`V` の設定・仕切りの比率（画面を作り直すときは `FrontendPreferences` が運ぶ）と、今の画面（答え 1 つと状態 1 つの組）を持つ。描画の直前の `update` が `DebugHub` に見えている範囲を伝えて値を受け取り、どの組を出すかを決める。描画の直後の `drawn` が、画面に出た行と範囲を覚える（クリックの判定、次のキーの出発点に使う）。中の分担は次のとおりで、[page.rs](../../src/tui/debug_values/page.rs)・`layout.rs`・`asked.rs` は時刻とセッションを知らない。`page.rs` は利用者が選んだ状態（`State`。位置・高さ・折りたたみ）と、長さだけから作る見取り図（`Plan`。どの変数が何行目にあるか、一番上に何を残すか）。[layout.rs](../../src/tui/debug_values/layout.rs) は、見取り図と値から見える行を作り、見える所が全部届いているかを答える。[asked.rs](../../src/tui/debug_values/asked.rs) は、GDB に何を頼むかと、頼み直しが要るか。[bars.rs](../../src/tui/debug_values/bars.rs) は、配列のバー・下端の線・ボタン・全体のバー・ホイールで、つかんだ配列が消えたかの判定も持つ。[steady.rs](../../src/tui/debug_values/steady.rs) は、縦に動かしている間の列の幅。詳細との仕切りの位置と、つかむ・動かす・離す・ダブルクリックの判定は [divider.rs](../../src/tui/debug_values/divider.rs) にあり、画面を知らない。`tui/mod.rs` は、マウスの知らせを、仕切り、タブ、変数の欄、詳細の順に渡す。値が変わっても `DetailDocument` は作り直さない。対応しているかは `DebugService::has_values` が答え、今は Windows だけ。契約は同じ節の「変数の表示」。
- `RunResultStore` は Workspace の実行状態の正本。`RunWorker` が受理・置換・取消・join 後の結果を反映し、`RunResults` が実行イベントを同じ世代の状態に適用する。`ExecutionState` と `UserInputRunState` が状態遷移を担い、`WatchApp` の即時の待機表示にも同じ遷移を使う。各状態は実行したソース名を持ち、Stress の失敗が保存反例の行に書いた結果は行ごとに実行元のソース名（`CaseState.source`）を持つ。`WatchApp` は選択中のソースと異なるソースの終了済みの結果と行を投影から外す（R1。実行中のものは終了まで表示し、`ProblemState::other_source` で実行元のファイル名を表示に付ける）。ソースの削除は通常 TUI の `RunView::source_removed` または Cross-Contest Watch の `RunResults::source_removed` がストアのロック内で発行済み要求と結果を無効化する。 `RunWorkerCommand::SourceRemoved` は失効済みの待機要求を除き、対象ソースの Stress を止める。 `RunGeneration::request` は世代・task ID・ファイル名でソースの有効期間を共有し、ワーカーは結果ストアと同じ同期境界でスケジューラの受付、置換、取消を確定する。失効が先なら既存のキューと実行を保つ。画面は有効期間付きの仮の待機表示を持ち、期間の失効後はストアの有効な結果を再投影する。選択（`ProblemState.source` の `SourceState`）の更新は、保存の `source_saved`・`workspace_source` と、開くだけの `source_opened`・`select_saved_source` に分かれる。
- 画面は `RunView` で同じ世代を購読する。購読の登録と初回更新対象の決定を同じロックで行い、通知が来たら変更された task の最新状態を取得する。`WatchApp` は表示位置への対応付けと、選択・スクロール・折りたたみ・編集中の内容を管理する。Cross-Contest Watch 有効時の通常の切り替えでは、画面の購読を解除し、実行世代・キュー・結果を保持する。単一 Contest モードの手動切り替え、Workspace Home への復帰、Refresh では対象の旧世代を明示的に失効させる。Cross-Contest Watch 有効時の Workspace Home への復帰では全世代を失効させ、同じ登録を新しい `RunScope` で登録し直す（`RunContext::renewed`）。
- 状態は実行要求を受理した task にだけ作る。登録時の `RunResultRetention` が完了結果の保持を決める。Cross-Contest Watch は Workspace 全体で完了済み 64 task・推計 64 MiB を上限とし、古い完了から取り除く。単体で上限を超えた結果はまず詳細テキストを外し、収まらなければ破棄する。実行中と待機中はこの上限から除外する。User Input は task ごとに最新 8 入力まで保持する。無効時と Standalone は、各 task と各 User Input の最新結果を従来の単一 Contest のライフサイクルで保持する。どのモードでも表示へ渡す出力文字列は共有する。
- `RunRejected` は受付前の要求に対応する画面通知。`WatchApp` は一致する Sample・Stress の仮表示を外して再投影するか、User Input の仮の行を除く。User Input の仮の行は受付済みの行と別に保持する。`Stop Stress` は `RunView` を通じて受付済みの停止対象を取得し、ワーカーへ task ID と RunId を渡す。取消状態はワーカーからの結果更新で投影する。

#### Workspace 監視の内部経路

- Global Config の `watch.cross_contest` は既定値が `false`。Settings の `Watch` で編集し、Doctor で値と出所を確認できる。Workspace の最初の Contest を開く際に `WorkspaceRuns` がモードを確定し、有効なら `WorkspaceWatcher` を開始する。開始は Workspace 全体の探索と、親ディレクトリの登録（Windows・Linux では全 Contest のディレクトリ登録も含む）までを待つ。開く Contest を先に準備して表示し、残りは監視スレッドが背景で準備する。表示切り替え・Refresh では監視モードを維持する。`WorkspaceWatcher` と `RunWorker` は Workspace の実行時間（`WorkspaceRuntime`）の間保持し、終了時に join する。Workspace Home 復帰（`WorkspaceRuns::return_home` → `enter_home`）は監視を停止せず `WorkspaceWatcher::suspend` を送る。監視スレッドは受付を締め切り、サンプル検査を待っている保存を吸収し、全世代を失効・join して新しい世代を登録し、Home 中の保存を基準指紋に吸収する。Home から開くとき（`start_home_entry`）は、`prepare_home_entry` が Config（`watch.cross_contest`、`[runner]`）と両スレッドの生存を確認し、変わっていれば両方を停止し、前の監視の終了を確認してから作り直す。続く `attach_view` は対象の接続を検証してから `take_before_resume` で通常通知と未索引の保留を同じ inbox ロックの下で切り出す。切り出した通知は受付停止中に吸収し、対象世代が有効なら受付を再開して番号を返す。切り出した後の通知は次の受付に残す。`WorkspaceRuns::saves_from` がその番号を保持し、`SavedViewSwitch` はそれより後の保存だけを自動表示の候補にする。Home から開く処理が失敗した場合は `enter_home` で受付停止に戻す。無効時、Standalone、Plain Watch は単一 Contest の監視経路を使う。
- `BatchWorkspace::scan_watch` が優先する配置ルールと管理対象の所有権を照合する。`diagnose_watch_contest` は探索時のディレクトリ実体、Recovery 状態、マニフェスト、`tests` 項目を確認する。診断のハンドルを閉じ、登録前にパスを開き直して `ContestTaskSnapshot` を照合する。索引は正規ソースのパスを task ID・ソース名（正規ソースを明示した `SourceName`）・登録世代に対応付ける。正規ソース以外の名前の索引は M3。
- サンプルファイルは初回の使用時に `verify_watch_samples` で Contest 単位に検査する。表示を接続する `WatchIndex::open` では、生きている合格がなければ監視スレッドで同期検証する。保存では `SampleVerifier` を最初の検査時に起動し、別スレッドで検証する。検査した `tests` の実体を判定の適用・接続・正式受付の各境界で確認する。表示準備の `check_contest_samples` は同じサンプル走査を使う。`load_watch_input_checked` は同じ準備で確認した問題一覧が再読込した一覧と一致すれば、サンプル件数を一覧から取る。保存済み Stress 反例は `load_watch_data` から `stress::load_saved_cases_for_view` で読み、準備の 1 段階ごとに `ContestTaskSnapshot::capture_problems` で全問題を束縛する。表示準備と CLI・Watch の Sample Test、Stress 開始時の検査は、問題を読む前に `load_bound_saved_case_in` で束縛を再検証し、照合済みの `.atc` ハンドルから Stress 領域を開く。問題別共有ロックの新規作成時は、既存の Contest 更新ロックの下でもう一度照合し、世代の読込後に束縛を再検証する。
- `WorkspaceFileWatcher` は単一の notify Watcher に Workspace の配置先と Contest 直下を登録する。Windows・Linux は非再帰、macOS では親アンカーを再帰、Contest を論理上は非再帰で登録する。`WorkspaceInbox` は正規ソースへの属性通知を保存候補から外す。書込時刻の変更と種別が曖昧な更新通知は保存候補に含める。macOS では、複数種類の通知が届いても、指紋と書込時刻が同じで状態変更時刻（ctime）だけが変わったソースを除外する。管理パスの変更や Rescan を受信すると、`WorkspaceInbox` は記録と同じロックの下でサンプル無効化の版を進める。150 ms の固定窓で対象パスを最後の通知順に集約し、4,096 パスまで保持する。`.atc` 内には監視ハンドルを置かず、マニフェストの属性を 1 秒ごとに、全体を 15 秒ごとに再照合する。Windows では、監視スレッドの終了時に `WorkspaceFileWatcher::close` が全登録を外し、`confirm_released`（notify のサーバースレッドへの応答付き要求）で解除の処理が終わったことを確認する。`CancelIo` が成功していれば、この時点でハンドルも閉じている（失敗した場合は [INVARIANTS](INVARIANTS.md#5-watch--tui-consistency) の「`CancelIo` が失敗した場合」の例外）。解放補助スレッドはバックエンドを落とし、notify が通知ハンドラを手放すのを待つ。監視側が補助スレッドを待つ時間は最大 5 秒。稼働中の登録の解除は解放を待たない。全体照合で既存世代のマニフェストが一致した場合は、そのファイルハンドルから取得した属性を次のポーリングの基準に使う。
- `WatchIndex::run_turn` は停止を確認し、コマンドを最大 1 件、サンプル検査の判定の適用と待っている保存の受付（`advance_admissions`）、保留中の通知がある未索引の Contest の索引（`index_notified`）、確定した通常通知バッチ、期限に達した配置・マニフェスト照合、背景での初期化の処理単位（`advance_initialization`）、ソース指紋の処理単位、もう一度 `advance_admissions` を順に処理する。検証スレッドは判定を返すと `Command::Wake` を最大 1 件送って待ち受けを起こす。指紋照合はパス順の索引をたどり、`SourcePass` が最後に処理したパス、開始時の最終パスと登録世代の上限を保持する。照合中の追加要求は次の全体照合 1 回にまとめる。1 単位は最大 24 候補で、候補の処理後に経過時間が 2 ms に達していれば監視ループに戻る。未確定の通知がある同じパス・世代は通知側で処理する。照合にはその時点で読んだ指紋を使い、世代と所有権を確認して受付に進む。
- macOS の [登録処理](../../src/commands/workspace_watch/macos.rs) は、notify 9 の `update_paths` に登録差分を渡す。親アンカーは同じボリューム上の子ディレクトリを物理的にカバーする。Contest の論理登録には独立した `user_data`（epoch）とイベント ID の cutoff がある。保存は登録済みの epoch およびソースの関心と照合する。親アンカーだけの段階では通常保存を受け付けない。Open は対象の指紋を読み、その epoch の登録済み集合への反映を確認してから表示に接続する。残りの背景対象は指紋取得の完了後に一括登録する。
- macOS の失敗はパス・実体・epoch ごとに記録し、失敗した更新の完了から少なくとも1秒後に1件ずつ再試行する。再試行で Workspace 全体を再探索する必要はない。失効した登録の失敗記録は破棄する。先頭の追加だけが失敗し、確定済み集合が保たれる場合はストリームを再構築しない。稼働集合を確定できないエラーではバックエンドを作り直し、健全な部分集合の再登録を確認する。更新後の回収は通常通知の固定窓を経て行う。Windows・Linux は notify 8 の個別登録を使う。
- 配置・マニフェストの照合（`reconcile`）は同期処理し、Workspace 全体の探索・所有・経路・衝突を確認する。新しい経路は索引せず `pending` に入れる。Windows・Linux はそのディレクトリを登録し、`WatchInterests::pending` のディレクトリ実体とともに通知を保留する（`WorkspaceInbox::early`）。関心の更新と索引時に実体を照合し、一致する保留だけを通常通知の列へ移す。`WorkspaceWatcher::start` はこの照合（`initialize`）までを待つ。Contest の索引（`index_pending` → `add_contest`。診断、`RunContext`、世代の登録、`WorkspaceFileWatcher::index_sources` による関心の設定と保留中の通知の受付への移動）と基準指紋（`take_baseline`、1 ソースずつ）は、`advance_initialization` が各ターン最大24単位、処理後の時間確認で約2 msずつ進める。通知待ちの優先索引は受信の順序を使い、各ターン最大4 Contest、同じ時間予算で進める。同じ固定窓の保留が残る場合や、その保留より後の通知がバッチにある場合は、保留の索引または破棄まで取り出しを待つ。世代の失効時に `unstamped` からも該当ソースを除く。Open（`attach` → `prepare_and_open`）は対象の Contest を先に索引し、残りの基準指紋を `take_baselines_of` で読んでから接続する。基準指紋を待つソース（`baseline_pending`）は定期照合の対象にしない。初回の初期化中は `WatchStatus::initialization` に準備済み・全体の Contest 数を公開し、`SavedViewSwitch` が状態行に `Initializing watches: n/N` を表示する。macOS では、進捗に数える条件に現在の epoch の論理登録の確認を加える。配置照合で残るすべての指紋を同期取得する経路はなく、背景と照合は共通の分割処理を使う。開く Contest の残りの指紋取得と接続検証、配置・マニフェストの全体照合、同期の OS 登録はターンの時間予算の外にある。初回の試行が終われば進捗表示が終了し、失敗は警告として残る。
- `source_event` は保存通知を登録世代・所有と照合して指紋を消費する。サンプル検査や先行の保存を待つ場合は受付番号を予約し、`admissions` に並べる。`advance_admissions` は現在の無効化の版と検証トークンが一致する判定を適用し、予約順に `try_admit` へ進める。正式受付では、待機中に所有・マニフェスト・Recovery が変わっていないか、検査した `tests` の実体が現在と一致するかをロックの外で照合する。inbox ロックの下で版が一致し、未処理の無効化がなければ、`admit` がソース選択の更新、`RunId` の採番、`Run` の送信、受付記録を確定する。物理実行の直前には実行ワーカーも所有と要求のソースを再検証する。削除を検出したパスは、同じ世代の未受付の保存を除き、サンプル検査や保存用の受付枠を経ずに失効させる。
- `admissions` は最大1,024件かつ推計4 MiBの予約を保持する。検証依頼は取消済みの項目を除去できる最大8件の待ち列で、判定の返信も最大8件。依頼列に空きがなければトークンを発行せず、FIFO の先頭から必要な検査を補充する。通常経路の受付を一度に確定するのは最大24単位ずつ。正式受付では共通の RunWorker チャネルの自動保存用枠を待たずに確保する（最大128件）。枠がなければ予約を保持する。上限を超える通知は指紋の最終状態を照合で回収し、Home に入る時点で観測済みの指紋は吸収する。自動表示への公開は、処理予算による分割をまたいでも最新の受付候補まで進める。
- 監視、サンプル検証ワーカー、notify の通知ハンドラと解放補助スレッドはプロセス内で監視枠の所有権を共有する。停止に失敗した場合も所有権が残る間は `WorkspaceRuns` を越えて再構築を拒む。終了エラーは検証停止・登録解放を含めて報告する。破棄が確認できた後は次の Open が監視を再構築できる。
- 検証ワーカーが切断したときは `resolve_ended_verifier` が送信済みの判定を適用し、未確定トークンを検査不能として処理する。失敗した検査の予約を取り除き、残る保存が検査を必要としたときに起動し直す。受付順と対象は物理 attempt から独立した `SaveReceipt` に記録する。`SaveReceipts::accepted_sequence` は予約した番号を返し、手動切り替えと Home からの再開の締め切りに使う。保存先のソース名を使い、C++ の Debug は当該 Contest の購読中の値を使う。非表示の Debug は無効。
- `SavedViewSwitch` は固定窓ごとに公開される最新の通常通知を読む。準備は 1 件ずつバックグラウンドで行い、端末入力バッチを処理し終えた安全な時点で受付順・所有権・ソース・世代を再検証する。同じ世代なら task ID とソース名で表示を選び、別世代なら読み取り専用で準備した `ContestSession` に移る。すでに受理した実行の状態は `RunResultStore` から復元する。Debug の現在値は次回実行用として表示し、保存時に確定した実行の Debug と区別する。
- User Input の編集を開いている間、提出・切替・Refresh・ソース操作などのモーダル、コマンドパレットと詳細スクロールのドラッグ中は、自動切り替えを保留する。手動切り替えが確定した時点までの受付を表示候補から除外する。保留や候補失効の間も実行と提出追跡を続ける。
- Refresh は対象を一時停止し、旧世代の取消・join を終えてから適用する。再開時に新しい世代を登録する。外部操作による所有経路・メタデータの失効も同じ選択的な取消経路を使う。部分的な登録エラーはほかの登録を保ちながら状態行に表示する。

### インタラクティブデバッガ（暫定）

- `atc debugger start` → `commands/debugger.rs` が Contest・問題・ソース・Sample を解決 → `debugger::start` はすぐに `SessionHandle` を返し、セッションのスレッドが環境とエディタを確認し、入力を固定し、デバッグ用バイナリを状態ディレクトリに作り、要求を公開する。以後は同じスレッドが所有者として、ファイルを約 20 ms ごとに見て `session.rs` に渡し、返された処理を実行する。`SessionHandle` が UI に依存しない境界で、Command は `start`・`EndHandle::end`/`force`（準備中は取消）、Query は `snapshot()`・`request()`・`output()`、Event は `next_event()` と通知用のスレッドから呼ぶ `wake`。準備の進み・失敗・取消も Event で伝える（[DBG2_DESIGN.md](debugger/DBG2_DESIGN.md) 5・17 章）。
- 拡張機能が要求を受け付けて `startDebugging` を呼ぶ → VS Code が `atc debugger adapter-host` をアダプタとして起動する → ホストが `lldb-dap` を起動する（DAP は読まない）→ `lldb-dap` の中の起動フック（`adapter/lldb_launch.py`）が所有者から実行世代の許可と出力の FIFO を受け取り、プログラムを起動する。Restart ではフックだけがもう一度動く。Windows では、ホストが所有者の記録した GDB（`gdb.json`。確かめたファイルの同一性を含み、違えば起動しない）を `gdb -nh -q -x <フック> -i=dap` で所有者の Job の中に起動し、Restart のたびにアダプタごと作り直す。フック（`adapter/gdb_launch.py`）はプログラムができた時点で記録し、`main` で所有者の `go` を待つ。フックは最後に `gdb_values.py` を、`values_core.py` を渡して、別の名前空間で始める。止まるたびに GDB の中で変数を読み、VS Code を通さずに、所有者が実行ごとに作った 2 本のパイプ（`values_pipe.rs`）で atc に送る。画面（`DebugHub` を通した `src/tui/debug_values.rs`）は `SessionHandle::show_values` で見えている範囲を伝え、`SessionHandle::values` で読む（VIS1。契約は [DBG1_WINDOWS_SPEC.md](debugger/DBG1_WINDOWS_SPEC.md) 21 章）。拡張機能は GDB に `main.exe`・文字列の `args`（入力と出力のパイプ）・Contest の cwd を渡し、ホストをシステムのディレクトリで起動する（2026-12-17 から `atc debugger start` で開始する。テストは `start_with` を直接使う。実際の VS Code での確認は `tools/debugger-check/vscode.py`）。
- 終了はエディタ経由の依頼と、所有者のロックの解放（エディタに依存しない）の 2 段階。ホストとグループガード（`atc debugger group-guard`。互いを見張る 2 プロセス）がプロセスを終わらせ、ホストの結果を所有者が確かめてからセッションのディレクトリを消す。終了理由（`EndReason`）、終わり方の分類（`EndKind`）、回収の結果（`Reclaim`）は別の値として返す。
- 開始時は `owner.rs` の `begin` が状態ディレクトリを掃除し、以前のセッションを `classify` で分類する。実行が止まったと確認できないものがあれば始めない。分類するのはデバッグを始めるとき（Watch の `D` と `atc debugger start`）だけで、通常のテストの実行からは参照しない。

### AtCoder への提出と結果追跡

- CLI の `atc submit` は `resolve_submit_plan` で問題・ソース・ランタイムを決める。TUI は選択中のソースから計画を作り、`SubmissionHub::start` で提出時点のソースを `prepare_submit` で読み取って、提出専用ワーカーを起動する。両経路は `execute_prepared_with_client` に合流する。
- `atcoder/submit.rs` が提出ページからフォームと言語を解決し、POST 直前のフックで `atcoder/submission_tracking.rs` が提出一覧の基準の取得を試みる。POST の受理後、基準を取得できており追跡を続ける場合は、新しい提出 ID を探索し、特定できた ID の状態をポーリングする。基準を取得できなかった場合は、受理済みとして扱い、ID 探索とポーリングを省略する。受理と追跡の結果は CLI の出力または TUI の履歴に反映する。分岐は `execute_prepared_with_tracking_diagnostics` を読む。

### 設定・認証の読み込みと保存

- 実行用のグローバル設定は `Config::load` → `paths::config_file` → 既定値と TOML の解決・検証。`atc config init` は `initialize_config_at` で初期ファイルを作る。Home の Global Settings は `SettingsPage::load` → `SettingsStore::load`、編集は `SettingsDocument`、書き込みは `SettingsStore::save`。Workspace Config の参照・編集入口は `workspace.rs` と Workspace Home の `open_workspace_config`。
- `atc login` は `authentication_status` で保存済み Cookie を確認する。Home の Authentication は `AuthenticationModalController` から `AuthSnapshot` を読み、貼り付け保存・リセットは `write_explicit_credential` / `reset_explicit_credential`、通信による確認は `atcoder::verify_authentication` を呼ぶ。
- HTTP では `AtCoderClient::new` が保存済み認証を読み、TUI の Contest はオープン時に作った `SessionAuth` を共有する。サーバーからの Cookie 更新は `SessionCookieProvider` を経て `SessionAuth::persist_pending` が保存を試みる。Workspace で新しい Contest を開くと設定・認証を読み直す。

## 4. データの配置

`<workspace>` は Workspace のルート、`<contest>` は解決後の Contest ディレクトリです。
Workspace の `paths` に Contest ID と一致する規則があれば、指定された相対パスの下に Contest ID を付けます。一致する規則がなければ `<workspace>/<contest-id>` です。
`resolve_contest_target` を使うコマンドは、`--contest` なしではカレントディレクトリを対象とします。

| データ | 配置 | 実装の確認先 |
| --- | --- | --- |
| Workspace 設定 | `<workspace>/.atc-workspace.toml` | `workspace::initialize_workspace`、`resolve_contest_path`、`resolve_active_workspace_contest_path` |
| Contest メタデータ | `<contest>/.atc/contest.toml` | `workspace::save_metadata` / `load_metadata` |
| 公式サンプル | `<contest>/tests/<問題>/sample-<番号>.in` と `sample-<番号>.out`。番号は 1 から | `workspace::save_samples` / `load_test_samples` |
| Stress 反例 | `<contest>/.atc/stress/<問題>/` に `failed.in`、`expected.out`、`actual.out`、`meta.toml` と、内容がある場合は `stderr.txt` | `stress::persist_failure_for_task` / `load_saved_case_for_task` |
| User Input | `<contest>/.atc/user-inputs/<問題>/<ID>.in` と問題ごとの `meta.toml` | `user_input.rs` |
| Contest 更新の復旧データ | `<contest>/.atc-refresh-*` / `.atc-repair-*` / `.atc-migrate-*` が作業領域。処理結果に応じて `.atc-recovery-*` / `.atc-aborted-*` に退避し、`previous-tests` や `previous-contest.toml` が残る場合がある | `workspace::contest_recovery_state` / `safe_file::complete_recovery` |
| Stress 保存の復旧データ | `<contest>/.atc/stress/` 内の `.stress-staging-*`、`.stress-recovery-*`、`.stress-aborted-*`。新旧の反例を作業領域の `new` / `previous` に置く | `stress::persist_failure_inner` / `complete_stress_recovery` |
| グローバル設定 | Windows は `%APPDATA%\atc\config.toml`。macOS / Linux は `XDG_CONFIG_HOME` 配下の `atc/config.toml`（既定 `~/.config/atc/config.toml`） | `paths::config_file` |
| Cookie | Windows は `%APPDATA%\atc\state\cookie`。macOS / Linux は `XDG_STATE_HOME` 配下の `atc/cookie`（既定 `~/.local/state/atc/cookie`） | `paths::cookie_location` |
| デバッグセッション | macOS は `XDG_STATE_HOME` 配下の `atc/debugger/`（既定 `~/.local/state/atc/debugger/`）。Windows は `%LOCALAPPDATA%\atc\debugger\`（拡張機能が起動すると `atc debugger state` が作る。`atc debugger start` も同じ規則で作る）。回収を確認したセッションのディレクトリは消える。内訳は [DBG1_SPEC.md](debugger/DBG1_SPEC.md) 5 章 | `paths::debugger_state_location`、`debugger/store.rs` |

Contest 更新と Stress 保存の作業領域では、`safe_file` が `recovery-intent.toml` と `recovery-complete.toml` を扱います。
グローバルな保存先を追うときは `paths.rs` と、依存ライブラリ `etcetera` の固定バージョンを確認してください。[Cargo.lock](../../Cargo.lock)
`choose_base_strategy` は Windows で `APPDATA` が未設定または空なら Roaming AppData の既知フォルダーを使い、取得できなければホームの `AppData/Roaming` を使います。
macOS / Linux の XDG ベースは、環境変数が絶対パスの場合に採用されます。

## 5. タスク別のコード探索ガイド

| 変更したい機能 | 最初に読む実装 | 関連テスト |
| --- | --- | --- |
| Workspace 初期化 | [commands/init.rs](../../src/commands/init.rs) の `init`、[commands/watch_tui.rs](../../src/commands/watch_tui.rs) の `run_application_locations_with` | [init_cli.rs](../../tests/init_cli.rs)、`watch_tui.rs` の `production_wide_init_here_same_batch_opens_workspace_and_discards_later_key` |
| Contest 作成・切替・修復 | [commands/new.rs](../../src/commands/new.rs)、[commands/contest.rs](../../src/commands/contest.rs) の `inspect_contest_target` / `plan_repair`、[commands/watch_tui.rs](../../src/commands/watch_tui.rs) の `prepare_workspace_contest_entry` | [commands/tests.rs](../../src/commands/tests.rs) の `new_flow_runs_entirely_from_fixtures`、`contest.rs` の `repair_with_healthy_metadata_restores_only_tests`、[contest_owner_cli.rs](../../tests/contest_owner_cli.rs) |
| Refresh・Recovery | [commands/refresh.rs](../../src/commands/refresh.rs) の `prepare_refresh` / `apply_refresh` → [workspace.rs](../../src/workspace.rs) の `replace_refresh_data_with_snapshot` | [refresh_cli.rs](../../tests/refresh_cli.rs)、[commands/tests.rs](../../src/commands/tests.rs) の `prepared_refresh_rejects_destination_metadata_changes_before_apply`、`workspace.rs` の `incomplete_contest_staging_is_not_a_completed_recovery_area`、[commands/watch_tui.rs](../../src/commands/watch_tui.rs) の `refresh_apply_failure_recovers_a_fresh_session_and_reopens_failed_modal` |
| Contest 移行 | [commands/migrate.rs](../../src/commands/migrate.rs) → [workspace/migration.rs](../../src/workspace/migration.rs) | [migrate_cli.rs](../../tests/migrate_cli.rs)、`workspace/migration.rs` のバックアップと配置の失敗注入テスト |
| Test・判定 | [commands/test.rs](../../src/commands/test.rs) の `test_problem` / `run_test_cases` → [runner.rs](../../src/runner.rs)、[comparator.rs](../../src/comparator.rs) | [verdict_exit_cli.rs](../../tests/verdict_exit_cli.rs) の `missing_one_official_sample_fails_before_running_solution` / `valid_saved_stress_case_runs_after_official_sample` |
| User Input | [tui/mod.rs](../../src/tui/mod.rs) の `run_selected_user_input`、[tui/app/user_input_run.rs](../../src/tui/app/user_input_run.rs)、[commands/user_input_run.rs](../../src/commands/user_input_run.rs)、[user_input.rs](../../src/user_input.rs) | [tui/tests/user_input_runs.rs](../../src/tui/tests/user_input_runs.rs) の `dirty_run_skips_sync_owns_buffer_and_never_saves`、[tui/tests/user_input_delete.rs](../../src/tui/tests/user_input_delete.rs) |
| Stress 反例 | [commands/stress.rs](../../src/commands/stress.rs) の `build_request` → [stress.rs](../../src/stress.rs) の `run` / `persist_failure_for_task` | `stress.rs` の `interrupted_replacement_blocks_a_new_stress_save_without_touching_recovery`、[verdict_exit_cli.rs](../../tests/verdict_exit_cli.rs) の `stress_counterexample_exits_nonzero_after_reporting_and_saving` |
| Watch・実行順 | [commands/watch.rs](../../src/commands/watch.rs) の `process_changed_paths`、[commands/watch_tui.rs](../../src/commands/watch_tui.rs) の `start_watcher`、[commands/watch_worker.rs](../../src/commands/watch_worker.rs) と [commands/run_scheduler.rs](../../src/commands/run_scheduler.rs) | `watch.rs` の `watch_rechecks_contest_recovery_after_startup`、`watch_worker.rs` の `different_problem_cancel_requeues_after_join_and_reruns_same_id` |
| Submit・結果追跡 | [commands/submit.rs](../../src/commands/submit.rs) の `execute_prepared_with_client` → [atcoder/submit.rs](../../src/atcoder/submit.rs) と [atcoder/submission_tracking.rs](../../src/atcoder/submission_tracking.rs) | [submit_cli.rs](../../tests/submit_cli.rs)、`commands/submit.rs` の `baseline_failure_disables_tracking_but_still_submits_once`、`submission_tracking.rs` の `polling_emits_only_changes_and_stops_at_final_verdict` |
| Auth | [auth.rs](../../src/auth.rs) の `AuthSnapshot` / `SessionAuth` / `AuthStore`、[atcoder.rs](../../src/atcoder.rs) の `SessionCookieProvider`、[tui/authentication_modal.rs](../../src/tui/authentication_modal.rs) | `auth.rs` の `cross_process_change_wins_disk_cas_while_runtime_follows_server`、`authentication_modal.rs` の `write_verify_and_reset_follow_the_shared_controller_flow` |
| Settings | [config.rs](../../src/config.rs) の `Config::load`、[tui/settings_screen.rs](../../src/tui/settings_screen.rs) の `SettingsPage` → [settings.rs](../../src/settings.rs) と [settings_store.rs](../../src/settings_store.rs) | `settings_store.rs` の `exact_external_modification_is_a_conflict`、[macOS の保存テスト](../../src/settings_store/tests/macos_tests.rs)、[config_init_cli.rs](../../tests/config_init_cli.rs) |
| インタラクティブデバッガ（暫定） | [commands/debugger.rs](../../src/commands/debugger.rs) の `start` → [debugger/owner.rs](../../src/debugger/owner.rs)（Windows の部分は [debugger/owner_windows.rs](../../src/debugger/owner_windows.rs)）→ [debugger/session.rs](../../src/debugger/session.rs)。ファイルの書式は [debugger/bridge.rs](../../src/debugger/bridge.rs) | [debugger/owner_tests.rs](../../src/debugger/owner_tests.rs)、[debugger/owner_windows_tests.rs](../../src/debugger/owner_windows_tests.rs)、[debugger/owner_windows_gdb_tests.rs](../../src/debugger/owner_windows_gdb_tests.rs) と [debugger/owner_windows_gdb_values_tests.rs](../../src/debugger/owner_windows_gdb_values_tests.rs)（実際の GDB。無視されたテスト）、[debugger/adapter/values_core_tests.py](../../src/debugger/adapter/values_core_tests.py)（変数の型の読み方。GDB なし。`python -B` で動かす）、[tools/debugger-check/](../../tools/debugger-check/README.md) |
| TUI 状態・描画 | [tui/mod.rs](../../src/tui/mod.rs) のイベント処理、[tui/app.rs](../../src/tui/app.rs) の `WatchApp`、[tui/view.rs](../../src/tui/view.rs)。デバッグのキーは [tui/debug_keys.rs](../../src/tui/debug_keys.rs)、表示は [tui/debug_view.rs](../../src/tui/debug_view.rs) と [tui/debug_tabs.rs](../../src/tui/debug_tabs.rs)、出力は [tui/debug_output.rs](../../src/tui/debug_output.rs)、変数は [tui/debug_values.rs](../../src/tui/debug_values.rs)（テストは [tui/tests/debugging.rs](../../src/tui/tests/debugging.rs)）。Home の操作は [tui/global_home.rs](../../src/tui/global_home.rs) と [tui/home.rs](../../src/tui/home.rs)、提出の状態は [tui/submission.rs](../../src/tui/submission.rs) | `tui/app.rs` の `stale_run_messages_are_ignored`、`tui/mod.rs` の `old_session_messages_cannot_modify_a_new_session_app`、`tui/submission.rs` の `problem_and_contest_view_changes_keep_records_and_tracking_alive` |

## 6. 文書の保守方針

- モジュールの責務や主要なデータフローが変わったときに更新する。構造を変えないバグ修正では更新は不要。
- 記述と実装が食い違う場合は、対象の本番コードと関連する回帰テストを確認する。
- 安全性の保証・拒否条件・非保証範囲は [INVARIANTS.md](INVARIANTS.md) を参照する。
- 変更時は、探索ガイドと索引から関係する資料を選ぶ。内部資料を一律に全文読む必要はない。
