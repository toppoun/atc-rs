# DBG1-M: 独立レビュー R2 の記録と対応

開発者向け。2026-12-12 に、R1 の対応を終えた DBG1-M の未コミットの実装（基準は `023eb5b`）に対して行った独立レビュー R2 の指摘と、同日の対応の記録です。現在の動作は [DBG1_SPEC.md](DBG1_SPEC.md)、検証の結果は [DBG1_MACOS_RESULTS.md](DBG1_MACOS_RESULTS.md) が正本です。R2 の時点の記録として残しています。続く R3 で、6 件はすべて解決済みと判断されました（[DBG1_REVIEW_R3.md](DBG1_REVIEW_R3.md)）。

根拠は **[実測]**（動かして確認）、**[コード]**（読解）、**[推定]** で区別します。

## 1. R2 の結論

Critical と High はなし。R1 の 17 件のうち 15 件は解決済みか、制限として許容可能。M1 と M7 は一部解決で、R2-1・R2-2 を直すまで完了としない、とされました。

| 番号 | 重要度 | 指摘 | R2 の実測 |
| --- | --- | --- | --- |
| R2-1 | Medium | 以前のプログラムが動いていても、動いているか分からなくても、次のセッションが始まる（R1 の M7 の残り） | ガードが両方消え、子孫が 2 個動いたまま、次のセッションがブレークポイントまで進んだ。知らない版のセッションのアダプタのロックが持たれていても始まった |
| R2-2 | Medium | エディタの終了依頼から 10 s で atc が強制終了すると、完全に回収できても失敗になる（R1 の M1 の対応で入った） | 10.4 s 後に `the session lost its lock`、終了コード 1 |
| R2-3 | Low | セッションのディレクトリが外から消えると、「すべて終了」と表示する | ディレクトリを消してホストを止めると、`lldb-dap` とプログラムが残ったままそう表示した |
| R2-4 | Low | 待っている次のセッションが、以前の atc がまだ使っているディレクトリを消すことがある | 12 回中 1 回、以前の atc が 14.9 s 待ち続けた |
| R2-5 | Low | 修正を 18 通り壊すと、3 通りをテストも検証の道具も検出しない。`unguarded.json` の読み取りは `cargo test` では検出しない | `look_at` の照会の失敗、コード -1 の判定、削除の成否の判定の一部 |
| R2-6 | Low | 文書のずれ。未実行の検証を完了条件の根拠に書いている。仕様 6.2 にグループが残る場合がない | — |

既知の制限 7 件（ガードの両方の消失、作成から記録までの区間、グループを離れた子孫、ヘッダの変更、ビルド中に変えて戻した変更、通常の実行との環境の差、応答ファイルのフラグ）は、R2-1 に関わる「次の開始を許す点」を除き、MVP として許容可能と判断されました。

## 2. 対応

