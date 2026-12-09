# P4D-R1 独立レビューと Windows 最終回帰

2026-12-08。レビュー対象は `master` の `4f70328f704f7a35132fec7de7c257ccf85d2519`（P4D-R1）。比較元は `b6c0262a04c98080ffb0e8270c9afb3bebb88b79`。開始時の `master` は `origin/master` と一致し、作業ツリーはクリーンだった。CI の対象コミットも同じ `4f70328`。比較元と P4D の `f6ac4e9` の差はテストと文書だけで、本番コードは同じ。

レビューの時点では本番コードとテストを変更していない。レビューの後、既存の監視テストの修正を同じ `master` の作業ツリーに加えた（7.1節）。本番の受付スライスとスケジューリングは変更していない。Windows 固有の実験と比較元での検出力の確認は、`git archive` で取り出した複製（`target/perf-p4d-r1/exp-head`、`exp-base`）にだけテストを追加して行った。過去の統合レビューは繰り返さず、`b6c0262..4f70328` の差分と、そこから直接呼ばれる経路を対象にした。

7.1節の修正は `840fa7a` としてコミットされた。その macOS CI の失敗と修正、macOS 全回帰、リリース前の確認は [P4D-R1 後の macOS CI 修正](contest-view-performance-p4d-r1-macos-ci.md) に記録した。この文書の12章の「残り」は、この文書の時点の状態を表す。

環境: Windows 11 Home（10.0.26300）x86_64、AMD Ryzen 7 9800X3D、31 GiB、ローカル NTFS（リポジトリと計測用 Workspace は D:、テストの一時ディレクトリは C:）、管理者でない通常権限の PowerShell（`IsInRole(Administrator)` が `False`）、rustc・cargo 1.97.1、Python 3.14.4。Microsoft Defender の設定は確認も変更もしていない。

## 判定

P4D-R1 の対象範囲に、リリースを妨げる問題は見つからなかった。P4D の High 指摘（所有確認後の Contest 置換で、別の Contest に Stress ロックが作られる問題）は、Windows でも解消を確認した。比較元では移植した回帰12件がすべて失敗し、P4D-R1 ではすべて成功した。

| 重要度 | 発見事項 | 判定 |
| --- | --- | --- |
| 低・対象外（既存） | Stress の保存経路（`persist_failure_inner`）は、Contest の再照合の後に Contest をパスから開き直す（`CapDir::open_ambient_dir`。最後の要素の reparse point をたどる）。その後、問題別ロック（`create(true)`）とパス経由の `.atc-update.lock` を作ってから、更新ロック下で再照合する。この間に非協調の置換が入ると、置換先に空のロックファイルが残り得る。保存自体は再照合で拒否される。 | コードの読解による。再現は未実施。P4D-R1 の記録が対象外と明記した範囲。リリースは妨げない。読み込み側と同じ、照合済みハンドルからの生成に揃えることを後続の作業として推奨する。 |
| 情報・修正済み（テスト） | macOS の既存監視テスト `r1_worker_replacement_applies_verdicts_sent_before_its_failure` の失敗は、受付が次のターンに残る正当な順序をテストが許していないためで、本番での受付の欠落や順序違反ではない。P4D-R1 による退行でもない（7章）。 | レビュー後にテストを修正した。同じターンの受付と次のターンへの持ち越しの両方を許し、持ち越しはテスト専用の同期点で決定的に検証する（7.1節）。 |
| 情報 | Open Contest モーダルでは、入力のたびに `resolve_contest_open` が Stress の読み込みまで行う。このためロックの新規生成は Enter より前に起きる。P4D から続く既存の挙動。P4D-R1 では 150 問・保存ありの入力処理が長くなった（9章）。 | 縮小は「UI 確定処理の縮小」として今回の対象外。 |

## 1. 対象の差分

