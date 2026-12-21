# P-1: 読んだ通知を消せないとセッションが失敗する問題の調査・設計・実装

開発者向け。2026-12-20〜21 の調査と設計（1〜10 章）と、2026-12-21 に承認を受けた実装（11〜14 章）の記録です。1〜10 章は設計の時点の記録で、「製品コードは変更していない」などの記述もその時点のものです。**実装は、2026-12-21 の[独立レビュー R1](P1_NOTICE_REMOVAL_REVIEW_R1.md)で必須の修正なしに承認され、コミットしました。** 11〜14 章の「未コミット」「レビュー待ち」「NOT RUN」は、レビューの前の時点の記述です。2 回目の `read` の検証と `SessionObserver` の再測定は、レビューの 5 章・7 章で行いました。所有者のテストの 1 件目の途中の削除の確認（11.2、12.4）は、レビューの R-1 で外しました（レビューの 12 章）

- 対象: `e3506d613df302890871f451e9d77d7e07e6016f`（`feat/interactive-debugger`、origin と一致、設計の開始時の作業ツリーは変更なし）。実装もこの上で行った
- きっかけ: [Windows debugger の不安定なテストの調査](WINDOWS_TEST_STABILITY_INVESTIGATION.md) 3.3・5.5・15 章
- 環境: Windows 11（26300）、NTFS、16 論理プロセッサ、通常の権限、PowerShell
- 再現、試作、変異は、使い捨てのコピーで行った

**[実測]** は実行で確かめた値、**[コード]** はソースからの判断、**[推定]** は裏付けの足りない判断です。

## 1. 結論

- **原因**: 所有者は、通知を読めても、そのファイルを消せなければ「セッションのファイルを使えない」として扱う。読めない場合は待つのに、消せない場合は 1 回で諦める
- **影響は終了理由だけではない。** 実行中のプログラムも終わる。同じ見回りで読んだ通知も失われる。アダプタの終了と重なると、妨害が 30ms でも、終了が約 20 秒遅れる
- **実際に起きる条件が見つかった。** リポジトリの検証の道具（`SessionObserver`）が、削除を許さない開き方で通知を読む。通知 3000 件のうち 9 件で消せなかった [実測]
- **推奨**: 番号を進めて通知は普通に処理し、削除だけを後の見回りで試す。期限は最初の失敗から 2 秒、件数は 16 件まで
- **期限までに消せなくても、セッションは失敗にしない。** 残ったファイルはセッションの終わりの削除に任せ、それでも消せなければ「警告付き回収」にする。既存の契約「削除に失敗しても、終了理由はそのまま」（[仕様](DBG1_WINDOWS_SPEC.md) 6.4）と同じ扱い
- 変わるのは Windows だけ。macOS の動作、通信の形式、拡張機能は変えない

試作では、再現した全ての場面が正しく終わりました。

| 場面 [実測] | 現在 | 試作 |
| --- | --- | --- |
| Stop の通知を 30ms 消せない | `Failed`、完全回収 | `Finished`、完全回収 |
| 同じ、500ms | `Failed`、完全回収 | `Finished`、完全回収 |
| 同じ、最後まで消せない | `Failed`、警告付き回収、**17.2 秒** | `Finished`、警告付き回収、2.1 秒 |
| アダプタの終了と重なり、30ms 消せない | `Failed`、完全回収、**15.2 秒** | `Finished`、完全回収、0.1 秒 |
| 実行中に、Restart の通知を 30ms 消せない | `Failed`。**実行中のプログラムも終わる** | 続く |

秒数は、Stop の期限を 0.1 秒にしたテストの値です。製品では 5 秒なので、15 秒台の値は約 20 秒になります [コード]。

## 2. CI（Run 50637930031）

macOS は成功、**Windows は失敗**（単体テスト 2808 件成功、2 件失敗）でした。どちらも通知の処理を通らず、`e3506d6` が変えたファイル（`adapter/gdb.rs` のテストと文書）とも関係ありません。直していません。

| 失敗したテスト | 内容 | 判断 |
| --- | --- | --- |
| `user_input_run::…::cpp_compiles_and_runs_without_loading_or_judging_samples` | `CompileTimedOut`。10 秒の制限ちょうどで終わった | 既知。[CI の調査](../windows-ci-instability-investigation.md)にある、C++ の初回のコンパイルの停滞と同じ形 |
| `job::…::members_that_keep_starting_others_all_end` | `job/tests.rs:620` の `(2, 0)`。固定の 20ms の間に子が始まらなかった | 既知。[前の調査](WINDOWS_TEST_STABILITY_INVESTIGATION.md) 9 章にある。記録のある範囲では、CI で初めて |

`e3506d6` が直した GDB の同定のテストと、W-1〜W-3 のテストは、この CI で成功しています。

## 3. 現在の処理と根本原因

### 3.1 公開から削除まで [コード]

1. 拡張機能が `status/<n>.json` を公開する。書く前に `status/` の項目を数え、**64 件以上なら何も書かずに捨てる**（`protocol.js:257`）
2. 所有者が 20ms ごとに見回り、番号の順に読む（`NoticeReader::read`）
3. 読めたら、すぐに消す。**消せた後でだけ、番号を進める**（`bridge.rs:445`）
4. 1 回の見回りで、`read` は最大 2 回呼ばれる。アダプタの終了を見つけた見回りでは、その後に届いた通知も読むため（`owner.rs:1404`、`1410`）

### 3.2 失敗が伝わる経路 [コード]

