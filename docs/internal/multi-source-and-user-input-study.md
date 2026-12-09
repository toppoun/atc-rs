# 複数ソース対応と User Input 改善の調査

開発者向け。2026-12-09 に `bc0780f`（`0.1.0-rc.15`）のコードを対象に行った調査・設計検討の記録です。製品コードは変更していません。現行の動作契約は [INVARIANTS.md](INVARIANTS.md)、構造は [ARCHITECTURE.md](ARCHITECTURE.md) を優先してください。

**状態（2026-12-09 追記）** — 12 章の M1（命名の解析と連番の計算）は実装済みで、確定した仕様は [M1 の記録](multi-source-m1-source-name.md)が優先します。6.1・6.2 節のうち、連番の上限（9999 ではなく 32 桁）、「ピリオドで始まらない」規則（採らない）、衝突回避の範囲（大小文字を無視した全エントリ名と別の問題の正規ソース名の予約）、関数名（`next_source_stem` ではなく `next_source_name`）、Stress Helper の扱い（正規ソースとの完全一致の次に、既知のラベルの `<label>_gen.py`・`<label>_brute.py` を除外する順位を確定。6.1 節の表は順位を定めておらず、ラベル `A` と `A.2` では `A.2_gen.py` を `A` の名前付きソースと読める）は M1 の記録と異なります。違いの一覧は M1 の記録の 9 章にあります。M2（実行要求・Executor・状態・通常 Watch と Plain Watch）は実装済みで、確定した仕様は [M2 の記録](multi-source-m2-execution-and-watch.md)が優先します。M2 では結果の表示に R2 ではなく R1 を採用し、ヘッダーのファイル名の省略は行っていません。M3 以降は未実装で、この文書の該当部分は提案のままです。

表記は次のとおりです。

- **[事実]** 対象コミットのコードで確認した内容。`path:line` はこのコミットの行番号（`src/` を省略）。
- **[提案]** 設計上の提案。未実装・未検証。
- **[推測]** 実測や OS 上の確認をしていない見込み。

複数ソース対応（1〜10 章、12 章の M 系）と User Input の改善（11 章、12 章の U 系）は、独立して実装・レビューできるように分けています。13 章に実装前に決める事項をまとめます。

## 0. 要約

**[事実]**

- ソースのパスは `workspace::source_file_path(destination, index, language)` が `<index>.<ext>` として組み立てる（`workspace.rs:2262`）。実行要求 `RunRequest` はパスを持たず言語だけを持ち（`tui/message.rs:161`）、物理実行の直前に問題ラベルと言語から正規名を組み立て直す（`commands/attempt_executor.rs:272`、`commands/test.rs:336`、`commands/user_input_run.rs:33`、`commands/stress.rs:245`）。
- Watch のソース判定は「各問題に C++ と Python の固定 2 パス」を作り、完全一致で照合する（`commands/watch_source.rs:13-37`）。Plain Watch、単一 Contest の TUI Watch、Cross-Contest Watch の索引がこれを共有する。
- Cross-Contest Watch の受信箱は、通知のパスを既知のパス集合と完全一致で照合し、索引済み Contest の未知のファイル名を捨てる（`watcher.rs:143-157`）。外部エディタで作った `D.2.cpp` の通知は、現状では受信の段階で失われる。
- User Input の開始ゲート `UserInputRunStartGate` は、問題ごとの現在のソースを「言語」で識別する（`tui/message.rs:249-293`）。同じ言語の別ソースの削除を、現在のソースの削除と区別できない。
- ヘッダーは既に選択中ソースのファイル名と言語を表示している（`tui/view.rs:1111-1148`）。提出画面も候補のファイル名を表示している（`tui/view.rs:1885-1895`）。
- TUI の提出は Enter の時点でソースを 1 回だけ読み、ワーカーには読み取った内容だけを渡す（`tui/submission.rs:636-638`）。
- User Input は 1 件ごとに独立した実行要求で、C++ は実行ごとにコンパイルする（`commands/user_input_run.rs:68-98`）。ソースの保存では User Input の結果を消すだけで、再実行しない（`tui/app.rs:2420-2426`）。スケジューラは問題（`RunTarget`）ごとに最新の要求だけを残すので、保存時の User Input を別の要求として並べると Sample Test と打ち消し合う（`commands/run_scheduler.rs:104-143`）。

**[提案]** 推奨する最小設計

1. 命名規則の解析と連番の計算を、1 つの純粋関数のモジュールにまとめ、全経路で共有する。
2. `RunRequest` に実行するソースのファイル名を持たせる。Executor はその名前を現在のメタデータで検証してから実行する。`RunTarget`（問題単位）、結果ストア、スケジューラの単位は変えない。
3. ソースの識別を「言語」から「ファイル名」に置き換える（開始ゲート、`SavedSource`、Refresh の復元、Open Source と Submit の現在値）。
4. Cross-Contest Watch は、Contest ディレクトリごとの命名規則の照合器を受信箱に渡し、規則に合う新しいファイルを索引に動的に追加する。既存の名前付きソースは、Contest の索引時に 1 回のディレクトリ走査で見つけて基準指紋を取る。
5. 提出対象は、問題ごとの「現在のソース」（保存か Open Source で最後に選んだもの）とし、提出画面にファイル名を明示する。保存も選択もない場合は、現行の候補選択に戻す。
6. User Input は、保存時の Sample Test と同じ物理 attempt の中で、同じ実行ファイルを使って保存済みの入力を続けて実行する。

## 1. 現行アーキテクチャとソース特定から実行までの流れ

### 1.1 ソース名の規則 [事実]

| 項目 | 実装 | 内容 |
| --- | --- | --- |
| 正規ソースのパス | `workspace.rs:2262` `source_file_path` | `validate_path_component(name)` の後、`<name>.<ext>` を連結する。`name` には問題ラベルを渡す |
| 拡張子 | `language.rs:60` `Language::extension` | `cpp` / `py`。言語は `Language::ALL = [Cpp, Python]`（`language.rs:58`） |
| 名前の安全性 | `workspace.rs:2289` `validate_path_component`、`workspace.rs:2322` `validate_workspace_path_component` | 空、`.` / `..`、区切り文字、制御文字、Windows の禁止文字、末尾の空白・ピリオド、予約デバイス名を拒否する。途中のピリオドは拒否しない |
| 問題ラベル | `atcoder.rs:992`、`workspace.rs:2458` `validate_contest_index_components` | AtCoder の問題一覧のリンク文字列をそのまま使い、上の要素検査と ASCII 大小文字の重複拒否を行う。`A1`、`Ex`、数字だけのラベルも同じ規則で受理される。ラベル自体にピリオドがあっても拒否しない |
| ソース作成 | `workspace.rs:2244` `create_source_file` | `OpenOptions::create_new` で作成し、続けてテンプレートを書き込む。`name` に `D.2` を渡すと `D.2.cpp` を作れる（`atc create D.2` も同じ経路） |
| テンプレート | `commands/create.rs:55` `create_source_from_templates`、`template.rs` | 作成のたびにテンプレートを読み直す。Open Source の作成もこの経路（`tui/mod.rs:1269-1281` `DefaultSourceCreator`） |
| Stress Helper | `commands/stress.rs:246-247` | `<index>_gen.py`、`<index>_brute.py`。区切りはアンダースコア |
| 作業用の一時ファイル | `commands/stress.rs:20`、`workspace.rs:1157` | `.atc-stress-init-*`、`.atc-refresh-*` などピリオドで始まる |

### 1.2 経路別のソース特定 [事実]

