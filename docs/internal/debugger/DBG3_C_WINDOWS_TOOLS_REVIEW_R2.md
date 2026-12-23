# DBG3-C Windows 検証ツールの改善 限定再レビュー R2

開発者向け。2026-12-21 の限定の再レビューの記録です。現行の仕様ではありません。

- 対象: `89ee82119be34abe86c4a878cbc852435d3ebfe7`（`feat/interactive-debugger`、origin と一致）の上の未コミットの変更。[R1](DBG3_C_WINDOWS_TOOLS_REVIEW_R1.md) の推奨 R-1〜R-3 への対応（`common.py`・`vscode.py`・`observer_check.py`・`README.md`）、F-C1 の計測の 2 欄、Windows の正式な S-R の合格条件の記録（[実装の記録](DBG3_C_WINDOWS_TOOLS.md) 11 章）と関連文書
- R1 で承認した範囲は見直していない。今回の変更と、ファイルの復元の影響だけを確かめた
- レビュー担当は、対象のコードを変更していない。変異と代役のテストは、作業ツリーの外の使い捨てのコピーと一時ディレクトリで行った
- 環境: Windows 11（26300）、Python 3.14.4、VS Code 1.151.1（隔離したプロファイル）、MSYS2 の GDB 17.2

**[実測]** は実行で確かめた値、**[コード]** はソースからの判断、**[推定]** は裏付けの足りない判断です。

## 1. 判定

**必須の修正が 1 件あります（R2-M1）。承認は保留し、コミットと push はしていません。**

R2-M1 は R-2（回収未確認の場所の保護）の残りです。Windows では、S-R の回の途中で押した Ctrl+C は atc が終わるまで Python に届かない。届くのは atc が終わった直後で、回収未確認の認識（`protect`）の前になる。そのため、atc が「could not confirm」と表示していても、場所が消え、その回の記録も残らない。R-1・R-3、ファイルの復元、F-C1 の計測、正式な合格条件の記録には、必須の問題はありません。

| 観点 | 判定 |
| --- | --- |
| ファイルの復元後の差分 | 問題なし。差分は R-1〜R-3・F-C1 の部分だけ。R1 で承認した処理は残っている（R1 の合成テスト 31/31）。LF だけ、UTF-8、BOM なし |
| R-1（全世代の出力の照合） | 承認できる内容。R1 の合成の記録は判定不能になった。violation は先に確定する |
| R-2（回収未確認の保護） | **必須 R2-M1**。認識の後の保護、violation との同時、レポートの書き込みの失敗、`S-R rounds.json` の失敗、S-G・S-H は問題なし |
| R-3（最終判定と自動テスト） | 承認できる内容。`vscode.main`・S-R の流れ・`Place.close` を通る。変異 I3・J・K（K2）・JF を検出 |
| F-C1 の計測 | 承認できる内容（任意の指摘あり） |
| 正式な合格条件（11.7） | 承認の内容と一致 |

## 2. 指摘

### 必須