| ファイル | 変更 |
| --- | --- |
| `src/workspace.rs` | `ContestTaskSnapshot` に `.atc` の実体（`marker`）を追加した。照合に成功したハンドルを `RevalidatedContest`（Contest と `.atc`）として返す `open_revalidated` を追加。`capture_problems` は束縛と同時にこのハンドルを返す。`lock_contest_update_in` は照合済みの Contest ハンドルから更新ロックを開く。 |
| `src/workspace/diagnosis.rs` | Watch 登録用のスナップショットに、マニフェストを読んだ `.atc` の実体を記録する。 |
| `src/stress.rs` | `load_bound_saved_case_in` が、照合済みの `.atc` から Stress を開き、その実体を確認する。問題別ロックの新規生成では、事前の照合、更新ロックの共有取得、もう一度の照合を行う。本番の読み込みは表示準備・CLI・Watch の Sample Test・Stress 開始時の検査がすべてこの関数を通る。パスから開く `load_saved_case_status_with_hook` はテスト専用になった。 |
| `src/commands/watch_tui.rs` | 計数テストの期待値を、問題あたり2回の読み込みに更新した（テストのみ）。 |

## 2. 所有境界

| 確認点 | 実装 | 評価 |
| --- | --- | --- |
| `ContestTaskSnapshot` の照合 | Contest と `.atc` の実体 ID、Recovery の名前の集合、マニフェストの内容とファイル実体を比較する。`open_revalidated` は Contest を no-follow で開き、そのハンドルから `.atc` とマニフェストを読み、比較に成功したハンドルをそのまま返す。 | 照合に使ったハンドルと、後で操作するハンドルが同じであることを確認した。 |
| Contest ハンドルの取得 | Windows は `FILE_FLAG_OPEN_REPARSE_POINT` で開き、reparse 属性があれば拒否する。共有モードは `FILE_SHARE_READ \| FILE_SHARE_WRITE`。`destination.components().as_path()` は末尾の区切りを除き、Unix の `O_NOFOLLOW` が末尾の `/` で無効になる経路を防ぐ。 | Windows では区切りの正規化だけで、開く対象は変わらない。 |
| `.atc` からの相対アクセス | `.atc` は Contest ハンドルから `open_dir_nofollow` で開く。Stress は `open_stress_at(&marker)` で開き、その実体 ID を取る。 | 読み込み経路でパスから Stress を開き直す箇所は残っていない。 |
| Stress ディレクトリの実体 | 表示準備は段階の開始時に Stress の実体を記録し、各問題で `require_stress_identity` により比較する。単一問題の経路は最初の読み込みで記録する。 | 段階の途中で置き換えた Stress は拒否される（Windows で確認）。 |
| 問題別共有ロックの生成 | 既存なら読取専用で開いてそのまま使う。ない場合は、パスからの照合、照合済み Contest ハンドルでの `.atc-update.lock` の共有取得（非ブロッキング）、もう一度の照合を経て、保持している Stress ハンドルに `create_new`・no-follow で作る。`AlreadyExists` なら既存のロックを開き直す。 | 生成先は照合済みの Stress 実体に限られる。 |
| 別問題の staging 確認 | 同じ `open_lock` を使う。自分の問題の共有ロックを持ったまま、別問題のロックは `try_lock_shared` だけで、待たない。 | 新規生成の手順は自分の問題と同じ。 |
| 事後照合 | 世代ファイルを閉じてロックを外し、Stress と照合済みハンドルを解放した後に、Contest・`.atc`・Stress の実体を照合する。 | 失効していれば段階全体を拒否し、残りの問題を読まない。 |

パスから開き直す処理は、照合（`revalidate_stress_binding`）の中だけに残る。そこで開いたハンドルは比較に使って捨て、生成・ロック・読み込みには使わない。本番でパスから Stress を開く `open_stress_directory` は、今回対象外の保存経路だけが使う（判定の「低・対象外」）。

## 3. Contest 更新ロックとロック順序

| 主体 | 問題別 Stress ロック | Contest 更新ロック（`.atc-update.lock`） |
| --- | --- | --- |
| 読み込み（表示準備・Sample Test・Stress 開始時） | 自分の問題は `lock_shared` で待つ。別問題は `try_lock_shared` だけ。 | 新規生成の間だけ共有で `try_lock_shared`。生成後、自分の問題のロックを待つ前に解放する。 |
| Stress 保存 | 自分の問題を `try_lock` の再試行（1 ms 間隔、キャンセル可）で排他取得する。 | 排他取得の後に共有で `try_lock_shared`。 |
| Refresh・Migrate | 取らない。 | 排他で `try_lock`。 |