| 経路 | ソースの特定 | 実行 |
| --- | --- | --- |
| `atc test` | `commands/test.rs:205` `test` が `-l` または `[defaults].language` で言語を決める | `test_problem_with_debug_header_and_cancel`（`test.rs:325`）が `<index>.<ext>` を組み立て、`is_file()`（リンクを追う）で確認して実行 |
| `atc watch --plain` | `commands/watch.rs:76` `process_changed_paths_with` が `build_watched_sources` と完全一致で照合 | 同期で `test_problem`。言語は照合したエントリから |
| TUI Watch（単一 Contest・Standalone・Cross-Contest 無効時） | `commands/watch_tui.rs:337` `start_watcher` → `send_source_changes`（`:395`）が完全一致で照合し、`is_file()` で `SourceChanged` / `SourceRemoved` に分ける | `tui/mod.rs:3141` `handle_messages_with_destination` → `WatchApp::source_changed`（`tui/app.rs:2250`）→ `queue_problem_run`（`tui/mod.rs:3041`）→ `queue_run`（`tui/app.rs:2511`）が `source.language` だけを要求に入れる |
| Cross-Contest Watch | `watcher.rs:120` `WorkspaceInbox::record` が既知パスと完全一致、`workspace_watch.rs:2461` `add_contest` が `build_watched_sources` で索引を作る | `workspace_watch.rs:1504` `source_event` → `admit`（`:1741`）が `RunRequest { language }` と `Message::WorkspaceSource { source: Some((path, language)) }` を送る |
| 手動テスト `r` | 選択中の問題の `ProblemState.source`（`tui/app.rs:549`）。なければ `Run Tests` は `no source file` で使えない（`tui/mod.rs:178-185`） | `queue_run` |
| Debug mode | `WatchApp.debug` と言語。C++ だけ（`tui/app.rs:2519`）。非表示の Contest は購読中の値（`workspace_watch.rs:1773`） | 要求の `debug` |
| Stress Test | `queue_stress`（`tui/app.rs:2550`）が `source.language` | Executor → `commands/stress.rs:233` `build_request` が `<index>.<ext>` を組み立てる |
| User Input の個別実行 | `enqueue_user_input_snapshot`（`tui/app/user_input_run.rs:223`）が `source.language` | Executor → `commands/user_input_run.rs:20` `run` が `<index>.<ext>` を組み立てる |
| 物理実行の直前 | `attempt_executor.rs:242` `AttemptExecutor::spawn` | 世代・task・メタデータを再検証。Cross-Contest 有効時だけ `source_file_path(index, language)` の指紋を取り、リンクでない通常ファイルを確認（`:271-284`） |
| Contest 切り替え | 新しいセッションで `WatchApp` を作り直す。ソースは未選択から始まる | Cross-Contest 有効時の自動表示だけ `SavedSource` を初期選択にする（`tui/mod.rs:2683`） |
| Refresh Contest | `RefreshResumeState::capture`（`tui/mod.rs:1476`）が正規名と一致する場合だけ言語を保存 | `apply`（`tui/mod.rs:1494`）が正規名を組み立て直して `select_source` |
| 保存時の自動表示 | `SavedViewSwitch` が `SaveReceipt { path, language }` を公開 | `select_saved_source`（`tui/app.rs:2344`）が正規名を組み立て直し、ファイル名が一致しなければ拒否 |
| Open Source | `OpenSourceModal`（`tui/mod.rs:256`）は言語だけを選ぶ。現在値は正規名と一致する場合だけ（`canonical_current_source_language`、`tui/mod.rs:282`） | `open_selected`（`tui/mod.rs:432`）が `Enter` で既存を開き、`i` で未作成の正規ソースを作る |
| TUI の提出 | `submit_source_candidates`（`tui/mod.rs:754`）が C++・Python の正規名を `is_file()` で列挙。初期選択は正規名と一致する現在の言語、次に既定言語（`:772`） | `confirm_with` → `SubmissionHub::start` → Enter 時に `prepare_submit`（`fs::read_to_string`、`commands/submit.rs:334`） |
| `atc submit` | `resolve_submit_source`（`commands/submit.rs:270`）。`-l` がなく両方あればエラー | 同上 |
| `atc source` | `select_source`（`commands/source.rs:94`）が正規名をリンクをたどらず確認。両方あればエラー | 1 MiB までの UTF-8 を読む |

### 1.3 実行の識別子と状態 [事実]

- `RunScope` は Contest ID と登録世代（`tui/message.rs:35`）。`RunTarget` は `RunScope` と task ID の組で、問題単位（`:124`）。`RunId` は世代内の通し番号（`RunGeneration::next_run_id`、`:103`）。
- `RunRequest { run_id, target, language, debug, kind }`（`:161`）。`RunKind` は `Samples`、`UserInput(snapshot)`、`Stress`（`:145`）。
- スケジューラ（`commands/run_scheduler.rs`）は `RunTarget` ごとに最新の `RunId` だけを受け付け、同じ問題の待機要求を除き、実行中の同じ問題の要求を Obsolete にする（`request_arrived`、`:104-143`）。別の問題に先取りされた Samples だけを再キューする（`RunKind::preserve_on_preemption`、`message.rs:155`）。物理 attempt は Workspace で最大 1 件。
- `UserInputRunStartGate`（`message.rs:246`）は task ごとに `current`（ソースのリビジョン）、`retired_before`、`language` を持つ。`select_source(language)` がリビジョンを進め、`remove_source(language)` は言語が一致するときだけ失効させる（`:272-293`）。`UserInputRunSnapshot.source_revision`（`:351`）で古い結果と起動を拒否する。
- `RunResultStore` の `TaskResult`（`tui/run_results.rs:48`）は task ごとの `ExecutionState` と User Input の結果。ソースの識別は持たず、`RunState.language` / `StressState.language`（`tui/app.rs:832`、`:915`）だけが残る。
- `ProblemState.source: Option<SourceState { path, language }>`（`tui/app.rs:22`、`:558`）が、実行対象・ヘッダー表示・Open Source と Submit の初期値の基準。
- Cross-Contest Watch の `SourceEntry`（`workspace_watch.rs:816`）は正規パスごとに `target`、`language`、`epoch`、指紋 `stamp`、`baseline_pending` などを持つ。`SaveReceipt`（`:138`）は `path` と `language` を持つ。

## 2. 1 問題 1 言語 1 ソースの前提に依存する箇所 [事実]

| 箇所 | 依存の内容 | 複数ソースでの問題 |
| --- | --- | --- |
| `commands/watch_source.rs:13` `build_watched_sources`、`:32` `resolve_watched_source` | 問題 × 2 言語の固定パスと完全一致 | `D.2.cpp` を認識しない |
| `commands/watch.rs:91` | 同上 | Plain Watch が無視する |
| `commands/watch_tui.rs:342`、`:401` | 同上 | 単一 Contest の TUI Watch が無視する |
| `watcher.rs:143-157` `WorkspaceInbox::record` | 既知パスとの完全一致。Contest 直下で通すのは管理用の staging 名だけ | 新規ファイルの通知が捨てられる |
| `watcher.rs:349` `index_sources` | 未索引 Contest の保留通知を、索引したソースのパスだけ受付に回す | 索引前に作った名前付きソースの保存が捨てられる |
| `commands/workspace_watch.rs:2471` `add_contest` | 固定の候補パスを索引・基準指紋の対象にする | 既存の名前付きソースが索引されない |
| `commands/workspace_watch.rs:1768`、`:1818` | 開始ゲートを言語で選択・失効 | `D.2.cpp` の削除で `D.cpp` の User Input が失効しうる |
| `tui/message.rs:161` `RunRequest.language` | 要求にソースのパスがない | `D.2.cpp` を保存しても `D.cpp` を実行する |
| `tui/message.rs:249-293` `SourceRevisions.language` | ソースを言語で識別 | 同上 |
| `commands/attempt_executor.rs:272` | `source_file_path(index, language)` の指紋を確認 | 実行するファイルと確認するファイルがずれる |
| `commands/test.rs:336`、`commands/user_input_run.rs:33`、`commands/stress.rs:245` | 正規名を組み立てて実行 | 同上 |
| `tui/app.rs:2344` `select_saved_source` | 正規名を組み立て、ファイル名が一致しなければ拒否 | `D.2.cpp` の保存で自動表示が失敗する |
| `tui/app/user_input_run.rs:126-133` `apply_user_input_projection` | 結果の言語と現在のソースの言語を比較 | 同じ言語の別ソースの結果を区別できない |
| `tui/app/execution.rs:26`、`:45` | `RunState` / `StressState` に言語だけを記録 | `D.cpp` の結果を `D.2.cpp` の結果と区別できない |
| `tui/mod.rs:256-293` `OpenSourceModal`、`canonical_current_source_language` | 言語 2 行の固定。現在値は正規名と一致する場合だけ | 名前付きソースを一覧・選択できない |
| `tui/mod.rs:403-419` | `↑` / `↓` で 2 言語を入れ替える | 同上 |
| `tui/mod.rs:754` `submit_source_candidates`、`:772` | 正規名の 2 候補 | 現在のソースが名前付きでも正規名を提出しうる |
| `tui/mod.rs:1060` `open_template` | 現在の言語を正規名との一致で判定 | 名前付きソースのときに既定言語へ戻る（影響は初期選択だけ） |
| `tui/mod.rs:1443-1517` `RefreshResumeState` | 言語だけを保存し、正規名を組み立て直す | Refresh 後に名前付きソースの選択が失われる |
| `commands/submit.rs:270`、`commands/source.rs:94` | CLI は正規名だけを候補にする | CLI の範囲では現状維持が可能（6.7 節） |
| `tui/view.rs:1774-1801` | Open Source の 2 行を描画 | 同上 |

