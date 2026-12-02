# Contest 表示準備の性能改善 P4D

開発者向けの実装・検証記録です。2026-12-02、Windows 11 Home（build 26200）x86_64、ローカル NTFS（D:）、Microsoft Defender のリアルタイム保護が有効（設定は変更していない）、管理者でない通常権限、rustc 1.97.1、Python 3.14.4。計測の道具は [tools/cross-contest-perf](../../tools/cross-contest-perf/README.md)、条件は [P0・P1](windows-cross-contest-performance-p0-p1.md) の 2 章と同じです。

- 比較元: `8f3cc87`（R3 と最終レビューの記録を含む HEAD）
- 比較先: 比較元に P4D と N1・N2 の対応を加えた作業ツリー（未コミット）
- 根拠の区別: **実測**は今回の実行結果、**コード**はソースの記述、**推測**は未確認の解釈
- 計測ログ・Workspace の複製・集計は `target/perf-p4d/` にあります（Git 管理外）。計測順序は `target/perf-p4d/run_all.sh`、集計は `target/perf-p4d/summary.txt`

本書は P4D（表示準備の保存済み Stress ケースの読み込みでの、Contest マニフェストの重複読み込み・解析の削減）と、最終レビューの N1・N2（テストの指摘）だけを扱います。P5（定期照合）・P6（並列化・永続キャッシュ）、Source Snapshot、Stress の保存形式、監視基盤には手を入れていません。

## 1. 結論

- **原因**: 表示準備の各段階（UI の確定、準備スレッド、自動切り替えの準備）で、`load_watch_data` が全 N 問に `load_saved_case_for_problem` を呼び、1 問ごとに `ContestTaskSnapshot::capture`（マニフェストの読み込み 2 回・解析 1 回）と読み込み後の `revalidate`（1 回）を行っていた。1 段階で `3N` 読み込み・`N` 解析、手動 Open（UI＋準備）で `6N`・`2N`。`.atc/stress` がない Contest も同じ経路を通っていた（2 章）
- **採用した設計**: 1 段階の中だけで、全問題を 1 つのスナップショットに束縛する（`ContestTaskSnapshot::capture_problems`、読み込み 2 回・解析 1 回）。各問題は従来どおり `load_saved_case_for_task` で、問題単位の共有ロック・世代の読み込み・読み込み後の再照合を行う。`.atc/stress` がきれいに存在しない場合に限り、全問題を「保存なし」とし、束縛の後に 1 回だけ再照合する（3 章）。段階をまたぐキャッシュ・永続キャッシュは追加していない
- **回数（コードと実測）**: 1 段階あたり、保存先ありで `3N → N + 2` 読み込み、`N → 1` 解析。保存先なしで `3N → 3`、`N → 1`。手動 Open（合成 150 問）でマニフェストのスナップショット読み込み 906 → 309 回（保存あり）／ 906 → 12 回（なし）、解析 302 → 4 回（6 章）
- **Stress 読み込みの時間（計測版、手動の初回 Open、2 段階の合計、中央値 3 回）**: 実 `tessoku-book`（151 問）保存なし 349.6 → 2.7 ms、保存あり 412.3 → 151.7 ms。合成 150 問 保存なし 251.2 → 2.1 ms、保存あり 311.6 → 118.4 ms
- **Open 全体（リリース版、ON、中央値 5 回）**: 実 `tessoku-book` の初回 Open 588.6 → 248.6 ms（保存なし、−58%）、657.9 → 396.4 ms（保存あり、−40%）。`typical90`（90 問）への切り替え 353.6 → 173.2 ms（−51%）、382.5 → 260.2 ms（−32%）。通常の ABC は 75.2 → 74.7 ms で変わらない（7 章）
- **維持した契約**: 問題ごとの共有ロックと読み込み後の再照合、所有・Recovery・staging・大小文字・リンク・通常ファイル・`meta.toml` の確認、旧形式の扱い、Windows のハンドルと Rename の順序、問題ローカルなエラーと準備全体のエラーの区別を維持した（4 章）。束縛の時点が「問題ごと」から「段階の開始時」になり、段階の途中でマニフェストが変わると、従来は問題の間で新しいマニフェストに束縛し直して続けていたものを、準備全体のエラーにする（5 章）
- **UI 確定の二重読み込み**: 縮小しない。分類・拒否・エラー表示の時点が変わるため（8 章）
- **N1・N2**: N1 はテストのみ修正し、両方の処理順を決定的に検査するテストを追加。N2 は監視枠を `WorkspaceRuns` に注入できるようにし、停止期限切れ後の再 Open・Config 変更・OFF 移行を本番の枠で検査（9 章）
- **回帰**: 10 章
- **macOS・Linux**: 型検査・テストは実行していない（11 章）

