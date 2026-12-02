# Windows Cross-Contest Watch 性能改善 P4C

開発者向けの実装・検証記録です。2026-12-02、Windows 11 Home（build 26200）x86_64、Ryzen 7 9800X3D、ローカル NTFS（D:）、Microsoft Defender のリアルタイム保護が有効（設定は変更していない）、管理者でない Medium のトークン、rustc 1.97.1、Python 3.14.4。計測条件と手順は [P0・P1](windows-cross-contest-performance-p0-p1.md) の 2 章と同じです。

- 比較元: `dced97a`（P4B を含む HEAD）
- 比較先: 比較元に P4C を加えた作業ツリー（未コミット）
- 根拠の区別: **実測**は今回の実行結果、**コード**はソースの記述、**推測**は未確認の解釈
- 計測ログと Workspace の複製は `target/perf-p4c/` にあります（Git 管理外）。計測順序は `target/perf-p4c/run_all.sh`

本書は P4C（Contest の表示準備の重複 I/O の削減）だけを扱います。P5（定期照合）・P6（並列化・永続キャッシュ）には着手していません。

## 1. 結論

- **重複読み込みの原因**: Workspace Home・Switch Contest のモーダルからの Open では、1 問題のサンプルを 5 回読んでいた。UI スレッドの確定（`resolve_contest_open`）と準備スレッド（`prepare_workspace_contest_entry_with`）が、それぞれ健全性の診断（①`inspect_tests_health`）と件数の取得（②`load_watch_data` の `load_verified_samples`）で全サンプルを読み、さらに監視スレッドの接続（③`verify_watch_samples`）が Contest 単位の検査で読んでいた。②は①の直後の単純な重複。③は①と同じサンプルを、世代に結び付けて読み直す安全性の検査（2 章）
- **採用した設計**: 表示の準備のサンプルの読み込みを、③と同じ判定条件の 1 回の走査（`check_contest_samples`）にまとめた。走査は読む前に Contest ディレクトリ・Recovery 状態・マニフェスト（内容とファイル実体）のスナップショットと `tests` の実体を記録し（`CheckedContestSamples`）、同じ準備の件数の取得（②）はその記録で済ませる。記録はその準備の接続に一度だけ渡し、監視スレッドは世代のスナップショット・問題・現在の `tests` の実体・最新の無効化の時刻と一致する場合だけ、それを接続の検査として使う。一致しなければ従来どおり監視スレッドで検査する（3・4 章）。長期間のキャッシュは追加していない
- **読み込み回数**: モーダルからの Open・再 Open・手動切り替えで 1 問題あたり 5 → 2 回（UI スレッドの確定 1、準備 1、監視スレッド 0）。自動切り替え 2 → 1 回。合成の 150 問・各 3 サンプルの初回 Open で、問題ディレクトリの読み込み 750 → 300 回、通常ファイルの no-follow のオープン 6,612 → 4,815 回（実測、8 章）
- **通常 Contest（実 Workspace の複製、リリース版、ON、中央値、5 回）**: 初回 Open 74.8 → 73.4 ms、手動切り替え 34.9 → 33.3 ms、Home からの再 Open 34.9 → 33.9 ms。暫定目標（100 ms・50 ms 以内）を維持
- **大規模 Contest（ON、中央値、5 回）**: 実 `tessoku-book`（151 問）の初回 Open 645.9 → 529.8 ms、`typical90`（90 問）への切り替え 397.6 → 307.5 ms、再 Open 552.0 → 445.7 ms。合成の 150 問（初めて読むサンプル）の初回 Open 728.3 → 560.9 ms。サンプルの I/O の時間は約半分（合成 150 問の初回 Open で 267 → 134 ms）になったが、Open 全体は 18〜31% の短縮。残りの最大の要因は保存済み Stress ケースの読み込み（問題ごとにマニフェストを読み直す。約 250〜350 ms）で、P4C の対象（サンプルの重複）ではないので変えていない（9 章）
- **監視スレッドの応答**: 表示への接続の検査（ウォームで 40〜65 ms、初めて読む場合 70 ms 程度の 1 ターン）が無くなり、接続の処理は 1 ms 未満。大規模 Contest への手動切り替え中の監視スレッドの最大のターンは 64.6 → 5.3 ms
- **既存契約の変更**: なし。P1 の Contest 単位の検査の判定条件・拒否範囲、実行時の問題単位の検査、P4B の受付順、`SavedViewSwitch` の規則は変えていない。Contest 単位の検査の合格が表す時点が、記録を使った場合は準備の走査の時点（接続より前）になる（4.3、INVARIANTS に追記）
- **回帰**: fmt・check（警告 0）・clippy（警告 13 件、比較元と種類・件数が同じ）・全テスト（本体 2,314 件成功・15 件 ignored・失敗 0、統合テストもすべて成功）・リリースビルド・`git diff --check` が成功（10 章）。1 回目の全テストで失敗した 1 件は、比較元でも同じ率で再現する既存の不安定なテスト
- **macOS・Linux**: 型検査・テストは実行していない（11 章）

## 2. 修正前の表示準備の経路（P4B まで）

### 2.1 経路ごとのサンプルの読み込み（コード、Cross-Contest Watch 有効）

「読み込み」は 1 問題のサンプルのディレクトリを開いて全ファイルを読むことです。表の数字は 1 回の操作で各問題を読む回数です。