## 3. 変更が必要なファイル・型・関数 [提案]

| ファイル | 型・関数 | 変更 | 理由 | 段階 |
| --- | --- | --- | --- | --- |
| 新規（例: `src/source_name.rs`） | `parse_source_name`、`next_source_stem` | 命名規則の解析と連番の計算 | 全経路で同じ規則を使う | M1 |
| `tui/message.rs` | `RunRequest`、新しい `RunSource { file_name, language }` | 要求に実行するソースを持たせる | 実行ファイルと要求を一致させる | M2 |
| `tui/message.rs` | `UserInputRunStartGate`、`SourceRevisions` | `language` を `RunSource`（ファイル名）に置き換える | 同じ言語の別ソースの削除を区別する | M2 |
| `commands/attempt_executor.rs` | `AttemptExecutor::spawn` | `RunSource` を現在の `problems` で解析・検証し、そのパスの指紋を確認して各実行に渡す | 正規名の組み立て直しをなくす | M2 |
| `commands/test.rs` | `test_problem*` | 言語の代わりにソースのパスと言語を受け取る（CLI は正規名を渡す） | 同上 | M2 |
| `commands/user_input_run.rs`、`commands/stress.rs` | `run`、`build_request` | 同上 | 同上 | M2 |
| `tui/app.rs`、`tui/app/execution.rs` | `queue_run`、`queue_stress`、`RunState`、`StressState`、`UserInputRunState` | 要求に現在のソースを入れ、結果に実行したファイル名を記録する | 結果の取り違えを防ぐ | M2 |
| `tui/app.rs` | `select_saved_source`、`set_source`、`source_removed`、`workspace_source` | 正規名の組み立て直しをやめ、解析結果で照合する | 名前付きソースの自動表示 | M2 |
| `tui/run_results.rs` | 要求の受理（`:450-500`） | `queue_samples` などに `RunSource` を渡す | 同上 | M2 |
| `commands/watch_source.rs`、`commands/watch.rs`、`commands/watch_tui.rs` | 固定一覧の照合 | 解析関数で判定する | 単一 Contest と Plain Watch | M2 |
| `watcher.rs` | `WatchInterests`、`WorkspaceInbox::record`、`index_sources` | Contest ディレクトリごとの照合器を持ち、規則に合う未知のファイルを受け付ける | 新規ファイルの検出 | M3 |
| `commands/workspace_watch.rs` | `add_contest`、`source_event`、`reconcile`、`admit` | 索引時のディレクトリ走査、`SourceEntry` の動的追加・整理、ゲートの識別子 | 同上 | M3 |
| `tui/mod.rs`、`tui/view.rs` | `OpenSourceModal`、`OpenSourceController`、`render_open_source_modal` | 既存ソースの一覧と新規作成の行 | 複数ソースを開く・作る | M4 |
| `workspace.rs`（または新モジュール） | ディレクトリの列挙と連番の作成 | 開いた Contest ディレクトリをリンクをたどらずに列挙し、`create_source_file` を `D.2` などの名前で呼ぶ | 既存の作成処理を再利用 | M4 |
| `tui/mod.rs`、`tui/view.rs` | `SubmitController::open`、`render_submit_modal` | 現在のソースを提出対象にし、ファイル名を明示する | 提出対象の明確化 | M5 |
| `tui/mod.rs` | `RefreshResumeState` | 言語の代わりにファイル名を保存する | Refresh 後の選択を保つ | M2 |
| 文書 | `docs/tui.md`、`docs/testing.md`、`docs/templates.md`、INVARIANTS 1・5・7、ARCHITECTURE | 利用者向けの説明と契約 | 動作の変更 | 各段階 |

## 4. そのまま再利用できる箇所 [事実に基づく評価]

- `create_source_file` / `create_source_from_templates` は `name` に `D.2` を渡せば `D.2.cpp` を no-clobber で作る。テンプレートは作成のたびに読み直すので「最新版のテンプレートから生成」は満たされている。
- `validate_workspace_path_component` は Windows の予約名・禁止文字・末尾ピリオドを検査済み。命名規則の検査の下地に使える。
- `safe_file::regular_file_exists_at`（`safe_file.rs:606`）と `workspace::watched_source_stamp`（`workspace.rs:606`）は、リンク・非通常ファイルの拒否と、大小文字を区別しないファイルシステムでの完全な表記の確認（`open_watched_source_parent`、`workspace.rs:630-657`）を行う。名前付きソースにもそのまま使える。
- `Message::SourceChanged` / `SourceRemoved`（`tui/message.rs:563-571`）、`Message::WorkspaceSource`、`SaveReceipt`、`SourceState` は既にパスを持つ。
- スケジューラ、世代、`RunId`、再キュー、取消、結果ストアは問題単位のまま使える。同じ問題で別のソースを続けて保存した場合も「最新の要求が勝つ」既存の規則がそのまま当てはまる。
- `WatchApp::source_removed`（`tui/app.rs:2254`）は既にパスの一致を確認してから失効させる。開始ゲートの識別子を変えれば、同じ言語の別ソースの削除にも正しく働く。
- `clear_removed_source` の `cleared_execution_id`（`tui/app.rs:2276`）は、結果ストアからの古い結果の再表示を抑える既存の仕組み。
- ヘッダーのファイル名表示（`tui/view.rs:1111`）と、提出画面の候補ファイル名の表示（`tui/view.rs:1885`）。
- Enter 時に読み取ったスナップショットだけを提出ワーカーへ渡す設計と、POST 直前のメタデータ確認（`verified_post_gate`、`commands/submit.rs:210`）。
- C++ を 1 回コンパイルして複数の入力を実行する流れ（`commands/test.rs:414-478`）。User Input の改善にも使える。

## 5. 設計候補と比較 [提案]

### 5.1 実行対象の識別

| 案 | 内容 | 長所 | 短所 | 評価 |
| --- | --- | --- | --- | --- |
| A. 要求にファイル名 | `RunRequest` に `RunSource` を追加。`RunTarget` は問題単位のまま | スケジューラ・世代・結果ストア・再キューの契約を変えない。最新保存が勝つ | `RunRequest` を作る約 70 箇所（多くはテスト）の更新。結果の取り違え対策が別途必要 | **推奨** |
| B. ソースごとの `RunTarget` | task ID とファイル名の組を実行・結果の単位にする | 別解ごとの結果を自然に持てる | 同じ問題の別ソースが互いに取り消されず実行が増える。結果の保持上限、表示、提出状態の単位が変わる。要求は「別解ごとの結果の保存は不要」 | 不採用 |
| C. 正規名へのコピーやリンク | 保存したソースを `D.cpp` に写す | 実行経路を変えない | 利用者のファイルを上書きする。リンクは安全性の方針に反する | 不採用 |
| D. 永続メタデータ | `.atc/` に現在のソースを記録 | 再起動後も選択が残る | 要求で除外。外部変更・Refresh・Migrate との整合が増える | 不採用 |

