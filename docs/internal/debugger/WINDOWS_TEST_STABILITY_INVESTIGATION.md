# Windows debugger の不安定なテストの調査と修正

開発者向け。2026-12-20 の調査と、同じ日の実装の記録です。

- **1〜9 章と付録は、調査の時点の記録です。** 修正の前の状態を書いています
- **10〜15 章が、承認された修正の実装と検証です。** [独立レビュー R1](WINDOWS_TEST_STABILITY_REVIEW_R1.md) で、必須の修正なしに承認されました

- 対象: `b895fab8c0e40b36e18bd94783783c1ba5ce6e2e`（`feat/interactive-debugger`）
- きっかけ: [Windows CI の安定化の独立レビュー R1](../windows-ci-stability-review-r1.md)で残った失敗
- 環境: Windows 11（26300）、8 コア・16 論理プロセッサ、通常の権限、PowerShell
- 計測、変異、試作は、使い捨てのコピーで行った

**[実測]** は実行で確かめた値、**[コード]** はソースからの判断、**[推定]** は裏付けの足りない判断です。

## 1. 結論

| | テスト | 原因 | 種類 | 確度 |
| --- | --- | --- | --- | --- |
| W-1 | `owner::windows::…::a_notice_that_cannot_be_read_for_a_moment_is_not_lost` | 通知を公開してから排他で開くまでの間に、所有者が先に読む | テストの競合 | 確定 |
| W-2 | `reclaim::…::a_next_generation_is_permitted_only_on_a_proof_of_the_owner_in_time` | `Job::end` が、場面の期限（200ms・300ms）に間に合わない | テストの期限の使い方 | 確定 |
| W-3 | `ledger::…::counts_that_differ_or_are_unknown_prove_nothing` | W-2 と同じ（300ms） | 同上 | 確定 |

- **W-2 と W-3 の原因は共通です。** 短い期限の中に、確かめたい判定だけでなく、Job の終了の確認（`Job::end`）の時間も入っています。負荷が高いと、その確認だけで期限を使い切ります。
- **誤った回収成功は 1 度も起きていません。** 失敗は全て「証明できない」か「期限の後の証明」で、製品は安全側の答えを返していました。
- 試作した修正では、同じ全体実行の中で現行版が失敗しても、失敗は 0 でした（5 章）。
- 調査の途中で、次の 2 つも見つかりました。
  - **P-1（製品側、安全側の失敗）**: 読み終えた通知のファイルを一時的に消せないと、所有者がセッションを失敗で終える（3.3）
  - **T-1（テストの不足）**: 回収の証明の 2 つの確認は、外しても既存のテストが失敗しない。製品コードは正しい（4.4）

**判断が必要な点は 2 つです**（7 章）。

1. `ledger.rs` の `settle` から、動作を変えずに関数を 1 つ切り出してよいか
2. P-1 を別の作業として直すか

## 2. 再現の結果

### 失敗の頻度 [実測]

「試作」は 5 章の修正案です。

| 条件 | W-1 | W-2 | W-3 | 試作（3 件とも） |
| --- | ---: | ---: | ---: | ---: |
| 1 件だけ、順に 40 回 | 0/40 | 0/40 | 0/40 | 0/40 |
| 1 件だけ、24 プロセス並列 | **19/192** | 0/192 | 0/192 | — |
| モジュール単位、32 スレッド | 0/10 | 0/10 | 0/10 | 0/10 |
| 全体、4 スレッド・4 論理プロセッサ | 0/2 | 0/2 | 0/2 | 0/2 |
| 全体、16 スレッド | 0/11 | 0/11 | 0/11 | 0/8 |
| 全体、32 スレッド | **6/26** | **8/26** | **3/26** | 0/20 |
| 負荷 48、8 プロセス並列 | **20/96** | **8/96** | 0/96 | 0/96 |
| 負荷 128、24 プロセス並列 | **31/144** | **74/144** | **25/144** | 0/144 以上 |

- 負荷は、`cmd /c exit` を起動し続けるプロセスと、計算を続けるプロセスを半分ずつ並べたもの
- 全体実行の試作は、現行のテストと同じ実行ファイルに入れ、同じ回の中で比べた
- 負荷 128 の試作は、W-1 が 144 回、W-2 が 288 回、W-3 が 432 回
- W-2 と W-3 が 1 件だけの並列で失敗しないのは、プロセスの出入りと CPU の取り合いが足りないため

### 失敗の形 [実測]

上の全ての失敗を分類しました。

| | 失敗する場所 | 内容 | 回数 |
| --- | --- | --- | ---: |
| W-1 | `owner_windows_tests.rs:1114`（排他で開く） | 共有違反 32。所有者が読んでいる、または消している | 48 |
| | 同上 | 見つからない 2。所有者が読み終えて消した | 26 |
| | 同 `:1122`（終了理由） | 所有者が読んだ後、消す前に開いた。セッションが `Failed` で終わる（P-1） | 2 |
| W-2 | `reclaim/tests.rs:1375`（3 つ目の場面、200ms） | `not proved` | 28 |
| | 同 `:1391`（4 つ目の場面、300ms） | `Unproven`（`there was no time for another look`） | 4 |
| | 同 `:1394`（4 つ目の場面、300ms） | 証明はできたが期限の後（`proved only after the limit`） | 58 |
| W-3 | `ledger/tests.rs:474`（最初の場面、300ms） | `there was no time for another look` | 25 |
| | 同上 | 一員が期限までに終わらず、理由の一覧が空 | 3 |