| 経路 | UI スレッド（モーダルの確定） | 準備スレッド | 監視スレッド（接続） | 合計 |
| --- | --- | --- | --- | ---: |
| 初回 Open（Workspace Home のモーダル） | ①②（`resolve_contest_open`） | ①②（`prepare_workspace_contest_entry_with`） | ③（`admit_samples_now`） | 5 |
| Home からの再 Open | ①② | ①② | ③（Home 入りで合格を破棄するため必ず） | 5 |
| 手動切り替え（Switch Contest モーダル） | ①② | ①② | ③（合格を保持していない世代だけ） | 4〜5 |
| 保存による自動切り替え（`SavedViewSwitch`） | — | ①②（`atc-saved-view` スレッド） | なし（保存の世代をそのまま使う） | 2 |
| 初回保存（非表示の Contest） | — | — | P4B の検証スレッドで③を 1 回 | 1 |
| 通常の Sample Test の実行 | — | — | 実行ワーカーで対象の問題だけ 2 回（`load_test_samples`） | 問題ごと |
| Refresh・Migrate の後の Open（再構築） | — | ②（`PreparedWatchInput::load`） | ③（新しい世代） | 2 |
| `atc c <id>` の直接の起動 | — | ①（`contest_at`）、② | ③ | 3 |
| Cross-Contest OFF（Workspace のモーダル） | ①② | ①② | なし（単一 Contest の監視） | 4 |
| Standalone（`atc c <id>`、Workspace の外） | — | ①（`contest_at`）、② | なし | 2 |
| Create・Repair の後 | ① | ①（変更後の確認）、② | ③ | 4 |

- ①: `inspect_contest_target` → `workspace::inspect_tests_health` → 問題ごとの `load_samples`。Contest ディレクトリを問題ごとに開き直し、全ファイルを読んで UTF-8 に変換し、件数を比べる
- ②: `load_watch_input` → `load_watch_data` → 問題ごとの `load_verified_samples`。①と同じ読み込みで、結果は件数（`sample_counts`）だけを使う
- ③: `RunContext::verify_watch_samples` → `diagnosis::verify_watch_samples`。登録時のディレクトリ実体を確かめてから、全ファイルを `validate_regular_utf8_at`（開いて読み、開き直して同じ実体かを確かめる）で検査する

P3 の資料は「3 回」としていましたが、関数の種類が 3 つで、モーダルからの Open・再 Open では UI スレッドの確定と準備スレッドが①②をそれぞれ行うので、問題ごとに 5 回読んでいました（実測で確認。8 章）。

### 2.2 各読み込みの目的と区別

| 読み込み | 目的 | 分類 |
| --- | --- | --- |
| UI スレッドの① | モーダルの表示（Existing・RepairRequired・Missing の区別と、確定時に表示から変わっていないかの確認） | 必要。Enter の時点の状態の確認で、サンプルが壊れた Contest を Repair に案内するために要る |
| UI スレッドの② | 確定時の準備の結果は宛先のパスだけを使い、残りは捨てる | ①の直後の単純な重複（件数は①で一致を確認済み） |
| 準備スレッドの① | 操作の開始時点での再確認（Config の読み込みの後。Create・Repair・Open の分岐） | 必要な再確認（モーダルの確定から操作の開始までの変化の検出） |
| 準備スレッドの② | 件数の取得 | ①の直後の単純な重複 |
| 監視スレッドの③ | P1 の Contest 単位の検査。登録時のディレクトリ実体と世代のマニフェストに結び付けて合格を記録する | 安全性の確認。ただし判定の内容は準備スレッドの①と同じサンプルについてで、違いは「世代に結び付くこと」と「読み込み中の変更を検出すること」 |

①と③の判定条件の差（コード）は次のとおりです。

- 拒否する範囲: ①は `read_regular_file_snapshot_at`（リンクをたどらない、通常ファイル）と UTF-8 への変換、③は `validate_regular_utf8_at`（同じ条件に加えて、読み込みの前後と開き直した実体の一致）。ファイル名・連番・対・件数はどちらも `visit_problem_sample_pairs`
- 結果の扱い: ①は不正なデータを `RepairRequired`、それ以外の I/O エラーをエラーにする。③は同じ区別を `RepairReason` とエラーで返す
- 結び付き: ③は登録時のディレクトリ実体と世代の問題を使う。①はパスから開き、世代とは結び付かない

## 3. 採用した設計

### 3.1 比較

| 案 | 内容 | 採否 |
| --- | --- | --- |
| A. 一連の表示準備処理内でのデータ受け渡し | 準備スレッドの①の結果（件数）を②へ渡す | **採用**（B・C と組み合わせ） |
| B. 健全性診断と表示準備で共通の読み込み処理 | ①を③と同じ判定条件の 1 回の走査にし、その結果で②を省く | **採用** |
| C. P4B の検証処理と表示準備で検証結果を共有 | 準備の走査の記録を接続に渡し、③の代わりにする | **採用**（一度の接続に限る） |
| D. 世代単位で検証済みデータをキャッシュ | 表示の準備の結果を世代ごとに保持し、後の Open にも使う | 不採用。P4B の `SampleCheck::Verified` が既に世代ごとの合格を保持している。Home 入りとトポロジー通知で破棄されるので再 Open には効かず、保持期間を延ばすと P1 の再検証の契機が減る。長期間のキャッシュは追加しない |
| E. 接続時の③を検証スレッドへ移す | 監視スレッドから I/O を外すが、読み込みの回数は減らない | 不採用。C で監視スレッドの読み込み自体が無くなる。C が使えない場合（4 章）は従来どおり監視スレッドで検査する（頻度が低い） |
| F. UI スレッドの確定の①を省く | 確定時にサンプルを読まない | 不採用。壊れたサンプルの Contest を Repair に案内できなくなる（利用者に見える違い） |

### 3.2 責務の分離