## 2. 修正前の呼び出し経路

### 2.1 表示準備の経路（コード）

| 経路 | 段階 | Stress の読み込み |
| --- | --- | --- |
| Workspace Home・Switch Contest のモーダルからの Open、Home からの再 Open、手動切り替え | ① UI の確定 `resolve_contest_open` → `PreparedWatchInput::resolve_for_switch` → `load_watch_input_checked` → `load_watch_data` | N 問 |
| 同上 | ② 準備スレッド `prepare_workspace_contest_entry_with` → `PreparedWatchInput::load_checked` → `load_watch_input_checked` → `load_watch_data` | N 問 |
| 保存による自動切り替え | `SavedViewSwitch::prepare` → ②と同じ（表示が同じ世代なら準備を省く） | N 問 |
| 起動時の直接 Contest、Refresh・Migrate 後の表示再構築、Cross-Contest OFF、Standalone Watch | `PreparedWatchInput::load` → `load_watch_input_checked` → `load_watch_data` | N 問 |

UI の確定①で使う正常時の結果は `destination` と分類だけで、表示データは捨てる。

### 2.2 Stress 側のマニフェスト読み込みの内訳（1 問あたり、コード）

| 読み込み | 場所 | 保証していたこと |
| --- | --- | --- |
| 1 | `ContestTaskSnapshot::capture` の `read` | Contest ディレクトリの実体（no-follow）、Recovery 状態、マニフェストの内容とファイル実体を取得し、解析して Contest ID と problem index／task ID の組の存在を確認（所有束縛の確立、解析 1 回） |
| 2 | `capture` 内の `revalidate` | 束縛の確立直後の再照合。解析中に実体・Recovery・マニフェストが変わっていれば、Stress に触る前に拒否 |
| 3 | `load_bound_saved_case` の `revalidate` | 保存ケースを共有ロックの下で読んだ後の再照合。ケースがない場合、問題ローカルなエラーの場合も行い、Contest の変化は準備全体のエラー（`is_unscoped_load_error`） |

`revalidate` は解析しない（内容とファイル実体・ディレクトリ実体・Recovery の集合の比較）。1 と 2 は `capture` の失敗として、3 は再照合の失敗として、ともに準備全体のエラーに変換していた。問題固有のエラー（`problem_saved_case_error`）は、その問題の表示に留める。

### 2.3 回数（コード）

| | 1 段階 | 手動 Open（①＋②） | 150 問の手動 Open |
| --- | ---: | ---: | ---: |
| Stress 側のマニフェスト読み込み | `3N` | `6N` | 900 |
| Stress 側のマニフェスト解析 | `N` | `2N` | 300 |

計測版の実測（合成 150 問の初回 Open）は、スナップショット読み込み 906 回・`parse_contest_metadata` 302 回（Stress 以外の `check_contest_samples`・`load_metadata` 等を含む）。

## 3. 採用した設計

### 3.1 共有スナップショット

`stress::load_saved_cases_for_view(destination, contest)` を追加し、`load_watch_data` はこれを 1 段階に 1 回呼ぶ。

1. `ContestTaskSnapshot::capture_problems(destination, contest_id, problems)`。Contest ディレクトリを no-follow で開き、`read`（実体・Recovery・マニフェスト）、1 回だけ解析、`validate_contest_identity`、各問題の index と task ID の組の存在を確認（`capture` と同じ照合を全問題に対して行う。旧 `problem()` と同じエラー）、`revalidate`。失敗は準備全体のエラー
2. `.atc/stress` が存在しない（下記の条件）なら、`revalidate` を 1 回行い、全問題を保存なしにする
3. それ以外は、各問題について位置順に `load_saved_case_for_task(destination, contest_id, problem, &snapshot)`。中身は従来の `load_bound_saved_case`（問題の共有ロック、未完了世代・staging の確認、世代の読み込み、共有スナップショットでの `revalidate`）。準備全体のエラーを観測した時点で残りの問題を読まずに返す。問題ローカルなエラーは結果に入れて続ける