### 5.2 命名の解析

| 案 | 内容 | 評価 |
| --- | --- | --- |
| P1. 最初のピリオドで分割 | `D.2.cpp` → `D` / `2` / `cpp` | ラベルにピリオドがある場合に誤る。不採用 |
| P2. 既知のラベルと照合 | 拡張子を外した残りがラベルと完全一致すれば正規ソース。そうでなければ最後のピリオドで分割し、前半がラベルと完全一致し、後半が名前の規則を満たすときだけ名前付きソース | メタデータを正とし、ラベルの形（`A1`、`Ex`、数字）に依存しない。**推奨** |
| P3. 正規表現でラベルを推定 | `^[A-Z][A-Za-z0-9]*` など | AtCoder のラベルの形を仮定する。不採用 |

### 5.3 Cross-Contest Watch での新しいソースの発見

| 案 | 内容 | 長所 | 短所 | 評価 |
| --- | --- | --- | --- | --- |
| W1. 通知の照合 + 索引時の走査 | 受信箱が規則に合う未知のファイルを受け付け、監視スレッドが `SourceEntry` を動的に作る。索引時に Contest ディレクトリを 1 回走査し、既存の名前付きソースの基準指紋を取る | 既存の受付順・指紋・世代の仕組みに乗る。macOS の遅延通知も基準指紋で重複を除ける | 受信箱のロック内の処理が少し増える。Contest あたりのソース数に比例して基準指紋の I/O が増える | **推奨** |
| W2. 通知の照合だけ | 走査しない | 起動時の I/O が増えない | 起動前からある名前付きソースに基準指紋がなく、macOS の遅延した古い通知で実行しうる（現行の `require_new_write` の前提が崩れる） | 不採用 |
| W3. 定期的な全走査 | 15 秒ごとの照合で全 Contest を列挙 | 通知が欠けても新規ファイルを回収できる | 全 Contest × ディレクトリ列挙が照合のたびに増える。照合は時間予算の外で同期処理（INVARIANTS 5） | W1 に加え、Rescan のときだけ行う案を検討（6.4 節） |

### 5.4 結果の取り違え防止

| 案 | 内容 | 評価 |
| --- | --- | --- |
| R1. 現在のソースと一致しない結果を隠す | `RunState.source` が現在のソースと違えば、問題行・ヘッダー・詳細で未実行として扱う | 単純で誤解がない。直前の結果を見たい場合に不便 |
| R2. 結果に実行したファイル名を表示する | 一致しない結果は「`D.cpp` の結果」と明示し、問題行の記号とヘッダーの要約では未実行扱いにする | 情報は残る。**推奨**（13 章で確認） |
| R3. ソースごとの結果を保持 | 5.1 の B と同じ | 不採用 |

## 6. 推奨する最小設計 [提案]

### 6.1 命名規則と解析

規則（13 章の決定事項を含む）:

1. ファイル名は UTF-8 で、`validate_workspace_path_component` を通り、ピリオドで始まらない。
2. 最後のピリオドの後が `cpp` または `py`（小文字で完全一致）。これで言語を決める。
3. 拡張子を外した残り（stem）が、現在のメタデータの問題ラベルと完全一致すれば正規ソース（`D.cpp`）。
4. 一致しなければ、stem を最後のピリオドで分割する。前半がラベルと完全一致し、後半（名前）が `[A-Za-z0-9_-]{1,32}` を満たせば名前付きソース。
5. 名前が先頭 0 のない 2 以上の 10 進数（上限は例えば 9999）なら連番ソース。それ以外（`1`、`02`、`retry`）は名前付きソースとして扱い、連番の計算から除く。
6. それ以外は監視・実行の対象外。

| ファイル名 | ラベル | 解析結果 |
| --- | --- | --- |
| `D.cpp` / `D.py` | `D` | 正規ソース |
| `D.2.cpp` / `D.3.py` | `D` | 連番 2 / 3 |
| `D.retry.cpp`、`D.editorial.cpp` | `D` | 名前付き |
| `A1.2.cpp`、`Ex.retry.py`、`1.2.cpp` | `A1`、`Ex`、`1` | 連番・名前付き（ラベルの形に依存しない） |
| `D_gen.py`、`D_brute.py` | `D` | 対象外（Stress Helper） |
| `_D.cpp`、`D.cpp~`、`.D.cpp.swp`、`#D.cpp#`、`.#D.cpp`、`D.cpp.tmp`、`tempCodeRunnerFile.py` | `D` | 対象外 |
| `.atc-stress-init-*`、`.atc-refresh-*` | - | 対象外（ピリオドで始まる） |
| `d.cpp`、`D.CPP` | `D` | 対象外（大小文字は完全一致） |
| `D.retry.v2.cpp`、`D.別解.cpp` | `D` | 対象外（名前の規則外。13 章で確認） |
| `A.2.cpp` | `A` と `A.2` の両方 | 規則 3 により `A.2` の正規ソース。`A` の連番 2 は作成時に衝突として飛ばす |

- **[事実]** 現行の利用者の回避策 `_D.cpp` は対象外のまま。
- **[推測]** マージツールなどが作る `D.orig.cpp`、`D.bak.cpp` は名前付きソースとして実行されるようになる。9 章の回帰リスクに含める。
- ASCII に限るのは、macOS の Unicode 正規化（NFD）と Windows の大小文字・短い名前の差を避けるため。

### 6.2 連番の生成

- 開いた Contest ディレクトリを、リンクをたどらずに 1 回列挙し、6.1 の規則で同じ問題・同じ言語のソースを集める。
- 正規ソースを番号 1 とみなし、最大番号 `m` を求める。正規ソースも連番もなければ正規ソース（`D.cpp`）。あれば `D.<m+1>.cpp`。名前付きソースは数えない。C++ と Python は独立。
- **[提案]** `D.cpp` を削除して `D.2.cpp` が残る場合は `D.3.cpp`（最大値 + 1）。名前付きソースだけの場合は `D.cpp`。末尾の番号を削除すれば再利用される。永続カウンタは持たない。
- 作成は既存の `create_source_from_templates(destination, "D.3", language, ...)`（`create_new`）。`AlreadyExists`（大小文字違いの既存ファイルや競合を含む）なら列挙からやり直し、数回で打ち切ってエラーにする。上書きはしない。
- 作成前に、作る名前を 6.1 の規則で解析し、同じ問題・言語・番号に戻ることを確認する（ラベルにピリオドがある Contest での衝突対策）。
- **[推測]** `create_new` の後に書き込むため、作成直後に空ファイルの通知が先に届く可能性がある。書き込みは通常すぐ終わり、通知は 150 ms で集約されるので実害は小さい見込み。厳密にするなら `safe_file::install_noclobber` に切り替える（Stress Helper の作成と同じ方式）。

### 6.3 実行要求と物理実行

```text
保存 / r / S / User Input
  → RunRequest { run_id, target(問題), source: RunSource { file_name: "D.2.cpp", language: Cpp }, debug, kind }
  → スケジューラ（問題単位。最新要求が勝つ・Samples の再キュー）
  → AttemptExecutor::spawn
       世代・task・メタデータの再検証（現行）
       parse_source_name(problems, file_name) が同じ task・言語を返すことを確認
       path = destination.join(file_name)
       Cross-Contest 有効時: watched_source_stamp(path) で通常ファイルを確認（現行の確認を対象ファイルに変える）
       無効時: regular_file_exists_at で通常ファイルを確認（名前付きソースはリンクを拒否）
  → test / user_input_run / stress::build_request に path を渡す
```