| 責務 | 担当（コード） |
| --- | --- |
| Contest 単位のサンプルの走査（1 回） | `workspace::check_contest_samples`。Contest ディレクトリと `tests` を一度ずつ no-follow で開き、`validate_regular_utf8_at` で③と同じ条件を検査する。走査の前に、同じハンドルから `ContestTaskSnapshot`（ディレクトリ実体・Recovery 状態・マニフェストの内容とファイル実体）を読み、`tests` の実体と開始時刻を記録する |
| 表示対象の分類 | `contest::inspect_contest_view_target`。`inspect_contest_target` と同じ分岐で、サンプルの部分だけ上の走査を使う。CLI の `atc contest` は従来の `inspect_contest_target` のまま |
| 検査の記録 | `workspace::CheckedContestSamples`（公開しない内部の値）。複製しない（`Clone` なし）。`PreparedWatchInput::samples` に入り、セッションの開始時に取り出されて `attach_view` に渡り、`Command::Open` の処理で使われるか捨てられる |
| 件数の取得 | `load_watch_input_checked` → `load_watch_sample_counts`。同じ準備の記録があり、読み直したマニフェストの問題が記録と同じなら、件数は問題の `sample_count`（走査で一致を確認済み）。それ以外は走査を 1 回行う。不合格なら従来の `load_verified_samples` で最初の問題のエラーを作る（文言を保つため。失敗時だけ） |
| 記録を世代の検査として使う判断 | 監視スレッド。`WatchedContest::admit_samples_now` → `RunContext::accepts_checked_samples` → `CheckedContestSamples::applies_to` |
| 実行時の問題単位の検査 | 実行ワーカー（`load_test_samples`）。変えていない |

### 3.3 変更後の読み込み（コード、実測は 8 章）

| 経路 | UI スレッド | 準備スレッド | 監視スレッド | 合計 |
| --- | --- | --- | --- | ---: |
| 初回 Open・Home からの再 Open・手動切り替え | 1 | 1 | 0（記録が使えない場合は 1） | 2 |
| 保存による自動切り替え | — | 1 | — | 1 |
| Refresh・Migrate の後の Open | — | 1 | 0 | 1 |
| `atc c <id>` の直接の起動 | — | 1（`contest_at`、従来の①）+ 1 | 0 | 2 |
| Cross-Contest OFF（Workspace のモーダル） | 1 | 1 | — | 2 |
| Standalone（`atc c <id>`） | — | 1（`contest_at`、従来の①）+ 1 | — | 2（変化なし） |
| Create・Repair の後 | 1（Missing・Repair の分類） | 1（変更後の確認） | 0 | 2 |
| 初回保存・通常の Sample Test | 変更なし | | | |

1 ファイルあたりのオープン回数は、③の検査方式（開き直して実体を確かめる）を準備でも使うので 1 回の読み込みあたり 2 回です。読み込みの回数が 5 → 2 回で、通常ファイルのオープンは 1 ファイルあたり 6 → 4 回です（8 章）。

## 4. 検証済みデータの再利用の範囲

### 4.1 記録が表すもの

`CheckedContestSamples` は「走査がサンプルを読んだ時点で、その問題一覧の全サンプルが Contest 単位の検査の条件を満たした」ことだけを表します。サンプルの内容は保持せず、表示にも実行にも使いません（`sample_counts` は問題の `sample_count` から作る）。読んだ後の変更については何も表しません。

### 4.2 接続で使う条件（`applies_to`、コード）

次のすべてを満たす場合だけ、その接続の Contest 単位の検査の合格として扱います。1 つでも満たさない、または確認中にエラーになった場合は、従来どおり監視スレッドで検査します。

| 条件 | 確かめる内容 | 防ぐもの |
| --- | --- | --- |
| 同じ Contest・ディレクトリ実体 | 記録のスナップショットのディレクトリ実体 = 世代の登録時のもの。加えて、接続の時点でパスを開き直した実体が同じ | Contest ディレクトリの移動・置換 |
| 同じ Recovery 状態 | スナップショットの Recovery 状態 = 世代のもの（`open` の `revalidate` で現在の状態とも一致を確認済み） | Refresh・Migrate の途中、Recovery が必要な状態 |
| 同じマニフェスト | スナップショットのマニフェストの内容とファイル実体 = 世代のもの。Refresh・Migrate はマニフェストを rename で置き換えるので、同じ内容でもファイル実体が変わる | 古い世代の検査を新しい世代へ適用すること |
| 同じ問題 | 記録の問題一覧 = 世代の問題一覧 | 別のマニフェストの問題の検査 |
| 同じ `tests` | 接続の時点で開いた `tests` の実体 = 走査が読んだもの（両方とも無い場合も一致） | `tests` の置換（Refresh の `tests` だけの置き換えを含む）・削除・作成 |
| 無効化より後 | 記録の開始時刻 > `WatchIndex::samples_invalidated_at`（トポロジー通知・Rescan の受信時刻、Home 入りの時刻のうち最新） | 監視がサンプルの変化の可能性を知った後に、それより前の検査を使うこと |
| 一度だけ | 記録は `Command::Open` に移動して渡し、その処理が終われば破棄する | 後続の独立した処理（別の Open、保存の検査）で古い記録を使うこと |

`samples_invalidated_at` には、トポロジー通知の処理時刻ではなく受信時刻（`WorkspaceBatch::topology_at`、notify のコールバックの時刻）を使います。Home から開く接続は、Home 中に届いた通知をその場で処理するので、処理時刻を使うと Home 中のどんなトポロジー通知でも直前の準備の検査が使えなくなります（実装中にテストで確認）。受信時刻は変化の発生より後なので、受信より後に始まった走査は変化の後の状態を読んでいます。受信時刻が分からないバッチ（テスト用の構築）は処理時刻を使います（安全側）。