```text
remove_file の失敗（bridge.rs:445）
 → read が Err を返す。この呼び出しで先に読んだ通知は捨てられる
 → collect が途中で終わる（owner.rs:1404・1410）
 → Input::Failed（owner.rs:1382）
 → Session::end。最初の理由として Failed が決まり、以後は変わらない（session.rs:1408）
 → エディタに終了を頼み、アダプタとプログラムを終わらせて回収する
```

回収の証明は別に行うので、`Failed` と `Reclaimed` の組み合わせになります。誤った回収成功ではありません。

### 3.3 同じ見回りへの影響

| 失われるもの | 理由 | 結果 |
| --- | --- | --- |
| 同じ `read` で先に読んだ通知 | 消した後に、戻り値ごと捨てる | 終了コードの表示などが失われる。Stop が失われても、直後に `Failed` になるので `go` は出ない |
| アダプタの終了 | 2 回目の `read` が失敗すると、終了は記録済み（`owner.rs:1587`）なのに `Session` に届かない | 来ない終了を待ち続け、Stop の 5 秒と報告の 15 秒の期限で終わる |
| 以後の全ての記録 | 消せない間は、毎回の見回りが最初の `read` で終わる | 同上 |

### 3.4 OS の動作 [実測]

本番の `read` と `remove_file` を、ファイルの開かれ方ごとに試しました。

| ほかのプログラムの状態 | 読み取り | 削除 | 放した後 |
| --- | --- | --- | --- |
| 読み・書き・削除を許して開く（Node.js、`Get-Content`） | 成功 | 成功 | — |
| **読み・書きだけを許して開く（Python の `open`、C ランタイム）** | 成功 | **32** | 消せる |
| **読みだけを許して開く（.NET の `File.OpenRead`）** | 成功 | **32** | 消せる |
| 削除だけを許す、何も許さない | 32 | 成功、32 | 読める |
| メモリに割り当てる、読み取り専用の属性、別名（ハードリンク）を開く | 成功 | 成功 | — |
| ほかのプログラムが削除の途中（従来の方式） | 5 | 5 | 消える |
| アクセス権が削除を禁じる | 成功 | **5** | 権限を戻すまで消せない |

- **32 は、必ず「誰かが開いている」**。相手が閉じれば消せる
- **5 は、一時的な場合と恒久的な場合の両方がある。** 番号では区別できない。ほかのプログラムが消している途中なら一時的、アクセス権や、名前がディレクトリに変わった場合は恒久的
- どちらも「いつまで続くか」は分からない。区別できるのは、待ってみた結果だけ
- macOS では、開いているファイルも消せる。消せない原因（親の権限、変更禁止の属性など）は、待っても変わらない

### 3.5 実際に起きる条件

| 条件 | 結果 |
| --- | --- |
| 本物の拡張機能の書き方だけ | 0/3000 件 [実測] |
| `SessionObserver`（[common.py](../../../tools/debugger-check/common.py)）で観測しながら | **9/3000 件**。長さは最大 22ms（次の見回りで消せた）[実測] |
| 同じ、通知の間隔を 50ms にして | 0/300 件 [実測] |
| ウイルス対策、バックアップ、監視ツール | 測っていない。上の表の開き方をするものなら起きる [推定] |

前の調査は「実際の利用では観測していない」としていました。**`SessionObserver` を使う Windows の検証（DBG3-C）では、たまに起きると見込まれます** [推定]。P-1 は、その前に直すのがよいです。

## 4. 現行の契約との関係

| 契約 | 現在の P-1 | 推奨案 |
| --- | --- | --- |
| 番号の順に、1 回だけ読む（[INVARIANTS](../INVARIANTS.md) 12） | 守る | 守る。番号は読んだ時に進む |
| 読めない通知は消さず、飛ばさず、後で読む（Q-3） | 守る | 変えない |
| 通知でないものは、たどらずに消す。消せなければ失敗（[WE のレビュー](DBG1_WE_REVIEW_R1.md) 5 章） | 守る | 変えない |
| 終了理由と回収の結果は、一方から他方を決めない（INVARIANTS 12） | **合わない。** 残ったファイルが終了理由を変える | 合う |
| 削除に失敗しても、終了理由はそのまま（仕様 6.4） | セッションの終わりの削除だけが対象 | 同じ考え方を通知にも当てはめる |
| Stop を読んだ後は `go` を出さない（DBG2-2） | 守る（`Failed` になるため） | 守る（7 章のテスト） |
| 回収を確認できなければ成功としない | 守る | 変えない。回収の証明に触れない |

[WE のレビュー](DBG1_WE_REVIEW_R1.md)の「番号を進めるのは、通知を消した後だけ」は、正しい通知については「読んだ後」に変わります。番号を消すまで進めない理由は、同じ通知を 2 度読まないことです。番号はメモリにあり、拡張機能は同じ番号を 2 度使わないので、読んだ時に進めても守れます。

## 5. 修正案の比較