- `RunSource` は検証済みのファイル名と言語の組。`RunRequest.language` は `RunSource` に統合し、テスト用に正規ソースを作る補助関数を用意する。
- 再キューされた Samples は同じ `RunSource` で最初から実行する。その間に同じ問題の別ソースが保存されれば、新しい要求が古い要求を置き換える（現行の規則）。
- 実行時にソースのバイト列を固定しないのは現行どおり（[ローカル実行の調査](local-source-execution-study.md)）。この設計で範囲は広がらない。

### 6.4 Watch

- **Plain Watch・単一 Contest の TUI Watch** — `build_watched_sources` / `resolve_watched_source` を `parse_source_name` に置き換える。通知は Contest 直下の全ファイルについて届いている（`watcher.rs:743` 非再帰）ので、登録は変えない。`SourceChanged` のパスがそのまま実行対象になる。`D.2.cpp` の保存 → D 問題の現在のソースを `D.2.cpp` に変更 → D 問題のサンプルを `D.2.cpp` で実行。
- **Cross-Contest Watch**
  - `WatchInterests` に「Contest ディレクトリ（監視側の表記）→（epoch、ラベル集合）」を追加する。`WorkspaceInbox::record` は、既知パスに当たらないとき、親がこの集合にあり、ファイル名が規則に合えばその epoch の通常通知として受け付ける。属性だけの通知の除外、4,096 パスの上限、macOS の epoch の照合は既存の処理をそのまま通す。
  - `index_sources` は、保留通知のうち索引したパスまたは規則に合うものを受付に回す。
  - `add_contest` は、診断後に Contest ディレクトリを 1 回列挙し、正規ソースの候補（ファイルがなくても登録する現行どおり）と、規則に合う既存ファイルを索引して基準指紋の列に入れる。
  - `source_event` は、未知のパスでも Contest と epoch が一致し規則に合えば `SourceEntry` を作る（基準指紋なし、`baseline_pending = false`）。通知が届いた時点の書き込みとして受け付け、既存の重複排除・受付順・サンプル検査・上限の規則をそのまま適用する。
  - Contest あたりのエントリに上限（例: 256）を設け、超えた分は警告して受け付けない。正規ソース以外で、削除済み（指紋なし）のエントリは照合のときに取り除く。
  - 通知が欠けた新規ファイルは、次の保存の通知で見つかる。Rescan と受信箱のあふれのときだけ、該当 Contest のディレクトリを列挙して索引に加える案を検討する（W3 の限定版）。定期照合の全走査は行わない。
  - `admit` と削除の処理は `RunSource` で開始ゲートを選択・失効させる。
- **重複排除** — Cross-Contest ではパスごとの指紋で重複を除く（現行）。単一 Contest と Plain Watch は 150 ms の集約だけで、同じ内容の再保存も実行する（現行どおり）。
- **リネーム** — 単一 Contest は旧パスを `SourceRemoved`、新パスを `SourceChanged` として扱う（`watch_tui.rs:405-421` の既存処理）。`D.2.cpp` → `D.retry.cpp` は、現在のソースなら選択を外し、新しい名前で実行する。

### 6.5 状態管理と結果

- `ProblemState.source` を「問題ごとの現在のソース」とする。更新の契機は保存（`source_changed` / `workspace_source`）、Open Source での選択（`select_source`）、自動表示（`select_saved_source`）、Refresh の復元。現在のソースの削除で `None` にする（現行）。
- 開始ゲートは `RunSource` で識別する。`select_source` でリビジョンを進め、`remove_source` は同じファイル名のときだけ失効させる。
- `RunState`、`StressState`、`UserInputRunState` に実行した `RunSource` を記録する。表示は 5.4 の R2。
- 現在のソースを Open Source で別のファイルに変えたときは、現行の言語の切り替えと同じく実行しない。User Input の結果はリビジョンが変わるので消える（現行）。Samples・Stress の結果は R2 の表示になる。
- 公式サンプル、User Input、保存済みの Stress 反例は問題単位で共有する（現行のまま）。Stress の反例の `meta.toml`（`stress.rs:786`）に候補ソースの欄はなく、追加しない。
- Cross-Contest で画面を作り直すと、表示している問題以外の現在のソースは失われる（現行も同じ）。問題ごとの最後のソースを画面の再構築後も残すなら、`TaskResult` に `RunSource` を持たせて復元する（13 章で確認）。

### 6.6 提出

- **提出対象** — 問題の現在のソース（6.5）。保存も選択もなければ、現行どおり正規ソースの候補から選ぶ（`↑` / `↓`）。
- **提出画面** — 現在のソースがある場合は 1 行で表示し、選択操作はない。`Source  D.2.cpp  (current)`、`Submit as  C++ / GCC (latest available)`。
- **画面を開いた後に別のソースを保存した場合** — 提出画面は開いた時点のファイルを保持する（現行も候補を画面が保持している）。自動表示は提出画面の間は保留される（現行、INVARIANTS 5）。Enter で提出するのは表示中のファイル。現在のソースと異なる場合は、画面に注意を 1 行表示する案を提案する。
- **提出対象が削除・変更された場合** — Enter 時の読み取りが正（現行の境界）。削除なら読み取りエラーで提出しない。変更なら Enter 時の内容を提出する。
- **実行対象との整合** — 実行対象と提出対象は同じ `ProblemState.source` を参照する。ヘッダーの表示とも一致する。
- **維持する保証** — 1 回の操作で POST は最大 1 回、Enter 時のスナップショット、POST 直前の Contest・task の確認、再提出の制限（INVARIANTS 7）は変えない。名前付きソースの候補作成では `regular_file_exists_at` でリンクを拒否する（現行の正規ソースは `is_file()` でリンクを追う。13 章で確認）。

### 6.7 CLI（TUI とは分けて判断）

| コマンド | 現行 [事実] | 推奨 [提案] |
| --- | --- | --- |
| `atc test` | 正規ソース（`-l` または既定言語） | 変更しない |
| `atc submit` | 正規ソース。両方あり `-l` なしはエラー | 変更しない |
| `atc stress` / `stress init` | 正規ソース、Helper は `_gen` / `_brute` | 変更しない |
| `atc source` | 正規ソース。JSON の `schema_version` は 1 | 変更しない（INVARIANTS 1 の「ファイル名は index と拡張子から決まる」を保つ） |
| `atc create <name>` | `<name>.<ext>` を作る | 変更しない（`atc create D.2` で手動作成は可能） |
| `atc watch --plain` | 正規ソースの保存でテスト | 保存したソースでテストする（Watch の意味を TUI とそろえる。オプション追加ではない） |

CLI で名前付きソースを扱うオプション（例: `--file D.2.cpp`）は、TUI の実装と切り離して後で検討する。

## 7. TUI の具体的な変更案 [提案]

### 7.1 ヘッダー

**[事実]** 現行の題名行は ` <contest> │ <ファイル名> │ <言語> │ <Debug> │ <要約> `（`tui/view.rs:1134-1148`）。幅の調整はなく、狭い端末では右から切れる（要約が先に消える）。

- 既存のファイル名欄をそのまま使う。新しい欄は追加しない。
- ファイル名は最大 24 桁程度に制限し、超える場合は中央を省略する（例: `D.edi…orial.cpp`）。先頭のラベルと拡張子は残す。
- 言語の欄は残す。拡張子と重複するが、Python の場合は提出時の runtime と区別でき、既存のテストとの差分が小さい。狭い端末で言語の欄を省く優先度付けは、行全体の幅調整が必要なので別の改善とする（13 章）。
- 優先順位（残す順）: Contest ID → ファイル名 → 要約 → Debug → 言語。今回は省略だけを行い、順番の入れ替えはしない。

### 7.2 Open Source