- **デッドロック**: Contest 更新ロックの取得はすべて非ブロッキングで、ブロックする待機は読み込み側の自分の問題の `lock_shared` だけ。その待機中は他のロックを持たない。共有から排他への昇格はない。プロセス間で待機の循環は起きない。
- **解放の順序**: 更新ロックは `open_shared_stress_lock` を抜けるときに解放する（問題別ロックの待機より前）。読み込みは、世代ディレクトリのハンドル、読み終えたスナップショットのファイル、問題別ロック、Stress と照合済みハンドルの順に解放してから事後照合する。エラー時も `?` で抜けた時点で RAII が解放する。
- **既存ロックと新規生成の区別**: 既存ロックだけを使う経路は更新ロックに触れない。新規生成は Refresh・Migrate の排他中に「contest or Stress data is being updated」で段階ごと拒否し、Stress 側にファイルを作らない。`ownership_fences_lock_creation_during_a_managed_contest_update` は、両方の条件で Windows で成功した。
- **Refresh・Migrate との競合**: 読み込みが照合済みハンドルを持っている間に、Windows で実際の `replace_refresh_data` と `apply_checked` を実行した。どちらも成功し（子要素の Rename は妨げられない）、読み込みは段階全体のエラーになった。`.B.lock` は作られず、ツリーは更新直後と一致した。
- **Stress 保存・削除・Recovery との競合**: 更新ロックは共有同士で両立する。問題別ロックの排他中は、読み込みが待ってから新しい世代だけを読む。`view_load_waits_for_a_locked_generation_replacement_and_reads_only_the_new_one` と `stress_save_and_delete_between_problems_show_each_problems_coherent_generation` は Windows で成功した。
- **長時間の待機**: 自分の問題のロックの待機に期限はない（既存の仕様。P4D-R1 も期限を導入していない）。待機中に保持するのは照合済みハンドルと Stress ハンドルだけで、更新ロックは持たない。このため Refresh・Migrate を止めない。Windows では待機中、Contest と `.atc` の Rename が拒否される（4章）。
- **保証の範囲**: 生成の直前の照合と更新ロックで防げるのは、協調する書き手（Refresh・Migrate・Stress 保存）との競合だけ。非協調の外部変更は実体 ID とマニフェストの比較で検出する。比較の間に変更して元に戻した状態や、実体 ID の再利用は保証しない。

## 4. Windows 固有の検証

ディレクトリの共有モード: 製品の Contest のオープンと、cap-std のディレクトリのオープン（`.atc`・Stress・世代）は `FILE_SHARE_DELETE` を含まない。cap-std はディレクトリについてこれを強制し、名前の変更と削除を防ぐ設計になっている。ロックファイルと更新ロックは cap-std の既定の `READ \| WRITE \| DELETE`。