束縛は `load_watch_data` に渡された `contest`（同じ段階で `load_metadata` が読んだもの）の問題一覧に対して行う。スナップショットは関数の中だけに存在し、段階をまたいで保持しない。`load_saved_case_for_problem` は呼び出し元がなくなったので削除した。

### 3.2 `.atc/stress` がない場合の早期 return

条件は、全問題の index が `validate_problem_index` を通り、かつ `open_stress_directory` が `Ok(None)`（`.atc` の下に `stress` が見つからない）であること。エラー（ファイル・リンク・reparse point・権限など）の場合は採用せず、従来どおり問題ごとの経路で各問題のエラーとして報告する。

省略しないこと（コード）:

- Contest の所有と Recovery の確認は束縛（1）に含まれ、存在しないことを観測した後の `revalidate` で再確認する。束縛から再照合までの間に Contest の実体・Recovery・マニフェストが変われば準備全体のエラー
- Stress 側の Recovery 記録・staging・ロックファイルは `.atc/stress` の中にしかないので、保存先がなければ確認対象がない。保存先を作らない（共有ロックの no-clobber 作成も起きない）

この判定の後に別の保存が `.atc/stress` を作った場合は「保存なし」を返す。これは、従来の経路で、ある問題を読んだ直後に保存された場合と同じ扱い（準備の後の保存）。

### 3.3 回数（コード、1 段階）

| 条件 | 読み込み | 解析 |
| --- | ---: | ---: |
| `.atc/stress` あり | `N + 2`（束縛 2、各問題の再照合 N） | 1 |
| `.atc/stress` なし | 3（束縛 2、再照合 1） | 1 |
| 問題なし | 0 | 0 |

## 4. 所有・ロック・事後照合の維持

| 契約 | 扱い |
| --- | --- |
| Contest ディレクトリの実体、マニフェストの内容とファイル実体 | `capture_problems` の `read` と、各問題の後の `revalidate` で確認（同じ内容への置き換えも実体の違いで検出） |
| Contest ID、problem index、task ID の対応 | 1 回の解析で全問題を確認。`capture` と同じ条件 |
| Contest の Recovery 状態 | スナップショットに含まれ、各再照合で比較 |
| 問題単位の共有ロック | 変更なし（`load_saved_case_status_with_hook`） |
| 世代ディレクトリの安全な読み込み、Windows のハンドル寿命と Rename | 変更なし。スナップショットのファイルを読み終えてからロックを外す順序はそのまま |
| 未所有の staging・Recovery 記録の拒否、大小文字の重複、symlink・reparse point、通常ファイル、`meta.toml` の所有、旧形式 | 変更なし（問題ごとの読み込みの中） |
| 読み込み後の事後照合 | 問題ごとに維持。全問題の終了時に 1 回だけ照合する方式は採らない |
| 問題ローカルなエラーと準備全体のエラー | 区別を維持（`is_unscoped_load_error`）。準備全体のエラーでは残りの問題を読まない |
| P4C のサンプル検査、R1〜R3 の監視・受付 | 変更なし。Stress の読み込みは監視・受付の経路と独立 |

## 5. 外部変更時の挙動

テストは `stress.rs` の `view_load` モジュール。段階の途中の変更は、2 問目の読み込みの直前（保存先なしは、存在しないことの観測の直後）に起こしている。

| 外部変更 | 修正後の挙動 | 修正前との差 |
| --- | --- | --- |
| マニフェストの内容の変更 | その問題の再照合で準備全体のエラー。残りは読まない | 修正前は、問題と問題の間の変更なら次の問題で新しいマニフェストに束縛し直し、続けていた（表示する問題一覧は段階の冒頭の読み込みのまま）。修正後は段階の開始からの変更をすべて検出する |
| 同じ内容のマニフェストへの実体置換 | 同上 | 同上 |
| Contest ディレクトリの移動・置換 | 同上 | 同上 |
| Recovery 状態への遷移（`.atc-recovery-*` の出現） | 同上 | 同上 |
| 問題一覧・task ID の変更 | 段階の開始前なら束縛でエラー、途中なら再照合でエラー | 同上 |
| Refresh・Migrate | Contest の更新は上のいずれか（マニフェスト・Recovery・実体の変化）として現れ、準備全体のエラー。完了後の表示準備は新しいマニフェストに束縛する | 同上 |
| Stress ケースの保存・削除・世代の置換 | 問題ごとに、その問題の共有ロックの時点の 1 世代を読む。保存中なら共有ロックで待ち、新しい世代だけを読む | なし |
| 問題別ロックの競合 | 共有ロックで待つ | なし |
| 所有不明の Stress staging | 準備全体のエラー | なし |