| 番号 | 分類 | 対応 | 主な回帰テスト |
| --- | --- | --- | --- |
| R2-1 | 修正済み | 以前のセッションの実行が止まったと確認できるまで、新しいセッションを始めない（[仕様 6.2](DBG1_SPEC.md)）。終わったプログラムのグループに残ったプロセスも「動いている」と数え、番号を表示する。確認できない場合も拒否する。10 s の待機と取消はそのまま。待っても変わらない場合はすぐに拒否する。ゾンビ・消せないファイルだけなら警告して始める。拒否の表示に、場所と、OS の再起動による復旧の方法を含める | `owner_tests.rs` の `a_session_is_refused_while_descendants_of_an_earlier_program_run`、`a_session_is_refused_while_the_end_of_an_earlier_one_is_not_confirmed`、`what_does_not_run_does_not_stop_a_new_session`、`reclaim.rs` の `a_program_is_gone_only_when_its_whole_group_is`（契約の変更に合わせて見直し）、`check.py` の `no_session_starts_while_descendants_of_an_earlier_one_run` |
| R2-2 | 修正済み | atc が自分でロックを放した後の `ownerGone` を、依頼による終了と同じに扱う。放していないのに届いた場合は今までどおり失敗。「正常終了」は仮の理由のままにし、後から届いた起動の失敗・アダプタの異常終了・ホストの消失を理由にする（[仕様 8.2](DBG1_SPEC.md)） | `session.rs` の `an_editor_whose_adapter_does_not_end_is_not_waited_for`（実際のホストの答えに修正）、`a_lock_given_up_on_purpose_is_told_apart_from_a_lost_one`、`owner_tests.rs` の `an_adapter_that_stays_after_the_editor_disconnected_is_ended_without_a_failure`、`check.py` の `an_adapter_that_stays_after_the_editor_disconnected` |
| R2-3 | 修正済み | 所有者が知っている記録（セッション、アダプタ、起動を許可した世代）が終了時になければ、回収未確認にする。`lost.json` を残し、次の開始時にも拒否する。ディレクトリごと消えていれば作り直して残す（[仕様 9.1](DBG1_SPEC.md)） | `owner_tests.rs` の `lost_records_never_prove_that_the_processes_ended`、`check.py` の `files_that_disappear_prove_nothing` |
| R2-4 | 修正済み（持ち越しなし） | 所有者が 2 つ目のロック `files.lock` を、ファイルを使い終えるまで持つ。掃除はこれを見て待つ。ロックの役割と順序は [仕様 5](DBG1_SPEC.md) に整理した | `owner_tests.rs` の `files_are_not_removed_while_the_former_owner_uses_them`、`an_end_that_another_session_waits_for_is_not_disturbed`、`check.py` の `a_session_waits_until_the_former_owner_needs_its_files_no_more` |
| R2-5 | 修正済み | 4 つともゾンビを残さない単体・契約テストを加えた | `reclaim.rs` の `a_failed_lookup_of_any_recorded_process_is_not_an_absence`、`owner_tests.rs` の `a_program_that_the_debugger_lost_is_a_failure`、`a_program_that_its_guard_ended_is_a_failure`、`store.rs` の `a_removal_that_misses_an_entry_is_not_reported_as_done` |
| R2-6 | 修正済み | 仕様・検証記録・INVARIANTS・ARCHITECTURE・ロードマップ・索引を更新した。検証記録 2.1 は、直した後に実行した検証だけを根拠にし、未実行のものを分けた | — |

### 2.1 判断した点

- **ビルドが残っているセッションは、開始を妨げない。** 要求を公開する前に所有者が消えているので、プログラムを起動したことがなく、今後も起動しない。動いているのはコンパイラだけで、ディレクトリは消さずに残す。
- **知らない版のセッションは、OS を再起動しても自動では消さない。** いつ作られたかを読めないため。再起動の後に利用者が消すよう案内する。
- **記録が消えたセッションは、実際には終わっていても、OS の再起動まで開始を妨げる。** 終わったと示すものが残っていないため。`lost.json` を置くのは所有者なので、所有者が `SIGKILL` された後に記録が消えた場合は気づけない。
- ホストは、終わったプログラムのグループに残ったプロセスを今までどおり終了させない（R1 の M4 の判断）。番号を表示し、終わるまで次を始めないだけにした。

### 2.2 対応中に見つけた問題

R2 にない問題を 1 つ見つけて直しました [実測]。ホストの `SIGKILL` の直後に、ホストの消失とエディタの終了通知が同じ周期（20 ms）に読まれると、`run 1 exited with code 9` と表示していました。強制終了を通常の実行時エラーに見せない、という R1 の L5 の契約に反します。最終の検証の途中で `check.py` の `the_adapter_host_is_killed` が 1 回失敗して分かりました。R1 の対応のときからある競合です。ホストの消失を先に処理するようにし、`owner_tests.rs` の `a_program_that_ends_with_its_host_shows_no_exit_code` を加えました（直す前は失敗する）。終了理由と終了コード（1）は、直す前も正しいものでした。

## 3. 修正の前後

同じ検証を、R2 の時点のバイナリと、直した後のバイナリで実行しました [実測]。