- **R2-M1: atc の終わりから回収未確認の認識までの間の Ctrl+C とタイムアウトで、場所が消える。**
  - `stop_round` は `cli.finish(90)` が正常に戻った後で、初めて回を `rounds` に入れ、`protect` を呼ぶ。`finish` の中で例外か `KeyboardInterrupt` が起きると、`protect` を呼ばずに `main` の `finally` から `Place.close` に進み、`keep` も `held` もないので `rmtree` する [コード]
  - **Windows では、この間に Ctrl+C が来るのが普通です。** Python の `Popen.wait` は、子が終わるまで SIGINT を処理しない。待っている間に別のスレッドから SIGINT を起こすと、0.3 秒で起こしても、`KeyboardInterrupt` は子が終わった 2.06 秒後に `wait` から出た [実測]。atc は新しいプロセスグループ（`CREATE_NEW_PROCESS_GROUP`）で動くので、コンソールの Ctrl+C を無視して回を最後まで進める [コード]。つまり、回の途中の Ctrl+C は、atc が終わった直後に `finish` から出る
  - 代役で再現した: atc の出力に「could not confirm」がある回で、`finish` から `KeyboardInterrupt` が出ると、終了は Ctrl+C、**場所は消え、レポートの回の数は 0**。タイムアウト（`CheckError`）でも同じ [実測]
  - macOS では、atc は同じプロセスグループなので Ctrl+C を受けて終わりの処理を始めるが、Python はすぐに `KeyboardInterrupt` になり、`Place.close` が atc を止めて場所を消す。その時点で atc は回収を確かめていない [コード・推定]
  - Windows では、実行の Job が終わる時にすべてのプロセスを終わらせる。それでも、atc が回収未確認と表示したセッションの場所を消すのは、R-2 の目的と [INVARIANTS](../INVARIANTS.md) 12（再起動まで残す）に反する。`protect` の説明（「Ctrl+C で止まる前に」）もこの場合を満たさない
  - **最小の修正案**: S-G・S-H と同じ考え方で、atc の終わりの表示を読み終えるまでは、その回を回収未確認として扱う。`stop_round` で `place.start("B")` の直後に `place.keep = True` とし、回の記録（`delay`・`round`）を `rounds` に入れる。`finish` が正常に戻ったら、「could not confirm」の有無で `keep` を決め直す（前の値か回収未確認なら `True`）。Ctrl+C とタイムアウトでは「kept until the system restarts」で場所が残る
  - 修正に合わせたテスト: `observer_check.py` の `test_the_rounds_before_a_failure_or_ctrl_c_stay_in_the_report`（今は「atc does not end」と「Ctrl+C while atc runs」で場所が消えることを期待している）を、場所が残ることに改める。回収未確認と「Ctrl+C while atc runs」の組み合わせで、場所と回の記録が残るテストを加える
  - より狭い代案: `finish` を `try`・`finally` で囲み、`finally` で読み取りのスレッドを短く待ってから「could not confirm」を確かめる。Windows の遅れて届く Ctrl+C は防げるが、macOS の途中の Ctrl+C とタイムアウトは防げない

### 任意（記録だけ）

- **N-1: F-C1 の欄の細部。** 「Stop to the end of the debug session (ms)」は自動テストがない（変異 T は検出されない）。デバッグセッションが Stop より前に終わると負の値になる（合成で -10 ms）。「adapter sent terminated」は最初の DAP `terminated` で、VS Code の `disconnect` の後に来たものも含む（R1 の d = 0 の 1 回目がそう。`disconnect sent` と比べれば分かる）
- **N-2: 11.8 の「atc の終わりは記録の `seconds`（atc の開始から）」は正確でない。** `seconds` は、ウィンドウがセッションを離れるのを待った後に測るので、atc の終わりとウィンドウの終わりの遅いほう。観測したすべての回で `window left the session after (s)` と同じ値だった。atc 自身の終わりの時刻は、回ごとには記録されない
- **N-3: `S-R rounds.json` の書き込みに失敗しても、何も表示されない。** 本来の失敗の理由と場所の保持は変わらない（確認済み）
- **N-4: 回収未確認と violation が同じ回だと、「kept until the system restarts」と「kept for the investigation of a violation」の 2 行が出る。** 11.3 の「調査用の場所は再起動を待たずに消してよい」は、両方の場合には当てはまらない（再起動の規則が優先）と書くとよい
- **N-5: `runs_in_output` は、プログラムが stderr に書いた「run 2 started (process 9)」や、stdout の「[2:out]」も atc の表示として数える。** 判定不能が増えるだけで、成功にはならない（安全側）。「atc: 」で始まる行やラベルの位置に限ると、より正確

## 3. ファイルの復元後の差分 [実測・コード]

- `git diff 89ee821` の `common.py` は、`Place.held` と `Place.close`、`runs_in_output`、`judge_stop` の説明と atc の出力の照合だけ。`vscode.py` は、`INVESTIGATION`、`editor_order` の 2 欄、`protect`・`keep_rounds`、`stop_round`・`judge_round`・`stop_right_after_the_launch` だけ。ほかの行の削除や変更はない。差分の外は `89ee821` と同じ
- R1 で承認した処理は残っている: `observer_check.py` の前からの 37 件と、R1 の合成テスト 31 件がすべて成功（R1 の調べのうち R-1 の場合だけが、意図どおり判定不能に変わった）
- 改行と文字コード: `common.py`・`vscode.py`・`observer_check.py`・`DBG3_C_WINDOWS_TOOLS.md` は CR が 0、BOM なし、NUL なし、UTF-8 として読める、最後は LF。インデックスも LF。`git diff --check` は成功
- 承認の範囲の外の変更はない（`driver/`・`winproc.py`・`keep_check.py`・`check.py`・製品のコードは変わっていない）

