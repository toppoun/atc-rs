# DBG1-M: 独立レビュー R1 の記録と対応

開発者向け。2026-12-12 に、DBG1-M の未コミットの実装（基準は `023eb5b`）に対して行った独立レビュー R1 の指摘と、同日の対応の記録です。現在の動作は [DBG1_SPEC.md](DBG1_SPEC.md)、検証の結果は [DBG1_MACOS_RESULTS.md](DBG1_MACOS_RESULTS.md) が正本です。R1 の時点の記録として残しています。R2 で M1 と M7 は一部解決と判断され、契約の一部が変わりました（[DBG1_REVIEW_R2.md](DBG1_REVIEW_R2.md)）。変わった箇所には「→ R2」と書いています。

## 1. R1 の結論

Critical と High はなし。Medium 8 件、Low 9 件。強制終了と回収の中心部分は設計どおりに動くが、M1〜M3 はコミット前の修正が必須、とされました。

| 番号 | 指摘 | R1 の実測 |
| --- | --- | --- |
| M1 | 起動の失敗・アダプタの異常終了が、成功（終了コード 0）と表示される | ガードが 0.5 s 後に失敗: 2 回中 2 回。起動直後の `lldb-dap` の異常終了: 実 VS Code で 2 回中 1 回、代役で 3 回中 3 回 |
| M2 | 途中まで消えたセッションが永久に残る | 通知と削除の競合: 400 回中 4 回。ビルド中の atc の `SIGKILL`: 次の起動が失敗 |
| M3 | 起動中の強制終了で、終了済みなのに回収未確認になる | 22 回中 2 回 |
| M4 | ガードだけが消えると、子孫が動き続ける | 子と孫の 2 個が残り、約 13 s 後に回収未確認と報告 |
| M5 | ビルド後に保存したソースの変更を検出しない | 2 行の追加が受け付けられた |
| M6 | 起動できない理由が利用者に届かない | 3 回中 3 回 |
| M7 | 「同時に 1 セッション」が所有者の数にしか効かない | 前のプログラム 3 個が動いたまま 2 つ目が始まった |
| M8 | ゾンビが残っても「すべて終了」と表示する。検証の道具もゾンビを数えない | — |
| L1 | プロセスの照会・列挙の失敗を「存在しない」と扱う | 列挙の API が失敗時に 0 を返すことを確認 |
| L2 | `store.lock` の待機中は Ctrl+C が効かない | `SIGINT` 3 回と `SIGTERM` で終わらない |
| L3 | 対象が自分のグループを変えると、ホストは終了させられない | コードの読解 |
| L4 | 応答ファイルの中のパスの書き換えを検出しない | コードの読解 |
| L5 | 未開始・強制終了でも `exited with code 9` と表示する | 確認 |
| L6 | 環境変数とスタックの上限は VS Code から引き継ぐ | コードの読解 |
| L7 | INVARIANTS が、ホストの無応答時も終了させると書いている | コードの読解 |
| L8 | 掃除で `protocol` の版を確認しない | コードの読解 |
| L9 | `docs/internal/.DS_Store` が未追跡で残っている | 確認 |

## 2. 対応

分類は「修正済み」「制限として明記」「未解決」「後続フェーズで対応」です。