```text
┌ Open Source ─────────────────────────────────────────┐
│Problem: D                                             │
│                                                       │
│> D.2.cpp          C++     current                     │
│  D.cpp            C++                                 │
│  D.retry.cpp      C++                                 │
│  D.py             Python                              │
│  + New C++        → D.3.cpp                           │
│  + New Python     → D.2.py                            │
│                                                       │
│Destination:                                           │
│  /…/abc466/D.2.cpp                                    │
│                                                       │
│[Enter] Open                                           │
│[↑/↓ or j/k] Select   [Esc] Close                      │
└───────────────────────────────────────────────────────┘
```

- 行は既存ソース（言語ごとに 正規 → 連番の昇順 → 名前付きの名前順）、その後に言語ごとの新規作成の行。新規作成の行には作られる名前を表示する。
- 既存の行で `Enter` は開く。新規作成の行で `Enter` または `i` はテンプレートから作って開く。既存の行での `i` は何もしない（現行の「既存なら `i` は無効」と同じ）。
- ソースが 1 つもない場合は新規作成の 2 行だけになり、現行の「`not created` の行で `i`」と同じ操作で正規ソースを作れる。
- 初期選択: 現在のソース → 既定言語の正規ソース → 既定言語の新規作成の行。
- 画面の高さは最大 16 行（現行）。行が収まらない場合は選択行を中心にスクロールする。
- 一覧は画面を開くときに 1 回列挙し、作成の直前にもう一度列挙して名前を決め直す。
- 新しいショートカットは追加しない。

### 7.3 提出画面

```text
Problem   D - Some Title

Source
> D.2.cpp      C++   (current source)

Submit as
  C++ / GCC (latest available)
```

- 現在のソースがあるときは 1 行だけ。`↑` / `↓` は無効。保存や選択がないときは現行の候補（正規ソース）を表示する。
- 画面を開いた後に現在のソースが変わった場合は、`Current source changed to D.3.cpp. Reopen to submit it.` のような注意を表示する案（13 章で確認）。

### 7.4 狭い端末と既存の情報

- Open Source と提出画面は既存の `fit_command_palette_row`（`tui/view.rs:226`）で行を切り詰める。ファイル名の列幅は名前の長さに合わせ、最大幅で中央を省略する。
- Debug、実行状態、Cross-Contest の状態行は変更しない。

## 8. Cross-Contest Watch への性能面・安全面の影響

**性能 [推測]**（実測は [tools/cross-contest-perf](../../tools/cross-contest-perf/README.md) で行う）

- 受信箱: 既知パスに当たらない通知だけ、親ディレクトリの表引きとファイル名の文字列検査が増える。ロック内の処理は定数時間に近い。
- 索引: Contest ごとにディレクトリの列挙が 1 回増える。背景の初期化は Contest 1 件の索引を区切らない（INVARIANTS 5）ので、ファイル数の多い Contest では 1 単位が長くなる。
- 基準指紋: 既存の名前付きソースの数だけ増える。正規ソースの候補の多くは存在せず軽いが、名前付きソースは実在するので内容のハッシュを読む。
- **[事実]** `open_watched_source_parent`（`workspace.rs:651-655`）は、指紋を取るたびに Contest ディレクトリ全体を列挙して表記を確認している。ソース数 S、エントリ数 F の Contest では、基準指紋の取得に S × F 件の列挙がかかる。名前付きソースが増えると二乗で増えるので、Windows の多数の Contest で実測し、必要なら索引時の列挙結果を使う最適化を別に検討する。
- 照合: 指紋の照合（`advance_recovery`）は索引済みのソースを順にたどる。ソース数に比例して 1 周が長くなる。分割の単位（24 候補・2 ms）は変えない。

**安全 [提案]**

- 新しいエントリも既存の `watched_source_stamp` を使い、リンク・非通常ファイルを拒否し、ディレクトリの実体を照合する。
- 動的に作るエントリは、現在の Contest の世代（epoch）、所有、マニフェストの照合を経てから受け付ける。Home 中の吸収、受付番号の予約、サンプル検査、上限の規則は既存のまま。
- Contest あたりのエントリ数に上限を設け、作成・削除の繰り返しでメモリが増え続けないよう、削除済みの名前付きエントリを照合時に取り除く。
- Windows の監視ハンドルは Contest ディレクトリ単位で変わらない。ファイル単位の登録は増えない。
- macOS の論理登録は Contest ディレクトリ単位で変わらない。既存の名前付きソースは索引時の基準指紋で、登録前の遅延通知を重複として除く。

## 9. 後方互換性と回帰リスク

**互換性 [提案]**

- `D.cpp` / `D.py` は正規ソースとして従来どおり扱う。CLI は正規ソースだけを使う。
- 既存の Contest、メタデータ、テンプレート、User Input、Stress の保存形式は変えない。管理用のメタデータも追加しない。

**回帰リスク**

| リスク | 内容 | 対策 |
| --- | --- | --- |
| 実行される保存の増加 | 既に `D.old.cpp` などを置いている場合、保存や `git checkout` でテストが走る | 文書で説明。最新の保存が勝つ規則で実行は収束する |
| 要求の型の変更 | `RunRequest` の生成箇所が約 70（型定義を除く `RunRequest {` の出現数） | 正規ソースを作る補助関数を用意し、機械的に更新する |
| 開始ゲートの識別子 | User Input の取消・失効の境界（`source_removal_*` のテスト群）に影響 | 既存テストを保ち、同じ言語の別ソースの削除のテストを追加する |
| Cross-Contest の受信 | 受信箱の条件の変更で、Home の吸収・保留・受付順の境界が崩れる | `startup_*`、`home_*`、`saves_to_a_contest_not_indexed_yet_run_in_arrival_order` などの既存テストに名前付きソースの版を加える |
| 表示の取り違え | 古い結果を現在のソースの結果として表示する | R2 の表示と、そのテスト |
| リンクの扱いの差 | 単一 Contest と CLI の正規ソースは `is_file()` でリンクを追う（`watch_tui.rs:407`、`test.rs:338`、`user_input_run.rs:34`、`commands/stress.rs:297`） | 新しい名前付きソースはリンクを拒否する。正規ソースの扱いは 13 章で確認 |
| 性能 | 8 章の基準指紋と照合 | Windows・macOS で前後比較 |

## 10. 必要なテストと Windows / macOS の検証項目 [提案]

**単体テスト**

- 解析: 6.1 の表の全行。ラベル `A1`、`Ex`、`1`、ピリオドを含むラベル、大小文字、予約名、長さの上限、非 UTF-8、Stress Helper、一時ファイル。
- 連番: 正規だけ、正規 + 連番、正規の削除後、名前付きだけ、末尾の削除、隙間、`D.1` / `D.02`、言語の独立、`AlreadyExists` の再試行、ラベル衝突の回避、既存ファイルを上書きしないこと。
- 開始ゲート: 同じ言語の別ソースの削除で現在の User Input が失効しない。現在のソースの削除では失効する。
- Executor: 要求のファイル名と task・言語の不一致を拒否。存在しない・リンク・ディレクトリを拒否。正規ソースは従来どおり。
- `WatchApp`: `D.2.cpp` の保存で現在のソースが変わり、その要求に `D.2.cpp` が入る。R2 の表示。`select_saved_source` が名前付きソースを受け付ける。Refresh の復元。

**結合テスト（本番の監視スレッド・実ファイル）**

- 単一 Contest: `D.cpp` を実行中に `D.2.cpp` を保存 → 古い要求が取り消され、`D.2.cpp` で実行。別問題の保存で Samples が再キューされ、同じソースで最初から実行。
- Cross-Contest: 外部で `D.2.cpp` を新規作成・保存 → 受付・実行・自動表示。未索引の Contest での作成。Home 中の作成の吸収と再 Open。起動前からある `D.retry.cpp` の基準指紋（保存しなければ実行しない）。作成と削除の繰り返しで上限を超えない。Rescan 後の回収。
- 提出: 現在のソースの提出、画面を開いた後の別ソースの保存、Enter 前の削除・変更。POST は 1 回。