### 4.3 P1 の契約との関係

- Contest 単位の検査に失敗した場合: 走査が不合格なら表示対象は `RepairRequired` になり、Open・切り替えは従来どおり Repair の案内またはエラーになる。走査の後に壊れた場合は、記録が使える限り接続は成功し、その後の実行が問題単位の検査で失敗する（下の非保証）
- 合格の時点: 合格は「根拠になった読み込みの時点」で健全だったことを表す。記録を使った場合、その時点は準備スレッドの走査の時点で、接続より数 ms〜数百 ms 前になる。P1 の「検証成功後の外部変更を毎回再検証する保証はない」と同じ範囲
- 実行時の検査: 変えていない。各 Sample Test は対象問題のサンプルを 2 回読んで確認する。記録のサンプルの内容を実行に使うことはない
- 不正なサンプルを正常として実行しない: 記録の判定条件は③と同じで、`the_view_sample_check_accepts_exactly_what_the_contest_level_check_accepts` で 10 種類の状態とリンクしたサンプルについて一致を確かめた
- 古い世代の検査を新しい世代へ適用しない: マニフェストのファイル実体・`tests` の実体・無効化の時刻で防ぐ（4.2）。記録は世代に保存しない

### 4.4 P4B の検証スレッドとの関係

- 接続の時点で保存がその世代の検査を待っている（`SampleCheck::Verifying`）場合、P4B では接続の検査がそれを置き換えた（取消を送る）。P4C で記録を使う場合も同じく取り消して合格にし、待っている保存は予約した順に受け付ける（`a_view_preparation_check_admits_saves_waiting_for_the_contest_level_check`）
- 保存の検査（検証スレッド）は変えていない。記録は保存の検査には使わない
- 表示の準備の間に別の Contest が保存された場合: 準備は準備スレッドで行い、監視スレッドは関与しないので、保存は通常どおり予約・受付される（8 章で計測）

## 5. 無効化と外部変更への対応

| 状態の変化（表示準備の途中または後） | 扱い | 確認 |
| --- | --- | --- |
| 準備中のサンプルの変更 | 読んでいる最中の変更は走査がエラーにする（`Interrupted`、③と同じ）。読んだ後の変更は記録に反映されず、実行時の検査で失敗する | `a_view_preparation_check_stands_for_the_attach_check_of_its_generation` |
| サンプルの削除・不正な UTF-8 への変更 | 同上（走査の前なら不合格、後なら実行時に失敗） | 同上、`the_view_sample_check_…` |
| symlink・reparse point への置換 | 走査の前なら no-follow でエラー。後なら実行時の検査がエラー | `the_view_sample_check_…`（リンクした `tests`・サンプル） |
| `tests` の置換・削除 | 接続で `tests` の実体が違うので記録を使わず、監視スレッドで検査する（壊れていれば Repair のエラー） | `a_view_preparation_check_does_not_stand_for_a_later_or_different_state` |
| Contest ディレクトリの移動・置換 | `open` の `revalidate`・`matches_view` で従来どおり失敗し、照合の後に作り直した世代では記録のディレクトリ実体が違う | 既存のテスト、同上 |
| マニフェストの変更（同じ内容の置き換えを含む） | ファイル実体または問題が違うので記録を使わない | 同上 |
| Refresh・Migrate | 新しい世代はマニフェストのファイル実体が変わる。再構築の読み込みは Refresh の後に走査し、その記録を新しい世代の接続に使う | 同上、既存の Refresh のテスト |
| Recovery 状態 | スナップショットの Recovery 状態の一致を要する | コード |
| Home 復帰 | `samples_invalidated_at` を更新する。Home の後に始まった準備の記録だけを再 Open に使う | `…does_not_stand…`、`a_watched_contest_view_reads_its_samples_once_per_preparation_and_not_on_attach` |
| 新しい切り替え要求 | 記録は準備ごとに作り、その準備の接続でだけ使う。`SavedViewSwitch` の最新保存先・手動切り替え優先の規則は変えていない | 既存の SavedView のテスト |
| Workspace 切り替え・Config 変更・終了 | 監視を作り直す・止める（従来どおり）。記録は新しい監視の世代とスナップショットを照合する | 既存のテスト |
| 世代の失効 | 失効した世代には接続しない（従来どおり）。新しい世代はスナップショットで照合する | 既存のテスト |
| トポロジー通知（受信が走査の前・後） | 前なら記録を使う、後なら使わない | `a_view_preparation_check_stands_after_topology_callbacks_received_before_it`、`workspace_batches_carry_the_arrival_of_their_latest_topology_callback` |

## 6. 監視スレッドの占有への影響

- 接続（`Command::Open`）の処理で、監視スレッドがサンプルを読むのは記録が使えない場合だけになった。使える場合の追加の I/O は、`tests` の実体の確認（Contest ディレクトリと `tests` を開いて実体を取る）だけ（`attach_reuse_check` 0.1 ms、実測）
- 記録が使えない場合（4.2）は P4B と同じく監視スレッドで検査する。非同期化はしていない。頻度が低い（準備と接続の間の `tests` の置換、トポロジー通知の受信など）ことと、P4B の検証スレッドへ移すと Open の応答が検査の完了を待つ形になり、構造が増えるため（3.1 の E）
- 表示の準備は従来どおり準備スレッドと UI スレッドの確定で行う。UI スレッドの確定（`confirm_resolve_display_target`）は大規模 Contest で 200 ms 以上かかり、P4B までと同じく、その間 UI は入力を処理しない（9 章）