エラーは従来と同じ `Interrupted` の文言（「contest data or task changed during the operation; reopen the contest and retry」など）で、表示準備の失敗として報告される。再試行は通常の Open と同じ。段階の途中の変更で失敗する範囲は、修正前より広い（問題と問題の間の変更も検出する）。いずれも別の世代を表示しない方向の変化で、所有の確認を弱めていない。

## 6. 修正前後の読み込み・解析回数

### 6.1 テスト（コード上の経路を実行、計数はテストスレッドの `manifest_reads`）

| テスト | 条件 | 修正後 | 修正前の経路（同じテスト内で計測） |
| --- | --- | --- | --- |
| `without_saved_stress_directory_reads_the_manifest_three_times_and_parses_once` | 5 問、保存先なし | 3 読み込み・1 解析 | 15・5 |
| `saved_cases_read_the_manifest_n_plus_two_times_and_parse_once` | 5 問、現行・旧形式の保存あり | 7・1 | 15・5 |
| `manual_open_manifest_reads_grow_by_one_per_problem_only_with_saved_stress`（watch_tui） | 手動 Open（UI＋準備）、10 問・150 問 | 保存先なし 6・2（問題数によらない）、あり 24・2 → 304・2 | — |

### 6.2 実測（計測版、手動の初回 Open、中央値 3 回。全スレッドの合計で、監視スレッドの読み込みを含む）

| 条件 | スナップショット読み込み | `parse_contest_metadata` |
| --- | ---: | ---: |
| 合成 150 問、保存なし | 906 → 12 | 302 → 4 |
| 合成 150 問、保存あり | 906 → 309 | 302 → 4 |
| 実 `tessoku-book` 151 問、保存なし | 911 → 11 | 304 → 4 |
| 実 `tessoku-book` 151 問、保存あり | 911 → 311 | 304 → 4 |
| 通常の ABC | 28 → 10 | 10 → 4 |

保存ありの 309・311 は `2 × (N + 2)` ＝ 304・306 に、Stress 以外の読み込みを加えた値。

## 7. 性能

比較元 `p4d_before.exe`（`8f3cc87` を `git archive` で取り出してビルド）と比較先 `atc.exe`、計測版 `p4d_before_probe.exe`・`p4d_after_probe.exe` を交互に計測した（実測）。Workspace は P4C の複製をさらに複製したもの（実 Workspace の原本・Cookie・設定・Registry は使っていない。各実行は `APPDATA`・`LOCALAPPDATA` を `target/perf-p4d/env` に向ける）。

- **実 Workspace の複製**（176 Contest、1,464 問）。実際の `tessoku-book`（151 問）と `typical90`（90 問）。保存済み Stress ケースはない
- **実 Workspace の複製・保存あり**: 上の複製の `tessoku-book`・`typical90` に、10 問ごとに 1 件（16 件・9 件）の現行形式（v3）の保存ケースを作った。生成は `target/perf-p4d/stress_cases.py`。本番の `atc test` が保存ケースとして再実行することを確認した
- **合成**: P3 10.2 の合成 Workspace（150 問・90 問、各 3 サンプル）。保存ありは同様に 15 件・9 件

### 7.1 通常の Contest（実 Workspace の複製、リリース版、中央値 5 回）

| 指標 | R3 | P4D |
| --- | ---: | ---: |
| 初回 Open（ON） | 75.2 ms | 74.7 ms |
| 手動切り替え（ON） | 34.9 ms | 35.9 ms |
| Home 復帰（ON） | 26.2 ms | 23.0 ms |
| Home からの再 Open（ON） | 35.1 ms | 36.0 ms |
| OFF の初回 Open / 切り替え / 再 Open | 34.0 / 64.3 / 33.0 ms | 33.7 / 64.0 / 33.4 ms |
| Stress 読み込み（計測版、初回 Open、2 段階） | 6.0 ms | 1.6 ms |

差はばらつきの範囲。

### 7.2 大規模 Contest（リリース版、中央値 5 回。切り替え先は `typical90`）