| 案 | 内容 | 評価 |
| --- | --- | --- |
| **A（推奨）** | 番号を進め、削除だけを延期する。2 秒たったら再試行をやめ、セッションの終わりの削除に任せる | Stop も Restart も遅れない。失敗にするのは件数の上限だけ |
| A-2 | A と同じだが、2 秒たったら失敗にする | P-1 の発生が 2 秒後に延びるだけ。**Stop の途中でも失敗になる**（下の表） |
| A-3 | A と同じだが、期限なしで、セッションの終わりまで毎回試す | コードは最も少ない。ずっと消せない場合に、毎回の見回りで試し続ける（1 件 0.05〜0.07ms、16 件で約 1ms）[実測] |
| B | 番号を進めず、次の見回りで同じ通知を消すところからやり直す | 後の通知を読めない。**Stop が遅れる** |
| C | `read` の中で少し待って、やり直す | 所有者のスレッドが止まる。Stop も遅れる |
| D | 消す権利を取れてから読む | 消せない間は読まない。Stop が遅れる |
| E | 消せない通知を、別の名前に移す | 移すにも同じ権利が要り、同じ理由で失敗する [コード] |
| F | 消さずに、読み終えた番号を拡張機能に伝える | 通信の形式が変わる |
| G | 消せなければ放置し、再試行しない | 一瞬の妨害でも残り続け、64 件の枠を減らす |

A と A-2 の違いです。Stop の通知を 4 秒消せず、アダプタが 3 秒かけて終わる場面で比べました [実測]。

| | 終了理由 | 回収 |
| --- | --- | --- |
| A | `Finished` | 完全回収 |
| A-2 | **`Failed`** | 完全回収 |

## 6. 推奨する設計

### 6.1 動作

1. 通知を読む。消せなければ、番号と期限を覚えて番号を進め、**通知は普通に返す**。続きの通知も同じ `read` で読む
2. 以後の `read` の最初に、覚えた番号の削除を試す。消えていれば（ほかの誰かが消した場合も）忘れる
3. 期限を過ぎた最初の試行を最後にする。残ったものは数に入れたまま、それ以上は試さない
4. 覚えた数が 16 件のときに、もう 1 件消せなければ、今と同じ失敗にする

延期するのは、次の全てを満たす場合だけです。**それ以外は今と同じで、すぐに失敗です。**

- 正しい通知として読めた。通知でない内容、リンク、ディレクトリ、reparse point は延期しない
- Windows で、エラーが 32 か 5。セッションの削除の再試行（`store::passes`）と同じ組
- 残りが 16 件未満

### 6.2 期限と件数

| | 値 | 根拠 |
| --- | --- | --- |
| 期限 | 最初の失敗から 2 秒 | 同じ種類の妨害（ほかのプロセスがセッションのファイルを開いている）を、既存の `REMOVAL_LIMIT` が 2 秒待つ。測った妨害は最大 22ms で、約 100 回分の見回りに当たる |
| 件数 | 16 件 | 拡張機能は、残ったファイルも 64 件に数える。4 分の 1 に抑え、未読の通知に 48 件を残す |

- **期限は延びない。** 最初の失敗の時に時刻を決め、以後は書き換えない
- 期限を待つものは何もない。長くても短くても、Stop、Restart、`go` の時刻は変わらない
- 所有者は、Job の終了の確認などで数秒止まることがある。期限を過ぎていても、**最低 1 回は試す**
- 件数の上限に達したら失敗にするのは、拡張機能が通知を黙って捨て始める前に、理由を示して終わるため。16 件は期限切れの分も含む
- メモリは 16 件分の番号と時刻だけ。追加の時間は、`read` 1 回で最大約 1ms [実測からの計算]

### 6.3 セッションの終わり

残った削除待ちのために、新しい処理は加えません。セッションのディレクトリごと消す既存の処理が、2 秒まで再試行します。

| 終わりの時点 | 終了理由 | 回収の結果 | 終了コード |
| --- | --- | --- | --- |
| 消せるようになっている | 本来の理由 | `Reclaimed` | 本来の値 |
| 2 秒の間に消せるようになる | 本来の理由 | `Reclaimed` | 本来の値 |
| 最後まで消せない | 本来の理由 | `ReclaimedWithWarning`。「ファイルを消せなかった。後のセッションが消す」と表示する | 本来の値 |
| プロセスの終了を証明できない | 本来の理由 | `Unconfirmed`。今と同じで、削除も試さない | 失敗 |

「最後まで消せない」の後の開始は止まらず、その時に残りを消します [実測]。

### 6.4 置き換わったファイル

延期の間に、同じ名前が別のものに変わった場合です。`remove_file` だけを使い、`remove_entry` は使いません。

| 変わったもの | 結果 [実測] |
| --- | --- |
| ファイル（正しい通知の形でも） | 消す。読まない |
| ファイルへのリンク | リンクだけを消す。リンク先は残る |
| ディレクトリ、ディレクトリへのリンク、ジャンクション | 5 で失敗し、残る。セッションの終わりに、たどらずに消す |

元のファイルと同じかどうか（ファイル ID）は確かめません。`status/` は本人だけが書ける場所で、どちらにしてもセッションの終わりに全部消えるため、確かめても守れるものが増えないからです。読んでから消すまでの間に置き換わる可能性は、今もあります。

### 6.5 Stop、Restart、拡張機能

- **Stop**: 消せない Stop も、その後ろの Stop も、読んだ見回りで `StopNoticed` として先に届く。`go` の扱いは変わらない
- **Restart**: 世代とアダプタの番号に触れない
- **2 回の `read`**: 1 回目で延期したものは、2 回目でもう 1 度試すだけ。番号は進んでいるので、2 度は読まない
- **拡張機能**: 変更しない。残りが最大の 16 件でも、48 件まで書ける
- **`classify_stop`**（`tools/debugger-check`）: 「`disconnecting` が消えた時刻には、所有者は Stop を知っている」は今後も正しい。ただし、延期すると消える時刻が遅れるので、その間の `go` を「go が先」と判定する。違反の誤検出は増えないが、見逃す幅が広がる