## 4. R-1 の評価

- 照合の対象: stderr の「run N started (process」と、stdout・stderr の「[N:out]」「[N:err]」のすべての N [コード]。atc はプログラムの stdout を stdout に、stderr を stderr に、ラベルを付けて出す（`commands/debugger.rs` の `show`）
- 観測できなかった後の世代: R1 の合成の記録（世代 1 が `proceed: false`、atc の出力に世代 2）は判定不能になった。世代 2 がなければ Stop first のまま [実測]
- Stop first と go first の両方の前で照合する。atc の出力がなければ、violation 以外は確定しない。violation は照合の前に返す（出力がなくても、出力と食い違っても violation）[実測]
- 正当な過去の世代: 照合を通るのは、観測した `proceed: true` の `go` があり、その判定が go first か「関係しない」の世代だけ。同じアダプタの Restart と、GDB のアダプタの交代の後の Stop で、前の世代の出力があっても Stop first になる（テストあり）
- プログラムの出力が atc の表示に見える場合は N-5。判定不能が増えるだけ
- 変異: 照合なし（R1a）、最後の世代だけ（R1b、R-1 の前と同じ）、出力なしで go first（R1c）をすべて検出 [実測]
- 実機: d = 200 の go first で、出力の世代 1（開始と出力）が観測の `go` と照合を通った [実測]

## 5. R-2 の評価

| 確かめたこと | 結果 |
| --- | --- |
| 認識した時点で `keep` | `stop_round` で `finish` の直後と観測の後、`judge_round` の最初の 3 か所で `protect`。**認識の前の Ctrl+C・タイムアウトは R2-M1** |
| violation と回収未確認が同じ回 | 場所が残る。2 行の表示（再起動の行が先）。レポートに両方の理由（`stopped the run`）[実測] |
| 回収未確認の「再起動まで残す」 | `Place.close` は `keep` か `held` があれば消さない。両方の場合の文書は N-4 |
| violation だけ | 「kept for the investigation of a violation」で、回収未確認と区別できる [実測] |
| レポートの書き込みの失敗 | `report.json` の位置にディレクトリを置いて失敗させても、`Place.close` が先なので場所は残る [実測] |
| `S-R rounds.json` の失敗 | `Place.write` を失敗させても、場所は残り、終了コード 1 と本来の理由（回収未確認と violation）が表示される。失敗は表示されない（N-3）[実測] |
| 後続の試行 | 回収未確認・violation で次の回を始めない（テストあり） |
| S-G・S-H | `Place.close` の変更は `held` が空なら前と同じ。`keep_check.py`（macOS の経路のまま Windows で）17/17 [実測] |

## 6. R-3 の評価

- `StopRightAfterTheLaunch` は、本物の `vscode.main`（`--report` も本物）、`stop_right_after_the_launch`・`stop_round`・`judge_round`、本物の `Place` と `Place.close` を通る。代役は VS Code、atc の CLI、観測、`expect_nothing_left`
- 正常、INCONCLUSIVE、violation、回収未確認、両方、通常の失敗と判定不能、残ったもの、途中の例外と Ctrl+C、記録の保持、終了コード・集計・JSON の一致を確かめている
- 最終判定の守り: `judge_round` の violation の停止を外しても（J）、最後の `failed` の確認で失敗のまま。両方を外すと（JF）テストが検出する [実測]
- 足りないもの: 回収未確認の表示の後の `finish` での Ctrl+C（R2-M1 のテスト）と、F-C1 の欄（N-1）

## 7. F-C1 の計測の評価

- 起点と終点: 「Stop to the end of the debug session (ms)」は、ドライバの Stop（`stopPressed`）から VS Code のデバッグセッションの終わり（`onDidTerminateDebugSession`）まで。どちらも VS Code の時計（`Date.now()`）で、観測の時計とは比べていない [コード]
- `terminate`・`disconnect` の送信と応答、アダプタの DAP `terminated`、セッションの終わりを別の欄に持つ。各回の始めに記録を空にするので、前の回の事件は混ざらない。事件がなければ時間は `None` [コード・実測]
- 実機（今回、d = 0・200 を 1 回ずつ）: d = 0 は Stop から終わりまで 10,484 ms、アダプタの `terminated` なし、`disconnect` は 10,092 ms 後。d = 200 は 177 ms、Stop の 6 ms 後に `terminated` [実測]
- **R1 の「2.4〜3.0 秒」と今回の「0.27 秒」は、違う区間です。** R1 の表の値は `seconds`（atc の開始から、ウィンドウがセッションを離れるまで。ビルドと起動の約 2.1〜2.5 秒を含む）。今回の値は Stop からデバッグセッションの終わりまで。R1 の実機の記録から同じ区間を求めると、d ≥ 10 で 181〜258 ms、d = 0 で 10,282・10,456 ms で、今回と同じ傾向 [実測]。動作が変わったのではない

## 8. 正式な合格条件との整合性

[実装の記録](DBG3_C_WINDOWS_TOOLS.md) 11.7・11.8 は、承認の内容と一致します: 7 つの遅延 × 3 回の 21 回、判定不能の遅延だけの追加（各遅延 3 回まで、全体 7 回まで、合計 28 回まで、置き換えない）、violation とその他の失敗で不合格、判定不能を成功にしない、各遅延で判定できた正常な結果が 3 件以上、全体で Stop first と go first が各 1 件以上、すべての記録を残す、上限で満たせなければ INCONCLUSIVE、F-C1 の待ち時間だけでは不合格にしない。道具の 1 回の実行の判定と正式な検証の判定は別だと書かれ、macOS には自動で当てはめないと書かれている。

## 9. 検証 [実測]

| 確認 | 結果 |
| --- | --- |
| `observer_check.py` の全件 | 51/51 成功 |
| R1 の合成テスト（作業ツリーの外） | 31/31 成功 |
| R2 の調べ（作業ツリーの外。`observer_check.py` の代役を使う） | 必須の確認 10 件が成功。R2-M1 と N-1・N-3・N-5 の現象を記録 |
| Python の `Popen.wait` と SIGINT（別のプロセスの中だけで発生） | 0.3 秒の SIGINT が、子の終わる 2.06 秒後に `KeyboardInterrupt` になった |
| `keep_check.py`（macOS の経路のまま） | 17/17 |
| Python の構文（`py_compile`）、`git diff --check`、変更した文書のリンク | 成功。`py_compile` が作った `__pycache__` は消した |
| 実機の S-R（d = 0・200 を 1 回ずつ） | 18.6 秒、`ok`。Stop first 1、go first 1 |

変異（コピーで、`observer_check.py` 51 件）:

| # | 変異 | 結果 |
| --- | --- | --- |
| R1a・R1b・R1c | 照合なし・最後の世代だけ（R-1 の前）・出力なしで go first | すべて検出 |
| R2a | `judge_round` を R-2 の前の順序に戻す | 検出 |
| R2b | R2a に加えて `stop_round` の保護も外す | 検出 |
| I3 | `Inconclusive` を出さない | 検出 |
| J | violation で止めない | 検出（最終判定でも失敗のまま） |
| F | 最終判定の守りを外す | 検出 |
| JF | 両方の守りを外す | 検出 |
| JT | violation を途中でも集計でも無視する | 検出 |
| K1 | `judge_round` だけ保護しない | 未検出（二重の守りで結果が変わらない。想定どおり） |
| K2 | `protect` が回収未確認で `keep` を立てない | 検出 |
| D | `Place.close` が回収未確認の場所を消す | 検出 |
| H | `Place.close` が violation の場所を消す | 検出 |
| KR | 残す場所に回の記録を書かない | 検出 |
| E | 回を終わりにだけ記録する | 検出 |
| T | F-C1 の時間を逆に計算する | **未検出**（N-1） |

## 10. NOT RUN

- R2-M1 の修正の確認（修正していない）
- 正式な S-R、Windows の既定のチェックの全体、通知 3000 件の再測定、`cargo` の全体の検証（Rust は変わっていない）
- macOS のすべて
- 実際の回収未確認と violation（代役だけ）。コンソールの本物の Ctrl+C（同じ仕組みの SIGINT を、別のプロセスの中だけで起こした）

## 11. 後片付け [実測]

- 隔離した VS Code・GDB・atc・プログラムのプロセスは残っていない。`adc-*`・`asr-*` の一時ディレクトリは残っていない。`%LOCALAPPDATA%\atc\debugger` は前後とも存在しない
- 変異のコピーは作業ツリーの外に作り、各回の後に消した
- 作業ツリー: レビュー担当が加えたのはこの記録だけ（未コミット）。索引と関連文書は、R2-M1 の対応と再確認の後に更新する