| 指標 | R3 | P4D | 差 |
| --- | ---: | ---: | ---: |
| 実 151 問 保存なし: 初回 Open（ON） | 588.6 ms | 248.6 ms | −58% |
| 同: 切り替え / Home からの再 Open（ON） | 353.6 / 502.4 ms | 173.2 / 182.3 ms | −51% / −64% |
| 同: 初回 Open / 切り替え / 再 Open（OFF） | 479.9 / 311.7 / 461.9 ms | 122.7 / 145.5 / 140.4 ms | |
| 実 151 問 保存あり: 初回 Open（ON） | 657.9 ms | 396.4 ms | −40% |
| 同: 切り替え / Home からの再 Open（ON） | 382.5 / 557.1 ms | 260.2 / 332.2 ms | −32% / −40% |
| 同: 初回 Open / 切り替え / 再 Open（OFF） | 547.8 / 359.5 / 523.8 ms | 288.0 / 226.2 / 294.5 ms | |
| 合成 150 問 保存なし: 初回 Open / 切り替え / 再 Open（ON） | 504.6 / 246.3 / 458.5 ms | 257.0 / 138.4 / 215.2 ms | −49% / −44% / −53% |
| 合成 150 問 保存あり: 同 | 557.5 / 283.0 / 496.2 ms | 367.7 / 202.8 / 349.6 ms | −34% / −28% / −30% |

### 7.3 Stress 読み込みと Open 全体の内訳（計測版、ON、初回 Open、中央値 3 回）

| 条件 | Stress 読み込み（2 段階） | 削減率 | Enter から操作可能まで | 短縮率 |
| --- | ---: | ---: | ---: | ---: |
| 実 151 問 保存なし | 349.6 → 2.7 ms | −99% | 581.3 → 232.3 ms | −60% |
| 実 151 問 保存あり | 412.3 → 151.7 ms | −63% | 639.4 → 388.7 ms | −39% |
| 合成 150 問 保存なし | 251.2 → 2.1 ms | −99% | 510.9 → 256.5 ms | −50% |
| 合成 150 問 保存あり | 311.6 → 118.4 ms | −62% | 562.4 → 371.2 ms | −34% |

UI の確定（`resolve_contest_open`）は実 151 問 保存ありで 262.7 → 127.9 ms、準備は 262.0 → 130.8 ms。保存ありで残る Stress の時間（1 段階 約 60〜75 ms）は、問題ごとの `.atc/stress` のオープン、ロックファイルのオープンとロック、`saved_generation_name` の保存先の列挙、再照合 1 回（Contest ディレクトリのオープン・Recovery の走査・マニフェストの読み込み）。マニフェストの読み込み自体は 1 段階 150 回で約 10 ms（推測を含む内訳。問題ごとの列挙と再照合の Recovery 走査が主と考えるが、個別には計測していない）。

### 7.4 自動切り替えと保存の受付（計測版、ON、中央値 5 回）

| 指標 | R3 | P4D |
| --- | ---: | ---: |
| 合成 150 問への自動切り替え（保存から描画）保存なし | 497.0 ms | 353.2 ms |
| 同 保存あり | 553.4 ms | 415.7 ms |
| 同 保存から受付（検証スレッドの検査を含む）保存なし / あり | 227.3 / 239.4 ms | 234.2 / 235.6 ms |
| 合成 150 問（保存あり）への手動切り替え中の、通常 Contest の保存から受付（固定窓 150 ms を含む） | 175.5 ms | 170.5 ms |
| 同 切り替え（Enter から描画） | 564.9 ms | 379.1 ms |
| 同 監視スレッドの最大のターン | 61.6 ms | 61.3 ms |

受付の時間は変わらない（保存受付・検証の経路は変更していない）。監視スレッドの最大ターンは接続時の Contest 単位の検査（P4C の再利用の対象外の条件、変更なし）。

### 7.5 資源（中央値）

| 指標 | R3 | P4D |
| --- | ---: | ---: |
| 実 151 問 保存ありの初回 Open 直後（Private Bytes / ハンドル / スレッド） | 9.0 MiB / 479 / 8 | 8.7 MiB / 481 / 8 |
| 同 Home 復帰後 | 12.8 MiB / 477 / 7 | 12.6 MiB / 477 / 7 |
| 合成 150 問 保存あり（ON）の初回 Open 直後 | 3.9 MiB / 136 / 8 | 3.7 MiB / 136 / 8 |
| `cycles`（保存ありの複製、通常 Contest、3 周）初回 Open / 終了 | 82.7 / 30.7 ms | 72.4 / 30.5 ms |