## 7. 回帰テスト

### 7.1 追加・変更したテスト

| テスト | 確かめること |
| --- | --- |
| `workspace::tests::diagnosis::the_view_sample_check_accepts_exactly_what_the_contest_level_check_accepts` | 走査と Contest 単位の検査（`diagnose_contest`、③と同じ `inspect_samples`）の判定が、正常・サンプル無し・`tests` 無し・問題ディレクトリ無し・件数違い・出力欠け・連番の欠け・不正な UTF-8・ディレクトリのサンプル・リンクした `tests`・リンクしたサンプルで一致する |
| `commands::workspace_watch::tests::a_view_preparation_check_stands_for_the_attach_check_of_its_generation` | 記録を使った接続は監視スレッドでサンプルを読まない。接続の後に壊したサンプルは、保存の実行で失敗する（合格にしない） |
| `…::a_view_preparation_check_does_not_stand_for_a_later_or_different_state` | Home 入りの前・トポロジー通知の前に始まった記録、`tests` の置換（壊れたサンプル入り。接続は Repair のエラー）、同じ内容のマニフェストの置き換え、別の問題一覧の記録は使わず、監視スレッドで検査する。元の `tests` に戻した後の新しい記録は使う |
| `…::a_view_preparation_check_stands_after_topology_callbacks_received_before_it` | 走査の前に受信したトポロジー通知では記録を使い、後に受信したものでは使わない |
| `…::a_view_preparation_check_admits_saves_waiting_for_the_contest_level_check` | 検証スレッドの検査を待つ保存がある世代に記録で接続すると、その検査を取り消して保存を受け付ける（P4B の受付順） |
| `commands::watch_tui::tests::a_watched_contest_view_reads_its_samples_once_per_preparation_and_not_on_attach` | 本番の準備の経路で、モーダルの確定 1 回・準備 1 回だけ読み、初回 Open・表示の切り替え・Home からの再 Open の接続では読まない |
| `watcher::tests::workspace_batches_carry_the_arrival_of_their_latest_topology_callback`、`workspace_batches_keep_last_occurrence_order_and_bound_memory_on_overflow`（追記） | バッチがトポロジー通知・Rescan の最新の受信時刻を持つ |

読み込みの回数は、テスト用のカウンタ（`workspace::sample_reads`。テストのビルドだけ、問題ディレクトリのパスごと）で数えた。既存のテストの呼び出しは、引数の追加（`attach_view`・`attach`・`prepare_and_open`・`open` に `None`、`WorkspaceBatch` に `topology_at: None`）だけで、アサーションは変えていない。1 件（`…does_not_stand…`）は、失敗した接続が照合の後にもう一度検査する既存の動作（`attach` の `or_else`）のため、読み込みを 2 回と数える。

### 7.2 依頼の項目との対応

| 項目 | 確認 |
| --- | --- |
| 通常 Contest の Open・大規模 Contest の Open・Home からの再 Open・手動切り替え | `a_watched_contest_view_reads_…`、既存の `watch_tui` のテスト、8 章の計測 |
| 保存による自動切り替え | 既存の `actual_saves_drive_workspace_view_transitions_…` ほか SavedView のテスト、8 章 |
| 表示準備とサンプル検査の重複削減 | `a_watched_contest_view_reads_…`、`a_view_preparation_check_stands_for_…` |
| 不正なサンプルの拒否 | `the_view_sample_check_accepts_exactly_…`、既存の `saves_in_a_contest_with_broken_samples_are_not_run_until_repaired`、`inspect_contest_target` のテスト |
| 表示準備中に変更されたサンプル・検証後に変更されたサンプルの実行時確認 | `a_view_preparation_check_stands_for_…`（実行で失敗）、既存の `a_sample_changed_after_verification_fails_its_run_instead_of_passing` |
| `tests` の置換 | `…does_not_stand…` |
| Refresh・Migrate 後の再検証 | `…does_not_stand…`（マニフェストのファイル実体）、既存の Refresh の再構築のテスト |
| 世代失効・古い表示準備結果の拒否 | `…does_not_stand…`、`…stands_after_topology_callbacks…` |
| P4B の検証中の保存受付順・検証失敗・キャンセル | `a_view_preparation_check_admits_saves_…`、既存の P4B のテスト（変更なしで成功） |
| Home 復帰と再 Open | `a_watched_contest_view_reads_…`、既存の `workspace_home_lifecycle` |
| Cross-Contest OFF・Standalone Watch・Stress・User Input | 既存のテスト（`PreparedWatchInput::load` を使う OFF・Standalone の経路、Stress・User Input の読み込み）が変更なしで成功 |

## 8. 性能

比較元 `p4c_before.exe`（`dced97a` を `git archive` で取り出して別の target でビルド）と比較先 `atc.exe`、計測版 `p4c_before_probe.exe`・`p4c_after_probe.exe`（[instrument.py](../../tools/cross-contest-perf/instrument.py)）を交互に計測しました（実測）。Workspace は P4B の複製をさらに複製したものです。

- **実 Workspace の複製**（176 Contest、1,464 問）。実際の `tessoku-book`（151 問）と `typical90`（90 問）
- **合成・ウォーム**: P3 10.2 の合成の Workspace（`tessoku-book` 150 問・`typical90` 90 問、各問題 3 サンプル、全問題に Python のソース、小さい Contest 2 つ）
- **合成・新規**: 同じ合成の Workspace を実行ごとに新しく複製（初めて読むファイル）

計測には `bench.py open`（`--template` を追加）と新しい `bench.py prepare`（手動切り替え中の別 Contest の保存、自動切り替え）を使いました。計測の後に、clippy の `large_enum_variant` に合わせて記録を `Box` に入れる変更を加えました（I/O と判定は変わらない）。回帰（10 章）は最終版で行いました。