### 6.6 変更するファイル

試作の製品部分は、3 ファイルの約 70 行です（付録）。

| ファイル | 変更 |
| --- | --- |
| `src/debugger/bridge.rs` | `NoticeReader` と、単体テスト |
| `src/debugger/store.rs` | 延期してよいエラーかを答える関数 1 つ。既存の `passes` を使う |
| `src/debugger/owner.rs` | `read` に時刻を渡す（2 か所） |
| `src/debugger/requests_tests.rs` | 同上（1 か所） |
| `src/debugger/owner_windows_tests.rs` | 所有者全体のテスト |
| 文書 | `INVARIANTS.md` 12（通知の読み取り）、`DBG1_SPEC.md` 5 章、`DBG1_WINDOWS_SPEC.md` 17.8、この文書、[索引](../README.md) |

`read` に時刻を渡す形は、既存の `Requests::read` と同じです。`session.rs`、`reclaim.rs`、拡張機能、`PROTOCOL` は変えません。

## 7. 回帰テストと変異テスト

### 7.1 テスト

試作で書き、全て成功しました。**固定の休止に頼るものはありません。** 期限は時刻を渡して確かめます。

| テスト | 対象 | 確かめること |
| --- | --- | --- |
| `a_notice_that_cannot_be_removed_for_a_moment_is_told_once_in_its_place` | `NoticeReader` | 複数を消せなくても、順番どおり 1 回ずつ返す。続けて 2 回呼んでも増えない。放せば消える |
| `the_removal_of_a_notice_is_tried_for_a_limited_time` | 同上 | 途中で何度失敗しても期限は延びない。長く止まった後も 1 回は試す |
| `only_a_few_notices_may_stay_unremoved` | 同上 | 17 件目は失敗。期限切れも数える。番号は進まず、空けば続きを読む |
| `a_notice_that_access_is_denied_to_is_told_and_left` | 同上 | アクセス権による 5 |
| `what_is_no_notice_has_to_be_removed_at_once` | 同上 | 通知でない内容とディレクトリは、今までどおりすぐに失敗 |
| `what_replaced_a_notice_is_neither_told_nor_followed` | 同上 | 別の通知、ディレクトリ、ジャンクションへの置き換わり |
| `a_notice_that_cannot_be_removed_is_a_failure_on_unix` | 同上（macOS） | 開いているファイルは消せる。消せなければ、今までどおりすぐに失敗 |
| `a_notice_that_cannot_be_removed_for_a_moment_ends_nothing` | 所有者の全体 | 消せない Stop で `Finished`、完全回収 |
| `a_notice_that_is_never_removed_is_a_warning_about_the_files` | 同上 | 最後まで消せなければ警告付き回収。後の開始が消す |
| `a_stop_and_a_restart_do_not_wait_for_a_removal` | 同上 | 消せない Restart で次の世代が始まる。前の通知を消せなくても、Stop の後は `go` の `proceed` が `false` |

所有者の全体のテストは、W-1 と同じ方法で競合をなくします。2 番以降を先に公開して削除できなくし、**最後に 1 番を公開する**と、所有者は必ず消せない状態で読みます。

所有者の全体のテストでは、期限の 2 秒に間に合うことを求めません。負荷で結果が変わるためです。

`icacls` を使うテストは、**途中で失敗しても権限を戻す**形で実装します（`Drop` で戻す）。試作ではテストの最後で戻していたため、失敗した時に、消せない一時ファイルが残りました [実測]。

### 7.2 変異 [実測]

実行時に切り替わる変異を試作に入れました。**17 種類の全てを検出しました。**

| 変異 | 検出したテストの数 |
| --- | ---: |
| 現在の動作に戻す | 8 |
| 番号を進めない（2 度読む） | 6 |
| 消せない通知を捨てる | 7 |
| 消せるまで通知を返さない（Stop が遅れる） | 7 |
| 消せない通知で読むのをやめる | 5 |
| 再試行しない | 4 |
| 失敗のたびに期限を延ばす、期限をなくす | 各 1 |
| 期限切れの後の最後の 1 回を試さない | 1 |
| 期限切れを失敗にする（A-2） | 2 |
| 期限切れを件数から外す、件数の上限をなくす、上限で読み飛ばす | 各 1 |
| 通知でないものも延期する | 1 |
| 32 だけ、または 5 だけを延期する | 1、7 |
| 再試行で、ディレクトリも中ごと消す | 1 |

「どのエラーでも延期する」変異は、Windows のテストでは検出できません。32 と 5 以外の失敗を作れないためです。macOS の `…_is_a_failure_on_unix` が検出する想定ですが、実行していません。

### 7.3 試作での確認

| 確認 | 結果 |
| --- | --- |
| 上の Windows のテスト 9 件と W-1。負荷 128、24 プロセス並列、48 回ずつ | 0/480 で失敗なし [実測] |
| debugger の全テスト | 323 件成功 [実測] |
| `SessionObserver` と並行で、通知 3000 件 | 失敗した見回りは 0 [実測] |
| 書式、clippy（Windows） | 成功。警告は 12 件で、debugger にはない [実測] |
| clippy（`aarch64-apple-darwin`、型検査だけ） | 成功。debugger に警告はない [実測] |

## 8. 実装後に必要な検証

