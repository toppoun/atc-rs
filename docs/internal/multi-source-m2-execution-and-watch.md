# 複数ソース対応 M2: 実行対象の明示と通常 Watch への接続

開発者向け。2026-12-09 に M1 のコミット `bf3c0b1` の上で実装した M2 の記録と、実装上の契約です。2026-12-10 の独立レビューの指摘（High 2 件、Medium 4 件、Low 2 件）への対応を反映しています。対応は [17 章](#17-独立レビューへの対応2026-12-10) と [18 章](#18-最終独立レビューへの対応)に記録しています。命名規則そのものは [M1 の記録](multi-source-m1-source-name.md)、背景と M3 以降の構想は[調査](multi-source-and-user-input-study.md)を参照してください。調査の提案と、M1・この文書で確定した仕様が異なる場合は、確定した仕様が優先します。

M2 の結果、Cross-Contest Watch が無効な TUI Watch と `atc watch --plain` で、`D.2.cpp`、`D.retry.cpp`、`D.2.py` などを保存すると、そのファイル自体を実行します。同じ問題の別解ソースにも Sample Test、Debug、Stress、User Input を使えます。

## 1. 範囲

| 区分 | 内容 |
| --- | --- |
| M2-A | `RunRequest` が `SourceName` を持つ。言語はそこから取る。`RunTarget`・スケジューラ・世代は変えない |
| M2-B | Executor が実行直前にソース名を登録世代のラベルで読み直し、ファイルを確認したパスを Sample Test・User Input・Stress に渡す。CLI の `atc test`・`atc stress` は正規ソースを明示する |
| M2-C | `SourceState { path, name }`、選択の更新経路の整理、実行結果のソース名の記録と R1 の表示、User Input の開始ゲートのソース単位化、Refresh の復元 |
| M2-D | 通常 Watch（Cross-Contest 無効時の TUI）と Plain Watch が命名規則で保存を認識する |
| 対象外 | M3 の Cross-Contest Watch の動的なソース索引、M4 の Open Source の一覧と連番の作成、M5 の提出対象、U1・U2 の User Input の改善、永続的な管理情報、ソースごとの結果履歴、CLI のオプション追加、大きな TUI の変更 |

## 2. 型と API

| 項目 | 内容 |
| --- | --- |
| `RunRequest.source: SourceName`（[message.rs](../../src/tui/message.rs)） | 発行時点で確定した具体的なソース。`pub(crate)`。`language()` は `source.language()`。`language` フィールドは削除し、言語を二重に持たない。ソースの内容は持たない |
| `source_name::primary_source_name(labels, index, language)` | `<index>.<extension>` を組み立てて同じ規則で解析し、`index` の正規ソースのときだけ返す。CLI と Cross-Contest の索引が正規ソースを明示するのに使う |
| `RunGeneration::request`、`RunRequest.source_lifetime` | 世代・task ID・ファイル名で実行要求の有効期間を共有する。削除後の要求は新しい有効期間を使う（6 章） |
| `SourceName::is_primary()` | 正規ソースかどうか |
| `workspace::check_source_file(destination, labels, name) -> io::Result<SourceFileCheck>`（[workspace.rs](../../src/workspace.rs)） | 認識時と実行直前のファイルの確認（5 章）。結果は `Runnable`・`Missing`・`StressHelper`。通常ファイルでない別解は `Err` |
| `safe_file::RegularFileId`、`regular_file_id_at`、`followed_regular_file_id` | 通常ファイルの実体の比較用。候補はディレクトリからリンクをたどらず、ブロックせずに 1 回だけ開き、Helper のパスはリンクをたどって調べる（10 章）。Stress Helper の別名の判定だけに使い、既存の置換・保全処理の識別子（`FileIdentity`）は変えていない |
| `SourceState`（[app.rs](../../src/tui/app.rs)） | フィールドは非公開。`SourceState::new(path, name)` はパスのファイル名とソース名が一致するときだけ値を返す。`path()`・`name()`・`language()` |
| `WatchApp::source_saved` / `source_opened` | 保存（リビジョンを進め、呼び出し側が実行する）と、開くだけ（実行しない、保存として扱わない）。旧 `source_changed` / `select_source` はテスト用の正規ソースのフィクスチャとして残し、問題のラベルと一致しない呼び出しはテストを失敗させる |
| `WatchApp::source_removed(problem, path, name) -> Option<SourceRemoval>` | 選択の解除（パスとソース名が選択中のものと一致するときだけ）、実行中の Stress の取消、終了済みの結果の無効化を、それぞれのソース名で別々に判定する（6 章）。`SourceRemoval` は呼び出し側が送るコマンドの材料（`retired_before`、`changed`） |
| `RunState.source` / `StressState.source` / `UserInputRunState.source` | 実行したソース。`language()` はそこから取る |
| `CaseState.source` | 行の結果が Sample Test 自身のものでないときの実行元。Stress の失敗が保存反例の行に書いた判定・実出力・標準エラーは、その Stress のソースに属する。`None` は `RunState.source` に属する |
| `ExecutionState::source_removed(&SourceName)`、`RunResults::source_removed(target, source)`、`RunView::source_removed(task_id, source)` | 削除されたソースの Sample Test・行・Stress を、画面・結果ストアの両方で無効化する。ほかのソースの状態と、問題共通の保存反例は残す |
| `ProblemState::other_source` | 実行・結果のソースが選択中のソースと違う（選択がない場合を含む）ときにそのファイル名を返し、ヘッダーと詳細の表示に使う |
| `UserInputRunStartGate` | 現在のソースを `Option<SourceName>` で持つ。`select_source(&SourceName)`、`display_source(&SourceName)`、`remove_source(&SourceName)`、`start_if_current(revision, &SourceName, start)`（8 章） |
| `RunWorkerCommand::SourceRemoved { target, source, retired_before }` | 呼び出し側がストアで失効を確定した後に送る。ワーカーは対象ソースの失効済み待機要求を除き、起動済み Stress を取り消す。選択中のソースを削除した場合は User Input のリビジョンの下限も進める |
| `Message::SourceChanged` / `SourceRemoved`、`Message::WorkspaceSource` / `WorkspaceSourceRemoved` | 保存・削除を具体的なソース名で伝える |
| `watch_source::ContestSources`（[watch_source.rs](../../src/commands/watch_source.rs)） | Contest ディレクトリとラベルを持ち、`classify(path)` で通知のパスを問題とソース名に対応付け、`check` / `is_runnable` でファイルを確かめる |
| `WatchedSource.name`、`SourceEntry.name`、`SaveReceipt.name`、`SavedSource.name` | Cross-Contest Watch の索引は正規ソースを `SourceName` で明示する |

## 3. 実行要求から実行まで

```text
保存の通知 / r / S / User Input の Run
  → WatchApp が選択中の SourceState から RunRequest { run_id, target(問題), source: SourceName, debug, kind }
  → RunWorker / RunScheduler（問題単位。最新要求が勝つ・取消・先取りと再キュー）
  → AttemptExecutor::spawn
       1. RunScope（Contest と世代）を照合
       2. task ID から問題を特定
       3. RunContext::revalidate（メタデータ・振り分け・ディレクトリの実体）
       4. RunContext::resolve_source
            parse_source_name(登録世代のラベル, file_name) == request.source
            かつ source.index() == 問題のラベル
            Workspace Watch 時は source_stamp（リンクを拒否、表記の一致、ディレクトリの実体）
            check_source_file（5 章）
       5. destination.join(file_name) を
            Sample Test → test_problem_with_cancel
            User Input → user_input_run::run
            Stress     → stress::build_request の candidate_source
```

- 要求を発行する経路は `WatchApp::queue_run`・`queue_stress`・`enqueue_user_input_snapshot`（選択中のソース）と、Cross-Contest Watch の `admit`（索引の正規ソース）です。ファイル名を推測・再構築して実行対象を決める経路はありません。
- 再キューは元の要求をそのまま使うので、ソースも元のままです。再キューの時点で別のソースが選ばれていても置き換えません。同じ問題で別のソースを保存すれば、新しい要求が既存の規則で古い要求を取り消します。
- 3 で失敗すると Executor は従来どおり世代を古いものとして扱います。4 の失敗はその要求の失敗（`RunFailed`）で、ほかのソースへフォールバックしません。
- `RunContext` のラベルは登録世代のメタデータで、3 の再検証が現在のメタデータとの一致を保証します。単一 Contest の TUI はメタデータの変更（Refresh）でセッションと世代を作り直します。

## 4. 各実行経路

| 経路 | 実行するソース | 備考 |
| --- | --- | --- |
| Sample Test（保存・`r`） | 要求のソース | |
| Debug 有効時の Sample Test | 要求のソース | C++ だけ。`debug.hpp` の共有キャッシュは内容が固定で、ソースに依存しない |
| Stress | 候補は要求のソース | 生成器と愚直解は問題ごとの `<index>_gen.py`・`<index>_brute.py` のまま |
| User Input（手動の Run、保存時の Run） | 要求のソース（選択中のソース） | 保存時の自動実行は U1 |
| `atc test`・`atc stress` | 正規ソース | `primary_source_path` で正規ソースを明示する。引数と動作は変えていない |
| `atc watch --plain` | 保存したファイル | 5 章 |
| Cross-Contest Watch | 正規ソース | 索引が正規ソースを `SourceName` で明示する。正規ソース以外は M3 |

コンパイル結果は attempt ごとの一時ディレクトリ（`tempfile::tempdir`）に作り、Stress の候補も実行ごとの一時ディレクトリでコンパイルします。キャッシュはないので、同じ言語の別のソースと成果物を共有しません。Python はスクリプトを直接実行します。

## 5. ファイルの確認（`check_source_file`）

| ソース | 確認 |
| --- | --- |
| 正規ソース | 従来どおり `Path::is_file()`（リンクを追う）。既存の互換性を保つ |
| 連番・名前付き | Contest ディレクトリをリンクをたどらずに開き、エントリが通常ファイルであること（シンボリックリンク、Windows の reparse point、ディレクトリなどは `Err`）、ディレクトリの一覧に同じ表記の名前があること、Python なら、どのラベルの Stress Helper のパスもリンクをたどって同じ実体に届かないこと（10 章） |

この確認は Watch の認識時と Executor の実行直前の両方で行います。Cross-Contest Watch 有効時の Executor は、加えて従来の `source_stamp`（リンクの拒否と登録時のディレクトリ実体の照合）を行います。

**保証しない範囲** — 確認の後、コンパイラやインタープリタはパスを開き直します。その間にファイルがシンボリックリンクなどへ置き換えられても検出しません。ソースの内容を固定しないのは従来どおりです（[ローカル実行の調査](local-source-execution-study.md)）。正規ソースは従来どおりリンクを追います。

## 6. ソースの状態と遷移（M2-C）

`ProblemState.source: Option<SourceState>` が問題ごとの選択中のソースです。`SourceState::new` でパスとソース名の一致を、`WatchApp` の各入口でソース名のラベルと問題のラベルの一致を確かめます。言語は `SourceName` からだけ取ります。

| 契機 | 入口 | 選択 | リビジョン | 実行 |
| --- | --- | --- | --- | --- |
| 選択中のソースの再保存 | `source_saved` | 変わらない | 進む | する（従来どおり） |
| 別のソース（新規作成を含む）の保存 | `source_saved` | 保存したファイル | 進む | する |
| Open Source で別のソースを開く | `source_opened` | 開いたファイル | 進む | しない |
| 選択中のソースを開き直す | `source_opened` | 変わらない | 変わらない | しない |
| 選択中のソースの削除・通常ファイルでなくなる | `source_removed` | なし | 進み、それ以前を失効 | しない（ほかのソースへ切り替えない） |
| 選択していないソースの削除 | `source_removed` | 変わらない | 変わらない | そのソースの attempt と結果だけを無効化（下の表） |
| rename（`D.2.cpp` → `D.retry.cpp`） | 旧名の `source_removed`、新名の `source_saved` | 新しい名前 | 進む | 新しい名前で実行 |
| Cross-Contest の保存（正規ソース） | `workspace_source` | 保存したファイル | 監視側が進める | 監視側が要求を送る |
| Cross-Contest の自動表示 | `select_saved_source` | 受付のファイル | 表示用に現在値を読む | しない |
| Refresh 後の復元 | `RefreshResumeState::apply` → `source_opened` | 同じファイル名を新しいラベルで読み直し、同じ問題のソースで実行できるときだけ復元 | 新しい世代で進む | しない |

**削除の失効境界** — 監視側が削除を認識したとき、対象の Contest 世代・task ID・ファイル名の、発行済み要求が共有する有効期間を終わらせます。選択の解除は選択中のファイルを削除した場合だけです。

| 削除 | 選択中 | 実行中 | 結果 |
| --- | --- | --- | --- |
| `D.cpp` | `D.cpp` | `D.py` | 選択を解除し、`D.cpp` の要求・結果を失効。`D.py` の実行と報告は続く |
| `D.py` | `D.cpp` | `D.py` | 選択はそのまま。`D.py` の要求・結果を失効し、Stress を取り消す |
| `D.cpp` | `D.cpp` | `D.cpp` | 選択解除と `D.cpp` の失効。Stress は取り消す |
| `D.retry.cpp` | `D.cpp` | `D.py` | `D.retry.cpp` だけの失効をワーカーに通知し、選択と実行は保つ |

- 発行は実行種別にかかわらず `RunGeneration::request` を通ります。`RunId` は同じ世代で単調に採番し、要求とイベントの順序・同一性の照合に使います。削除前後の判定には、同じソースの発行と削除を同じロックで直列化する有効期間を使います。再キューは元の期間を保持し、同名再作成後の新しい要求は新しい期間を得ます。
- 単一 Contest は `RunView::source_removed`、Cross-Contest Watch は `RunResults::source_removed` を呼びます。結果ストアのロック内で、受付前の要求も失効させ、受付済み・終了済みの結果を対象ソース単位で消します。ワーカーは同じストアロックの内側で有効期間と受付順を確認し、スケジューラのキューの置換、他 attempt の取消の確定、結果の登録までを行います。失効が先なら、拒否した要求は既存のキューや実行を変更しません。遅延イベントは現在の RunId と受付済み状態を照合します。画面の再購読もこのストアから始まります。
- 有効期間、保持結果、選択に変更があれば、Cross-Contest Watch はワーカーへ SourceRemoved を送ります。通常 TUI の削除通知も同じコマンドを送ります。ワーカーは失効した待機要求を取り除き、既に選ばれた要求も物理起動の境界で照合します。Cross-Contest Watch は現在のパスの検査で欠損を観測すると、基準指紋が空でも有効期間を終わらせ、同じ登録世代・パスの待機保存を捨てます。通知処理時にファイルが存在すれば保存として扱います。検査エラーは再試行し、削除は保存のサンプル検査や受付枠を待ちません。
- 起動済み Sample の物理取消は追加していません。起動済み User Input の取消・join の管理も従来どおりです。削除対象の Stress は取り消します。他のソースの要求・結果と、問題共通の保存反例は保ちます。
- 世代内の索引は有効期間への弱参照だけを持ち、削除時にそのキーを外します。残った失効情報は旧要求の最後の参照がなくなった時点で解放されます。新規キーを登録するときは参照が尽きたキーを除き、世代の終了時は索引も解放します。削除履歴の永続化はありません。

**4 つの区別** — 選択中のソースは `ProblemState.source`、実行要求のソースは `RunRequest.source`、実行結果のソースは `RunState.source` など、最後に保存したソースは M2 では記録しません。保存は `source_saved` と `workspace_source` だけから入り、開く操作は `source_opened` と `select_saved_source` に分かれています。M5 で「最後に保存したソース」が必要になれば、前者だけで記録できます。

Refresh の復元はセッション内のメモリだけで行い、永続的な記録は追加していません。Contest の切り替えや起動し直しでは、従来どおり選択は残りません。

## 7. 実行結果の整合性（R1）

- 結果ストアは世代・task ID・RunId・受付状態でイベントを照合します。画面の latest_execution_id は最後に投影した受付済みの RunId です。発行から受付までの仮の待機表示には、その要求の RunId と有効期間を保持します。期間を失った待機表示はストアの有効な状態で置き換え、選択が解除された場合は現在の選択で再投影します。受付済みの投影順、R1、User Input のソースリビジョンの照合は引き続き適用します。
- `RunState`・`StressState`・`UserInputRunState` は実行したソース名を持ちます（結果ストアと画面の両方）。
- 画面は、ソースが選択されているとき、ほかのソースの**終了済み**の Sample Test・Stress の結果を投影から外します（`hide_results_of_other_sources`）。結果ストアの更新の適用時、選択の変更時、個々のイベントの適用時に行います。
- **問題共通の情報とソース固有の結果** — 保存反例の入力と期待出力（`saved_stress_case`）とケースの配置は問題共通で、どのソースを選んでも残ります。判定・実行時間・実出力・標準エラーはソース固有です。Stress の失敗が保存反例の行に書いた結果は `CaseState.source` で Stress のソースに属し、Sample Test のソース（`RunState.source`）とは別に照合します。Sample Test が未実行（`RunState.source` が `None`）でも、行ごとの照合で隠します。ほかのソースの Sample Test を隠すときも、選択中のソースの Stress が書いた行は残します。反例の保存とファイルの形式は変えていません。
- **実行中・待機中の attempt は終了まで表示します**。Open Source で別のソースに切り替えたときに、実行中の Stress を見えなくすると取消の操作ができなくなるためです。終了した時点で結果は消えます。保存による切り替えでは新しい要求が古い要求を取り消すので、この状態は Open Source での切り替えのときだけ起こります。ほかのソースの Stress が実行中のまま別のファイルを開いた場合は、Stress の表示を保ちます。追跡していた結果が終了・取消・削除で表示対象から外れたら Samples に戻り、ケース選択と詳細スクロールを再調整します。同じソースの結果を確認する Stress 表示は維持します。
- **実行元の表示** — 実行・結果のソースが選択中のソースと違う場合（選択がない場合を含む）、ヘッダーの状態の前にそのファイル名を付けます。例: `abc484 │ D.2.cpp │ C++ │ DEBUG OFF │ D.cpp: Compiling...`、`… │ STRESS D.cpp: 42...`、選択がない画面の `… │ - │ - │ … │ D.cpp: 3/3 AC`。一致する場合の表示は従来どおりです。状態より前に置くので、狭い端末で右側が切れてもファイル名は残りやすくなります。詳細の表示にも `source     D.cpp` の行を加えます（Sample Test・Stress・User Input）。保存反例は判定や出力を表示する場合に実行元を出します。Stress の行は `CaseState.source`、Sample による再実行は `RunState.source` を使います。入力と期待出力だけの行には実行元を表示しません。Stop Stress は実行元にかかわらず実行中の Stress に効きます。
- ソースが選択されていない画面（Cross-Contest の表示の作り直し直後など）では、従来どおり最新の結果を復元し、上の規則で実行元のファイル名を表示します。
- User Input の結果は、ソースリビジョンが画面の現在の値と一致する場合だけ表示します。ソースが選択されているときは、さらにソース名が一致する場合だけです。選択がない画面では、同じリビジョンの結果を復元し、詳細に実行したファイル名（`source` の行）を表示します（`a_restored_user_input_result_with_nothing_selected_names_its_file`）。
- ソースごとの結果の履歴やキャッシュは追加していません。ストアは問題ごとの最新の状態だけを持ち、`D.cpp` に戻しても以前の結果は戻りません（ストアの最新が `D.cpp` のもので、画面が作り直された場合は表示されます）。

例: `D.cpp` を実行中に `D.2.cpp` を保存すると、`D.2.cpp` の要求（新しい `RunId`）が同じ問題の `D.cpp` の要求を取り消します。`D.cpp` の結果が遅れて届いても、`RunId` が古いので画面にもストアの最新にも反映されません（`a_late_result_of_the_previous_source_is_never_shown_for_the_saved_one`）。

## 8. User Input の開始ゲート

`SourceRevisions` は現在のソースを `Option<SourceName>` で持ちます。`remove_source` は現在のソースとファイル名まで一致するときだけ失効させるので、同じ言語のほかのソース（`D.2.cpp` に対する `D.cpp`）の削除で現在の User Input は失効しません。

`start_if_current(revision, source, start)` は、同じロックの中で次の 3 つをすべて満たすときだけ `start`（物理起動）を呼びます。確認と起動の間に選択の変更が割り込むことはありません（既存の契約）。

1. `revision` が `retired_before` 以上（削除で失効していない）。
2. `revision` が現在のリビジョンと一致する（別のソースへの切り替え、同じソースの再保存、元のソースへ戻った後の古い要求は通らない）。
3. `source`（要求が持つソース）が現在のソースと一致する（`display_source` で同じリビジョンのまま表示が別のソースに変わった場合も通らない）。

通らなかった要求は物理起動せずに取り消し扱いになります（ワーカーの既存の経路）。すでに起動した attempt のキャンセル・join・終了の管理は変えていません。選択中のソース、要求が持つソース、同じソースの異なるリビジョンをそれぞれ区別します。保存時の自動実行やコンパイル結果の共有は U1 で扱います。

## 9. Watch の保存検出（M2-D）

`ContestSources::classify` の手順:

1. 通知のパスの字句上の親が Contest ディレクトリであること（`FileWatcher` は非再帰で、macOS の正規化したルートは元の表記に戻してから届く）。
2. ファイル名を、TUI では起動時の、Plain Watch ではそのバッチで読み直したメタデータのラベルで `parse_source_name` にかける。大小文字を変換しない。UTF-8 でない名前は対象外。
3. ソース名のラベルの問題を特定する。

続いて `check_source_file` でファイルを確かめます。TUI は実行できれば `SourceChanged`、そうでなければ `SourceRemoved` を送ります（削除されたファイルの要求・結果を失効させ、選択中なら選択を解除する）。Plain Watch は実行できないものを読み飛ばします。

既存の仕組みはそのまま使います。150 ms の集約と、同じパスの通知を最後の順にまとめる処理、rename の旧パスと新パスの両方の処理、監視の登録（Contest ディレクトリ単位で、ファイルごとの登録はない）です。全ディレクトリを走査するポーリングは追加していません。

| 事象 | 結果 |
| --- | --- |
| 既存ソースの保存、新しい別解の作成 | 保存として認識し、そのファイルを実行 |
| 同じファイルの連続保存 | 同じ窓なら 1 回。窓をまたげば保存ごと（従来どおり） |
| 複数ソースの連続保存 | TUI: 集約した通知の順（最後の通知の順）に要求を送り、同じ問題ではスケジューラの規則で最新の要求が勝つ。Plain Watch: 集約したパスを並べ替えて（パスの順）、それぞれを同期で実行する。取り消しはなく、すべて実行する（従来どおり） |
| 削除、rename の旧名 | `SourceRemoved`。削除されたファイルの要求・結果を失効 |
| エディタの一時ファイル（`D.cpp~`、`.D.2.cpp.swp`、`D.2.cpp.tmp`、`#D.2.cpp#` など） | 命名規則に合わないので無視 |
| 未知のラベル（`E.2.cpp`）、大小文字の違い（`d.2.cpp`） | 無視 |
| Stress Helper（`D_gen.py`、ラベル `A.2` の `A.2_gen.py`） | M1 の規則で対象外 |
| Stress Helper の別名（10 章） | 実行しない（TUI では削除と同じ扱い） |
| サブフォルダや Contest 外のファイル | 無視 |
| ディレクトリ・シンボリックリンク・reparse point の別解 | 実行しない（TUI では削除と同じ扱い） |
| ピリオドを含むラベル（`A`、`A.2`） | `A.2.cpp` は `A.2` の正規、`A.2.3.py` は `A.2` の連番、`A.3.cpp` は `A` の連番 |
| 古いセッション・世代からの通知 | 単一 Contest はセッションごとのチャネルで切り離される（既存）。Plain Watch は世代を持たない |

Plain Watch と TUI は同じ `ContestSources` を使い、命名規則と確認の処理を共有します。

## 10. Windows と macOS のファイルシステムの違い

- **解析** — M1 の完全一致の規則のままです。ファイル名を小文字にしません。
- **表記** — 大小文字を区別しないボリュームでは、`D.2.cpp` のパスで `d.2.cpp` を開けます。別解は、ディレクトリの一覧に要求と同じ表記の名前があることを確かめます（`open_watched_source_parent` と同じ方法）。正規ソースは従来どおり `is_file()` です。
- **Stress Helper の別名** — ラベル `A` と `A.2` があるとき、`A.2_GEN.py` は `A` の名前付きソースとして解析されます。大小文字を区別しないボリュームでは、Stress が `A.2_gen.py` として開くファイルと同じです。`check_source_file` は、Python の別解について、すべてのラベルの Helper のパスがリンクをたどって届くファイルの実体を、別解の実体と比べ、同じなら除外します。OS 名からは判断しないので、大小文字を区別するボリュームの別個のファイルは除外しません。ASCII 以外の大小文字の違い、ハードリンク、Helper のパスにあるシンボリックリンクも同じ実体として扱います。正規ソースは対象外で、M1 の正規ソース優先の互換性（ラベル `A_gen` の `A_gen.py`）を保ちます。ファイル名の比較で実体の比較を代用しません。
- **実体の比較の手順** — Helper のパスはそれぞれ 1 回だけ調べます。Unix は `stat`（リンクを追う）で device と inode を読み、ファイルを開きません。Windows は属性の読み取りだけの権限と全共有でハンドルを開き、ハンドルで種類と識別子を読みます。存在しないパスと通常ファイルでないものは「同じではない」で、そのほかのエラーは `Err`（実行を許可しない）です。候補は、最初に存在する Helper が見つかったときに 1 回だけ、Contest ディレクトリからリンクをたどらず、ブロックせずに開き、ハンドルで通常ファイルであることと識別子を確かめます。候補を開く回数は Helper の数によらず 0〜1 回です。ハンドルは比較の後に閉じます。
- **Unix の非ブロッキング** — Helper のパスは開かないので、FIFO に置き換えられても検査は止まりません。候補は `O_NONBLOCK` と `O_NOFOLLOW` で開き、FIFO などに置き換わっていればハンドルの種類で拒否します。解消したのはこの検査自体のブロックだけで、検査の後にコンパイラやインタープリタがパスを開き直すときの置き換え（TOCTOU）は解消していません。
- **Windows のファイル識別子** — `GetFileInformationByHandleEx(FileIdInfo)` の 64 ビットのボリュームシリアルと 128 ビットのファイル ID を使います。無効な引数・未対応・無効な関数のエラーの場合に限り、同じハンドルの `GetVolumeInformationByHandleW` でファイルシステムを確認します。一意な 64 ビットの番号を使える NTFS でのみ、従来の番号とボリュームシリアルを使います。ReFS・FAT 系・未知のファイルシステム、ファイルシステム情報の取得失敗、その他の API エラーは検査エラーです。異なる方式の ID と、成功応答の全ゼロの 128 ビット ID は比較不能として別解の実行を拒否します。全ゼロの場合に 64 ビットへ切り替えません。[MS-FSCC の FileIdInformation](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-fscc/e4185a8a-ed8d-4f98-ab55-ca34dc8916e6) は、128 ビット ID 未対応の場合の全ゼロフィールドを無視するよう定めています。既存の置換・保全・スナップショットの `FileIdentity` と依存関係は変えていません。根拠は [Win32 のファイル情報](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/ns-fileapi-by_handle_file_information) と [MS-FSCC の対応表](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-fscc/d4bc551b-7aaf-4b4f-ba0e-3a75e7c528f0)です。
- **リンクとファイルの種類** — 別解はリンクをたどらずに種類を調べ、Windows では `FILE_ATTRIBUTE_REPARSE_POINT` も拒否します（`safe_file::regular_file_exists_at`）。
- **UTF-8 でない名前** — 解析で対象外になります。

## 11. Cross-Contest Watch との境界

| M2 で変えたこと | M3 に残すこと |
| --- | --- |
| `RunRequest`・`Message`・`SaveReceipt`・`SavedSource` の型の変更。索引の `SourceEntry` と `build_watched_sources` が正規ソースを `SourceName` で明示する。開始ゲートの選択・失効をソース名で行う。索引済みのソースの削除では、現在のソースでなくても `SourceRemoved` を送り、そのソースの結果の無効化と Stress の取消を行う（ほかのソースの Stress は続く。`removing_a_source_stops_only_its_own_stress_across_contests`） | 動的なソース索引、未知のファイル名の通知の受付（受信箱は既知のパスとの完全一致のまま）、別解の基準指紋、Rescan での新規発見、Contest あたりのエントリの上限、大規模な Workspace での性能の確認 |

Cross-Contest Watch 有効時に `A.2.py` を保存しても、受付も実行もしません（`cross_contest_watch_still_admits_primary_sources_only`）。

## 12. 検証

最初の M2 の実装時の検証です。レビュー対応後の検証は [17.4 節](#174-検証)を参照してください。

Windows 11（NTFS、大小文字を区別しない既定の構成）、Rust のツールチェーンは `Cargo.lock` の固定版で実行しました。Python と g++ が利用でき、シンボリックリンクの作成が許可された環境です。

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功。警告なし |
| `cargo check --locked --no-default-features` | 成功。警告なし |
| `cargo clippy --locked --all-targets --all-features` | 成功。本体のビルドの警告は 12 件で、すべて M1 にもある既存の警告（M1 は 13 件）。新しい警告はない。M1 の 1 件（`commands/stress.rs` の `build_request` の引数の数）は、引数を追加した際に既存の慣例どおり `#[allow(clippy::too_many_arguments)]` を付けたため表示されなくなった |
| M1 の単体テスト（`source_name::`） | 49 件成功（M2 で 1 件追加し、計 50 件） |
| M2 で追加したテスト | 33 件成功 |
| `cargo test --locked --all-features --no-fail-fast` | 13 章。M1 と同じ 8 件だけが失敗（環境の C++ ランタイムとコンソールの Ctrl+C）。M2 による新しい失敗はない |
| `git diff --check` | 成功 |

追加したテスト:

| 観点 | テスト |
| --- | --- |
| 実行要求と Executor（実ファイルで実行し、出力でどのファイルが実行されたかを確認） | [multi_source_tests.rs](../../src/commands/multi_source_tests.rs) の `each_requested_python_source_runs_its_own_file`（正規・連番・名前付き・`A.1.py`）、`same_language_cpp_sources_build_separately`（C++ の 2 ソースを交互に実行）、`names_are_read_again_under_the_registered_labels`（ラベルの追加・削除による再分類）、`a_missing_requested_source_never_falls_back_to_another_source`（未作成と、要求後の削除）、`alternate_entries_that_are_not_regular_files_are_not_run`（ディレクトリ・シンボリックリンク）、`a_linked_primary_source_keeps_running_as_before`、`an_alternate_that_is_a_stress_helper_file_is_not_run`（ハードリンク）、`a_case_alias_of_a_stress_helper_is_excluded_only_where_it_is_the_same_file`、`an_entry_spelled_differently_is_not_the_requested_source`、`user_input_runs_the_requested_source`、`stress_uses_the_requested_candidate_and_the_problem_helpers` |
| 状態と競合 | [app.rs](../../src/tui/app.rs) の `each_save_makes_the_saved_file_the_run_target`、`debug_applies_to_cpp_alternates_and_not_to_python_ones`（Debug の指定。この環境では Debug ビルドの実行ファイルが起動できないため、別解の Debug 実行は要求の段階まで確認）、`resaving_the_same_source_advances_the_revision_and_reruns_it`、`a_source_is_accepted_only_for_its_own_problem`、`opening_another_source_selects_it_without_a_run_or_a_save`、`removing_an_unselected_source_keeps_the_selection_and_its_runs`、`removing_the_selected_source_clears_it_without_falling_back`、`stress_and_user_input_requests_name_the_selected_source`、`a_late_result_of_the_previous_source_is_never_shown_for_the_saved_one`、`stored_results_of_another_source_are_hidden_and_an_active_run_stays_visible`（本物の結果ストアを使う）。[message.rs](../../src/tui/message.rs) の `the_gate_identifies_the_current_source_by_file_and_not_by_language`。[run_scheduler.rs](../../src/commands/run_scheduler.rs) の `a_requeued_request_keeps_its_own_source` |
| TUI | [mod.rs](../../src/tui/mod.rs) の `saving_removing_and_resaving_alternate_sources_through_messages`、`refresh_resume_restores_a_valid_alternate_selection_and_never_falls_back`。[view.rs](../../src/tui/view.rs) の `the_header_names_the_selected_source_file` |
| Watch | [watch_tui.rs](../../src/commands/watch_tui.rs) の `sources_are_recognized_by_name_without_registration`、`a_stress_helper_alias_or_a_link_is_never_reported_as_a_save`、`real_watcher_reports_new_renamed_and_deleted_alternate_sources`（実際の監視で、作成・atomic save・連続保存・rename・削除）。[watch.rs](../../src/commands/watch.rs) の `plain_watch_runs_each_saved_source_by_name_and_skips_the_rest`、`plain_watch_tests_the_saved_file_itself` |
| Cross-Contest の既存動作 | [workspace_watch.rs](../../src/commands/workspace_watch.rs) の `cross_contest_watch_still_admits_primary_sources_only`。`native_save_runs_the_hidden_contest_source_and_samples_without_switching_view` に正規ソースの確認を追加 |
| 命名 | [source_name/tests.rs](../../src/source_name/tests.rs) の `the_primary_source_is_named_through_the_same_rules` |

既存テストの変更は、型の変更に伴う書き換え（言語の代わりにソース名、フィールドの代わりにアクセサー、`test_problem` へのソースのパスの追加）と、M2 の規則で不正になった入力の置き換えだけです。後者は 3 件で、問題 `A` のソースとして `old-session-A.cpp` のような名前を渡していた古いセッションのテスト（ファイル名を `old-session/A.cpp` に変更）、`unexpected-location.py` を正規ソースとして選んでいたテンプレートのテスト（`unexpected-location/A.py` に変更）、機械的な書き換えで問題 `B` のソース名を誤った 1 件です。アサーションは弱めていません。

## 13. 回帰の結果

フィルターなしの `cargo test --locked --all-features --no-fail-fast` を、同じ Windows 環境で M1（`bf3c0b1` を `git archive` で展開し、別のターゲットディレクトリでビルド）と M2 の作業ツリーで実行しました。

| 対象 | 本体の単体テスト | 統合テスト（`tests/`） | 失敗したテスト |
| --- | --- | --- | --- |
| M1 | 2,410 成功、4 失敗、15 無視 | 88 成功、4 失敗 | 8 件 |
| M2 | 2,443 成功、4 失敗、15 無視 | 88 成功、4 失敗 | 8 件（M1 と同じ名前の集合） |

単体テストの差の 33 件は M2 で追加したテストです。両方で失敗した 8 件は次のとおりで、M2 の変更とは関係しません。

| テスト | 失敗の内容 |
| --- | --- |
| `commands::tests::debug_cpp_build_resolves_embedded_header_and_reports_debug_stderr_after_ac`、`debug::tests::embedded_header_formats_acl_modints_in_both_include_orders`、`debug::tests::embedded_header_preserves_stream_state_and_formats_new_types`、`tests/verdict_exit_cli.rs` の `cpp_debug_assertion_is_reported_as_re_with_stderr_in_test_and_stress` | Debug ビルドの実行ファイルが `0xC0000139`（DLL のエントリポイントが見つからない）で終了する。この環境の C++ ランタイムの問題 |
| `commands::batch::tests::windows_console_ctrl_c_during_discovery_diagnosis_and_replacement`、`tests/batch_cli.rs` の `windows_interrupt::` の 3 件 | コンソールへの Ctrl+C の送信を使うテスト。この実行環境のコンソールでは成立しない |

前回の M1 の検証で記録された Windows の 163 件の失敗は、今回の環境では再現しませんでした（同じ条件の M1 でも 8 件）。

`git diff --check` は成功しました（新しいファイルも確認）。

**テストの検出力** — 次の変更を一時的に入れて、対応するテストが失敗することを確かめました。どの場合も、元のファイルに戻ったことを SHA-256 の比較で確認しています。

| 一時的な変更 | 失敗したテスト |
| --- | --- |
| Executor が要求のファイル名ではなく `<index>.<extension>` を実行する | `each_requested_python_source_runs_its_own_file`、`same_language_cpp_sources_build_separately`、`user_input_runs_the_requested_source`、`stress_uses_the_requested_candidate_and_the_problem_helpers`、`a_missing_requested_source_never_falls_back_to_another_source` |
| Executor の読み直しで、解析できれば一致とみなす | `names_are_read_again_under_the_registered_labels` |
| Stress Helper の実体の比較をしない | `a_case_alias_of_a_stress_helper_is_excluded_only_where_it_is_the_same_file`、`an_alternate_that_is_a_stress_helper_file_is_not_run`、`a_stress_helper_alias_or_a_link_is_never_reported_as_a_save` |
| 表記の一致を確かめない | `an_entry_spelled_differently_is_not_the_requested_source` |
| 開始ゲートを言語で照合する | `the_gate_identifies_the_current_source_by_file_and_not_by_language` |
| `WatchApp::source_removed` を言語で照合する | `removing_an_unselected_source_keeps_the_selection_and_its_runs` |
| R1 の隠す処理をしない | `opening_another_source_selects_it_without_a_run_or_a_save`、`stored_results_of_another_source_are_hidden_and_an_active_run_stays_visible` |
| Watch が正規ソースだけを認識する | `plain_watch_runs_each_saved_source_by_name_and_skips_the_rest`、`plain_watch_tests_the_saved_file_itself`、`sources_are_recognized_by_name_without_registration`、`a_stress_helper_alias_or_a_link_is_never_reported_as_a_save`、`real_watcher_reports_new_renamed_and_deleted_alternate_sources` |

実際のファイル監視を使う `watch_tui.rs` の `real_watcher_` で始まる 2 件（既存 1 件と追加 1 件）と、Executor のテスト 11 件を 10 回続けて実行し、すべて成功しました。

## 14. 確定仕様からの変更と設計上の判断

| 項目 | 判断 | 理由 |
| --- | --- | --- |
| R1 の対象 | 終了済みの結果だけを隠し、実行中・待機中の attempt は終了まで表示する | Open Source での切り替え時に、実行中の Stress（回数無制限を含む）を見えなくすると取消できなくなる。結果は終了時に隠すので、ほかのソースの AC・WA が残ることはない |
| ソースが選択されていない画面 | 従来どおり最新の結果を表示する | Cross-Contest の表示の作り直しで結果を復元する既存の契約を保つ |
| Stress Helper の別名の除外 | Watch の認識時に加え、Executor の実行直前にも行う | 同じファイルの確認を両方で共有し、認識後の置き換えにも備える |
| 実行できない別解の通知（TUI） | `SourceRemoved` として送る | リンクなどに置き換わったファイルの要求・結果を失効させる。選択中のファイルなら選択も解除する |
| `SourceState` の旧 API | テスト用のフィクスチャとして残し、問題のラベルと一致しないときはテストを失敗させる | 既存の 100 件を超えるテストの意味を変えずに、本番の入口（`source_saved` / `source_opened`）を通す |
| 利用者向けの文書 | [テストと Watch](../testing.md) に、別解の命名、保存したファイルの実行、未対応の範囲（Cross-Contest、CLI、Open Source、提出）を追記 | 利用者に見える動作が変わるため（AGENTS.md）。一覧・作成・提出は後の段階 |

調査文書の R2（一致しない結果にファイル名を明示）ではなく、指示どおり R1 を採用しています。

## 15. 未検証事項と制限

この章の検証環境は初回 M2 実装時のものです。最終対応時の検証は [18 章](#18-最終独立レビューへの対応)を参照してください。

- macOS と Linux では実行していません。macOS の FSEvents での rename・atomic save、大小文字を区別しない APFS での別名の除外、大小文字を区別するボリュームで `A.2_GEN.py` を実行する分岐（このテストは Windows では大小文字を区別しない分岐だけを通った）は未確認です。
- Windows の大小文字を区別するディレクトリ（`fsutil file setCaseSensitiveInfo`）、8.3 形式の短い名前での通知、ReFS・ネットワークドライブは確認していません。通知のファイル名は OS が報告した表記をそのまま解析するので、短い名前で通知された場合は認識しません。
- シンボリックリンクのテストは、作成が許可された環境でだけ実行されます（許可がなければ省略して標準エラーに出力する）。今回の Windows 環境では作成でき、実行されました。
- 別解の C++ を Debug で実際にコンパイル・実行する経路は、この環境の Debug ビルドが起動できない（13 章の既存の失敗と同じ原因）ため、要求の `debug` の値までしか確認していません。Executor は `debug` を変えずに、確認したパスとともに Sample Test・User Input・Stress へ渡します。
- 5 章の確認と実行の間の置き換え（TOCTOU）は検出しません。
- 別解の確認は Contest ディレクトリをリンクをたどらずに開くので、Contest ディレクトリ自体がシンボリックリンクや junction の場合、別解は実行できません（正規ソースは従来どおり実行できる）。安全側に失敗させる判断で、この構成は試していません。
- マージツールなどが作る `D.orig.cpp`、`D.bak.cpp` は名前付きソースとして保存時に実行されます（M1 の記録の 12 章）。
- Open Source で別のソースに切り替えたとき、前のソースの実行中の attempt は終了まで表示されます（14 章）。ヘッダーと詳細には実行元のファイル名が付きます。
- 削除されたソースの Sample Test は、取消のコマンドが従来からないため、起動済みなら物理的には最後まで動きます（結果は画面とストアの両方で無効化され、表示されない）。
- Unix の FIFO を使うテスト（`safe_file::tests::a_fifo_never_blocks_a_file_identity_check`）は Unix でだけコンパイル・実行されます。Windows では NOT RUN で、コンパイルもこの環境では確認していません。次の macOS のレビューで実行する項目です。
- ReFS での 128 ビットのファイル ID の比較は実機で確認していません（NOT RUN）。NTFS で通ったことは ReFS の対応の根拠にしていません。`FileIdInfo` が使えないボリュームでの動作も実機では確認していません（NOT RUN）。
- 単一 Contest の TUI のラベルはセッションの開始時のものです。メタデータの外部変更は Executor の再検証で実行を止め、Refresh でセッションを作り直すまで新しいラベルでは認識しません（従来の契約と同じ）。

## 16. M3 以降への申し送り

- **M3** — `WorkspaceInbox::record` は既知のパスとの完全一致のままです。Contest ディレクトリごとのラベル集合で `parse_source_name` を呼ぶ場合は、M1 の記録の 10 章の割り当ての注意があります。`SourceEntry.name` はすでに `SourceName` を持つので、動的なエントリもこの形で作れます。開始ゲートと `admit` はソース名で動くようになっています。`check_source_file` は Workspace Watch のディレクトリ実体を照合しないので、Cross-Contest では従来の `watched_source_stamp` と組み合わせてください（Executor はそうしている）。Stress Helper の別名の除外は `check_source_file` にあり、受信箱のロックの外で行う必要があります（I/O を伴う）。
- **M3 の性能** — 次は今回扱っていません。(1) `build_watched_sources` は問題ごと・言語ごとに `primary_source_name` を呼び、そのたびにラベル全体をたどるので、正規名の一覧の構築は問題数 P に対して O(P²)。(2) Cross-Contest の Executor は `source_stamp`（指紋の読み取り）と `check_source_file` で同じファイルを別々に開く。(3) Python の別解の確認は 2P 個の Helper のパスを毎回調べる（17 章の計測）。大規模な Cross-Contest Watch では、受信箱での解析の割り当て（M1 の記録の 10 章）と合わせて計測してから判断してください。永続キャッシュや動的索引は M2 では追加していません。
- **M4** — Open Source は正規ソースだけを扱います（`primary_source_state`、`canonical_current_source_language`）。一覧と作成では `source_opened` を使えば、保存として扱わない契約を保てます。
- **M5** — 提出画面は正規ソースの候補のままです。「最後に保存したソース」を記録する場合は、`source_saved` と `workspace_source` だけで更新してください。
- **U1** — `RunRequest.source` と実行結果のソース名があるので、Samples の attempt で User Input を実行するときも同じソースを使えます。

## 17. 独立レビューへの対応（2026-12-10）

この章は初回レビュー対応時の記録です。削除の同期境界、画面遷移、Windows のファイル識別は [18 章](#18-最終独立レビューへの対応)で更新しました。

M2 の独立レビューの指摘 8 件に対応しました。M3 以降には着手していません。

| # | 重要度 | 指摘 | 対応 |
| --- | --- | --- | --- |
| 1 | High | Stress の結果が Sample 欄の保存反例の行に混入する（`RunState.source` が `None` のとき R1 をすり抜ける） | 対応済み。行ごとに実行元を持たせた（`CaseState.source`）。7 章 |
| 2 | High | User Input の古い要求が、選択の変更後に `start_if_current` を通過する | 対応済み。リビジョンとソース名の両方を、起動と同じロックの中で照合する。8 章 |
| 3 | Medium | 選択中と実行中のソースが違うときに、実行元が分からない | 対応済み。ヘッダーと詳細に実行元のファイル名を付ける。7 章 |
| 4 | Medium | 選択していない別のソースの削除で、実行中の Stress まで取り消される | 対応済み。選択の解除・要求の失効・取消・無効化をソース名で別々に判定する。6 章 |
| 5 | Medium | Stress Helper の実体比較で、候補を Helper ごとに開き直す | 対応済み。候補は 0〜1 回だけ開き、Helper は 1 回ずつ調べる。10 章 |
| 6 | Medium | Unix で metadata と open の間に Helper が FIFO に置き換わるとブロックする | 対応済み。Helper は `stat` だけで調べ、開かない。候補は非ブロッキングで開いて種類を確かめる。10 章 |
| 7 | Low | Plain Watch の実行順と、選択がない画面の User Input の復元の記述が実装と違う | 記述を訂正した（9 章・7 章）。Plain Watch の実行順は変えていない |
| 8 | Low | 64 ビットのファイル番号は ReFS で一意性が保証されない | 新しい実体比較の経路だけで `FileIdInfo`（128 ビット）を使い、対応しないファイルシステムでは従来の番号に切り替える。既存の `safe_file` は変えていない。10 章 |

### 17.1 変更箇所

| ファイル | 変更 |
| --- | --- |
| [app.rs](../../src/tui/app.rs) | `CaseState.source`。`hide_results_of_other_sources` の行ごとの照合。`SourceRemoval` と `source_removed` のソース単位の判定。`clear_removed_source` の `cleared_execution_id` の条件。`ProblemState::other_source`。別のファイルを開いたときに、ほかのソースの実行中の Stress の表示を保つ |
| [execution.rs](../../src/tui/app/execution.rs) | Stress の失敗が書く行に実行元を記録。`ExecutionState::source_removed` |
| [run_results.rs](../../src/tui/run_results.rs) | ストアのソース単位の無効化（`RunResults::source_removed(target, source)`、`RunView::source_removed`）。詳細を外すときも行の実行元を保つ |
| [message.rs](../../src/tui/message.rs) | `start_if_current(revision, source, start)` の照合。`RunWorkerCommand::SourceRemoved`（旧 `RetireUserInputRuns`） |
| [watch_worker.rs](../../src/commands/watch_worker.rs) | 物理起動の判定に要求のソースを渡す。`SourceRemoved` で、ストアのそのソースの状態を先に無効化し、Workspace Watch ではそのソースの Stress だけを取り消す |
| [mod.rs](../../src/tui/mod.rs) | `SourceRemoved` の通知で、選択の解除時だけワーカーに `SourceRemoved`、削除されたソースの Stress が実行中のときだけ `CancelStress` を送る |
| [workspace_watch.rs](../../src/commands/workspace_watch.rs) | 索引済みのソースの削除では、現在のソースでなくても `SourceRemoved` を送る |
| [view.rs](../../src/tui/view.rs)、[detail.rs](../../src/tui/detail.rs) | 実行元のファイル名の表示 |
| [safe_file.rs](../../src/safe_file.rs) | `RegularFileId`、`regular_file_id_at`、`followed_regular_file_id`（`opens_same_file_at` を置き換え） |
| [workspace.rs](../../src/workspace.rs) | `check_source_file` の Helper の比較の手順 |

### 17.2 性能（指摘 5）

`check_source_file` の 1 回の呼び出しだけを計測しました（コンパイル・実行・通知の集約は含まない）。Python の別解 `P000.alt.py` について、問題数 P（各問題に正規ソースの `.cpp` を 1 つ）と Helper の数 H（先頭の H / 2 問題の `_gen.py` と `_brute.py`）を変え、20 回の予備実行の後に 300 回計測しました。同じ Windows 11（NTFS）のマシンで、修正前（レビュー前の M2）と修正後を、別々のビルド先から交互に 3 回ずつ実行しました。計測は [multi_source_tests.rs](../../src/commands/multi_source_tests.rs) の `measure_stress_helper_alias_check`（`#[ignore]`、テストのコードだけで製品コードには計測用の処理を加えていない）です。

| P | H | 修正前の中央値（3 回） | 修正前の p95 | 修正後の中央値（3 回） | 修正後の p95 |
| --- | --- | --- | --- | --- | --- |
| 7 | 0 | 0.270〜0.282 ms | 0.39〜0.45 ms | 0.270〜0.275 ms | 0.36〜0.41 ms |
| 7 | 14 | 1.071〜1.166 ms | 1.50〜1.66 ms | 0.440〜0.453 ms | 0.60〜0.65 ms |
| 90 | 18 | 3.146〜3.432 ms | 3.87〜4.40 ms | 2.320〜2.371 ms | 2.71〜2.85 ms |
| 90 | 180 | 12.648〜13.764 ms | 15.01〜16.43 ms | 3.918〜3.952 ms | 4.43〜4.56 ms |
| 151 | 302 | 21.828〜23.687 ms | 27.06〜30.64 ms | 6.517〜6.659 ms | 8.00〜8.59 ms |

修正前の 90 問・180 Helper の中央値は、レビューの計測（13.404 ms）と同じ範囲です。修正後の値は、候補を最初の Helper が見つかったときだけ開く形（遅延オープン）のものです。最初は常に候補を開いていたため Helper なしで 0.31〜0.34 ms に増えていたので、遅延オープンに変えました。

1 回の確認での操作の回数は、コードの経路から数えたものです（システムコールの計測値ではない）。

| 操作 | 修正前 | 修正後 |
| --- | --- | --- |
| Contest ディレクトリのオープン | 1 | 1 |
| 候補の種類の確認（リンクをたどらない） | 1 | 1 |
| ディレクトリの列挙（表記の確認） | 1 | 1 |
| Helper のパスの照会（2P 個） | `metadata` 2P 回 | Unix: `stat` 2P 回（オープンなし）。Windows: 属性だけのオープンの試み 2P 回 |
| 候補のオープン | H 回 | 0〜1 回 |
| Helper のオープン | H 回（読み取り） | Unix: 0 回。Windows: H 回（属性だけ） |

### 17.3 追加したテスト

| 指摘 | テスト |
| --- | --- |
| 1 | [app.rs](../../src/tui/app.rs) の `a_stress_failure_of_another_source_never_fills_the_selected_sources_rows`（Sample 未実行。別の言語と同じ言語の別解。ストアから作り直した画面、選択なしの復元を含む）、`a_stress_failure_of_another_source_keeps_the_selected_sources_sample_rows`（Sample 実行済み）、`a_stress_failure_of_the_selected_source_is_shown_in_its_row`、`a_late_stress_failure_of_a_superseded_attempt_changes_nothing` |
| 2 | [message.rs](../../src/tui/message.rs) の `a_request_starts_only_for_the_current_source_at_the_current_revision`（同じ言語・別の言語への切り替え、同じソースの再保存、元のソースへの復帰、`display_source`、正しいソースとリビジョン）、`removals_retire_only_the_current_source`、`a_selection_change_waits_for_a_spawn_in_progress_and_then_wins`（物理起動との競合）。どれも起動のクロージャが呼ばれたかを確かめる。[watch_worker.rs](../../src/commands/watch_worker.rs) の `a_user_input_request_of_a_source_switched_away_never_reaches_the_spawn_closure`（本物のワーカーで、古い要求が起動のクロージャに届かない） |
| 3 | [view.rs](../../src/tui/view.rs) の `the_header_labels_an_attempt_of_another_source_with_its_file`（狭い端末を含む）、`the_header_and_detail_label_a_running_stress_of_another_source`（Stop Stress の対象を含む）、`a_restored_result_with_nothing_selected_names_its_file`、`a_restored_user_input_result_with_nothing_selected_names_its_file`。[app.rs](../../src/tui/app.rs) の `stop_stress_still_reaches_an_attempt_of_another_source` |
| 4 | [app.rs](../../src/tui/app.rs) の `removing_only_the_selected_source_keeps_another_sources_stress_running`、`removing_the_running_source_cancels_it_and_keeps_the_selection`（遅延イベント、ストアからの再投影）、`removing_a_source_that_is_selected_and_running_clears_both`、`removing_an_unrelated_source_changes_neither_selection_nor_attempt`、`removing_the_source_of_an_ended_stress_drops_it_from_the_store`。[mod.rs](../../src/tui/mod.rs) の `removal_commands_follow_the_removed_source_not_the_problem`（送るコマンド）。[workspace_watch.rs](../../src/commands/workspace_watch.rs) の `removing_a_source_stops_only_its_own_stress_across_contests`（本物の Workspace 監視と実行） |
| 5・6・8 | [safe_file.rs](../../src/safe_file.rs) の `followed_identities_tell_files_apart_and_join_their_links`（ハードリンク、Helper 側のシンボリックリンク、同じ内容の別ファイル、欠損、ディレクトリ、候補側のリンクの拒否）、Unix だけの `a_fifo_never_blocks_a_file_identity_check`（FIFO の Helper、FIFO への置き換え、FIFO へのリンク。5 秒で打ち切り、止まった場合は書き手を開いて解放してからスレッドを join する）。既存の `an_alternate_that_is_a_stress_helper_file_is_not_run`、`a_case_alias_of_a_stress_helper_is_excluded_only_where_it_is_the_same_file` も新しい経路を通る |

既存テストの変更は、API の変更への追従（`RetireUserInputRuns` → `SourceRemoved`、`start_if_current` へのソースの追加）と、フィクスチャの修正です。ワーカーと Executor のテストで User Input の要求を作るときは、TUI が要求を出すときと同じく、要求のソースとリビジョンを現在値に持つ開始ゲート（`UserInputRunStartGate::fixture`）を使うようにしました。再作成したソースへの新しい要求を表すテスト（`source_removal_prevents_old_stdin_execution_on_a_recreated_real_source`）は、リビジョンを足すだけでなく、TUI と同じく再作成したソースを選択してから要求を出す形にしました。M2 の追加テストのうち削除の 2 件は、戻り値の型の変更（`SourceRemoval`）に合わせて書き換えました。アサーションは弱めていません。

**検出力** — 次の一時的な変更で、対応するテストが失敗することを確かめました。変更後のファイルは、どれも SHA-256 で元に戻ったことを確認しています。

| 一時的な変更 | 失敗したテスト |
| --- | --- |
| Stress の失敗が書く行に実行元を記録しない（別ソースの判定の混入） | `a_stress_failure_of_another_source_never_fills_the_selected_sources_rows`、`a_stress_failure_of_another_source_keeps_the_selected_sources_sample_rows`、`removing_the_source_of_an_ended_stress_drops_it_from_the_store` |
| 開始ゲートが失効だけを見る（古い User Input の要求の起動） | `a_request_starts_only_for_the_current_source_at_the_current_revision`、`a_selection_change_waits_for_a_spawn_in_progress_and_then_wins`、`a_user_input_request_of_a_source_switched_away_never_reaches_the_spawn_closure` |
| 実行元のファイル名を付けない（実行元と選択元の混同） | `the_header_labels_an_attempt_of_another_source_with_its_file`、`the_header_and_detail_label_a_running_stress_of_another_source`、`a_restored_result_with_nothing_selected_names_its_file`、`a_restored_user_input_result_with_nothing_selected_names_its_file` |
| 削除で、どのソースの Stress でも取り消す（別ソースの削除での誤キャンセル） | `removing_only_the_selected_source_keeps_another_sources_stress_running`、`removing_an_unrelated_source_changes_neither_selection_nor_attempt`、`removal_commands_follow_the_removed_source_not_the_problem` |
| Workspace Watch のワーカーが、ソース名を見ずに Stress を取り消す | `removing_a_source_stops_only_its_own_stress_across_contests` |

### 17.4 検証

Windows 11（NTFS、大小文字を区別しない既定の構成、シンボリックリンクの作成が可能）で実行しました。M1（`bf3c0b1` を `git archive` で展開）、レビュー前の M2（そのときの差分を展開）、修正後の作業ツリーは、それぞれ別のビルド先でビルドしました。

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功。警告なし |
| `cargo check --locked --no-default-features` | 成功。警告なし |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告はレビュー前の M2 と同じ 11 か所（重複を除く）で、すべて既存。新しい警告はない |
| M1 の命名テスト（`source_name::`） | 50 件成功（M1 の 49 件と M2 の 1 件） |
| M2 の既存の追加テスト 33 件 | 33 件成功 |
| 今回の追加テスト | 21 件成功（ほかに Unix だけの 1 件は NOT RUN、計測の 1 件は `#[ignore]`） |
| `cargo test --locked --all-features --no-fail-fast` | 下の表 |
| `git diff --check` | 成功（未追跡の新しいファイルも確認） |

| 対象 | 単体テスト | 統合テスト | 失敗 |
| --- | --- | --- | --- |
| M1 | 2,410 成功、4 失敗、15 無視 | 88 成功、4 失敗 | 8 件 |
| レビュー前の M2 | 2,442 成功、5 失敗、16 無視 | 88 成功、4 失敗 | 9 件（8 件 + `home_during_initialization_absorbs_saves_of_contests_indexed_later`） |
| 修正後 | 2,464 成功、4 失敗、16 無視 | 88 成功、4 失敗 | 8 件 |

3 つで共通する 8 件は、この実行環境で原因を確かめました（無条件には許容していない）。

| テスト | この環境での原因 |
| --- | --- |
| `debug::tests::embedded_header_*` の 2 件、`commands::tests::debug_cpp_build_resolves_embedded_header_and_reports_debug_stderr_after_ac`、`tests/verdict_exit_cli.rs` の `cpp_debug_assertion_is_reported_as_re_with_stderr_in_test_and_stress` | Debug ビルドの実行ファイルが `0xC0000139`（`STATUS_ENTRYPOINT_NOT_FOUND`。DLL のエントリポイントが見つからない）で終了する。この環境の C++ ランタイムの問題で、M1 でも同じ |
| `commands::batch::tests::windows_console_ctrl_c_during_discovery_diagnosis_and_replacement`、`tests/batch_cli.rs` の `windows_interrupt::` の 3 件 | テスト用の専用コンソールに `CTRL_C_EVENT` が届かない（`Windows handler did not receive CTRL_C_EVENT`、`child did not exit within 5s`）。この実行環境のコンソールの制約で、M1 でも同じ |

レビューの Windows ネイティブ環境では全件成功していたので、この 8 件は環境の違いによるもので、M2 の変更とは関係しないと判断しています。

**Cross-Contest Watch の初期化中のテスト** — `home_during_initialization_absorbs_saves_of_contests_indexed_later` は、レビュー前の M2 の全回帰で 1 回、今回の修正中の部分実行で 1 回失敗しました。失敗は、テストの補助関数 `admit_received` が、通知の集約済みのバッチを 1 秒以内に受け取れなかったものです（`take_ready_at(now + 1s)` が `None`）。単独での 30 回の反復は、M1・レビュー前の M2・修正後のすべてで 30 回とも成功しました。モジュール全体（並行実行）の反復は下の表のとおりです。

| 対象 | 単独で 30 回 | `commands::workspace_watch::` 全体（並行実行）の反復 |
| --- | --- | --- |
| M1 | 30 回成功 | 5 回中 4 回失敗（うち 1 回は `discovers_new_and_moves_existing_contests_and_retires_deleted_scopes` も失敗） |
| レビュー前の M2 | 30 回成功 | 5 回中 5 回失敗 |
| 修正後 | 30 回成功 | 11 回中 3 回失敗 |

M1 でも同じ条件で同じ箇所が失敗するので、M2 による回帰ではなく、並行実行の負荷に弱い既存のテスト（1 秒の待ち時間）と判断しました。今回の範囲外なので修正していません。

修正の途中で、今回追加した `removing_a_source_stops_only_its_own_stress_across_contests` も負荷の下で 5 回中 1 回失敗しました。候補の次のケースが、削除されたファイルを開けずに失敗するほうが、削除の通知の処理より先になる競合で、テストの作り方の問題でした。ケースの途中で待つ印のファイルを使い、削除の時点で必ずケースが実行中になるように直しました。その後、単独で 3 回、モジュール全体で 6 回、すべて成功しています。


## 18. 最終独立レビューへの対応

- **削除と受付の競合** — 6 章の有効期間を Sample・Stress・User Input のすべてに適用します。非選択ソースの未受付要求と遅延完了、同名再作成、新旧イベントの逆転、ストア再構築、別ソース・別世代の維持を決定的なテストで確認します。Cross-Contest Watch では保存受付待ちのパスを削除する経路も検証します。
- **Stress 詳細** — 他ソースの実行を追跡していたときだけ、対象が投影から外れれば Samples に戻ります。正常終了・WA・エラー・Stop Stress・削除と、同じソースの結果の維持をテストします。
- **保存反例の帰属** — 行固有の実行元を優先して表示します。選択なしのストア復元、混在した実行元、同じソース、Sample による再実行、未実行、R1、38 列の描画を検証します。
- **Windows の識別** — API から分けた判断部分は、同方式の一致・不一致、別ボリューム、NTFS のフォールバック、ReFS・FAT 系・未知のファイルシステムの拒否、取得エラー、方式の異なる ID の比較不能をテストします。Windows ではネイティブビルド、NTFS の通常ファイル・ハードリンク・Helper 側 symlink、ReFS の 128 ビット取得と失敗時の拒否、FAT 系の拒否、ネットワークボリュームの扱いを実機で確認する必要があります。

### 最終検証

macOS 26.6.2（arm64、APFS）、Rust 1.97.1、Apple Clang 17.0.0、Python 3.14.6 で検証しました。

| 検証 | 結果 |
| --- | --- |
| `cargo fmt --all -- --check`、両構成の `cargo check --locked`、`git diff --check` | 成功 |
| `cargo clippy --locked --all-targets --all-features` | 成功。修正前と同じ 13 件の警告 |
| `cargo test --locked --all-features --no-fail-fast` | 単体 2,434 成功・0 失敗・18 ignore、統合 83 成功・0 失敗・0 ignore |
| 検証対象の内訳 | 命名 50 件（M1 の 49 件を含む）、M2 初回追加 33 件、初回レビュー対応 21 件、Unix 固有の FIFO テスト、今回追加 10 件が成功 |
| 擬似端末での実機確認 | 別ソースの Stress の追跡、WA 後の Samples への復帰、保存反例への移動、Stop Stress を確認 |
| ミューテーション | 作業ツリー外のコピーで、失効境界、ストア受付の失効判定、Stress 追跡終了時の遷移、行固有の実行元、比較不能の扱いを個別に無効にし、各テストが対応する変更を検出した |
| Windows | Win32 API と NTFS・ReFS・FAT 系・ネットワーク上の動作は NOT RUN。この環境には Windows 用の Rust ターゲットがなく、クロスビルドも NOT RUN |

削除と再作成が通知の集約内に収まり、監視側が欠損を観測しなかった場合は、従来どおり再保存として扱います。ファイル検査とコンパイラ・インタープリタがソースを開くまでの間の置き換えは検出しません。

## 19. Windows 最終レビューの残件対応

| 段階 | 所有者と確定点 |
| --- | --- |
| 発行 | 通常 TUI は保存や手動操作、Cross-Contest Watch は検証済みの正規ソースの保存、または画面からの手動操作で要求を発行します。世代索引のロックで task ID とファイル名に対応する有効期間を取得し、RunId を採番します。 |
| 送信 | 要求が有効期間への参照を持つ状態でワーカーに送ります。画面はここで仮の待機状態を表示できます。 |
| 受付 | ワーカー制御の内側で結果ストアをロックします。世代、RunId、有効期間とスケジューラの条件を確認し、キューの置換、先取りによる取消の確定、結果登録を同じ区間で行います。この区間が削除との順序を決めます。拒否した要求には置換、取消、結果登録の副作用がありません。 |
| 起動と完了 | ワーカーが物理 attempt を最大1件管理します。起動時は有効期間を保持して失効を確認し、User Input は開始ゲートも通します。完了は join 後に照合し、中断した有効な Sample は同じ要求で再キューします。 |
| イベントと投影 | ストアは登録済み世代の task ごとに、受付済みで処理中の RunId だけを更新します。画面の仮の待機表示は、期間が失効すると受付済みの投影を妨げなくなります。ストアから復元するときも現在のソース選択と R1 を適用します。 |
| 削除 | 通常 TUI と Cross-Contest Watch はストアをロックし、世代索引から対象の有効期間を外して結果を無効化します。Cross-Contest Watch は基準指紋が空でも現在のパスの欠損を処理します。遅延した通知もその都度パスを調べます。ワーカーは失効済みの待機要求を捨て、対象の Stress を取り消します。 |

受付は「ワーカー制御 → 結果ストア → 有効期間または User Input 開始ゲート」、削除は「結果ストア → 世代索引 → 有効期間」、起動は「ワーカー制御 → 有効期間 → User Input 開始ゲート」の順です。発行は世代索引だけを取得し、ソース選択を変えた際の開始ゲートはストアや索引に進む前に解放します。ファイル検査と attempt の終了・join は受付のロック区間の外です。

ファイルの書き換えと監視スレッドの処理は独立しています。欠損が失効処理まで届くと、その時点で発行済みの有効期間が終了します。その後の発行は新しい期間を使います。後から届くワーカーの削除コマンドは失効済みの要求だけを対象にします。集約時に存在していて欠損を観測できなかった削除・再作成は保存として処理します。起動済み Sample は終了まで動作し、ストアは失効後のイベントを拒否します。

### Windows ネイティブ検証

Windows 11 ビルド 26300、Rust 1.97.1（x86_64-pc-windows-msvc）で、修正前の 7b830cd と同じ通常ユーザー環境で確認しました。

| 検証 | 結果 |
| --- | --- |
| rustfmt、両構成の cargo check、Clippy、差分の空白チェック | 成功。新規 Clippy 警告なし |
| 全回帰 | 単体 2,483 成功・0 失敗・16 ignore、統合 92 成功・0 失敗・0 ignore |
| 追加5件 | 基準なしの欠損と旧世代、通常 TUI と Cross-Contest の投影、削除と受付の両順序、受付中のストアロック、全ゼロ ID の模擬応答 |
| ミューテーション | 一時コピーで欠損の失効、仮の待機表示、受付のロック区間、全ゼロ ID の拒否を個別に無効化し、4件すべてを対応するテストで検出 |
| 実機確認 | NTFS のハードリンク、Helper 側 symlink、別解側 symlink・junction、非 ASCII、大小文字を区別するディレクトリ、Helper のアクセス拒否からの復帰を確認。FAT32 はエラー87を返し、識別が必要な別解を拒否 |
| NOT RUN | SMB の全ゼロ応答、ReFS、FAT16・exFAT、NTFS の64ビットフォールバック、修正後の macOS |

### 19.1 独立レビュー P2 の対応

- Contest 情報の失効も受付区間で判定します。スケジューラは先に有効期間・User Input のソースとリビジョン・RunId を確認し、受け付ける場合だけキューと取消フラグを変更します。拒否時の `RunRejected` は画面通知として送ります。結果登録、最新 RunId の更新、保持結果の置換は行いません。受付後の失敗は `RunFailed` として、その受付済み RunId の結果に適用します。
- Sample と Stress は問題単位の仮表示を使います。User Input は入力の行に複数の要求が続く場合があるため、仮表示を RunId とソースの有効期間で管理し、受付済みの行を保持します。削除や受付拒否で該当する仮表示を外し、現在の選択、R1、入力内容とリビジョンに従って再投影します。通常 TUI と Cross-Contest Watch は同じ投影規則を通ります。
- Stop Stress は `RunView` が正本から取得した受付済みの実行を対象にし、ワーカーが受けた task ID と RunId を再照合します。新しい要求の発行と、受付による先取りを区別します。物理 attempt の終了と join は従来のワーカーループで扱います。

回帰テストでは、Contest 失効時のキューと投影の不一致、連続発行後に削除された User Input の仮表示、受付前の発行による Stop Stress の消失を修正前に再現しました。修正後は、世代・task ID・RunId・有効期間・User Input リビジョンによる拒否、両 Watch モードと両発行順、遅延イベント、同名再作成、R1 と画面再構築、Stop Stress の送信 ID と先取り後の状態を検証します。

Windows の重点検証では、今回の5件と前回の5件がすべて成功しました。一時コピーで拒否時の結果登録を再導入し、User Input の有効期間の照合と Stop Stress の正本参照をそれぞれ外すと、対応する回帰テストが失敗しました。

`cargo fmt` の確認、両 feature 構成の `cargo check`、Clippy、差分の空白チェックは成功しました。Windows ネイティブの全回帰は、既定の並列度で既存テストの失敗と停止があったため、該当する単体テストを個別に確認し、`RUST_TEST_THREADS=8` で再実行しました。再実行は単体2,488件成功・16件 ignore、統合92件成功、失敗0件でした。macOS での実行と SMB の全ゼロ応答の実機確認は未実施です。

将来の整理では、受付結果の型で拒否と受付後の失敗を表現し、問題単位と入力単位の仮表示の共通部分を見直せます。

### 19.2 コマンドパレットの Stop Stress 表示

Stress の受付直後は、仮の待機表示と正本の待機表示が同じでも、Stop Stress が操作可能になります。パレットを開いている間は、結果ストアの更新通知 `ExecutionChanged` で再描画し、既存の受付済み停止対象から操作可否を判定します。終了・取消・削除・先取りも同じ通知経路で反映します。Enter 時は正本から停止対象を取得し、ワーカーで task ID と RunId を照合します。

- 固定順序の回帰テスト `open_palette_redraws_stop_stress_from_accepted_execution` は、修正前に受付直後の無効表示を検出し、修正後に成功しました。Ratatui のテスト端末で描画を検証し、待機から実行への遷移、終了・取消・削除・先取り、別問題での未受付の Sample・User Input、Enter で送る停止対象を確認しました。
- Windows の擬似端末で実際の Watch を起動し、Stress 実行中のパレットで Stop Stress が有効になり、パレットを開いたまま Stress が WA で終了すると無効に戻ることを確認しました。
- Windows ネイティブで rustfmt、両 feature 構成の `cargo check`、Clippy、差分の空白チェックが成功しました。関連44件はすべて成功し、全回帰は既定並列度と8スレッドの両方で単体2,489件成功・16件 ignore、統合92件成功、失敗0件でした。macOS での実行は未検証です。