| 検証（`check.py`） | R2 の時点 | 対応後 |
| --- | --- | --- |
| `an_adapter_that_stays_after_the_editor_disconnected` | 失敗。`the session lost its lock`、終了コード 1 | 成功。`the debug session ended in the editor`、終了コード 0 |
| `no_session_starts_while_descendants_of_an_earlier_one_run` | 失敗。最初の表示の照合で止まった。次のセッションが始まることは R2 が実測済み | 成功。番号を表示して拒否し、それらが終わると始まる |
| `a_session_waits_until_the_former_owner_needs_its_files_no_more` | 失敗。以前の atc が終わる前に、待たずに始まった | 成功。以前の atc は 5 s 以内に完全回収で終わる |
| `files_that_disappear_prove_nothing` | 失敗。`every process of the session has ended` と表示した | 成功。回収未確認。次の開始も拒否する |

R2 の再現スクリプトも、直した後のバイナリで実行しました [実測]。待っているセッションと以前の atc の競合（R2-4）は 12 回中 0 回で、以前の atc はすべて 0.3 s 以内に終了コード 0 で終わりました（R2 では 12 回中 1 回、14.9 s）。知らない版のセッション（R2-1）は、アダプタのロックが持たれている状態で、開始を拒否しました。

## 4. 修正が効いていることの確認

写しで修正を 1 つずつ外し、`cargo test` のデバッガ関連だけで検出できるかを確かめました [実測]。18 通りすべてを検出しました。

| 指摘 | 外した・壊したもの | 検出したテスト |
| --- | --- | --- |
| R2-1 | グループに残ったプロセスを「動いている」と数える | `a_session_is_refused_while_descendants_of_an_earlier_program_run` ほか 1 件 |
| R2-1 | 確認できないセッションで拒否する | `a_session_is_refused_while_the_end_of_an_earlier_one_is_not_confirmed` ほか 1 件 |
| R2-1 | 待っても変わらないときはすぐに拒否する | 同上 |
| R2-1 | 版の確認 | 同上ほか 1 件 |
| R2-2 | 自分で放したロックの区別（外す・逆に、失ったロックも成功にする） | `a_lock_given_up_on_purpose_is_told_apart_from_a_lost_one` ほか |
| R2-2 | 「正常終了」を仮の理由とする（`Finished` に固定する） | 同上ほか 2 件 |
| R2-2 | ホストが報告しない場合も、後から届いた失敗を理由にする | 同上 |
| R2-3 | 記録の照合、`launched`・`guard` の記録も覚えること、`lost.json` を残すこと | `lost_records_never_prove_that_the_processes_ended` |
| R2-4 | 掃除が `files.lock` を見る | `files_are_not_removed_while_the_former_owner_uses_them` |
| R2-5 | `look_at` の照会の失敗、コード -1、`unguarded.json` の読み取りと nonce、`NotFound` を削除の成功としない | 2 章の R2-5 の 4 件 |
| 2.2 | ホストの消失を先に処理する | `a_program_that_ends_with_its_host_shows_no_exit_code` |

`a_removal_that_misses_an_entry_is_not_reported_as_done` は 2 つのスレッドの競合を使うので、壊したコードを必ず検出するとは限りません。正しいコードで失敗することはありません。

## 5. Windows について R2 が加えた点

[検証記録 8 章](DBG1_MACOS_RESULTS.md) の申し送りに加えました。Windows では何も動かしていません。

## 6. 残る制限

[仕様 9.3・9.4](DBG1_SPEC.md) と [6.1・6.2](DBG1_SPEC.md) が正本です。R2 に関係するものは次のとおりです。

- 回収未確認のセッションを管理する操作と、強制的に始める操作はない。OS の再起動が必要になることがある（DBG2 以降）。
- 「実行の停止」の確認は、グループを離れた子孫を含まない。検出できないので、そのような子孫が動いていても次のセッションは始まる。
- ゾンビを残す検証のうち 4 件は、R1 の対応より後の期待値で一度も成功を確かめていない（[検証記録 2.3](DBG1_MACOS_RESULTS.md)）。