### 8.1 通常の Contest（実 Workspace の複製、ウォーム、リリース版、中央値、5 回）

| 指標 | P4B | P4C |
| --- | ---: | ---: |
| 初回 Open（ON） | 74.8 ms | 73.4 ms |
| 手動切り替え（ON） | 34.9 ms | 33.3 ms |
| Home 復帰（ON） | 20.6 ms | 23.8 ms |
| Home からの再 Open（ON） | 34.9 ms | 33.9 ms |
| OFF の初回 Open / 切り替え / 再 Open | 33.5 / 48.5 / 33.6 ms | 33.5 / 48.7 / 33.4 ms |
| 接続の監視スレッドの処理（`attach_validation`、計測版、3 回） | 2.3 ms | 0.7 ms |
| 初回 Open の通常ファイルの no-follow のオープン（計測版） | 254 回 | 213 回 |

Home 復帰の +3 ms は範囲が重なっており（計測版では 9.3 → 24.8 ms と逆の順序の差）、Home 入りの処理は変えていない（`samples_invalidated_at` の更新だけ）ので、ばらつきと考えます（推測）。

### 8.2 大規模 Contest の画面遷移（リリース版、中央値、5 回）

| 指標 | P4B | P4C | 差 |
| --- | ---: | ---: | ---: |
| 実 `tessoku-book` の初回 Open（ON） | 645.9 ms | 529.8 ms | −18% |
| 実 `typical90` への手動切り替え（ON） | 397.6 ms | 307.5 ms | −23% |
| 実 `tessoku-book` の Home からの再 Open（ON） | 552.0 ms | 445.7 ms | −19% |
| 同 OFF の初回 Open / 切り替え / 再 Open | 542.0 / 364.2 / 514.0 ms | 460.5 / 312.6 / 468.9 ms | |
| 合成 150 問の初回 Open（ウォーム） | 581.4 ms | 439.8 ms | −24% |
| 合成 90 問への切り替え（ウォーム） | 318.9 ms | 220.0 ms | −31% |
| 合成 150 問の再 Open（ウォーム） | 523.0 ms | 400.5 ms | −23% |
| 合成 150 問の初回 Open（初めて読むファイル） | 728.3 ms | 560.9 ms | −23% |
| 同、切り替え / 再 Open | 335.1 / 592.7 ms | 265.9 / 412.2 ms | |

### 8.3 内訳（計測版、合成 150 問の初回 Open、ウォーム、中央値、3 回）

| 処理 | スレッド | P4B | P4C |
| --- | --- | ---: | ---: |
| Enter から操作可能まで | | 588.2 ms | 472.0 ms |
| └ モーダルの確定（`resolve_contest_open`） | UI | 254.2 ms | 224.3 ms |
| └ 表示の準備（`prepare_workspace_contest_entry_with`） | 準備 | 240.4 ms | 209.0 ms |
| └ セッションの開始（接続を含む） | UI（監視を待つ） | 95.1 ms | 32.5 ms |
| 　└ 接続の処理（`open`） | 監視 | 62.6 ms | 0.4 ms |
| サンプルの読み込みの合計 | | 267.0 ms（①102.8 + ②102.0 + ③62.2） | 133.6 ms（走査 2 回） |
| 問題ディレクトリの読み込み | | 750 回 | 300 回 |
| 保存済み Stress ケースの読み込み（`load_display_stress`、300 回） | UI・準備 | 254.7 ms | 270.0 ms |
| 通常ファイルの no-follow のオープン | | 6,612 回 | 4,815 回 |

実 `tessoku-book`（サンプルは 1 問あたり 1〜3 件）では、サンプルの読み込みは 188.6 → 81.9 ms、接続の処理は 40.2 → 0.7 ms、Stress ケースの読み込みは 365.6 → 352.2 ms でした。

- サンプルの I/O は約半分になった。回数は 5 → 2 回だが、走査は③と同じ方式（開いて読み、開き直して実体を確かめる）なので 1 回あたりのオープンが増え、1 回あたりの時間は①②より長い（合成 150 問で 1 回 約 67 ms、①②は 約 51 ms）
- Open 全体の短縮は 18〜31%。残りの大半は、モーダルの確定と準備の両方で行う保存済み Stress ケースの読み込み（問題ごとに `ContestTaskSnapshot::capture` でマニフェストを読み、解析し、読み直して照合する）と、マニフェストの解析

### 8.4 表示の準備中の監視スレッドと別の Contest の保存（計測版、`prepare`、中央値、5 回）

合成の小さい Contest を開き、全 Contest の監視準備の完了の後に、合成 150 問の Contest へ手動で切り替え、Enter の直後に別の小さい Contest のソースを保存しました。

| 指標 | P4B | P4C |
| --- | ---: | ---: |
| 切り替え（Enter から描画、ウォーム） | 595.5 ms | 453.2 ms |
| その間の監視スレッドの最大のターン（ウォーム） | 64.6 ms | 5.3 ms |
| 別の Contest の保存から受付（固定窓 150 ms を含む、ウォーム） | 170.8 ms | 173.3 ms |
| 切り替え（初めて読むファイル） | 628.7 ms | 493.0 ms |
| その間の監視スレッドの最大のターン（初めて読むファイル） | 67.9 ms | 5.6 ms |
| 別の Contest の保存から受付（初めて読むファイル） | 176.1 ms | 163.2 ms |