## 3. W-1: 一時的に読めない通知

### 3.1 守っている契約

一時的に読めない通知は、消さず、読み飛ばさず、後で読む。その通知が告げる Stop は、アダプタの終わり方の説明に使われる（[設計](DBG1_WC3_DESIGN.md) 21.5 の `NoticeReader`）。

`bridge.rs` の `a_notice_that_cannot_be_read_for_a_moment_is_read_later` とは役割が違います。

| | `bridge.rs` のテスト | W-1 |
| --- | --- | --- |
| 対象 | `NoticeReader` だけ。テストが自分で `read` を呼ぶ | 動いている所有者の全体 |
| 確かめること | 消さない、順番を守る、後で読む、通知でないものだけ飛ばす | 読めない間もセッションが続く。遅れて読んだ Stop が、`HostLost` ではなく `Finished` になる |
| OS | Windows・macOS | Windows |
| 競合 | なし | あり |

どちらも必要です。W-1 を消す案は採りません。

### 3.2 原因（確定）

テストは通知を公開してから、排他（`share_mode(0)`）で開きます。所有者は別のスレッドで 20ms ごとに読みます。この間を守るものはありません。

公開から開くまでに 60ms の休止を入れると、現行のテストは 10/10 で失敗しました（見つからない 2）[実測]。

現行のテストには、ほかに弱い点が 2 つあります [コード]。

- 排他で開いた後は 200ms 待つだけで、**所有者が実際に読もうとしたことを確かめていない**
- `share_mode(0)` は削除も防ぐので、「読めない通知を消す」誤りがあっても、その場では消えない

### 3.3 P-1: 読んだ後に消せないと、セッションが失敗で終わる

`NoticeReader::read` は、通知を読んだ後の `remove_file` の失敗をそのまま返します（`bridge.rs:445`）。所有者はこれを「ファイルを使えない」として、セッションを終えます。

```text
Failed("the files of the debug session cannot be used: …別のプロセスが使用中です。 (os error 32)"), Reclaimed
```

- 通知を「読み取りは許すが、削除は許さない」形で開いておくと、5/5 で起きる [実測]
- 読んでから消すまでの間隔は、中央値 0.9ms、最大 87ms（32 スレッド）[実測]
- **安全性への影響はない。** 回収は完了し、誤って成功とは扱わない
- 起きるには、削除の共有を許さずに開く別のプログラムが要る。拡張機能はそのような開き方をしない [コード]。実際の利用では観測していない
- [WE のレビュー R1](DBG1_WE_REVIEW_R1.md) 5 章は、通知でないものを消せない場合に失敗で終えることを、確認済みの動作としている。**正しい通知を一時的に消せない場合は、記録がない**

読めない場合は待つのに、消せない場合は待たないので、契約の趣旨とは合いません。W-1 の修正では直らず、直す必要もありません（試作では、所有者が読む前に開くので、この経路を通らない）。

## 4. W-2 と W-3: 期限と回収の証明

### 4.1 守っている契約

- **W-2**: 次の世代は、所有者自身の台帳による、期限内の証明でだけ許可する。期限の後の証明や、期限を過ぎてからの許可は認めない
- **W-3**: Job の件数が、台帳より多い・少ない・取得できない・後から変わる場合は、何も証明しない

### 4.2 原因（確定）

証明は、次の順に進みます [コード]。1 つの期限を全体で共有します。

1. `Job::end` が Job を閉じ、一員を終わらせて待つ
2. `Job::end` が、システムの全プロセス（約 390 個）を一覧にして 1 つずつ開く
3. 一覧の中に、開く前に消えたプロセスがあれば、**もう 1 度**見る。残り時間がなければ「確認できない」で終わる
4. `conclude` が、件数と一員の終了を照合する
5. 期限に間に合ったかを証明に記録する

W-3 が見たいのは 4 の理由、W-2 が見たいのは 5 の後の許可です。ところが、期限は 1 の前から数えます。2 と 3 が遅いと、4 に届く前に終わるか、5 が期限の後になります。

失敗した回の記録です [実測]。

```text
W-2（200ms）  look1 listed@694.7 done@773.0 n=387 members=0 vanished=true   → 時間切れ
W-2（300ms）  look1 listed@83.1  done@304.7 n=409 members=0 vanished=true   → 時間切れ
W-3（300ms）  look1 listed@456.7 done@558.8 n=390 members=0 vanished=true   → 時間切れ
```

`listed` は一覧ができた時刻、`done` は全部を開き終えた時刻です（ミリ秒、`Job::end` の開始から）。

所要時間の分布です [実測]。計測の記録を書く時間を含みます。

| 全体実行 | `Job::end`（確認できた場合）中央値 / p99 / 最大 | 300ms を超えた割合 | 消えたプロセスがあった確認 |
| --- | --- | ---: | ---: |
| 4 スレッド・4 論理プロセッサ | 14 / 83 / 208 ms | 0/486 | 4% |
| 16 スレッド | 23 / 218 / 388 ms | 2/1215 | 25% |
| 32 スレッド | 59 / 605 / 1266 ms | 172/2892 | 49% |

### 4.3 因果の確認 [実測]

`Job::end` に遅れと「消えたプロセス」を注入しました。各 5 回です。