スレッド・ハンドルは増えていない。共有スナップショットは 1 段階の関数の中だけに存在する。

## 8. UI 確定時の重複処理

UI の確定（`resolve_contest_open`）は、`load_watch_input_checked` の結果を捨て、`destination` と Existing・Missing・RepairRequired・拒否の分類だけを使う（コード）。表示データの取得を縮小すると、次が変わる。

- 拒否の分類: 所有不明の Stress staging、サンプルの異常、マニフェストの変化などは、現在は確定の時点でモーダルの拒否になる。縮小すると準備スレッドの失敗として後から報告される
- エラー表示の時点と、Open 失敗後の再試行の経路（モーダルにとどまるか、準備の失敗から戻るか）
- Config 反映後の再確認（準備スレッドが確定とは別に経路を解決し直す）

このため今回は実装しない。P4D の後、UI の確定に残る Stress の処理は 1 段階分（保存先なしで 3 読み込み、ありで `N + 2`）。実 151 問の確定は保存なし 54.0 ms、保存あり 127.9 ms（計測版）。縮小する場合は、分類に必要な所有確認（少なくとも所有不明の staging の検出）を確定に残し、準備側の失敗をモーダルの拒否と同等に扱う根拠を、テストで示す必要がある。

## 9. N1・N2 の対応

### 9.1 N1（テストのみ、本番コードの変更なし）

`target/final-review/logs/requeue-probe.patch` を確認し、同じ構成のテストを本体に入れた。

- `same_problem_arrival_during_cancellation_prevents_old_requeue` は、別チャネル間の処理順に依存しない形に修正した。Run 1 の `RunRequeued` を最大 1 件まで許し、Run 1 の物理的な再実行がない（生成の記録が Run 1・3・2 のみ、`RunStarted(1)` が 1 件）、Run 1 の `RunCompleted`・`RunFailed` がない、Run 3 が完了することを検査する
- 追加: `SteppedWorker` で本番の `drain_commands`・`process_ready_completion`・`RunScheduler::start_next`・`spawn_with` を順に呼ぶ決定的なテスト 3 件
  - `stepped_completion_before_same_problem_arrival_requeues_once_and_never_restarts`: 完了通知が先。`RunRequeued(1)` は 1 件、開始は `[1, 3, 2]`
  - `stepped_same_problem_arrival_before_completion_discards_old_run_without_requeue`: 新しい Run 要求が先。`RunRequeued(1)` なし、開始は `[1, 3, 2]`
  - `stepped_interrupted_samples_run_is_still_requeued_without_replacement`: 置き換えがなければ正当な再キューを 1 件行い、開始は `[1, 2, 1]`（Sample Test の保全契約）
- 追加: `run_results.rs` の `late_messages_of_a_requeued_run_do_not_overwrite_the_same_problem_replacement`。Run 1 の再キューの後に Run 3 を受け付けると、Run 1 の後着メッセージと再受付は Run 3 の状態（`run_id` 3、`requeued` 0、待機中）を上書きしない

### 9.2 N2（監視枠の注入、本番の動作は変更なし）

- `WorkspaceWatchSlot::reserve` を `pub(super)` にし、`WatchSlotRef` を追加。本番ビルドでは常にプロセス単位の `WORKSPACE_WATCH_SLOT` を指す。テストビルドでは `WorkspaceRuns` ごとに専用の枠を作る（テストごとに別プロセスであるかのように扱う）。予約・所有権の共有・`WouldBlock` は本番の実装をそのまま通る
- `WorkspaceWatcher::start` と `ensure_available` は枠を引数に取り、`WorkspaceRuns` が自分の枠を渡す。以前はテストビルドで予約を省いていたが、今はテストでも予約する
- 追加テスト（watch_tui）: `n2_expired_stop_on_config_change_blocks_reopen_without_rebuilding`、`n2_expired_stop_on_cross_contest_off_blocks_reopen_without_rebuilding`。検証ワーカーを停止期限（25 ms に短縮）を超えて止め、`prepare_home_entry` の Config 変更・OFF 移行で停止が期限切れになった後、再 Open・Config 変更・OFF の `prepare_home_entry` と `open_workspace_registration` が `WouldBlock` を返し、`RunWorker` と監視を作らないこと、検証ワーカーの終了後に再構築できることを検査する
- 検出力の確認: `open_workspace_registration` で `RunWorker` の生成を `ensure_available` より前に動かす変更を一時的に入れると、両テストが失敗した（元に戻した）