別の Contest の保存は、固定窓（150 ms）の後に処理されます。P4B の接続の検査（約 65 ms）は固定窓の中に収まることが多く、受付の時間の差はばらつきの範囲でした。P4C で残る 5 ms 程度のターン 1 回の中身は特定していません（Contest の切り替えに伴う索引・状態の公開と推測）。

### 8.5 保存による自動切り替え（計測版、`prepare --auto`、中央値）

| 指標 | P4B | P4C | 回数 |
| --- | ---: | ---: | --- |
| 合成 150 問への自動切り替え（保存から描画、ウォーム） | 580.1 ms | 546.9 ms | 5 |
| 同、保存から受付（P4B の検証スレッドの検査を含む） | 233.1 ms | 240.8 ms | 5 |
| 合成 150 問（初めて読むファイル）: 保存から描画 / 受付 | 1,191.3 / 796.5 ms | 1,039.7 / 754.1 ms | 3 |
| 実 `tessoku-book`: 保存から描画 / 受付 | 544.8 / 211.0 ms | 481.4 / 220.5 ms | 3 |

自動切り替えの準備（`SavedViewSwitch` の `atc-saved-view` スレッド）は①②の 2 回から走査 1 回になりました。保存の受付（検証スレッドの Contest 単位の検査）は変えていません。

### 8.6 資源（中央値）

| 指標 | P4B | P4C |
| --- | ---: | ---: |
| Contest 表示中のアイドル CPU（`cycles`、10 秒） | 4.7% | 4.5% |
| Home 中の CPU（`cycles`） | 0.2〜6.1% | 0.6〜6.0% |
| Private Bytes（Contest 表示中 / Home 中） | 11.3 / 12.5 MiB | 11.3 / 12.4 MiB |
| ハンドル（同） | 471 / 470 | 471 / 470 |
| スレッド（同） | 8 / 4 | 8 / 4 |
| Home からの再 Open（`cycles`、全周） | 34.0 ms | 32.4 ms |
| 終了（Home から） | 36.6 ms | 35.3 ms |
| 大規模 Contest の初回 Open の直後（実、ON） | 8.8 MiB / 473 | 8.9 MiB / 473 |

記録は準備から接続までの間だけ存在し（Contest ごとに 1 つ、マニフェストの内容と問題一覧の複製）、接続の後は保持しません。スレッドは増えていません。

### 8.7 目標との対応

| 目標 | 結果 |
| --- | --- |
| 通常 Contest の初回 Open 100 ms 以内を維持 | 達成（73.4 ms） |
| 通常 Contest の再 Open 50 ms 以内を維持 | 達成（33.9 ms） |
| 大規模 Contest の重複読み込みの削減 | サンプルの読み込み 5 → 2 回、サンプルの I/O の時間 約 −50%、Open 全体 −18〜31%（8.2・8.3） |
| 表示準備中の監視スレッドの占有の解消 | 達成（接続の処理 40〜68 ms → 1 ms 未満、最大のターン 65 → 5 ms） |

## 9. 残っている表示準備の I/O（P4C の対象外、統合レビューへの引き継ぎ）

計測（8.3）で、大規模 Contest の表示準備に残る主な処理を確認しました。いずれも今回は変えていません。

| 処理 | 規模（合成 150 問、初回 Open） | 内容（コード） | 扱い |
| --- | --- | --- | --- |
| 保存済み Stress ケースの読み込み | 約 255〜270 ms（実 151 問で約 350 ms）、300 回 | `stress::load_saved_case_for_problem` が問題ごとに `ContestTaskSnapshot::capture`（Contest ディレクトリを開き、Recovery 状態を調べ、マニフェストを読んで解析し、もう一度読み直して照合）を行い、その問題の保存済みケースを task に結び付けて読む | Stress の所有・task の結び付けの契約に関わるので、P4C の範囲（サンプルの重複）では変えなかった。1 回の表示準備の中で 1 つのスナップショットを全問題に使う案が考えられるが、問題ごとの再検証（`revalidate`）の意味を確認する必要がある |
| UI スレッドの確定 | 約 220〜250 ms | Enter の時点の分類（Existing・RepairRequired・Missing）のため、表示の準備と同じ読み込み（Stress・User Input を含む）を UI スレッドで行い、結果は宛先のパスだけを使う | サンプルは 1 回の走査にした。Stress・User Input の読み込みを確定から外す、または確定の結果を準備へ渡す案がある。確定と準備の間の変化の検出（準備側の再確認）をどう扱うかを決める必要がある |
| マニフェストの解析 | 約 85〜95 ms、約 300 回 | 主に上の Stress の読み込みの中 | 同上 |

## 10. 全回帰（Windows、PowerShell）

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功。警告 0 件 |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告 13 件（重複を除く 5 種類）。比較元 `dced97a` の `git archive` で実行した clippy と種類・件数が一致（新しい警告なし） |
| `cargo test --locked --all-features --no-fail-fast` | 2 回目で成功。本体 2,314 件成功・15 件 ignored・失敗 0（P4B から 7 件増）。統合テストもすべて成功 |
| `cargo build --locked --release` | 成功（警告 1 件 `src/tui/folder_selection.rs` の未使用フィールド。比較元のビルドでも同じ） |
| `git diff --check` | 成功 |