| OS | 内容 |
| --- | --- |
| Windows | AGENTS.md の 5 つの検証。7.2 の変異を、実装した形でもう 1 度。7.3 の負荷での反復。実際の GDB の Stop と Restart のテスト（`ignored` の `gdb_`）。CI |
| macOS | CI の全テスト（`NoticeReader` と Unix 用のテストを含む）。変わる経路がないので、実機の再検証は必須ではない |

CI の Windows は管理者の権限で動きます。`icacls` で削除を禁じるテストが、そこでも 5 になることを確かめます。

## 9. 実装前に判断が必要な事項

2026-12-21 に、3 点とも推奨案で承認されました（11.1）。

1. **期限までに消せない場合の扱い。** 推奨は案 A（失敗にせず、終わりの削除に任せる）。前の調査の 5.5 は「消せないものを成功として扱わない」ことを求めていました。案 A では、成功ではなく警告付き回収として扱います
2. **値。** 期限 2 秒、件数 16 件でよいか
3. **受付の時の同じ問題を、一緒に直すか。** 所有者は、受付を見つけると `requests/<id>.json` を消す（`owner.rs:1493`）。これを消せない場合も、セッションが `Failed` になる [実測]。通知ではないので、P-1 には含めていません。読むのは拡張機能だけで、削除を許す開き方をするため、起きる見込みは低いです。**推奨は、別の小さな修正にすること**

## 10. 残るリスクと未確認事項

- **17 件を超えて消せない場合は、今と同じ失敗です。** 同じ `read` の通知も失われ、終わるまで約 20 秒かかります。通知でないものを消せない場合も同じです
- アクセス権のような恒久的な原因では、今はすぐに失敗しますが、最後の警告まで分からなくなります
- 2 秒を超えて消せなかったファイルは、後で消せるようになっても、セッションの終わりまで残ります。その分だけ 16 件の枠が減ります
- 拡張機能の新しい版が送る知らない種類の通知は「通知でない内容」なので、一時的に消せないだけでも失敗します。今と同じです
- 実際のウイルス対策ソフトなどによる妨害は、再現していません
- NTFS 以外（ReFS、ネットワーク上のフォルダーなど）は測っていません
- macOS では実行していません

範囲外で見つけたもの（直していない）:

| | 内容 |
| --- | --- |
| 受付の要求ファイル | 9 章の 3。終わりの削除でも、このファイルだけは再試行せずに警告になる（`reclaim.rs:1390`） |
| 記録の読み取り | アダプタの登録、起動の記録、`claim.json` は、一時的に読めないだけでも `Failed` になる [コード]。通知と要求だけが待つ。`SessionObserver` の開き方では起きない |
| `SessionObserver` | 削除を許す開き方に変えれば、観測の影響をなくせる。P-1 を直せば必須ではない |

## 11. 承認と実装（2026-12-21）

### 11.1 承認された内容

9 章の 3 点とも推奨案で承認されました。

- 案 A を採用する。Windows の 32 と 5 だけを対象にし、正しく読めた通知だけを延期する
- 削除の再試行の期限は、最初の失敗から 2 秒。延長しない
- 削除待ちの上限は 16 件。期限切れも含める。17 件目で上限を超えた場合は、今と同じ失敗にする
- 期限の後も消せない場合は、セッションを続け、終わりの既存の削除に任せる。最後まで消せなければ `ReclaimedWithWarning`
- 受付の時の `requests/<id>.json` の削除は別のタスクにする（14.2）
- 変えないもの: `session.rs` の状態遷移、回収の証明とその契約、通信プロトコル、VS Code 拡張機能、macOS の既存の動作、CI の設定
- 検証の道具の `classify_stop`（6.5）は、DBG3-C の Windows 実機の検証の前に行う別のタスクとして記録する（14.1）。今回は道具を変えない

### 11.2 実装したもの

製品の部分は、付録の試作と同じ動作です（コメントと書き方だけが違う）。

| ファイル | 変更 |
| --- | --- |
| `src/debugger/bridge.rs` | `MAX_UNREMOVED`（16）、`UNREMOVED_LIMIT`（2 s）、`Unremoved`。`NoticeReader::read` が時刻を受け取り、最初に延期した削除を試し、消せない正しい通知を延期する。製品の部分は 66 行の追加と 3 行の削除（コメントを含む）。単体テスト 7 件 |
| `src/debugger/store.rs` | `PrivateDir::may_be_removed_later`。Windows は既存の `passes(Step::Leave, …)`（5 と 32）、ほかの OS は常に `false`。14 行。直接のテスト 2 件 |
| `src/debugger/owner.rs` | `read` に `Instant::now()` を渡す（2 か所） |
| `src/debugger/requests_tests.rs` | テストの時計を渡す（1 か所） |
| `src/debugger/owner_windows_tests.rs` | 所有者の全体のテスト 3 件と、公開の順番の補助（付録） |
| 文書 | [INVARIANTS](../INVARIANTS.md) 12（通知の読み取り）、[DBG1_SPEC](DBG1_SPEC.md) 5 章、[DBG1_WINDOWS_SPEC](DBG1_WINDOWS_SPEC.md) 6.4・17.8、この文書、[索引](../README.md)、[前回の調査](WINDOWS_TEST_STABILITY_INVESTIGATION.md) 15 章の参照 |

試作のテストからの変更です。