### 9.3 N3

既知の非保証範囲（Home からの再 Open での配置照合の I/O エラー時に、切り出した通知が失われ得る）として記録のみ。本番コードは変更していない。

## 10. 全回帰（Windows、通常権限の PowerShell）

性能計測の後、最終の作業ツリーで、最初から通常権限の PowerShell で順に実行した（実測）。ログは `target/perf-p4d/regression/`。

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features --all-targets` | 成功、警告 0 |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告 13 件（引数の数、enum の大きさの差、`Drop` のない値の `drop`、不要な借用）。比較元の最終レビューのログ（`target/final-review/logs/clippy.log`）と種類・件数が同じ。新規警告なし |
| `cargo test --locked --all-features --no-fail-fast` | 成功。17 のテストバイナリで合計 2,447 件成功、失敗 0、15 件 ignored（本体 2,352 件成功・15 件 ignored） |
| `cargo build --locked --release` | 成功。警告 1 件（`folder_selection.rs` の `OpenExplorer` の未使用フィールド）は比較元のリリースビルドと同じ既存の警告 |
| `git diff --check` | 成功 |

個別の確認（実測）:

- 追加したテスト: `stress::tests::view_load` 14 件、`manual_open_manifest_reads_grow_by_one_per_problem_only_with_saved_stress`、N1 の 4 件（修正 1・追加 3）と `run_results` の 1 件、N2 の 2 件がすべて成功
- 検出力: 問題ごとの読み込み後の再照合を取り除く変更で `view_load` の 7 件、保存先なしの再照合を取り除く変更で 6 件が失敗した（一時的な変更。元に戻した）
- 既存の表示準備のテスト（初回 Open、Home からの再 Open、手動・自動切り替え、Refresh・Migrate 後、Cross-Contest OFF、Standalone Watch、所有不明・問題ローカルの staging、壊れた `meta.toml`）は変更せずに成功

## 11. macOS・Linux への影響

- 変更したコードに OS 固有の分岐はない。`capture_problems` は既存の `read`・`revalidate` と同じ部品を使い、Stress の読み込みは既存の関数をそのまま呼ぶ
- テスト: `junction_stress_directory_is_not_followed_or_treated_as_absent` は Windows のみ、`symlinked_stress_directory_is_not_followed_or_treated_as_absent` は Unix のみ。後者は今回実行していない
- `stress::tests::view_load` の `contest_directory_replacement_during_the_step_is_rejected` はディレクトリの Rename を使う。macOS・Linux の no-follow のオープンと実体 ID は既存のテストで確認済みの部品だが、本テストは未実行
- N2 の `WatchSlotRef` はテストビルドで `Box::leak` を使う（テストごとに小さな枠 1 つ）。macOS では検証ワーカーの停止は既存の `r3_mac_slot_stays_reserved_after_verifier_timeout` と同じ経路。N2 のテストは Windows でのみ実行した
- 未検証: macOS・Linux での `cargo check`・clippy・全テスト、macOS の実機計測

## 12. 未検証事項

- macOS・Linux の全回帰と CI（11 章）
- 計測は 3〜5 回、ウォームのみ（初めて読むファイルの条件は測っていない）。実 Workspace の保存ありの条件は、生成した保存ケースを使った（実際の保存の分布ではない）
- 7.3 の残りの Stress の時間の内訳は個別に計測していない
- UI の確定の縮小（8 章）は実装・計測していない
- Refresh・Migrate の最中の表示準備は、マニフェスト・Recovery・実体の変化を個別に起こすテストで代表させた。実際の Refresh・Migrate を準備の途中に挟むテストはない

## 13. リリース前に残る作業

- macOS・Linux での全回帰と CI（P4D と N1・N2 を含むコミット）
- P4D の差分の独立レビュー（特に 5 章の、段階の途中の変更をすべて準備全体のエラーにする挙動の変化）
- リリース手順は [RELEASE.md](RELEASE.md)。バージョン更新・タグ・公開はユーザーが行う