**Windows の確認**

- NTFS の大小文字を区別しない名前（`d.2.cpp` が既にあるときの作成）、8.3 形式の短い名前での通知、末尾のピリオド・空白の名前、予約名、reparse point（シンボリックリンク・ジャンクション）の拒否、エディタの保存方式（直接書き込みと置き換え）、監視ハンドルの数が増えないこと、多数の Contest での初期化時間（P4 系の計測と比較）。

**macOS の確認**

- APFS の大小文字を区別しない既定の構成と区別する構成、FSEvents の遅延・合体した通知（起動前からの名前付きソースを実行しないこと）、属性だけの変更（ctime）、シンボリックリンクの拒否、エディタの置き換え保存、Unicode 正規化（ASCII 規則で回避されること）。

## 11. User Input（独立した調査項目）

### 11.1 現行の仕様 [事実]

| 項目 | 内容 | 実装 |
| --- | --- | --- |
| 保存先 | `.atc/user-inputs/<問題ラベル>/<ID>.in` と問題ごとの `meta.toml`（次の ID） | `user_input.rs:19-22`、`effective_next_id`（`:743`） |
| 追加 | `Samples` pane の `+ New Input` をクリックすると下書きの編集を開く | `tui/mod.rs:5380-5386` |
| 保存 | `Ctrl+S` または `[Save]`。下書きは新しい ID で作成、既存は編集開始時の内容と照合してから置換（差分・欠損なら書かない） | `save_selected_user_input`（`tui/mod.rs:4781`）、`save_user_input_if_unchanged`（`user_input.rs:301`） |
| 保存後の実行 | 保存に成功するとその入力だけを実行する | `complete_draft_user_input_save` / `complete_persisted_user_input_save`（`tui/app.rs:1421`、`:1470`） |
| 編集 | `[Edit]` をクリック。開始前にディスクから読み直す | `sync_selected_user_input_before_edit`（`tui/mod.rs:4703`） |
| 個別実行 | `[Run]` をクリック。編集中なら編集中の内容、そうでなければディスクから読み直した内容 | `run_selected_user_input`（`tui/mod.rs:4752`）、`run_content`（`tui/app/user_input_run.rs:68`） |
| 削除 | `×` を 2 回クリック。入力ファイルを削除 | `tui/app/user_input_delete.rs` |
| キーボード | 編集中の文字入力、`Ctrl+S`、`Esc`。通常時は `j` / `k` でサンプルと User Input を順に選ぶ（`case_selections`、`tui/app.rs:607`）。追加・編集・実行・削除のキーはない | `handle_user_input_editor_key`（`tui/mod.rs:5010`） |
| 実行の単位 | 入力 1 件ごとに `RunKind::UserInput` の要求。比較・保存反例の読み込み・書き込みはしない | `commands/user_input_run.rs:19-109` |
| コンパイル | C++ は実行のたびに一時ディレクトリへコンパイルする | `commands/user_input_run.rs:68-98` |
| 判定 | 期待出力がないので AC / WA を判定しない。終了状態、stdout、stderr、時間 | `UserInputRunStatus`（`tui/message.rs:402`） |
| 結果 | 入力ごとに最新 1 件。Cross-Contest 有効時は task ごとに最新 8 入力 | `tui/run_results.rs:15`、`:482-500` |
| Sample Test との関係 | `r` と保存時の自動テストは User Input を実行しない。User Input の実行は同じ問題の Samples を取り消し、Samples の要求は User Input を取り消す | `queue_user_input`（`tui/app/execution.rs:71`）、`queue_run` の `retire_user_input_runs`（`tui/app.rs:2517`）、`task.cancel_user_input()`（`tui/run_results.rs:468`） |
| 新しい User Input の実行 | 実行中・待機中の他の User Input を取り消し扱いにする（1 件ずつ） | `retire_user_input_runs`（`tui/app/user_input_run.rs:312`） |
| スケジューラ | 問題ごとに最新 1 件。User Input は別の問題に先取りされると再キューしない | `run_scheduler.rs:104-143`、`message.rs:155` |
| ソース保存との関係 | ソースの保存でリビジョンが進み、User Input の結果を消す。再実行しない | `set_source`（`tui/app.rs:2420-2426`） |
| 編集中のソース保存 | 編集のフォーカスを保ち、Samples を実行し、User Input の結果を消す。Cross-Contest の自動表示は編集中は保留 | `preserve_editor`（`tui/app.rs:2411`）、INVARIANTS 5 |
| ソースの削除 | 開始ゲートで古いリビジョンの要求を失効させ、結果を消す | `source_removed`（`tui/app.rs:2254`）、`RetireUserInputRuns` |
| 読み込みの上限 | 件数・サイズの上限は見当たらない（ファイル全体を読む） | `scan_problem_directory`（`user_input.rs:626`） |

### 11.2 問題点

1. 自分で追加した User Input は、ソースの保存や `r` で実行されない。保存のたびに結果が消え、1 件ずつクリックし直す必要がある。
2. C++ は入力ごとにコンパイルする。複数の入力を試すと待ち時間が入力の数だけ増える。
3. 新しい User Input の実行は、他の User Input と同じ問題の Samples を取り消す。複数の入力をまとめて確認できない。
4. 追加・編集・実行・削除はマウスだけで、キーボードの操作がない。
5. 件数・サイズの上限がないため、自動実行を加えると実行時間と結果のメモリが入力の数に比例して増える。

### 11.3 改善候補 [提案]

| 案 | 内容 | 長所 | 短所 | 評価 |
| --- | --- | --- | --- | --- |
| U1. Samples の attempt に含める | 保存時・`r` の Samples の物理 attempt で、公式サンプルと保存反例の後に、保存済みの User Input を同じ実行ファイルで実行する。結果は User Input の結果として返し、AC / WA の集計に含めない | コンパイル 1 回。スケジューラの「問題ごとに最新 1 件」と再キュー・取消の規則に自然に乗る | `RunKind::Samples` の結果に User Input が加わる。結果の照合（`apply_user_input_projection`）の条件を広げる必要がある | **推奨** |
| U2. 保存時に User Input の要求を並べる | Samples の後に入力ごとの要求を送る | 既存の経路を使う | 問題ごとに最新 1 件のスケジューラで互いに取り消す。入力ごとにコンパイル | 不採用 |
| U3. User Input だけをまとめる要求 | 新しい `RunKind` で全入力を 1 回のコンパイルで実行 | User Input の実行は速くなる | Samples と別の要求なので 2 回コンパイルし、同じ問題で取り消し合う | 不採用 |
| U4. コンパイル結果の再利用 | ソースの指紋・設定・Debug をキーに実行ファイルを保持 | 手動の `[Run]` も速くなる | 無効化、一時領域の管理、[ソース取得の調査](local-source-execution-study.md)との整合が必要 | 将来の検討 |

### 11.4 推奨案（U1）の詳細 [提案]

- 対象は保存済みの User Input だけ。入力は物理 attempt の開始時に、その問題のディレクトリから既存の読み込み（`load_user_inputs`）で読む。監視スレッドでは読まない。
- 実行順: 公式サンプル → 保存反例 → User Input（ID 順）。サンプルの判定（`TestRunFinished`）を先に報告するので、AC / WA の表示は遅れない。
- C++ は Samples と同じ実行ファイルを使う。コンパイル エラーなら User Input も実行しない。
- 結果は `UserInputRunEvent` として送り、`RunState` の `accepted` / `total_cases` に含めない。問題行の記号やヘッダーの要約にも含めない。
- `RunKind::Samples` に「保存済みの User Input も実行する」指定とソースのリビジョンを持たせる。結果の照合は、Samples の `RunId` と同じリビジョンで、表示中の内容（`run_content`）と入力が一致する場合だけ受け入れる。
- 取消・先取り: Samples と同じ。別の問題の保存に先取りされた場合は再キューで最初から実行し直す。User Input の結果は再キューの時点で待機中に戻す。
- 上限: 自動実行の件数（例: 8。結果の保持上限と同じ）と入力サイズに上限を設け、超えた分は自動実行しない旨を表示する。
- Cross-Contest の非表示の Contest でも同じ attempt で実行し、結果ストアに残す（保持上限は既存）。
- 手動の `[Run]` は現行どおり 1 件の要求（単独でコンパイル）。