| 注入 | W-2 | W-3 | 試作 |
| --- | --- | --- | --- |
| 消えたプロセスだけ | 成功 | 成功 | — |
| 1 回の確認を 320ms 遅らせる | 5/5 失敗（期限の後の証明） | 4/5 失敗 | 成功 |
| 両方 | 5/5 失敗（`not proved`） | 5/5 失敗（時間切れ） | 成功 |
| 一員の終了の待ちの前に 350ms | 5/5 失敗（期限の後の証明） | 2/5 失敗 | 成功 |

### 4.4 調査項目への答え

| 項目 | 結果 |
| --- | --- |
| `REPLACEMENT_LIMIT`（5 秒）と短い期限 | 5 秒を使う W-2 の最初の場面は失敗していない。失敗は 200ms と 300ms の場面だけ |
| 期限の作成時点 | Job の作成や一員の起動は含まない。含まれるのは `Job::end` 以降の全て |
| 通知（完了ポート）と台帳の遅れ | **原因ではない。** W-3 は台帳への登録を待ってから始まる。登録は、32 スレッドでも最大 28ms で終わった [実測] |
| バックグラウンドスレッドの起動 | 原因ではない。同上 |
| `quiet()` の排他 | 正しく働いている。対象の 3 件の記録に、隠れたプロセスの影響はない [実測] |
| 件数が少ない・多い・取得できない | 全て拒否する |
| 一致した後に件数が変わる | 最後の再確認（`recheck`）が拒否する |
| 新しいプロセスを作れる状態が残る | `Job::end` と `recheck` の両方が拒否する |
| W-3 は正しい結果だが診断だけが違うか | そのとおり。結果は常に「証明できない」 |
| 製品で誤った回収成功が起きるか | **起きない [コード]。** 期限切れからの経路は全て `Unproven`。成功は、件数の一致、全員の終了、Job の閉鎖、ホストの停止を全て確かめた後の 1 か所だけ |
| 高負荷の製品への影響 | 測ったどの条件でも、所有者の証明は最大 1.06 秒。5 秒に対して約 3.9 秒の余裕がある [実測]。5 秒を超えれば、次の世代を拒否して終わる（安全側）。実際の VS Code での以前の測定では、残りは最小 4914ms（[WF の記録](DBG1_WF_WINDOWS_RESULTS.md) 6.3） |

**T-1: テストで守られていない確認。** 次の 2 つの変異は、現行の debugger のテスト 310 件が全て成功したまま残りました [実測]。どちらも、誤った証明につながりうる変異です。

| 変異 | 意味 |
| --- | --- |
| 最後の再確認で、件数を取得できなくても通す | 件数の不明を成功として扱う |
| `Job::end` の「確認できない」を無視して先へ進む | 証明の条件の 1 つ（P3）を外す |

製品コードは正しく拒否します。退行しても気付けない、という問題です。

## 5. 修正案

### 5.1 W-1

| 案 | 内容 | 評価 |
| --- | --- | --- |
| **A（推奨）** | 通知の順番を使う。2 番を先に公開して読めなくし、その後で 1 番を公開する | 所有者は 1 番がない間、2 番に触れない。**競合がなくなる。** 本番の公開処理を使い、フックも休止も要らない |
| B | 一時ファイルを排他で開いたまま、ハンドルで名前を変えて公開する | 確実だが、本番の `publish` を通らない。試作していない |
| C | 所有者を止めるテスト用のフックを加える | 確実だが、製品のファイルに手が入る |
| D | 開けるまで繰り返す | 採らない。先に読まれると通知がなく、問題を隠す |

案 A の手順:

1. 2 番（`Disconnecting`）を公開し、`FILE_SHARE_DELETE` だけを許して開く。読めないが、消すことはできる
2. 1 番（`Exited`）を公開する
3. 所有者の `Event::Exited` を待つ。**1 番を読んだのと同じ `read` の中で 2 番も読もうとしている**ので、読み取りに失敗したことが分かる
4. 2 番が残っていることを確かめ、放す
5. 2 番が読まれるのを待ち、ホストを消して、`Finished` と `Reclaimed` を確かめる

3 は、`NoticeReader::read` が「読める所まで続けて読む」ことに依存します。1 回に 1 件しか読まない実装に変えた場合は、見直しが必要です。

### 5.2 W-2

| 案 | 内容 | 評価 |
| --- | --- | --- |
| **A（推奨）** | `Job::end` に十分な時間を与え、その後の判定だけを期限の後で行う | 所要時間に左右されない。`settle` から関数を 1 つ切り出す（**製品のファイルに触れる**。動作は同じ） |
| B | 3 つ目の場面の期限を 5 秒にする | 製品コードに触れない。毎回 5 秒かかり、`Job::end` が 5 秒を超えれば失敗する |
| C | 期限内の証明を作り、テストで「期限の後」に書き換える | 確実だが、製品が遅れを記録することを確かめられない |

場面ごとの変更:

| 場面 | 変更 |
| --- | --- |
| 2（ホストがロックを持つ。300ms） | **変えない。** 期限そのものを確かめる場面で、失敗していない |
| 3（期限の後の証明） | 案 A の `settle_late` を使う |
| 4（期限の後の許可） | 30 秒の期限で証明し、`Ended` がその期限を持つことを確かめる。次に、期限を「今」に置き換えて `replace` を呼ぶ。製品コードの変更は要らない |

期限の後の証明や許可を認める変更は、含みません。

### 5.3 W-3