| 条件（Windows・NTFS、複製の実験テスト） | 結果 |
| --- | --- |
| 照合済みハンドルを保持した直後（`after_verify`）に Contest を Rename。B のロックは未生成 | `ERROR_SHARING_VIOLATION`（32）で拒否。読み込みは元の実体で成功し、`.B.lock` と `.atc-update.lock` は元の Contest にだけできた。 |
| 同じ時点で `.atc` を Rename | 32 で拒否。結果は上と同じ。 |
| 同じ時点で Workspace（Contest の親）を Rename | `ERROR_ACCESS_DENIED`（5）で拒否。結果は上と同じ。 |
| 同じ時点で `.atc/stress` を Rename（この時点では Stress はまだ開いていない） | Rename は成功。読み込みは「stress directory changed」で段階全体のエラー。ツリーに新しいファイルはない。 |
| 比較: P4D と同じく Stress のハンドルだけを保持 | Contest・`.atc` の Rename は 5、Stress の Rename は 32 で拒否。読み込み中に祖先の Rename が拒否される範囲は P4D と実質的に同じで、Contest・`.atc` のエラーコードが 32 に変わる。 |
| 問題の間（ハンドルを持たない時点）に Contest・`.atc`・Stress を junction に置換。置換先に B の世代と C の staging があり、ロックはない | 4件すべて段階全体のエラー（「reparse point」、Stress は `os error 681` = `ERROR_STOPPED_ON_SYMLINK`）。置換先に `.B.lock`・`.C.lock`・`.atc-update.lock` はなく、ツリーは一致した。比較元では、別 Contest への junction でも置換先に `.B.lock` が作られた。 |
| ロードの成功直後に Contest を Rename して削除 | 成功。ハンドルは残らない。 |
| 既存の `.A.lock` に読取専用属性 | そのまま使われ、読み込みは成功し、属性は変わらない。 |
| 同期点なしの競合（150回）。別スレッドが Contest を外部 ID の Contest に入れ替え、Rename が拒否されたら再試行する | 置換先は150回とも不変。145回で Rename が一度以上拒否された。比較元でも150回とも不変で、この競合には検出力がない。補助の確認にとどめ、検出の根拠は同期点を使う回帰に置く。 |

- Unix 専用の `ownership_uses_the_verified_marker_after_ambient_destination_changes` は Windows で実行されない。同じ窓での Rename は、上の表のとおり Windows が拒否する。この拒否は、ディレクトリのハンドルに `FILE_SHARE_DELETE` を与えない既存の設計によるもので、所有確認を弱めるものではない。Rename が成功する時点（問題の間）は、移植したクロスプラットフォームの回帰で確認した。
- 共有ロックを外す前にファイルハンドルを閉じる順序は P4D から変わっていない。`load_saved_case_in` は世代ディレクトリを閉じ、スナップショットを読み終えてから問題別ロックを外す。
- 既存の `junction_stress_directory_is_not_followed_or_treated_as_absent`（段階の開始時点から Stress が junction）は、問題ごとのエラーのまま成功した。
- ロックファイルを他者が削除すること（`FILE_SHARE_DELETE` で可能）は、非協調の変更として保証外。P4D-R1 も永続ロックを削除しない。

## 5. 置換先への副作用

P4D-R1 の回帰13件のうち、Unix 専用の1件を除く12件を Windows で実行した。同じ12件を比較元に移植して実行した（`exp-base`）。

| 回帰 | P4D-R1（Windows） | 比較元（Windows） |
| --- | --- | --- |
| 別 Contest ID への置換、同一 ID の別実体、マニフェスト内容の変更、同じ内容の別マニフェスト、task ID の変更、Recovery、Refresh、Migrate（8件） | 成功 | すべて失敗。`.B.lock`・`.C.lock` を置換先に作った（`(true, true)`）。 |
| `.atc` の置換（マニフェストのファイル実体は同じ） | 成功 | 失敗。置換を検出せず、読み込みが成功した。 |
| Stress ディレクトリの置換 | 成功 | 失敗。置換を検出しなかった。 |
| 更新ロック保持中の新規生成の拒否 | 成功 | 失敗。拒否しなかった。 |
| Sample Test の古い束縛 | 成功 | 失敗。別 Contest に `.B.lock`・`.C.lock` を作った。 |

- 8件の共通の手順は、B の開始時点で置換先に `.B.lock`・`.C.lock` がないことを確認してから読み込みを続ける。拒否のエラーの種類、両ロックが存在しないこと、ディレクトリの実体 ID とファイルの内容・実体を含むツリー全体の一致を検査する。既存の世代と staging は変更されなかった。
- 差分にファイルやロックを削除する処理はない。永続ロックを削除して副作用を隠す修正にはなっていない。
- 計数テストの期待値の変更（`saved_cases_read_twice_per_problem_and_parse_once`、`manual_open_manifest_reads_grow_by_two_per_problem_only_with_saved_stress`）は、事前照合の追加に対応するもので、解析回数の検査は残っている。

## 6. P4D の既存契約