| 番号 | 分類 | 対応 | 主な回帰テスト |
| --- | --- | --- | --- |
| M1 | 修正済み | ガードの準備を起動の許可の条件に加えた。許可の後に届いたフックの失敗も処理する。エディタの通知だけでは終了理由を決めず、アダプタの終わり方・世代の段階・失敗の記録から決める（[仕様 8.2](DBG1_SPEC.md)）。終了理由と回収の結果は別の値 | `session.rs` の `a_disconnected_editor_does_not_make_a_failure_a_success`、`owner_tests.rs` の `the_reason_of_the_end_and_what_is_left_do_not_change_each_other`、`check.py` の `a_guard_that_does_not_start`、`vscode.py` の `failures_while_the_window_starts_the_program` |
| M2 | 修正済み | 作成と削除を `partial/` で行い、rename で公開・撤去する。削除の成否は対象が存在しないことで判定する。ビルド中のディレクトリは、コンパイラも持つ `build.lock` で見分けて残す | `store.rs` の `an_interrupted_removal_is_finished_later_and_hides_the_session_at_once`、`writers_that_still_know_the_old_path_do_not_stop_a_removal`、`check.py` の `atc_is_killed_while_it_builds` |
| M3 | 修正済み（狭い区間は制限として明記） | プログラムの作成から同定の記録まで、フックの終了用スレッドを待たせる。同定できなかった場合は番号だけを残し、その番号を使うプロセスがないことだけを終了の根拠にする。実行ファイルのパスは使わない | `check.py` の `a_forced_end_at_every_step_of_a_launch`、`reclaim.rs` の `a_number_without_an_identity_proves_only_that_nothing_has_it` |
| M4 | 修正済み（両方が消えた場合は制限として明記） | ガードを互いに見張る 2 プロセスにした。片方が消えると、もう片方が自分のグループを終了させ、セッションは失敗になる | `debugger_cli.rs` の `the_group_of_a_program_ends_when_either_half_of_its_guard_is_killed`、`check.py` の `one_half_of_the_guard_is_killed` |
| M5 | 修正済み（範囲は制限として明記） | 要求にソースの SHA-256 を入れ、受付の前とアダプタの起動の直前に照合する | `prepare.rs` の `a_source_that_is_not_the_built_one_is_noticed`、`check.py` の `a_source_that_is_saved_after_the_build`、`vscode.py` の `a_source_that_is_saved_before_the_window_answers` |
| M6 | 修正済み | ホストは起動前の失敗も結果に書く。ホスト・拡張機能・フックの理由を終了理由に含める | `session.rs` の `a_session_whose_program_never_ran_is_a_failure_with_a_reason`、`vscode.py` の `an_adapter_that_the_window_cannot_start` |
| M7 | 修正済み | 以前のセッションのホストか同定済みのプロセスが動いていれば、最大 10 s 待って理由付きで拒否する。ガードが動かなかった原因の `flock` の待ち方も直した | `owner_tests.rs` の `a_session_waits_for_an_earlier_one_that_is_being_ended`、`a_session_is_refused_while_a_program_of_an_earlier_one_runs`、`check.py` の `a_session_waits_for_the_end_of_the_one_before` |
| M8 | 修正済み | 完全回収・警告付き回収・回収未確認の 3 つに分けた。検証の道具は、検証ごとにゾンビの数を照合する | `reclaim.rs` の `an_ended_program_in_the_process_table_is_neither_running_nor_unnoticed`、`check.py` の `the_adapter_is_killed` |
| L1 | 修正済み | 照会・列挙の失敗を「分からない」として扱い、回収未確認にする | `process.rs` の `a_failed_lookup_is_not_an_absent_process`、`reclaim.rs` の `a_process_that_cannot_be_looked_up_is_not_gone` |
| L2 | 修正済み | 待機は 5 s まで。途中で取り消せる | `lock.rs` の `waiting_for_a_lock_ends_with_the_lock_the_limit_or_a_cancellation`、`check.py` の `a_busy_state_directory` |
| L3 | 制限として明記 | [仕様 9.3](DBG1_SPEC.md)。`lldb-dap` が応答すれば終了でき、しなければ回収未確認になる | なし |
| L4 | 制限として明記 | [仕様 6.1](DBG1_SPEC.md) | なし |
| L5 | 修正済み | 終了コードは、Active の世代のプログラムが自分で終わったときだけ表示する | `session.rs` の `an_exit_code_is_shown_only_for_a_program_that_ended_by_itself` |
| L6 | 制限として明記 | [仕様 9.4](DBG1_SPEC.md) | なし |
| L7 | 修正済み（文書） | [INVARIANTS 12 章](../INVARIANTS.md#12-debugger-session) に例外を書いた | なし |
| L8 | 修正済み | 版を先に確かめ、知らない版は解釈も削除もしない | `owner_tests.rs` の `only_sessions_that_are_over_are_removed` |
| L9 | 修正済み | `.gitignore` に `.DS_Store` を加えた。ファイル自体は消していない | なし |

R1 が挙げた Windows の前提（アダプタが 1 つであること、アダプタの終了 = セッションの終了、切断後の期限、世代番号の数え方、拡張機能の登録の削除、dev・ino）は、**後続フェーズ（DBG1-W）で対応**します。[検証記録 8 章](DBG1_MACOS_RESULTS.md) に申し送りがあります。

### 2.1 R1 の修正案から変えた点

| 番号 | R1 の案 | 変えた理由 |
| --- | --- | --- |
| M2 | 残骸は無条件に消す | ビルド中に所有者が消えた場合、コンパイラがまだ使っている。`sessions/` にある記録のないディレクトリも、新しい構造では作られないので、正体が分からないものとして残す |
| M3 | 実行ファイルのパスでプロセスを探して補う | パスだけでは同じプロセスだと示せない。記録の前に終了させない順序に直した |
| M4 | ホストがグループの全員を 1 個ずつ照合して終了させる | リーダーが消えたグループは、対象のものだと示す記録がない。グループの一員であるガードが自分のグループへ送る形なら、番号の再利用の影響を受けない |
| M7 | 待つか拒否するか、文書を直す | 待って拒否する。回収未確認だけのセッションでは拒否しない（動いている証拠がなく、OS の再起動まで使えなくなるため）。→ R2-1 で、確認できない場合も拒否するように変えた |

### 2.2 対応中に見つけた問題

R1 にない問題を 2 つ見つけて直しました。詳細は [検証記録 4・5 章](DBG1_MACOS_RESULTS.md) です。

- ホストが停止していると、所有者が消えてもガードが気づかない（macOS の `flock` の待ち行列）。
- `debugserver` が落ちると、`lldb-dap` が終了コード -1 の正常終了として報告し、atc も成功として表示していた。

## 3. 再現条件の再実行

R1 の再現スクリプトを、直した後のバイナリで実行しました（ファイルの書式が変わった部分だけ合わせた）。

| 条件 | R1 | 対応後 |
| --- | --- | --- |
| 終了直前の通知と削除の競合 | 400 回中 4 回で回収未確認 | 300 回中 0 回。残ったセッション 0（このスクリプトではプログラムが動かないので、終了理由は起動の失敗、終了コードは 1 になる） |
| 起動中の強制終了（0〜0.9 s の 22 点） | 22 回中 2 回が回収未確認 | 22 回すべて完全回収 |
| ビルド中の atc の `SIGKILL` と、直後の開始 3 回 | 開始に失敗 | 3 回とも始まる。使用中のディレクトリは残る |
| 別の boot の記録がある不完全なディレクトリ | 残る | 消える |
| 記録のない空のディレクトリ | 残る | 残る（2.1 の M2。場所を表示する） |
| VS Code 側だけ `lldb-dap` が見つからない | 理由が出ない | 理由が出る |

## 4. 修正が効いていることの確認

直した箇所を一時的に元へ戻し、テストが失敗することを確かめました。

| 戻した箇所 | 失敗したテスト |
| --- | --- |
| 起動の許可の条件からガードを外す | `a_run_is_started_only_when_its_streams_are_connected_and_it_is_guarded` ほか 2 件 |
| 起動フックの待ち合わせ（M3）を外す | `a_forced_end_at_every_step_of_a_launch` |
| `flock` を待ち続ける形に戻す（直す前に実行） | `the_group_of_a_program_ends_with_the_owner_also_while_one_guard_is_halted` |

ほかの修正では、この確認をしていません。

## 5. 残る制限

[仕様 9.3・9.4](DBG1_SPEC.md) と [6.1](DBG1_SPEC.md) が正本です。R1 に関係するものは次のとおりです。

- ガードの 2 プロセスが両方とも消え、その後でプログラムが先に終わると、子孫を安全に特定できないので終了させず、回収未確認と報告する（M4）。
- プログラムの作成から記録までの間に `lldb-dap` 自身が落ちると、回収未確認になる（M3）。
- 回収未確認のセッションのファイルは、終了を後から確かめられなければ OS の再起動まで残る。利用者が消す操作はない。
- ヘッダの変更、ビルド中に変えて元に戻した変更、アダプタの起動後の変更は検出しない（M5）。
- ゾンビを残す検証のうち 4 件は、対応後の期待値で実行していない（[検証記録 2.3](DBG1_MACOS_RESULTS.md)）。