- 期限を待つ必要のない場面（多い・取得できない・後から変わる）は、期限を 30 秒にする。結果はすぐに決まるので、待ち時間は増えない
- 「少ない」の場面は、先に Job の終了を証明し、その後で `conclude` を直接呼ぶ。`conclude` は期限が 0 でも必ず 1 回は判定するので、常に同じ理由になる
- T-1 の 2 つの場面を加える
  - 一致した後に件数を取得できなくなる
  - `Job::end` の間だけホストが起動しうる。その後に止まっても、証明しない

製品コードの変更は要りません。

### 5.4 同じ原因を持つほかのテスト

同じ注入で失敗する、今回の対象外のテストが 5 件ありました [実測]。

| テスト | 期限 | 負荷 128 での失敗 | 扱い |
| --- | --- | ---: | --- |
| `host::…::only_a_proof_of_its_own_job_is_recorded` | 200ms | 12/144 | W-2 の案 A で一緒に直る |
| `ledger::…::the_end_of_a_job_keeps_to_one_deadline` | 200ms | 1/144 | 同上 |
| `ledger::…::a_lost_report_keeps_the_end_unproven` | 1 秒 | 0/144 | 見送り。注入だけで失敗 |
| `ledger::…::a_repeated_report_does_not_make_up_for_a_lost_one` | 1 秒 | 測っていない | 同上 |
| `job::…::a_list_that_is_too_old_is_not_the_last_one` | 1 秒 | 測っていない | 同上 |

上の 2 件は、`settle_late` を変えると呼び出しも変わるので、同時に直すのが自然です。試作では、どちらも負荷 128 で 0/144 でした。

### 5.5 P-1（製品側。今回は実装しない）

最小の案は、消せなかった通知の番号を進め、名前を覚えておいて次の見回りで消すことです。コピーでの試作では、`Finished` で正しく終わりました（5/5）[実測]。

- **変わらないもの**: 番号は進むので、同じ通知を 2 度扱わない。通知の順番も、回収の証明も変わらない
- **決める必要があるもの**: ずっと消せない場合の扱い。今は失敗で終わる。待ち続けると、契約「消せないものを成功として扱わない」と合わないので、共有違反（32）とアクセス拒否（5）だけを、短い上限まで待つのがよい
- `bridge.rs` は macOS でも使うので、両 OS での確認が要る

## 6. 変異テスト [実測]

実行時に切り替わる変異をコピーに入れ、現行版と試作版を同じ実行ファイルで比べました。変異なしでは、どれも成功します。

| 対象 | 変異 | 現行 | 試作 |
| --- | --- | --- | --- |
| W-1 | 読めない通知を飛ばす | 検出 | 検出 |
| | 読めない通知を消す | 検出（30 秒後） | 検出（すぐ） |
| | 読めないと失敗にする、以後読まない | 検出 | 検出 |
| | 遅れて読んだ Stop を捨てる | 検出 | 検出 |
| W-2 | 遅れを証明に記録しない | 検出 | 検出 |
| | 期限の後の証明で許可する | 検出 | 検出 |
| | 期限を過ぎてから許可する | 検出 | 検出 |
| | `replace`、`end_generation` が新しい期限を作る | 検出 | 検出 |
| | ホストのロックを見ない、期限を超えて待つ | 検出 | 検出 |
| | 出力・別の Job・未検証の構成を確かめない | 検出 | 検出 |
| W-3 | 件数が多い・少ないのを通す | 検出 | 検出 |
| | 期限切れを成功とする | 検出 | 検出 |
| | 一致した後の変化を通す | 検出 | 検出 |
| | ホストが起動しうる状態を通す | 検出 | 検出 |
| | **最後の再確認で、件数の不明を通す** | **見逃す** | 検出 |
| | **`Job::end` の「確認できない」を無視する** | **見逃す** | 検出 |
| | 最初の照合だけで、件数の不明を通す | 見逃す | 見逃す |

最後の 1 件は、直後の再確認が同じ理由で拒否するので、結果は変わりません（等価な変異）。

`bridge.rs` のテストも、W-1 の変異を全て検出しました。

1 回の所要時間の中央値は、W-1 が 0.43 秒から 0.26 秒、W-2 が 0.94 秒から 0.43 秒、W-3 が 0.68 秒から 0.76 秒になりました。

## 7. 推奨する進め方

1. W-1、W-2、W-3 を、5.1〜5.3 の案 A で直す。T-1 の 2 つの場面も加える
2. 同じ関数を使う 5.4 の上の 2 件も、一緒に直す
3. P-1 は、別の作業として扱う

| ファイル | 内容 | 製品の動作 |
| --- | --- | --- |
| `src/debugger/owner_windows_tests.rs` | W-1 | テストだけ |
| `src/debugger/platform/windows/reclaim/tests.rs` | W-2 | テストだけ |
| `src/debugger/platform/windows/ledger/tests.rs` | W-3、T-1、`the_end_of_a_job_…` | テストだけ |
| `src/debugger/platform/windows/host/tests.rs` | `settle_late` の呼び出し | テストだけ |
| `src/debugger/platform/windows/ledger.rs` | `settle` の後半を関数に切り出す。`#[cfg(test)]` の `settle_late` を変え、`counted_late` を消す | 変わらない |

**`ledger.rs` の切り出しの影響**: 証明を作る場所は 1 つのままです。切り出す関数は `Job::end` の結果（`Ending`）を必ず受け取り、「確認できない」なら証明しません。非公開の関数なので、ほかのモジュールからは呼べません。呼ぶ順番、期限、理由の文は変わりません。