| 契約 | 確認 |
| --- | --- |
| 保存先なしの早期 return | 照合済みの `.atc` に Stress がなければ、ハンドルを解放して Contest を事後照合し、全問題を保存なしとする。`without_saved_stress_directory_reads_the_manifest_three_times_and_parses_once` が成功。 |
| 段階内での解析の共有 | 解析は段階ごとに1回のまま（計数テストと計測版で確認）。 |
| 問題ごとの事後照合 | すべての問題で行う。変化を観測した問題で停止する。 |
| 問題ローカルなエラーと段階全体のエラーの区別 | `open_lock` が返す段階全体のエラーはそのまま伝え、それ以外は問題ローカルにする。`problem_local_errors_stay_local_and_unowned_staging_rejects_the_step` が成功。 |
| Stress の現行形式・旧形式、Recovery・staging の所有確認 | `load_saved_case_in` と `ensure_no_interrupted_generation_with_hook` の判定は変わらず、ロックの取得方法だけを差し替えた。 |
| CLI・Sample Test・Standalone Watch | `commands/test.rs` の `load_saved_case_for_task` と Stress 開始時の検査が `load_bound_saved_case` を経由する。全回帰で成功。 |
| 段階をまたぐキャッシュを持たない | スナップショット、照合済みハンドル、Stress の実体 ID は関数内の値で、段階をまたいで持たない。 |

性能のために必要な事前照合を省いた箇所はない。

## 7. macOS で観測された既存の監視テスト失敗

`r1_worker_replacement_applies_verdicts_sent_before_its_failure` は、`wait_checked` が `abc482` の検証状態が確定した時点で戻ることを前提に、その直後の受付件数を2件と検査する。`advance_admissions` は判定を1件でも適用した後、受付スライス（2 ms）の時間が残っていなければ、そのターンでは受付に進まず `more = true` を返す。本番のループ（`WatchIndex::run`）は `more_admissions` が真なら待機せずに次のターンを実行するため、受付が次のターンに残るのは正当な順序である。

Windows の複製で、テストビルドでだけ判定の適用に3 msの遅延を入れて再現した。既存テストは `left: 0, right: 2` で失敗した。同じ条件の確認用テストでは、直後が受付0・待機2、次のターンが受付2・待機0、最新の通番は3で、`abc480` は検証済み、`abc481` は未検証のままだった。遅延がなければ両方とも成功する。

- 判定: テストが正当な処理順序を許していない。受付の欠落や順序違反ではない。
- P4D-R1 は `workspace_watch.rs` を変更していない。退行ではない。
- 対応: レビューの後にテストを修正した（7.1節）。

### 7.1 テストの修正

`src/commands/workspace_watch.rs` のテストだけを変更した。本番ビルドのコード、受付スライス（`ADMISSION_SLICE_TIME`・`ADMISSION_SLICE_ITEMS`）、`advance_admissions` と `WatchIndex::run` のスケジューリングは変更していない。

- **同期点**: テストビルドにだけ存在する `WatchIndex::verdict_hook` を追加した。`apply_verdict` の入口で呼ぶ。既存の `before_admit` などと同じ形式で、既定値は `None`。判定は、受付ループの判定の取得と `resolve_ended_verifier`（停止した検証スレッドが失敗前に送った判定）の両方から適用されるため、`apply_verdict` に置いた。
- **既存テスト** `r1_worker_replacement_applies_verdicts_sent_before_its_failure`: `wait_checked` の直後は、正式受付が同じターンで済んだ状態と、次のターンに持ち越した状態の両方を許す。どちらでも、受付済みが期待する順（通番1、3）の先頭部分で、残りが同じ順で待機列にあること、受付件数が期待を超えない（重複がない）こと、最新の受付の通番、予約済みの通番が3のままであることを検査する。その後 `settle_admissions` で待機列を解消し、受付2件、待機0件、最新の受付が `abc482` の通番3であること、追加のターンで受付が増えないことを検査する。
- **追加テスト** `r1_worker_replacement_admits_verdicts_left_by_an_expired_slice_on_the_next_turn`: `verdict_hook` で、判定を適用するたびに `ADMISSION_SLICE_TIME` だけ待つ。スライスの期限は判定の取得より前に決まるので、フックから戻った時点で期限は必ず過ぎている。本番の時間判定をそのまま通し、持ち越しを決定的に起こす。ターンを1回ずつ進め、判定を適用したターンは受付がなく `more` が真であること、`abc482` の判定を適用した次のターンで残りがすべて受け付けられること、毎ターン順序と重複がないこと、最後に待機列が空であることを検査する。