- アクセス権のテストは、`icacls` と利用者名（`USERNAME`）の代わりに、既存のテスト用の補助（`safe_file::windows_acl_test_support::set_dacl`）で、現在の利用者の SID に削除の拒否を設定する。権限は `Drop` で戻すので、途中で失敗しても戻る
- Unix のテストも、ディレクトリの権限を `Drop` で戻す
- 置き換わりのテストに、ファイルへのリンクを加えた（リンクだけが消え、リンク先は残る）
- 期限のテストで、渡す時刻を逆に戻さない形にした
- 所有者のテストの 1 件目は、延期した削除がセッションの途中で行われるのを待って確かめる。3 件目は、最後に全部消えたことも確かめる
- 承認の 4 章に従い、エラーの判定（`may_be_removed_later`）を `io::Error::from_raw_os_error` などで直接確かめるテストを加えた（Windows と Unix で 1 件ずつ）

テストは全部で 12 件です（Windows で動くもの 10 件、Unix だけのもの 2 件）。**固定の休止に頼るものはありません。** 単体テストは時刻を渡し、所有者のテストは結果が出るまで見回ります（上限 30 秒）。

### 11.3 注意点ごとの確認

| 承認の注意点 | 実装 | 確かめるもの |
| --- | --- | --- |
| 正しい通知の順序と、一度だけ処理する | 番号は読んだ時に進む。延期するのは削除だけ | `a_notice_that_cannot_be_removed_for_a_moment_is_told_once_in_its_place`。変異の「番号を進めない」「通知を捨てる」 |
| Stop・Restart・終了処理を妨げない | 延期は何も待たない。`read` に加わるのは削除の試行だけ | `a_stop_and_a_restart_do_not_wait_for_a_removal`、`a_notice_that_cannot_be_removed_for_a_moment_ends_nothing`、`a_notice_that_is_never_removed_is_a_warning_about_the_files`。変異の「消せるまで返さない」 |
| 同じ見回りで `read` が 2 回呼ばれる | 2 回目は延期したものの削除を試すだけ。番号は進んでいるので 2 度読まない | 単体テストで続けて 2 回呼ぶ。所有者の全体で 2 回目の `read` を必ず通る形は作っていない |
| Stop の後に `go` を許可しない | `StopNoticed` は、読んだ見回りで先に届く（変えていない） | `a_stop_and_a_restart_do_not_wait_for_a_removal`（前の通知を消せなくても、Stop の後の `go` は `proceed: false`） |
| 不正な通知・リンク・ディレクトリ・reparse point の保護 | 延期は正しい通知（`notice.is_some()`）だけ。読み飛ばしの経路は変えていない | `what_is_no_notice_has_to_be_removed_at_once`、既存の `what_is_no_file_is_passed_over_without_following_it`。変異の「通知でないものも延期」 |
| 置き換わったものをたどらない | 再試行は `remove_file` だけ | `what_replaced_a_notice_is_neither_told_nor_followed`。変異の「再試行でディレクトリも中ごと消す」 |
| 回収を確認できなければ成功としない | 回収の証明、`reclaim.rs`、`session.rs` に触れていない。残ったファイルは警告付き回収 | `a_notice_that_is_never_removed_is_a_warning_about_the_files` |
| 権限を戻す | `Drop` で戻す | 12.4 の変異の実行で、アクセス権のテストは 7 回失敗した。その後、拒否の項目を持つファイルは 0 件で、一時ディレクトリは全部消せた |

## 12. 検証（2026-12-21）

### 12.1 開始時の確認

- HEAD と origin は `e3506d6` で一致。作業ツリーの変更は、設計の時の文書 3 件（この文書、索引、前回の調査）だけ
- CI は、2 章の Run 50637930031 から新しい push がないので変わらない

### 12.2 AGENTS.md の検証

| 検証 | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功 |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告は既存の 12 件で、`src/debugger` にはない |
| `cargo test --locked --all-features --no-fail-fast` | 成功。15 個のテストの実行ファイルで 2915 件成功、0 件失敗、54 件無視（単体テストは 2820 件成功）。既知の不安定なテストも、今回は失敗しなかった |
| `git diff --check` | 成功 |

テストは、利用者の TEMP を汚さないように、短い専用の一時ディレクトリ（`%TEMP%\p1t`）で動かし、最後に消しました。

### 12.3 回帰テスト

| 実行 | 結果 |
| --- | --- |
| 新しいテスト 10 件と、関連する既存のテスト（`bridge.rs` の全部、W-1、`only_errors_that_pass_are_tried_again_within_one_limit`） | 20 件成功 |
| debugger の全テスト（`debugger::`） | 324 件成功、0 件失敗、36 件無視 |

### 12.4 変異テスト

実装をコピーし、実行時に切り替わる変異を入れて試しました。対象は `debugger::bridge`、`debugger::requests`、判定の直接のテスト、所有者の `a_notice_that…`・`a_stop_and_a_restart…`・`many_restarts_at_once…` の 35 件です。**変異なしでは 35 件とも成功しました。** 7.2 の 17 種類と、判定の 4 種類です。

| 変異 | 失敗したテスト |
| --- | ---: |
| 現在の動作に戻す | 8 |
| 番号を進めない（2 度読む） | 6 |
| 消せない通知を捨てる | 7 |
| 消せるまで通知を返さない（Stop が遅れる） | 7 |
| 消せない通知で読むのをやめる | 5 |
| 再試行しない | 5 |
| 失敗のたびに期限を延ばす | 1 |
| 期限をなくす | 1 |
| 期限切れの後の最後の 1 回を試さない | 1 |
| 期限切れを失敗にする（A-2） | 2 |
| 期限切れを件数から外す | 1 |
| 件数の上限をなくす | 1 |
| 上限で読み飛ばす | 1 |
| 通知でないものも延期する | 1 |
| 32 だけを延期する | 1 |
| 5 だけを延期する | 7 |
| 再試行で、ディレクトリも中ごと消す | 1 |
| 判定: どのエラーも延期してよいと答える | 1 |
| 判定: 中身の消去の組（145 を含む）を使う | 1 |
| 判定: 番号のない「アクセス拒否」も延期してよいと答える | 1 |
| 呼び出し側: 判定を無視して、どのエラーでも延期する | **0** |