この変更を認めない場合は、W-2 の 3 つ目の場面に案 B を使えば、残りは製品のファイルに触れずに直せます。

### 実装後の確認

- 6 章の変異を、実装した形でもう 1 度当てる
- 3 件と 5.4 の 2 件を、1 件だけの反復、負荷 128 の並列、32 スレッドと 16 スレッドの全体実行で確かめる
- [AGENTS.md](../../../AGENTS.md) の 5 つの検証。`ledger.rs` は Windows だけのファイルなので、macOS の動作は変わらない

## 8. 残ったものと片付け [実測]

- どの反復でも、終了後に Job に残ったプロセスは 0。テストのプログラム、`ping`、`cargo` の残りもない
- 利用者の一時フォルダーの `.tmp*` は、開始前も終了後も 20315 個。反復には専用の場所を使い、コピーと一緒に消した
- 作業ツリーの変更は、この文書と[索引](../README.md)だけ

## 9. 残る制限と未確認事項

- **CI の VM では測っていない。** これまでの記録に、CI で 3 件が失敗した例はない
- 一覧の作成が遅い理由（順番待ちか、カーネルの中の待ちか）は分けて測っていない
- 試作には計測用のコードが入っている。書式、clippy、最終のコードでの全体実行は NOT RUN
- 32 スレッドの全体実行の試作 20 回のうち、`FILE_SHARE_DELETE` を使う W-1 の最終形は 8 回。残りは `share_mode(0)` の形
- `Ending` を受け取る最終形は、変異と負荷 128 の反復だけで確かめた。全体実行は、その直前の形で行った
- P-1 が実際の利用で起きる頻度は分からない
- macOS では実行していない。対象の 3 件は Windows だけのテスト

範囲外で観測したもの（直していない）:

| 観測 | 内容 |
| --- | --- |
| `job::…::members_that_keep_starting_others_all_end` | 32 スレッドで 1 回失敗（`job/tests.rs:620`、`(2, 0)`）。固定の 20ms の間に、子が 1 つも始まらなかった [コード]。**この調査で初めて観測** |
| 既知の不安定なテスト | `workspace_executor_uses_each_…`、`very_long_unbroken_output_…`、`discovers_new_…`、`production_stale_outer_panic_fallback_…` が 32 スレッドで失敗 |
| 全体実行が残す 106 個の `.tmp*` | 104 個は `platform::windows` のテストから出る [実測]。`reclaim/tests.rs` の `Fixture` は、一時フォルダーを先頭の項目に持つ。そのため、開いたままの `store` より先に消そうとして失敗している [推定]。`owner_windows_tests.rs` の `Fixture` は最後に置いていて、残さない |

## 付録: 試作したコード

計測用のコードを除いた形です。

### `ledger.rs`

```rust
// settle の後半
    let left = deadline.saturating_duration_since(Instant::now());
    let ending = sources.job.end(sources.nobody_starts, left);
    conclusion(ending, sources, prover, binding, same, deadline)
}

/// The proof that [`conclude`] allows once the end of the job was confirmed. It says whether it
/// came in time.
fn conclusion(
    ending: Ending,
    sources: &Sources<'_>,
    prover: Prover,
    binding: &Binding,
    same: &SameAccount,
    deadline: Instant,
) -> Settlement {
    if let Ending::Unconfirmed { running, unclear } = ending {
        return Settlement::Unproven { running, unclear };
    }
    match conclude(sources, deadline) {
        // 今の settle と同じ
    }
}

#[cfg(test)]
impl Watched {
    /// A proof that comes after its deadline. Ending the job gets all the time that it needs; only
    /// what is concluded afterwards, by the production code, is late.
    pub(in crate::debugger) fn settle_late(
        &self,
        nobody_starts: &dyn Fn() -> io::Result<bool>,
        limit: Duration,
    ) -> Settlement {
        let entry = &self.entry;
        let ending = entry.job.end(nobody_starts, limit);
        let sources = Sources { /* settle_by と同じ。counted は &Job::total_processes */ };
        let deadline = Instant::now();
        std::thread::sleep(Duration::from_millis(1));
        conclusion(ending, &sources, Prover::Owner, &entry.binding, &entry.same, deadline)
    }
}
// Tally も同じ形。先に look() を呼び、Prover::Host を渡す。
```

### W-1

```rust
// Nobody reads it yet: the one before it is missing.
fixture.notice_numbered(2, 1, EditorEvent::Disconnecting);
let path = fixture.files().status.file("2.json");
// Whoever keeps it open lets it be removed, so that a removal would really lose it.
let kept = OpenOptions::new().read(true).share_mode(FILE_SHARE_DELETE).open(&path).unwrap();
fixture.notice_numbered(1, 1, EditorEvent::Exited { restarts: 0, exit_code: 3 });
// The look that read the first one went on to the second one before it told of this.
until("the first notice to be told", || {
    let event = fixture.handle.next_event(Duration::from_millis(10))?;
    assert!(!matches!(event, Event::Completed(_)), "{event:?}");
    matches!(event, Event::Exited { exit_code: 3, .. }).then_some(())
});
assert!(path.exists());
drop(kept);
// 以降は今と同じ
```

`notice_numbered` は、番号を指定できる `Fixture::notice` です。試作では、番号の項目を直接書き換えました。

### W-2（4 つ目の場面）