**検出力**（一時的な変更。確認後に元へ戻した）

| 本番コードへの一時的な変更 | 既存テスト（修正後） | 追加テスト |
| --- | --- | --- |
| 期限切れでも `more` を真にしない | 成功 | 失敗（「an expired slice leaves its saves to the next turn」） |
| 判定の後も期限を見ずに受け付ける | 成功 | 失敗（「an expired slice admits nothing」、受付 2 ≠ 1） |
| `abc480` の保存を二重に受け付ける | 失敗（「a save was admitted twice」） | 失敗（待機列の順序の検査） |

修正後の既存テストに同じ同期点を一時的に入れると、`wait_checked` の直後は受付0・待機2になり、テストは成功した。同期点がなければ、通常は同じターンで受付が済む。

**反復実行**（Windows、通常権限、デバッグビルドのテストバイナリ）

| 条件 | 結果 |
| --- | --- |
| 対象の2件だけを300回 | 300回とも成功 |
| `commands::workspace_watch::tests::` の87件を既定の並列度で20回（修正後） | 対象の2件は20回とも成功。別の既存テストが計6回失敗（下記） |
| 同じ87件を20回（修正前の HEAD の複製 `exp-head`。レビュー用の追加テストは除外） | 元の `r1_worker_replacement_applies_verdicts_sent_before_its_failure` が12回失敗。下記の2件も失敗 |

監視テストのモジュールだけを並列で反復すると、`home_during_initialization_absorbs_saves_of_contests_indexed_later`（修正後5回、修正前6回）と `discovers_new_and_moves_existing_contests_and_retires_deleted_scopes`（各1回）が失敗した。前者はネイティブ通知を1秒以内に受け取る前提（`take_ready_at(...).unwrap()`）、後者は実際の監視スレッドの状態を待つ箇所で止まる。修正前の HEAD でも同じ頻度で失敗し、今回追加したフックは既定で無効なので、この修正とは無関係な既存の不安定さと判断した。全回帰（8章）では失敗していない。今回の範囲外として、本番への影響の評価と修正はしていない。

## 8. Windows 全回帰

### 8.1 レビュー時

最初から通常権限の PowerShell で、作業ツリー（`4f70328`、クリーン）に対して順に実行した。ログは作業者のスクラッチ領域に保存し、リポジトリには含めない。

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features --all-targets` | 成功。警告0件 |
| `cargo clippy --locked --all-targets --all-features` | 成功。bin と bin test で各13件（重複を除いた種類と箇所は P4D の Windows 記録 `target/perf-p4d/regression/clippy.log` と一致）。新規警告なし |
| `cargo test --locked --all-features --no-fail-fast` | 成功。14のテストバイナリで2,456件成功、失敗0件、15件 ignored（本体2,364件、統合92件）。ほかに、テストが子プロセスとして起動した3件が成功 |
| `cargo build --locked --release` | 成功。既存の警告1件（`folder_selection.rs` の `OpenExplorer` の未使用フィールド） |
| `git diff --check` | 成功 |

P4D-R1 の回帰12件、`view_load` の既存テスト、junction のテスト、計数テストを含めてすべて成功した。2,456件は CI の Windows ジョブの件数と一致する。

### 8.2 テスト修正後

7.1節の修正を加えた作業ツリー（`4f70328` に未コミットの変更：`src/commands/workspace_watch.rs` のテストと、この文書を含む `docs/internal/` の3件）に対して、最初から通常権限の PowerShell で同じ順に実行した。

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features --all-targets` | 成功。警告0件 |
| `cargo clippy --locked --all-targets --all-features` | 成功。bin と bin test で各13件。種類・箇所・行は 8.1節の実行と同じ |
| `cargo test --locked --all-features --no-fail-fast` | 成功。14のテストバイナリで2,457件成功、失敗0件、15件 ignored（本体2,365件。追加テスト1件の分だけ増えた）。子プロセスの3件も成功 |
| `cargo build --locked --release` | 成功。既存の警告1件のみ |
| `git diff --check` | 成功（文書の最終更新の後にも再実行した） |