- 「再試行しない」は試作の 4 件から 5 件に増えた（所有者のテストの 1 件目が、途中の削除を待つようにしたため）
- 判定の中の変異は、Windows の直接のテストが全て見つける（承認の 4 章の要求）
- **呼び出し側で判定を無視する変異は、Windows では見つけられません。** 正しい通知の削除を、32 と 5 以外のエラーで失敗させる方法が、Windows のテストにないためです（読み取り専用の属性、メモリへの割り当て、ハードリンクなどでは消せる。3.4）。見つけるのは Unix の `a_notice_that_cannot_be_removed_is_a_failure_on_unix` で、macOS の CI で動きます（ここでは NOT RUN）。判定の関数を呼ぶだけの形なので、これ以上の切り出しはしていません

### 12.5 高負荷での反復

7.3 と同じ方法です。CPU を使い続けるプロセス 128 個の負荷の下で、Windows で動く新しいテスト 10 件と W-1（`a_notice_that_cannot_be_read_for_a_moment_is_not_lost`）を、24 プロセス並列で 48 回ずつ動かしました。実行は、終了時に全てを終わらせる Job の中で行いました。

**528 回のうち失敗は 0 回でした（62 秒）。**

### 12.6 実際の GDB

MSYS2 の GDB 17.2 と、この実装でビルドした `atc.exe` で、`gdb_` で始まる無視されたテストを全部動かしました（`ATC_TEST_GDB_ROUNDS=3`）。**21 件成功、0 件失敗（196 秒）。** Stop・Restart に関わる `gdb_a_run_stops_steps_shows_values_and_ends`、`gdb_a_restart_runs_the_same_input_and_program_and_keeps_the_output_apart`、`gdb_a_terminate_soon_after_the_run_started_is_answered`、`gdb_atc_ends_a_session_whose_program_runs` を含みます。

### 12.7 macOS の型検査

`aarch64-apple-darwin` に向けた `cargo clippy --locked --all-features --all-targets`（C コンパイラは空の代役）は成功しました。警告は 13 件で、既存の 12 件と、この OS だけの既知の `permissions`（`settings_store.rs`）です。`src/debugger` にはありません。Unix だけのテスト 2 件は型を確かめただけで、実行していません。

### 12.8 後片付け

- 検証の後に、テストが起動したプロセス（テストの実行ファイル、GDB、`PING.EXE`、負荷のプロセス）は残っていない。動いていた `atc.exe` 2 つは、利用者が 2026-12-20 20:58 に起動したもので、触れていない
- 専用の一時ディレクトリには、拒否の項目を持つファイルが 0 件だった（変異の実行の後と、負荷での反復の後）。全体を消した
- 利用者の TEMP に、テストの一時ディレクトリは残っていない
- 変異のコピーのビルドの出力と、macOS の型検査の出力は消した

## 13. 残る制限と NOT RUN

10 章のリスクは、実装の後も変わりません。

- 17 件を超えて消せない場合と、通知でないものを消せない場合は、今と同じ失敗。同じ `read` で読んだ通知も失われ、終わるまで約 20 秒かかる
- アクセス権のような恒久的な原因は、最後の警告まで分からない
- 2 秒を超えて残ったファイルは、後で消せるようになっても、セッションの終わりまで残り、16 件の枠を使う
- 拡張機能の新しい版の知らない種類の通知は、一時的に消せないだけでも失敗
- 呼び出し側で判定を無視する変異は、Windows のテストでは見つからない（12.4）

NOT RUN:

- macOS での実行（`NoticeReader` を含む debugger のテスト、Unix だけのテスト 2 件）。CI で確かめる
- CI（push していない）。特に、管理者の権限で動く Windows の CI で、アクセス権のテストが 5 になること
- 実装したコードでの、`SessionObserver` と並行した 3000 件の再測定（7.3 は試作の値。製品の動作は試作と同じ）
- 実際の VS Code、実際のウイルス対策ソフトなどによる妨害、NTFS 以外のファイルシステム

## 14. 後続のタスク

### 14.1 検証の道具の `classify_stop`（DBG3-C の Windows 実機の検証の前）

**今回は道具を変えていません。** [common.py](../../../tools/debugger-check/common.py) の `classify_stop` は、「所有者は通知を読むのと同時に消すので、`disconnecting` が消えた時刻には、所有者は Stop を知っている」を前提に、消えた後に現れた `go`（`proceed: true`）を違反、消える前に現れたものを「go が先」（普通の Stop）と判定します。P-1 の後の Windows では、この前提の片側が崩れます。