```rust
let deadline = Deadline::after(LIMIT);
let ended = end_generation(complete(), &watched, &lock, deadline);
assert!(matches!(&ended.job, EndOfJob::Proved(proof) if proof.is_in_time()), "{ended:?}");
assert_eq!(ended.deadline, deadline);
// That moment has come now.
let ended = Ended { deadline: Deadline::at_moment(Instant::now()), ..ended };
let error = replace(ended, watched.binding()).unwrap_err();
assert!(error.contains("has passed"), "{error}");
```

### W-3 と T-1

```rust
// 一致した後に件数を取得できなくなる
let vanishing = |job: &Job| {
    calls.set(calls.get() + 1);
    match calls.get() {
        1 => job.total_processes(),
        _ => Err(io::Error::other("no count any more")),
    }
};
let (_, unclear) = unproven(watched.settle_by(&alone, after(LIMIT), &vanishing));
says(&unclear, &["cannot tell how many", "no count any more"]);

// Job::end の間だけホストが起動しうる。conclude には進まない
let starts = || Ok(concluding.get());
let counting = |job: &Job| {
    concluding.set(true);
    job.total_processes()
};
let (_, unclear) = unproven(watched.settle_by(&starts, after(short), &counting));
assert!(!concluding.get());
says(&unclear, &["may still start processes"]);

// 少ない: 先に Job の終了を証明し、conclude だけを呼ぶ
let _ = proven(watched.settle(&alone, after(LIMIT)));
for limit in [Duration::ZERO, Duration::from_millis(50)] {
    let sources = Sources { /* counted は &|_| Ok(2)、ほかは settle_by と同じ */ };
    let Err(unproved) = conclude(&sources, after(limit)) else { panic!("proved") };
    says(&unproved.unclear, &["counted 2", "heard of only 1"]);
}
```

---

## 10. 承認された範囲と実装

2026-12-20 に、7 章の推奨が承認されました。基準は調査と同じ `b895fab` です。P-1 は別の作業にします（15 章）。

| ファイル | 変更 | 種類 |
| --- | --- | --- |
| `platform/windows/ledger.rs` | `settle` の後半を、非公開の関数 `prove` に切り出した | 製品。動作は同じ（12 章） |
| 同上 | `settle_late` を作り直し、`counted_late` を消した | テストだけ（`#[cfg(test)]`） |
| `owner_windows_tests.rs` | W-1 | テストだけ |
| `platform/windows/reclaim/tests.rs` | W-2 | テストだけ |
| `platform/windows/ledger/tests.rs` | W-3、T-1、`the_end_of_a_job_keeps_to_one_deadline` | テストだけ |
| `platform/windows/host/tests.rs` | `only_a_proof_of_its_own_job_is_recorded` | テストだけ |

`bridge.rs`、`reclaim.rs`、`job.rs`、期限の値、CI 設定、依存関係は変えていません。

### W-1

5.1 の案 A のとおりです。2 番の `Disconnecting` を `FILE_SHARE_DELETE` だけを許して開き、その後で 1 番の `Exited` を公開します。所有者の `Event::Exited` を最大 30 秒待ってから、2 番が残っていることを確かめて放します。固定の休止はなくなりました。

所有者が読む順番に頼る理由は、テストのコメントに書きました。**`Exited` だけでは、期待する終了理由になりません。** `Disconnecting` を捨てる変異では `HostLost` になり、10/10 で失敗します。

### W-2

| 場面 | 実装 |
| --- | --- |
| 2（ホストがロックを持つ。300ms） | 変えていない |
| 3（期限の後の証明） | 新しい `settle_late`。`Job::end` に 30 秒を与え、証明だけが期限の後になる |
| 4（期限の後の許可） | 30 秒の期限で、期限内の証明を作る。`Ended` がその期限を持つことを確かめてから、期限を「今」に置き換えて `replace` を呼ぶ |

### W-3 と T-1

- 「多い」「取得できない」「一致した後に変わる」は、期限を 30 秒にした。どれも本番の `settle` の経路を通る
- 「少ない」は、本番の経路も残した。300ms の期限で、**証明されないこと**だけを確かめる。理由は、`Job::end` の成立を `proven` で確かめた後に、`conclude` を直接呼んで確かめる
- T-1 の 2 つの場面を加えた。「一致した後に取得できなくなる」と、「`Job::end` の間だけホストが起動しうる」。どちらも本番の経路を通る

### `settle_late`

試作から 2 点を改めました。

- **休止をなくした。** 証明の期限には、`Job::end` を始める直前の時刻を使う。終了を確かめた後では、必ず過ぎている
- **前提の処理を省かない。** `Binding` と `SameAccount` の照合を、`settle` と同じ位置で行う。`Tally` では、`settle_by` と同じく、先に Job を閉じてから一員を調べる

### 期限の引き継ぎの場面（追加）

`settle_late` は自分で期限を決めるので、**`settle` が元の期限を `prove` に渡すこと**は確かめられません。前は、`counted_late` を使うテストがこれを見ていました。

そこで、`the_end_of_a_job_keeps_to_one_deadline` に、本番の `settle_by` を通る場面を残しました。終了の確認に期限の半分を使わせ、件数の答えを期限まで遅らせます。証明ができれば、必ず「期限の後」でなければなりません。

システムが忙しく、終了を確かめる時間がなかった場合は、その理由で証明されないことを確かめます。どちらの結果でも成功するので、負荷で失敗することはありません。