## 9. 性能

P4D（`b6c0262` を取り出してビルドした `p4dr1_before.exe`、計測版 `p4dr1_before_probe.exe`）と P4D-R1（`atc.exe`、計測版 `p4dr1_after_probe.exe`）を同じ環境で交互に実行した。道具は [tools/cross-contest-perf](../../tools/cross-contest-perf/README.md) の `open`。Workspace は P4D の計測用の複製をさらに複製し（`target/perf-p4d-r1/ws`）、各実行で `APPDATA`・`LOCALAPPDATA` を分離した。Cross-Contest は ON。各条件はウォームアップ1回の後に3回。手動切り替えの切り替え先は90問の `typical90`。

**Release の Enter から描画まで（ms、中央値 [最小–最大]）**

| 条件 | 操作 | P4D | P4D-R1 |
| --- | --- | ---: | ---: |
| 通常 Contest（実 Workspace の複製） | 初回 Open | 73.9 [72.6–76.5] | 72.6 [71.9–73.3] |
| | 手動切り替え | 34.9 [34.4–35.7] | 35.3 [34.6–36.1] |
| | 再 Open | 35.3 [34.9–38.9] | 36.0 [35.9–37.4] |
| 合成150問・保存先なし | 初回 Open | 277.7 [265.5–286.0] | 261.0 [258.8–268.7] |
| | 手動切り替え | 143.9 [135.8–145.5] | 146.4 [139.4–161.3] |
| | 再 Open | 230.0 [227.7–253.7] | 229.3 [210.5–235.0] |
| 合成150問・保存あり（15件、ロック既存） | 初回 Open | 372.1 [370.4–378.5] | 428.5 [418.6–457.7] |
| | 手動切り替え | 205.6 [198.9–220.0] | 233.0 [206.1–247.3] |
| | 再 Open | 344.9 [330.6–394.4] | 355.7 [351.9–425.9] |

**計測版の Stress 読み込み（2段階の合計 ms）とマニフェストの読み込み・解析回数（確定から描画まで、中央値）**

| 条件 | 操作 | Stress 読み込み P4D → R1 | 読み込み P4D → R1 | 解析 |
| --- | --- | ---: | ---: | ---: |
| 通常 Contest | 初回 Open | 1.57 → 1.56 | 10 → 10 | 4 |
| 150問・保存先なし | 初回 Open | 1.94 → 2.05 | 11 → 12 | 4 |
| | 手動切り替え | 1.42 → 1.34 | 8 → 8 | 4 |
| | 再 Open | 1.86 → 2.05 | 8 → 8 | 4 |
| 150問・保存あり | 初回 Open | 118.9 → 164.3 | 309 → 609 | 4 |
| | 手動切り替え（90問） | 65.1 → 89.7 | 186 → 366 | 4 |
| | 再 Open | 119.4 → 163.7 | 306 → 606 | 4 |