- clippy の 1 回目は 15 件で、`large_enum_variant` が 2 件増えていた（記録を値で持った `Command` と `SwitchTargetPreparation`）。記録を `Box` に入れて解消した（8 章の計測の後の変更）
- 全テストの 1 回目（PowerShell）は、本体 2,313 件成功・失敗 1 件。失敗は `native_callbacks_received_before_reopen_are_absorbed_whatever_their_window`（`reopen took the inbox`。再 Open の後に Windows の通知が遅れて届いた）。P4B の 12 章に同じ症状を記録したテストで、このテストの接続は記録を渡さない（`None`）ので、P4C の変更で通る処理は無効化の時刻の更新だけ（I/O なし）。単独で 20 回ずつ実行すると、比較元（`dced97a`）・比較先ともに 1/20 回失敗した。既存の不安定さと判断した（両方で再現を確認）
- 2 回目の全テスト（PowerShell）はすべて成功。監視・TUI・通知・Workspace のテスト（324 件）は、その後 3 回連続で成功した
- 作業中に Git Bash から実行した全テストでは、C++ の Debug ビルド（`0xC0000139`）、コンソールの Ctrl+C、`verdict_exit_cli` の C++ のテストが失敗した。P4B 12 章と同じく Git Bash の環境（PATH とコンソール）によるもので、PowerShell では成功した

## 11. macOS・Linux への影響

- 変更したコードはプラットフォーム共通です。走査は `open_contest_destination_nofollow`・`open_managed_directory`・`validate_regular_utf8_at`・`opened_directory_identity`（Unix はデバイスと inode、Windows はボリュームのシリアル番号とファイルインデックス）を使い、いずれも従来の③・`ContestTaskSnapshot` と同じ関数です
- `tests` の実体の比較は inode を使うので、`tests` を削除して作り直したときに inode が再利用されると、同じ実体と判断する可能性があります（Contest ディレクトリの実体の比較と同じ性質）。Refresh・Migrate は古い `tests` を退避してから置き換えるので、その間に inode は再利用されません。手動の削除と作り直しは、トポロジー通知の受信時刻（4.2）でも防ぎます（通知が走査の後に届いた場合）
- macOS（FSEvents）の通知は遅れて届くことがあり、受信時刻は変化の発生より後になります。受信時刻を使う判断は安全側に働きます（走査の後に届いた通知は記録を捨てる）
- macOS・Linux での型検査とテストは実行していません

## 12. 維持した契約

- P1: Contest 単位の検査の判定条件と拒否範囲（ファイル名・連番・対・件数・UTF-8・通常ファイル・リンクをたどらない・読み込み中の変更）、検査に失敗した Contest を実行しないこと、不合格を保持しないこと、合格を世代ごとに保持しトポロジー通知・Home・新しい世代で破棄すること
- 実行時の問題単位の検査（各 Sample Test が対象問題のサンプルを 2 回読んで確認する）。表示の準備で読んだ内容を実行に使わない
- 所有の確認（`revalidate`、`matches_view`）、ディレクトリ実体の確認、Recovery 状態の確認
- P4B の受付順（予約と正式な受付、締め切り、検査の共有と無効化）。記録は保存の検査に使わない
- `SavedViewSwitch` の最新保存先・手動切り替え優先の規則
- CLI の `atc contest` の判定（`inspect_contest_target` は変えていない）
- 失敗時のエラーの文言（件数の不一致などは従来の `load_verified_samples` で作る）

利用者に見える違いは、大規模 Contest の Open・切り替えが速くなることだけです。Open・切り替えの準備中にサンプルのファイルが書き換えられている場合のエラー（読み込み中の変更）は、P4B までは接続の検査で起きていたものが準備の時点で起きます（同じエラーの種類）。[Testing](../testing.md#cross-contest-watch) の「Contest を開いたとき」の確認の説明はそのまま正しいので、利用者向けの文書は変えていません。

## 13. 残存する非保証範囲

- 表示の準備の走査の後、接続までの間に `tests/<問題>/` 内のファイルだけが変更された場合、記録を使った接続は成功し、その問題の実行が実行時の検査で失敗する（P1 の「合格の後の変更」と同じ範囲。その間隔は数 ms〜数百 ms）
- `tests` を削除して同じ inode で作り直した場合、トポロジー通知が走査より前に届いていれば、記録を使う可能性がある（Unix。11 章）
- モーダルの確定（UI スレッド）と準備（準備スレッド）は、それぞれ独立に走査する。確定の記録は使わない
- P4B までの非保証（OS 通知の到着順と受付順、Home 中の書き込みの吸収の範囲など）は変えていない

## 14. 未検証事項

- macOS・Linux での型検査とテスト（11 章）
- ネットワークドライブなど、ディレクトリの実体の情報が安定しないファイルシステム（記録が使えず従来の検査になるか、誤って同じと判断するかを確かめていない）
- 計測は 3〜5 回。初めて読む状態の計測は合成の Workspace だけ
- 8.4 で残る 5 ms 程度のターンの中身
- 実際の TUI での、記録が使えない場合（準備と接続の間の `tests` の置換など）の動作。単体のテストでだけ確かめた

## 15. P0〜P4C の統合レビューで確認すべき事項

- 4.2 の条件で、記録が Contest 単位の検査の代わりになることの妥当性。特に、合格の時点が準備の走査の時点になること（INVARIANTS の表現）と、`samples_invalidated_at` に受信時刻を使うこと
- 走査（`check_contest_samples`）と③（`verify_watch_samples`）の判定条件が今後も一致し続けること。現在は `the_view_sample_check_accepts_exactly_…` で固定しているが、両者は別の関数で、共通化はしていない（③は問題ごとの取消を持ち、走査は記録を作る）
- 9 章の保存済み Stress ケースの読み込みと UI スレッドの確定。大規模 Contest の Open の残りの大半で、それぞれ Stress の契約、確定と準備の間の再確認に関わる
- P4A〜P4C で監視スレッドに加えた状態（背景の初期化、予約の列、検証スレッド、無効化の時刻）の相互作用の全体の確認
- macOS・Linux での全回帰