## 11. 検証の結果 [実測]

計測用のコードも変異も含まない、最終版の結果です。

### 対象の 5 件

| 条件 | W-1 | W-2 | W-3 | `only_a_proof_…` | `the_end_of_a_job_…` |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 件だけ、順に 40 回 | 0/40 | 0/40 | 0/40 | 0/40 | 0/40 |
| 負荷 128、24 プロセス並列（修正前） | 31/144 | 74/144 | 25/144 | 12/144 | 1/144 |
| 負荷 128、24 プロセス並列（**修正後**） | **0/144** | **0/144** | **0/144** | **0/144** | **0/144** |
| モジュール単位、32 スレッド | 0/10 | 0/10 | 0/10 | 0/10 | 0/10 |
| 全体、16 スレッド | 0/4 | 0/4 | 0/4 | 0/4 | 0/4 |
| 全体、32 スレッド（修正前） | 6/26 | 8/26 | 3/26 | 0/26 | 0/26 |
| 全体、32 スレッド（**修正後**） | 0/12 | 0/12 | 0/12 | 0/12 | 0/12 |

1 回の所要時間の中央値は、W-1 が 0.43 秒から 0.27 秒、W-2 が 0.94 秒から 0.42 秒、W-3 が 0.68 秒から 1.05 秒です。W-3 は、期限まで待つ場面が 1 つ増えました。

### 対象外の不安定なテスト

対象の 5 件とは別に、次の失敗がありました。どれも今回変えていないファイルのテストです。

| テスト | 条件 | 回数 |
| --- | --- | ---: |
| （なし） | 全体、16 スレッド | 0/4 |
| `watch_worker::…::workspace_executor_uses_each_…` | 全体、32 スレッド | 4/12 |
| `workspace_watch::…::discovers_new_…` | 同上 | 1/12 |
| `workspace_watch::…::a_resumed_pass_rejects_refreshed_deleted_and_moved_registrations` が**終わらない** | 同上。400 秒で打ち切り | 1/12 |
| `tui::submission::…::production_stale_outer_panic_fallback_…` | `cargo test` の 1 回目 | 1/3 |

終わらなかったテストは、**この検証で初めて観測しました**。その回でも、対象の 5 件は成功しています。

今回の変更とは関係ないと判断しました。`workspace_watch.rs` はデバッガを使っていません [コード]。また、変更前のコードで同じモジュールだけを 48 回（32 スレッド、4 プロセス並列）実行すると、別のテスト（`r1_samples_broken_after_view_preparation_are_rejected_at_first_attach`）が 1 回終わりませんでした [実測]。最終版の 48 回では起きていません。[設計](DBG1_WC3_DESIGN.md)にも、以前に同じモジュールのテストが終わらなかった記録があります。**原因は調べていません。**

32 スレッドの反復では、長い一時フォルダーの名前で必ず失敗する `open_source_modal_renders_…` を除きました。下の `cargo test` では成功しています。

### AGENTS.md の検証

作業ツリーで、通常の一時フォルダーを使って実行しました。

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功 |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告は 12 件で、修正前と同じ |
| `cargo test --locked --all-features --no-fail-fast` | 3 回実行。1 回目は、上の `production_stale_outer_panic_fallback_…` の 1 件だけが失敗。2 回目（既定のスレッド数）と 3 回目（4 スレッド）は、単体テスト 2806 件を含む 15 個の実行ファイルが全て成功 |
| `git diff --check` | 成功 |

## 12. `ledger.rs` の製品部分の同等性

### 処理の対応

| 順番 | 変更前の `settle` | 変更後 |
| --- | --- | --- |
| 1 | `binding.admits(same)`。合わなければ、Job に触れずに `Unproven` | `settle`。同じ |
| 2 | 残り時間 `left` を計算する | `settle`。同じ |
| 3 | `sources.job.end(nobody_starts, left)` | `settle`。結果を `ending` で受ける |
| 4 | `Unconfirmed` なら、`running` と `unclear` をそのまま返す | `prove` の最初。同じ |
| 5 | `conclude(sources, deadline)`（成立すれば、その中で `recheck`） | `prove`。同じ |
| 6 | 成立すれば `Proof` を作る。`in_time` は `Instant::now() <= deadline` | `prove`。同じ |
| 7 | 成立しなければ `Unproven` | `prove`。同じ |

### 確認

- **ソース [実測]**: テスト用のコードを除き、`prove` の本体を呼び出しの位置に戻すと、変更前のファイルと一致する。違いは、`if let` の条件に直接書いていた呼び出しを `let ending = …` で受けることだけ
- **実行ファイル [実測]**: リリースビルドのアセンブリを関数ごとに比べた。違うのは `settle` と、その後始末の処理だけ。`prove` は `settle` の中に展開され、別の関数としては残らない。`settle` の中の 115 個の呼び出しは、内容も順番も同じ。違いは、スタックの大きさと配置、命令の並び。行番号をそろえるため、変更前のコピーには 15 行のコメントを入れた
- **期限**: `settle` が受け取った `deadline` を、値のまま `prove` に渡す。`REPLACEMENT_LIMIT`（5 秒）と `END_LIMIT`（10 秒）は変えていない
- **証明を作る場所**: 変更前も後も 1 か所。`reclaim.rs` などの受け取る側も変えていない
- **製品が `prove` を呼ぶ場所**: `settle` の 1 か所だけ。`ending` には、直前の `Job::end` の結果が入る。`prove` は `ledger.rs` の外から呼べない
- **テスト用のコードとの境界**: `settle_late`（3 つ）は全て `#[cfg(test)]`。リリースビルドには入らない