- 保存先なしは差がばらつきの範囲で、読み込みは問題数によらない。保存ありは問題ごとに事前の照合が1回増え（`N + 2` → `2N + 2`）、150問の Stress 読み込みが約45 ms、初回 Open が約56 ms（+15%）長くなった。macOS の記録（+16%）と同じ傾向で、安全性の修正に伴う許容範囲と判断する。
- ロックの新規生成: 関数単位で、150問・149件の新規生成は600読み込み・1解析、既存なら302読み込み・1解析（複製の確認用テスト）。実際の TUI ではモーダルへの入力の時点で生成が起きるため、Enter からの計測には現れない。ロックを除いたテンプレートの新しい複製で計測すると、Enter からの初回 Open は P4D 450.3 ms、P4D-R1 486.1 ms で、読み込み回数はロック既存と同じ609だった。生成のコストは、次の入力の計測に含まれる。
- **モーダルへの入力**（Contest ID の送信から入力の表示まで。150問・保存あり、各5回）: ロックなしの新しい複製では P4D 664.6 [661.0–691.5] ms、P4D-R1 752.4 [723.7–790.1] ms。同じ複製の2回目（ロック既存）では 142.9 [136.7–160.6] ms、181.5 [165.1–205.2] ms。新しい複製の値は、ファイルへの初回アクセスを含む。
- 未計測: 実 Workspace の大規模 Contest、自動切り替え、資源（ハンドル・メモリ）、コールドキャッシュの一般化。

## 10. CI

`4f70328` の push に対する CI（[run 46997434776](https://github.com/toppoun/atc-rs/actions/runs/46997434776)、第1試行）は成功した。

- [Windows x86_64](https://github.com/toppoun/atc-rs/actions/runs/46997434776/job/143881843289): Format・Check・Clippy・Test・Build・アーキテクチャ確認が成功。本体2,364件成功・15件 ignored、統合92件成功。ローカルの全回帰と一致した。
- [macOS Apple Silicon](https://github.com/toppoun/atc-rs/actions/runs/46997434776/job/143881843226): 同じ各段階が成功。本体2,319件成功・17件 ignored、統合83件成功。macOS 実機の報告（2,402件）と一致した。
- [ライセンス検査](https://github.com/toppoun/atc-rs/actions/runs/46997434776/job/143880567891): 成功。
- CI の rustc は 1.100.1（ローカルは 1.97.1）。警告の種類と箇所は P4D の CI（[run 46906157574](https://github.com/toppoun/atc-rs/actions/runs/46906157574)）と同じ。macOS の件数の差は、P4D の macOS ジョブで Build がスキップされていたことによる。

## 11. 残存する非保証範囲

- 照合とその後の操作の間に、保持しているディレクトリ自体が非協調の操作で移動された場合、操作対象は開いている元の実体（Unix）。Windows では保持中の Rename が拒否される。
- 比較の間に変更して元に戻した状態、実体 ID の再利用、更新ロックに協調しないマニフェスト・Recovery・ロックファイルの変更（ロックファイルの削除を含む）は検出を保証しない。
- Stress ルートには独立の所有記録がないため、最初の観測より前に同じ `.atc` に持ち込まれたルートの来歴は識別できない。単一問題の経路では、照合直後に置き換えられた Stress を最初の観測として受け入れる。
- 保存経路の Contest のオープンとロックの生成は、既知の Low 指摘として記録し、今回は修正しない（判定の「低・対象外」）。
- 監視テストのモジュールだけを並列で反復したときに失敗する既存の2件（7.1節）は、本番への影響を評価していない。
- 自分の問題のロックの待機に期限はない。
- Linux の全回帰と inotify は未実行（別途実施予定）。Windows の性能は合成 Workspace の3回のウォーム条件に限る。

## 12. リリース判定

P4D-R1 の修正差分に、リリースを妨げる問題はない。Windows の全回帰と CI（Windows・macOS）は成功した。監視テストの前提はレビュー後に修正し、テスト修正後の Windows 全回帰も成功した（8.2節）。この修正はコミットしていない。残りは Linux の実機検証と、macOS で修正後のテストを実行すること。保存経路の所有境界は既知の Low 指摘として、後続の作業で扱う。リリースの操作は [RELEASE.md](RELEASE.md) に従い、ユーザーが行う。

参照資料は [AGENTS.md](../../AGENTS.md)、[アーキテクチャ](ARCHITECTURE.md)、[動作契約](INVARIANTS.md#3-stress-case-ownership)、[P4D 実装記録](contest-view-performance-p4d.md)、[P4D の独立レビュー](contest-view-performance-p4d-review.md)、[P4D-R1 の記録](contest-view-performance-p4d-r1.md)。