- **通知が消えた時刻と、所有者が通知を認識した時刻が離れ得る。** 所有者は読んだ見回りで Stop を知るが、通知を消せなければ、ファイルは最大で 2 秒と 1 回の見回りの後まで、ずっと消せなければセッションの終わりまで残る。`SessionObserver` 自身が、削除を許さない開き方（Python の `open`）で通知を読むので、その原因になる（3.5）
- **Stop を認識した後の誤った `go` を、「go が先」と判定し得る。** 所有者が Stop を知った後、通知が消える前に `go` が現れると、違反ではなく普通の Stop に分類される。違反の誤検出は増えないが、見逃す幅が広がる
- **順番を証明できない場合は判定不能にする方式を検討する。** 例えば、「go が先」と言えるのは `go` が `disconnecting` の**現れる前**に現れた場合だけとし、現れてから消えるまでの間の `go` は判定不能にする（所有者は、まだ書かれていない Stop を知り得ないので、前者は証明になる）。違反の判定（消えた後の `go`）は今のままでよい
- **`SessionObserver` を、削除を許す開き方に変えることを検討する。** Windows では `CreateFileW` に `FILE_SHARE_DELETE` を付けて開く（ctypes など）。観測が削除を遅らせなくなるが、ほかのプログラムによる遅れは残るので、上の判定の変更と合わせて行う

`classify_stop` は、`common.py` の `observation` を通じて `check.py` と `vscode.py`（Stop の直後の `go` の確認）が使います。

> **追記（2026-12-21）**: この 2 点は [DBG3_C_WINDOWS_TOOLS.md](DBG3_C_WINDOWS_TOOLS.md) で対応しました（同日の独立レビュー R1 で承認。[記録](DBG3_C_WINDOWS_TOOLS_REVIEW_R1.md)）。`SessionObserver` は Windows で `FILE_SHARE_DELETE` を付けて読み、`classify_stop` の go first は `go` が `disconnecting` の出現より前の場合だけ、出現から消滅の間は判定不能にしました。上の記述は、対応の前の時点のものです。

### 14.2 受付の時の `requests/<id>.json` の削除

9 章の 3 と 10 章のとおり、別の小さな修正にします。所有者が受付で `requests/<id>.json` を消せない場合（`owner.rs` の受付の処理）も、セッションが `Failed` になります [実測]。終わりの削除では、このファイルだけは再試行せずに警告になります（`reclaim.rs`）。

### 14.3 CI での確認

push の後に、macOS の CI で Unix だけのテスト 2 件（呼び出し側の変異を見つけるもの）が動くこと、Windows の CI でアクセス権のテストが成功することを確かめます。

## 付録: 試作した製品コード

計測と変異のコードを除いた形です。実装した製品のコードは、これと同じ動作です（11.2）。

### `bridge.rs`

```rust
/// How many notices that were read may stay because they cannot be removed. The extension counts
/// them among those that wait, so most of [`MAX_PENDING_STATUS`] has to be left to it.
const MAX_UNREMOVED: usize = MAX_PENDING_STATUS as usize / 4;

/// How long the removal of a notice is tried again after it failed first. As long as the removal of
/// a session waits for other processes on Windows (`store::REMOVAL_LIMIT`), and the end of the
/// session tries it once more as long as that.
const UNREMOVED_LIMIT: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub(super) struct NoticeReader {
    next: u32,
    /// At most [`MAX_UNREMOVED`].
    unremoved: Vec<Unremoved>,
}

/// A notice that was read, but is still there because it could not be removed.
#[derive(Debug)]
struct Unremoved {
    number: u32,
    /// Until when its removal is tried again: fixed when it failed first, and never moved. `None`
    /// after the last try.
    until: Option<Instant>,
}

// read(&mut self, directory: &SessionDir, now: Instant) の最初
self.unremoved.retain_mut(|left| {
    let Some(until) = left.until else {
        return true;
    };
    let name = format!("{}.json", left.number);
    if directory.status.remove_file(&name).is_ok() {
        return false;
    }
    left.until = Some(until).filter(|until| now < *until);
    true
});

// directory.status.remove_file(&name)?; の代わり。この後の番号と戻り値の扱いは同じ
match directory.status.remove_file(&name) {
    Err(error)
        if notice.is_some()
            && self.unremoved.len() < MAX_UNREMOVED
            && PrivateDir::may_be_removed_later(&error) =>
    {
        self.unremoved.push(Unremoved {
            number: self.next,
            until: Some(now + UNREMOVED_LIMIT),
        });
    }
    removed => removed?,
}
```

### `store.rs`

```rust
/// Whether [`Self::remove_file`] can have failed with `error` only for what another process does
/// with the file at the moment. Access denied can also be for good, which the number does not
/// tell. On Unix, what others have open does not keep a file from being removed.
pub(super) fn may_be_removed_later(error: &io::Error) -> bool {
    #[cfg(windows)]
    return passes(Step::Leave, Some(error));
    #[cfg(not(windows))]
    {
        let _ = error;
        false
    }
}
```

### 所有者の全体のテストの、公開の順番

```rust
/// Publishes these notices so that the owner reads them in one look, the first one only after
/// the others are there: nobody touches a notice while the one before it is missing. Those in
/// `kept` cannot be removed while the result lives.
fn notices_at_once(&mut self, notices: &[(u32, EditorEvent)], kept: &[u32]) -> Vec<File> {
    let first = self.notices + 1;
    self.notices += notices.len() as u32;
    let mut held = Vec::new();
    for (number, (start, event)) in (first..).zip(notices).skip(1) {
        self.numbered_notice(number, *start, event.clone());
        if kept.contains(&number) {
            // 読みと書きだけを許して開く（削除は 32 になる）
            held.push(unremovable(&self.files().status.file(&format!("{number}.json"))));
        }
    }
    self.numbered_notice(first, notices[0].0, notices[0].1.clone());
    held
}
```