`Ending` は、クレートの中なら誰でも作れる値です。`ledger.rs` の中に「`Confirmed` を自分で作って渡す」コードを書けば、終了の確認を省けます。型では防いでいません。終了の確認を省く変異（`l-skipend`）は、下のとおり検出します。

## 13. 変異テスト [実測]

変更前と最終版のコピーに同じ変異を入れ、`ledger`、`reclaim`、`host` の全てのテスト（通知の変異は `bridge` と W-1）を実行しました。**変更前に検出できた変異は、全て最終版でも検出します。**

| 変異 | 変更前 | 最終版 |
| --- | --- | --- |
| **最後の再確認で、件数の不明を通す**（T-1） | 見逃す | **検出**（20/20） |
| **`Job::end` の「確認できない」を無視して証明する**（T-1） | 見逃す | **検出**（20/20） |
| `Job::end` だけが、ホストが起動しうる状態を見ない | 見逃す | **検出** |
| `settle` の後半に、残り時間を数え直した期限を渡す | 見逃す | **検出**（20/20） |
| `settle` の後半に、新しい 5 秒の期限を渡す | 検出 | 検出（20/20） |
| `Job::end` を呼ばない | 検出 | 検出 |
| `Job::end` に、残り時間ではなく 30 秒を渡す | 検出 | 検出 |
| 件数が多い、少ない、後から変わるのを通す | 検出 | 検出 |
| 期限切れを成功とする | 検出 | 検出 |
| Job が閉じていない、ホストが起動しうる状態を通す | 検出 | 検出 |
| 遅れを証明に記録しない、証明した側を取り違える | 検出 | 検出 |
| 期限の後の証明、期限を過ぎた許可を認める | 検出 | 検出 |
| `replace`、`end_generation` が新しい期限を作る | 検出 | 検出 |
| ホストのロックを見ない、期限を超えて待つ | 検出 | 検出 |
| 出力、別の Job、未検証の構成を確かめない | 検出 | 検出 |
| 読めない通知を飛ばす、消す、失敗にする、以後読まない | 検出 | 検出 |
| 遅れて読んだ Stop を捨てる | 検出 | 検出（10/10） |

- 「新しい 5 秒の期限を渡す」は、変更前は 3 件のテストが検出した。最終版では、10 章で加えた**期限の引き継ぎの場面だけ**が検出する。この場面は消さないこと
- この場面は、`Job::end` が 300ms の期限に間に合ったときだけ変異を検出する。負荷のない状態では 20/20。負荷が高いと、変異があっても成功しうる

**変更前も最終版も見逃す変異が 5 つあります。** 今回の変更で生じたものではありません。[コード] による理由は次のとおりです。

| 変異 | 理由 |
| --- | --- |
| 最初の照合だけで、件数の不明を通す | 直後の再確認が、同じ理由で拒否する |
| `settle` の中の `binding.admits` を省く | 台帳を作る時点で、同じ照合が済んでいる |
| `Tally` が Job を先に閉じない | `Job::end` が、もう 1 度閉じる |
| `Tally` が最後に一員を調べない | この 3 モジュールのテストは、先に `look` か `hold` を呼んでいる。検出する場面がない |
| `end_job` が、`settle` に新しい期限を渡す | `replace` が、元の期限でもう 1 度確かめる |

4 つ目は、確認を省いても件数の照合が残るので、誤った証明にはなりません。

## 14. 残る制限と未確認事項

- **CI では実行していない。** push した後の結果を確かめる必要がある
- macOS では実行していない。変更したファイルは、全て Windows だけでコンパイルされる
- 期限の引き継ぎの場面は、負荷が高いと検出の力が落ちる（13 章）
- 5.4 の残り 3 件（1 秒の期限）と、`members_that_keep_starting_others_all_end` は直していない
- 「少ない」の理由の確認は、`conclude` を直接呼ぶ。本番の経路を通る同じ確認は、`a_lost_report_keeps_the_end_unproven`（期限 1 秒）に残っている
- W-2 は、1 回に 1 個の `.tmp*` を一時フォルダーに残す。以前と同じで、今回は直していない（9 章）

片付け [実測]:

- どの反復でも、終了後に Job に残ったプロセスは 0
- 反復、変異、比較には専用の場所を使い、終了後に消した
- `cargo test` などが利用者の一時フォルダーに残した `.tmp*` は 319 個。作成時刻と中身で今回の分と確かめて消し、開始前と同じ 20315 個に戻した

## 15. P-1（別の作業）

**未着手です。** 内容と最小の案は 3.3 と 5.5 にあります。（2026-12-21 追記: [調査と設計](P1_NOTICE_REMOVAL_DESIGN.md)をまとめ、同日に承認を受けて実装し、[独立レビュー R1](P1_NOTICE_REMOVAL_REVIEW_R1.md)で承認されました）

- 現象: 所有者が読み終えた通知を一時的に消せないと、セッションが `Failed` で終わる。回収は完了する
- 決めること: ずっと消せない場合の扱いと、待つ上限
- 影響: `bridge.rs` は macOS でも使うので、両 OS での確認が要る
- W-1 の修正後のテストは、この経路を通らない。P-1 を直すときは、専用の回帰テストが要る