### 11.5 未保存の編集中データ

- **[提案]** 自動実行には含めない。理由: (1) 非表示の Contest では画面の状態に触れられない、(2) 編集中の内容は利用者がまだ確定していない、(3) 保存済みの内容との区別が結果の表示で難しくなる。
- 編集中の入力の保存済みの内容は自動実行される。結果の照合は表示中の内容と一致するときだけ受け入れる（現行の `run_content` の比較）ので、編集で内容が変わっていれば結果は表示されない。
- 編集中の内容は、現行どおり `[Run]` で個別に実行できる。

### 11.6 そのほかの改善候補（未決定）

- キーボードの操作（追加・実行・編集・削除）。既存のキー（`r`、`i`、`S` など）と衝突しない割り当てが必要。
- 問題行への User Input の異常終了（RE / TLE）の小さな表示。
- 期待出力の追加（AC / WA の判定）。保存形式の変更を伴う。

## 12. 実装フェーズの分割案 [提案]

複数ソース（M 系）と User Input（U 系）は、それぞれ単独でレビューできる。どちらも `RunRequest`、`attempt_executor.rs`、`test.rs` を変更するので、並行せず順に進める（M2 → U1 の順を推奨。U1 の要求にもソースの識別が必要なため）。

| 段階 | 内容 | 利用者に見える変化 | 主な確認 |
| --- | --- | --- | --- |
| M1 | 命名の解析と連番の計算の純粋関数、単体テスト | なし | 10 章の解析・連番の表 |
| M2 | 要求・Executor・開始ゲート・結果の記録・単一 Contest と Plain Watch・自動表示と Refresh の復元・ヘッダーの省略・R2 の表示 | 単一 Contest で名前付きソースの保存が実行される | 既存の Watch / User Input / スケジューラの全テスト、新しい結合テスト |
| M3 | Cross-Contest Watch の受信・索引・動的エントリ・上限 | Cross-Contest でも新規ファイルを認識 | `workspace_watch.rs` と `watcher.rs` の既存テスト、Windows・macOS の実機、性能の前後比較 |
| M4 | Open Source の一覧と連番の作成 | 別解の作成と選択 | 作成の競合、上書きしないこと、画面のテスト |
| M5 | 提出画面の対象とファイル名の表示 | 提出対象の明示 | INVARIANTS 7 の既存テスト、提出の結合テスト |
| M6 | 文書（`docs/tui.md`、`docs/testing.md`、`docs/templates.md`、INVARIANTS 1・5・7、ARCHITECTURE） | 説明の更新 | `docs/AGENTS.md` の確認手順 |
| U1 | 保存済みの User Input を Samples の attempt で実行 | 保存時に User Input の結果が更新される | 11.4 の取消・再キュー・照合、C++ のコンパイル回数 |
| U2 | キーボード操作などの UI（決定後） | 操作の追加 | 画面のテスト |

## 13. 実装前にユーザーが決定すべき事項

| # | 事項 | 推奨 |
| --- | --- | --- |
| 1 | 名前に使える文字と長さ（ASCII `[A-Za-z0-9_-]`、最大 32 文字、ピリオド不可）。日本語の名前を認めるか | ASCII のみ |
| 2 | `D.cpp` がなく `D.2.cpp` がある場合の新規作成の名前（`D.3.cpp` か `D.cpp` か） | `D.3.cpp`（最大値 + 1） |
| 3 | `D.1.cpp`、`D.02.cpp` の扱い（名前付きとして認識するか、対象外か） | 名前付きとして認識し、連番に数えない |
| 4 | 提出対象の定義（保存または Open Source で最後に選んだソースか、保存したソースだけか） | 保存または Open Source で最後に選んだソース（実行対象・ヘッダーと一致） |
| 5 | 保存・選択がない場合の提出画面（現行の正規ソースの候補か、全ソースの一覧か） | 現行の正規ソースの候補 |
| 6 | 提出画面を開いた後に現在のソースが変わった場合（注意の表示だけか、提出を拒否するか） | 注意の表示だけ（表示中のファイルを提出） |
| 7 | 現在のソースと異なる結果の表示（R1 隠す / R2 ファイル名を明示） | R2 |
| 8 | ヘッダーの言語の欄を残すか、ファイル名の最大幅 | 残す。最大 24 桁で中央を省略 |
| 9 | Open Source の新規作成の操作（新規作成の行で `Enter` も許可するか、`i` だけか） | 両方 |
| 10 | Cross-Contest で画面の再構築後も問題ごとの現在のソースを残すか | 残さない（現行どおり）。必要になれば `TaskResult` に追加 |
| 11 | Cross-Contest の新規ファイルの回収（通知だけ / Rescan 時の列挙を加える）と、Contest あたりのソース数の上限 | 通知 + Rescan 時の列挙、上限 256 |
| 12 | Plain Watch で保存した名前付きソースを実行するか | 実行する |
| 13 | CLI に名前付きソースの指定オプションを追加するか | 今回は追加しない |
| 14 | 正規ソースのリンクの扱い（単一 Contest・CLI は現在リンクを追う）。名前付きソースはリンクを拒否してよいか | 名前付きは拒否。正規ソースの変更は別の課題 |
| 15 | User Input の自動実行の有無と設定（常に有効 / 設定で切り替え）、件数・サイズの上限 | 設定で切り替え、既定は有効、8 件 |
| 16 | User Input の自動実行の契機（保存時だけか、`r` も含めるか） | 両方 |
| 17 | 未保存の編集中データを自動実行しないこと | 自動実行しない |

## 付録: 確認した主なコード位置

- 命名と作成: `workspace.rs:2244` `create_source_file`、`:2262` `source_file_path`、`:2289` `validate_path_component`、`:2322` `validate_workspace_path_component`、`:2458` `validate_contest_index_components`、`commands/create.rs:55`、`tui/mod.rs:1260` `SourceCreator`
- Watch: `commands/watch_source.rs`、`commands/watch.rs:76`、`commands/watch_tui.rs:337`・`:395`、`watcher.rs:69`・`:120`・`:204`・`:349`・`:733`
- Cross-Contest: `commands/workspace_watch.rs:138` `SaveReceipt`、`:816` `SourceEntry`、`:1452` `advance_recovery`、`:1504` `source_event`、`:1741` `admit`、`:2240` `reconcile`、`:2461` `add_contest`、`:2658` `take_baseline`、`workspace.rs:606`・`:630`
- 実行: `tui/message.rs:124`・`:145`・`:161`・`:246`・`:345`、`commands/attempt_executor.rs:242`、`commands/test.rs:325`、`commands/user_input_run.rs:20`、`commands/stress.rs:233`、`commands/run_scheduler.rs:104`
- 状態と表示: `tui/app.rs:22`・`:549`・`:2250`・`:2254`・`:2292`・`:2340`・`:2344`・`:2400`・`:2511`・`:2550`、`tui/app/execution.rs:26`・`:71`・`:101`、`tui/app/user_input_run.rs:119`・`:223`、`tui/run_results.rs:48`・`:250`、`tui/view.rs:1098`・`:1753`・`:1849`・`:2411`
- Open Source・Submit・Refresh: `tui/mod.rs:256`・`:282`・`:332`・`:432`・`:501`・`:574`・`:754`・`:772`・`:1443`・`:2658`、`commands/submit.rs:117`・`:270`・`:334`・`:436`、`tui/submission.rs:592`、`commands/source.rs:94`
- User Input: `user_input.rs:301`・`:626`、`tui/mod.rs:4664`・`:4752`・`:4781`・`:5010`、`tui/app.rs:1421`・`:1470`
