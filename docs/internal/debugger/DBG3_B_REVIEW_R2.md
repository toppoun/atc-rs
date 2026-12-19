# DBG3-B: 独立レビュー R2（限定の再レビュー）

開発者向け。2026-12-19 に行った、DBG3-B の独立レビュー R1（[DBG3_B_REVIEW_R1.md](DBG3_B_REVIEW_R1.md)）の指摘への対応（[DBG3_DESIGN.md](DBG3_DESIGN.md) 14 章）と、利用者の指示による追加の修正（同 15 章）の限定の再レビューの記録です。基準は `feat/interactive-debugger` の `7442e75aee0b4ab5d1b64670e14f961929e5e73d` で、DBG3-A・DBG3-B・R1 の記録・その後の修正は、すべて未コミットの状態で受け取りました。範囲は、今回の修正とその影響の範囲に限ります。R1 の判定と検証の結果は書き換えていません。macOS 実機（Darwin 25.6.0）だけで行いました。

## 1. 結論

| 項目 | 判定 |
| --- | --- |
| 総合評価 | **必須の修正はない。** R1 の必須の修正 X-1・X-2 は正しく直っており、Y-3 と Ctrl+C の修正も指示の条件を満たす。R1 の結果（X-1・X-2 のほかは 11.2 の条件を満たす）と合わせて、**DBG3-B を承認する** |
| X-1（`install.py` の途中の失敗からの復旧） | 合格（3 章） |
| X-2（S-G・S-H の場所の保持） | 合格（4 章） |
| Y-3（`atc-dev` がないときの `--uninstall`） | 合格（5 章） |
| `vscode.py` の Ctrl+C | 合格（6 章） |
| Y-4・Y-5（文書） | 実装と一致する。観測できなかったことだけを根拠に、起きなかったとはしていない（7 章） |
| 変更の範囲 | R1 の後に変わったのは `install.py`・`install_check.py`・`keep_check.py`（新規）・`vscode.py`・道具の README・文書だけ。11.2 の契約は弱まっていない（8 章） |
| 新しい指摘 | 必須なし。任意の改善 Z-1〜Z-4（9 章） |
| 承認の範囲 | DBG3-B の承認であり、**DBG3 全体の完了と、個人利用の開始の承認ではない**。F-1（個人利用の開始の前の必須の対応）、DBG3-C（実機の検証）、Windows の確認が残る（11 章） |
| コミット | DBG3-A・DBG3-B・R1・R2 の記録とその後の修正を 1 つのコミットにして push した（13 章） |

指摘の番号は、R1 の X-（必須）・Y-（推奨と任意）と区別するため、このレビューの任意の改善を Z- としました。

## 2. 範囲と方法

- **読んだもの**: `install.py`・`install_check.py`・`keep_check.py` の全体。`vscode.py` の S-G・S-H（`stop_while_macos_asks` と呼び出し側）・`expect_ended_in_the_editor`・`ended`・`main`。`common.py` の `Place`（`keep`・`close`）・`classify_stop`・`order`。`check.py` の `main`（同じ Ctrl+C の問題がないことの確認）。照合のために、[bridge.rs](../../../src/debugger/bridge.rs) の通知の削除と `Go`、`src/debugger` のファイルの削除の箇所、[lldb_launch.py](../../../src/debugger/adapter/lldb_launch.py) の削除。文書は DBG3_DESIGN.md 11〜15 章、R1 の記録、ロードマップ、道具の README、拡張機能の README、索引。
- **R1 の時点のファイルとの照合**: 実装担当の作業用の一時ディレクトリに、修正の直前の控えが残っていました（X-1・X-2 の前の `install.py`・`install_check.py`・`vscode.py`、Y-3・Ctrl+C の前の `install.py`・`install_check.py`・`vscode.py`・`keep_check.py`）。実装担当が作ったものなので、そのままは信用せず、次のことを確かめてから照合に使いました。
  - R1 のレビュー担当の一時ディレクトリに残っていた検証用のスクリプトの、修正案を当てる前の `install.py` の失敗の処理の原文と、変異 M1〜M4 の対象の原文が、X-1 の前の控えにそれぞれちょうど 1 回現れる。
  - 作業の記録で、R1 の後に実装担当が変えたファイルは `install.py`・`install_check.py`・`keep_check.py`・`vscode.py`・道具の README・`DBG3_DESIGN.md`・索引・ロードマップだけ。`DBG3_B_REVIEW_R1.md` と `DBG2_DESIGN.md` の最後の変更は R1 の作業（2026-12-19 09:21）。
  - `editor.rs`・`check.py`・`common.py`・`driver/extension.js`・`vsix.py`・拡張機能の README・`ARCHITECTURE.md`・`DBG1_SPEC.md` の更新の時刻は、どれも R1 より前。
  - 控えとの差分は、14・15 章が述べる変更だけだった（`install.py` は `put_back`、失敗の処理、`--status` の 2 行、`refusal_without_atc`、`uninstall` の拒否と表示、説明の文。`vscode.py` は `keep` を外す場所の移動とコメント、`main` の 1 行とコメント）。
- 実装担当の報告と設計書の記述は、コードと実行の結果で確かめ直しました。テストの期待値は変えていません。
- 製品・道具・テストのコードは変えていません。変異テストと追加の場面の確認は、`install_check.py` の方式（`git ls-files -co` の写し）で作った使い捨てのコピーの中だけで行いました。

## 3. X-1: 終わっていない導入の後の、置き換えの失敗

### 3.1 実装

- `put_atc` の最後の操作は `os.replace` で、それより前の失敗は何も置き換えません。失敗したら `put_back` が `atc-dev.new` を消し、実行の初めに読んだ `installing.json` を書き戻します（なければ消す）。書き戻しは `Home.write`（一時ファイル・`fsync`・置き換え）で、スクリプトが書いた印なら同じバイト列になります。
- 書き戻し（または削除）が失敗したら、この実行の印が残ります。この印の `atcSha256` は、置こうとしたビルドと、初めに記録で認めた `atc-dev`（`earlier`）の 2 つだけです [コード: `install` の印の書き込み]。どちらの道でも、残る `atc-dev` は、残る記録のどれかが名指します。
- 認めるハッシュは、今までどおり `installed.json` と `installing.json` にあるものだけです（`known_atc`・`installed_atc` は R1 から変わっていない）。書き戻すのは読んだ印そのもので、この実行の印に入るのは、照合したビルドと、すでに認めた `atc-dev` だけです。記録にないファイルを認める道は増えていません。
- 表示: 戻せたときだけ「marked the install as not ended」の行を外し、戻せなかったときはその行を「left the mark of this run …」に置き換えます。戻す途中の Ctrl+C では、印の行が残り、`main` がそれを表示します。

### 3.2 場合ごとの確認

| 場合 | 結果 | 根拠 |
| --- | --- | --- |
| 完全な導入からの置き換えの失敗 | 印は残らず、何も変わらない | `failures_leave_the_install_as_it_was`（`unchanged_by`） |
| 不完全な導入からの置き換えの失敗（D1 → D2 の拡張機能だけの失敗の後） | 印は失敗の前と同じバイト列。ほかのファイルと拡張機能は変わらない。変えたものの表示はない | `an_update_after_one_that_did_not_end` の 4 |
| 初回の導入の失敗 | 置き換えの失敗では印が残らない。ビルドの失敗・`code` が動かない場合は、ディレクトリとロックだけが残る（作ったことを表示） | 同 1、`failures_leave_the_install_as_it_was`、`a_removal_without_atc_dev` の 6 |
| `installing.json` の書き戻しそのものの失敗 | この実行の印が残り、今の `atc-dev` を名指す。そう表示する。`atc-dev`（同じ inode）と `installed.json` は変わらない | 同 7（置こうとしたビルドと今の `atc-dev` が同じ場合）。違う場合は追加の場面 S5 |
| 書き戻しの途中の中断（Ctrl+C） | 書き戻しの前なら、この実行の印が残る。書き戻しの後なら元の印。どちらも今の `atc-dev` を名指し、`--status` は誤った理由を出さず、再実行で完了する | 追加の場面 S3・S3b |
| 一時ファイルが残った場合の再実行 | `installing.json.tmp`（書き戻しの失敗の後）・`atc-dev.new`・`installed.json.tmp` は、次の書き込み（`create_file`）か `--uninstall` が消す | 同 7 の最後のファイルの一覧、追加の場面 S4 |
| ハッシュの違うビルドの間の更新 | D1 → D2（拡張機能の失敗）→ 置き換えの失敗 → 再実行で D2 → チェックアウトのビルド。3 つのビルドでも同じ | 同 3〜7、S5 |
| 再実行による復旧 | どの場合も再実行で完了し、ディレクトリは `atc-dev`・`install.lock`・`installed.json` だけになる | 同 6・7、S3〜S5 |
| `installed.json` と `installing.json` の整合 | 印がある間、`--status` は NOT COMPLETE。印は完全な導入の後にだけ消える | 同、`failures_leave_the_install_as_it_was` |

### 3.3 `--status`

- 存在する `atc-dev` を missing としない: `installed_atc` が拒否したとき（記録にない・リンク・通常のファイルでない）は、「atc-dev is missing」を加えません。`atc-dev` がない場合だけ加えます（`links_and_files_of_others_are_left_alone`）。
- 記録にない `atc-dev` だけがある場合: 拒否の理由と NOT COMPLETE で 1 を返し、「nothing installed」と 0 にはなりません（同）。
- 不完全な導入を complete としない: 印がある、`atc-dev` がない・記録と違う、拡張機能の版が記録と違う、`code` が使えない、のどれでも NOT COMPLETE です。

## 4. X-2: S-G・S-H の場所の保持

- `stop_while_macos_asks` は `place.keep = True` にした後、外しません。S-H は、それが戻った後（すべての確認が通った後）に外します。S-G は、次の開始の終了コードと表示、その後の `ended(place, editor)` が通った後に外します [コード]。
- それまでの例外（`CheckError`。`until` の期限切れも `CheckError`）、回収未確認、Ctrl+C、`main` が捕まえない例外では、`keep` が真のまま `main` の `finally` が `Place.close` を呼び、場所を消さずに「kept until the system restarts」と表示します。何も失敗しなければ、場所は消えます。
- `keep_check.py` は、`vscode.py` の `main`、実際の `Place`（`close` を含む）、本物の `expect_ended_in_the_editor` を通します。代わりにするのは、Developer mode、ダイアログの待ちと人の答え、ウィンドウ、`atc debugger start`、観測、`ended` だけで、`keep` を扱う分岐を迂回していません。
- 変異（10.2）: X-2 を戻す、S-G で次の開始の前に外す、S-G で次の `ended` の前に外す、`keep` を真にしない、のどれも検出しました。

## 5. Y-3: `atc-dev` がないときの `--uninstall`

| 条件 | 結果 | 根拠 |
| --- | --- | --- |
| `atc-dev` がなく、記録があり、記録のプロファイルに拡張機能があれば、変更の前に拒否する | 満たす。記録を読み、記録のプロファイルで一覧した直後、動いているプログラムとセッションの確認と、すべての変更の前に拒否する | [コード] `uninstall`、`a_removal_without_atc_dev` の 1・3、`links_and_files_of_others_are_left_alone` の最後 |
| 拒否のときにファイルと拡張機能を変えない | 満たす（ファイルの inode・大きさ・時刻・ハッシュと、拡張機能の一覧が同じ） | `unchanged_by` |
| 一覧に失敗した場合も拒否する | 満たす。`code` が見つからない・`--version` が動かない・一覧が失敗する、のどれも `Refused` で、変更の前に止まる。**確認の道具にはこの場合の確認がない**（Z-1）ので、追加の場面 S1・S2 で、変えていない `install.py` が何も変えずに拒否することを確かめた | [コード] `Code`・`Code.installed`、S1・S2 |
| 復旧の案内が、元の導入先とプロファイルを保つ | 満たす。この `install.py` の絶対パス、`--directory`、記録のプロファイルの引数を表示する。`install.py` は引数を省いても記録のプロファイルを使い、違う引数を拒否する（`profile_of`）。追加の場面 S6 で、空白と日本語を含む導入先とプロファイルについて、表示された 2 つの行を `/bin/sh` にそのまま渡し、同じ場所とプロファイルに入れ直し、両方を消せることを確かめた | `a_removal_without_atc_dev` の 1、S6 |
| 再導入の後に、普通にアンインストールできる | 満たす | 同 2・3 |
| `atc-dev` も拡張機能もなく、記録だけが残る場合の後片付け | できる（承認済みの例外）。「no atc-dev and no extension of it are installed」と表示し、記録・ロック・ディレクトリを消す | 同 4・5 |
| 初回の導入の失敗の後の後片付け | できる（ディレクトリとロックだけ。このときは `code` も要らない） | 同 6、`failures_leave_the_install_as_it_was` の最後 |
| 状態ディレクトリの推測や、確認の回避を加えていない | 加えていない。`uninstall` は `expected_state` を使わず、引数も変わっていない | R1 の時点の控えとの差分 |

Windows の拒否の表示（`python`、PowerShell の引用）は、コードを読んだだけです（NOT RUN）。

## 6. `vscode.py` の Ctrl+C

- `main` は、各確認の `try` の前で `result = "interrupted"` とします。`KeyboardInterrupt` は `except` の組に入っていないので、`finally`（`place.close()` と、場所が残った場合の追記）を通って、そのまま `main` の外へ出ます [コード]。
- 最初の確認でも途中の確認でも、`UnboundLocalError` に置き換わりません。その確認の行、次の確認、まとめの行は出ず、Python は `KeyboardInterrupt` で終わります（正常の終了にはならない）。通常の失敗（捕まえる例外）は、今までどおり `FAILED` の行を出して次の確認へ進みます。
- 片づけと `keep` の契約は変わりません（`Place.close` は R1 から変わっていない）。
- `keep_check.py` は `KeyboardInterrupt` だけを Ctrl+C とし、`UnboundLocalError` などのほかの例外は場面の失敗にします。最初の確認での Ctrl+C（1 つだけの実行と、3 つの実行の最初）と、3 つの実行の 2 つ目での Ctrl+C を確かめます。
- `check.py` の `main` は、`finally` で `result` を使わないので、同じ問題はありません。

## 7. Y-4・Y-5

- **Y-4**: DBG3_DESIGN.md 12.2 の `--status` の説明（既存のロックのファイルを開き、待たずにロックを取れるかを試し、取れたらすぐに外す。その一瞬に始めた導入・削除は「another install.py works on」で拒否される）は、`Home.busy`・`lock`・`Home.lock` の動作と一致します。
- **Y-5**: 道具の README と DBG3_DESIGN.md 14.3 の観測の説明は、`classify_stop` と一致します。`proceed: true` の `go` と `disconnecting` の消滅の区間が重なれば判定不能、`disconnecting` を見なかった場合も判定不能、読めなかった通知が `go` の前に消えた場合も判定不能です。
- 一度も見なかった `go` を「なし」（Stop が先）と数える点は、観測できなかったことだけを根拠にしていません。根拠は次の 2 つで、文書もそう書いています。
  - `go` のファイルは、セッションのディレクトリと一緒にしか消えない。本番のコードで `bridge.rs` が消すのは通知だけ（要求などの記録を消すのはテストのコード）で、`src/debugger` のほかの削除も `go` を消さない。起動フックが消すのは自分の一時ファイルだけ [コード]。
  - Stop が先の回は、CLI に「started (process」がなく、プログラムの出力もないことを、`expect_ended_in_the_editor` で別に確かめる。

## 8. 変更の範囲

| 契約 | 結果 |
| --- | --- |
| 未知のファイル・リンク・ジャンクションの保護 | `Home`（`look`・`_check`・`verify`・`entry`・`open`・`create_file`・`replace`・`remove`）と `known_atc`・`installed_atc` は R1 から変わっていない。`links_and_files_of_others_are_left_alone` が成功 |
| 同時の実行の拒否 | `lock`・`Home.lock`・`Home.busy` は変わっていない。`one_run_at_a_time` が成功。Y-3 の拒否はロックを取った後で、拒否のときはロックのファイルを消さない |
| 実行中・回収未確認のセッションの保護 | `refuse_running`・`check_sessions` は変わっていない。Y-3 は拒否を加えただけで、拒否しない場合の順序は R1 と同じ。`sessions_stop_an_update_and_a_removal`・`changes_during_the_build_are_seen_before_anything_is_changed` が成功 |
| 安定版の atc・PATH・ユーザー設定の保護 | `the_users_environment_is_unchanged` が成功。レビューの前後で、利用者の `~/.local/share/atc-dev` はなく、`~/.vscode/extensions` に `toppoun.atc-debugger` はない |
| 製品のコードと拡張機能の本体 | `git diff 7442e75 -- src extensions` は `editor.rs` と拡張機能の README だけで、どちらも R1 の後に変わっていない（2 章）。拡張機能の `lib/`・`extension.js`・`package.json` は変わっていない |

既知の問題（F-1、F-2、Y-1、Y-2、Y-6〜Y-9、15.6 の `--report`、Run 50076488509 の Windows の 3 件）を、今回の修正が作ったり悪化させたりしていないことも確かめました。Y-3 の拒否は `refuse_running`（`ps`）より前なので、その道では `ps` を呼びません。`keep_check.py` は実際の `Place` を使うため、ほかの道具と同じく `ps` を使い、F-1 の状態では Y-1 のとおり止まり得ます（新しい問題ではない）。

## 9. 指摘

### 9.1 必須の修正

ありません。

### 9.2 任意の改善

| 番号 | 内容 | 扱い |
| --- | --- | --- |
| Z-1 | `install_check.py` に、`atc-dev` がないときの `--uninstall` で `code` が一覧できない・見つからない場合の確認がない。変異 MY3-e（一覧の失敗を「拡張機能なし」とみなす）は生き残った。実装は正しい（S1・S2） | 任意。`a_removal_without_atc_dev` に、S1・S2 と同じ確認（代わりの `code` で一覧を失敗させ、`unchanged_by` で確かめる）を加えるとよい |
| Z-2 | 書き戻しの失敗の確認（`an_update_after_one_that_did_not_end` の 7）は、置こうとするビルドと今の `atc-dev` が同じ場合だけで、残る印と元の印の名指すものが違う場合を通らない。この実行の印が今の `atc-dev` を名指すことは、3 の印の中身の確認で検出される（変異 MX1-d）。違う場合の動作は S5 で確かめた | 任意。S5 と同じ 3 つのビルドの確認を加えるとよい（ビルドが 1 回増える） |
| Z-3 | 書き戻しの失敗の表示「left the mark of this run (…) in place of the one that it found」は、初めに印がなかった場合（完全な導入からの更新、初回の導入）にも出るが、そのときは見つけた印がない | 任意（文言だけ。動作は正しい） |
| Z-4 | `--status` は、記録・印・`atc-dev` がないとき、ほかの実行がロックを持っていても「nothing installed」と 0 を返し、「an install.py works on it now」を出さない（DBG3-B からのもの。今回の修正で悪化していない） | 任意 |

**観察（新しい問題ではない）**: `install.py` は、名前が `atc-dev` のプログラムが Mac のどこかで動いていれば拒否します（12.7 の制限）。このレビューで、`install.py` を使う 2 つの確認を同時に動かしたところ、一方が動かした `atc-dev`（`--version` など）のために、もう一方が「atc-dev runs」で拒否されました（10.4）。`install_check.py` と、`install.py` を使うほかの確認は、同時に動かさないでください。

## 10. 検証

すべて macOS 実機（Darwin 25.6.0）で、隔離した短い `TMPDIR`（`/private/tmp` の下）で行いました。VS Code 1.142.0 の `code` は、`install_check.py` とコピーの隔離したプロファイル（`--extensions-dir`・`--user-data-dir`）だけで使いました。

### 10.1 一覧

| 確認 | 結果 |
| --- | --- |
| `install_check.py` の全体（8 件と、利用者の環境の前後の比較） | **9/9 成功**（合計 約 235 s。`an_update_after_one_that_did_not_end` 64.0 s、`a_removal_without_atc_dev` 15.8 s）。同じ版の入れ直しの後の拡張機能のディレクトリは 1 つ |
| `keep_check.py` の全体 | **17/17 成功**。一時ディレクトリに何も残らない |
| `vscode.py` の変異（10.2） | 7 件すべて検出。変えていないコピーは 17/17 |
| `install.py` の変異（10.3） | 12 件のうち 11 件を検出。MY3-e だけが生き残った（Z-1）。変えていないコピーは 4 件とも成功 |
| 追加の場面（10.4） | 6/6 成功（S5・S6 は 1 回目に同時の実行の影響で失敗し、単独の再実行で成功） |
| 変えた Python のファイルの構文（`ast.parse`。`__pycache__` を作らない） | `install.py`・`install_check.py`・`keep_check.py`・`vscode.py`・`vsix.py`・`check.py`・`common.py`。成功。`node --check driver/extension.js` も成功 |
| `git diff --check` | 成功。未追跡のファイルは、行末の空白と最後の改行を別に確かめた |
| `cargo fmt --all -- --check` | 成功（追加で実行） |
| 文書の相対リンク | 変えた・加えた Markdown のすべてで、壊れたリンクは 0（この記録を含む） |
| コミットの対象の個人の情報 | 利用者名・メールアドレス・ホームのパス・一時ディレクトリのパスは含まれていない |

### 10.2 変異テスト（`vscode.py`、`keep_check.py` で確かめた）

`tools/debugger-check` と `extensions/vscode` を一時ディレクトリに写し、写した `vscode.py` だけを変えて、写した `keep_check.py` を動かしました。

| 変異 | 結果 | 失敗の理由 |
| --- | --- | --- |
| MX2: X-2 を戻す（`stop_while_macos_asks` の最後で `keep` を外し、呼び出し側では外さない） | **検出**（15/17） | S-G の「次の開始の回収未確認」「次の `ended` の失敗」で場所が消えた（the place of check 1 is gone） |
| MX2-b: S-G で、次の `ended` の前に外す | **検出**（16/17） | S-G の「次の `ended` の失敗」 |
| MX2-c: S-G で、次の開始の前に外す | **検出**（15/17） | S-G の「次の開始の回収未確認」「次の `ended` の失敗」 |
| MX2-d: `keep` を真にしない | **検出**（3/17） | 失敗と Ctrl+C の 14 通りすべて |
| MC-1: Ctrl+C の修正を戻す（`try` の前の `result` をなくす） | **検出**（15/17） | 最初の確認での Ctrl+C の 2 通りが `UnboundLocalError`。2 つ目での Ctrl+C は、前の確認の `result` が残るので旧動作でも置き換わらない（15.2 のとおり） |
| MC-2: Ctrl+C を通常の失敗として扱い、次へ進む | **検出**（14/17） | Ctrl+C の 3 通りすべて（Ctrl+C として終わらない、次の確認が始まる） |
| MC-3: Ctrl+C を握りつぶし、成功として続ける | **検出**（14/17） | Ctrl+C の 3 通りすべて |

### 10.3 変異テスト（`install.py`、`install_check.py` の確認で確かめた）

`install_check.py` の `Copy` で写したチェックアウトの `install.py` だけを変え、関係する確認を 1 つずつ動かしました（確認ごとに場所を作り直す）。

| 変異 | 確認 | 結果と失敗の理由 |
| --- | --- | --- |
| M0: 変えない | `a_removal_without_atc_dev`・`an_update_after_one_that_did_not_end`・`failures_leave_the_install_as_it_was`・`links_and_files_of_others_are_left_alone` | すべて成功 |
| MX1: X-1 を戻す（失敗の処理と `--status` を R1 の時点に） | `an_update_after_one_that_did_not_end`・`links_and_files_of_others_are_left_alone` | **両方で検出**。前者は「installing.json was not put back as it was」、後者は記録にない `atc-dev` だけの `--status` が「nothing installed」 |
| MX1-a: 失敗の処理だけを戻す（印を消す） | `an_update_after_one_that_did_not_end` | **検出**（同上） |
| MX1-b: 「atc-dev is missing」の判定だけを戻す | `links_and_files_of_others_are_left_alone` | **検出**（導入の後に変えられた `atc-dev` の `--status` に「atc-dev is missing」） |
| MX1-b2: 「nothing installed」の判定だけを戻す | 同上 | **検出** |
| MX1-c: 書き戻しに失敗したら、この実行の印も消す（表示の行も外す） | `an_update_after_one_that_did_not_end` | **検出**（7 の「what changed」。印を残したという表示がない） |
| MX1-c2: 書き戻しに失敗したら、この実行の印も消す（表示はそのまま） | 同上 | **検出**（7 の「installing.json is gone」） |
| MX1-d: この実行の印に、今の `atc-dev` のハッシュを入れない | 同上 | **検出**（3 の「the mark」。印が D1・D2 の両方を名指さない） |
| MY3-a: Y-3 の拒否をなくす | `a_removal_without_atc_dev`・`links_and_files_of_others_are_left_alone` | **両方で検出**（「not refused as expected」） |
| MY3-b: 記録だけの場合も拒否する | `a_removal_without_atc_dev`・`failures_leave_the_install_as_it_was` | **前者で検出**（4 の記録だけの後片付けが Y-3 の文言で拒否された）。後者は成功（記録がない場合なので、この変異に関係しない） |
| MY3-c: 案内から記録のプロファイルを外す | `a_removal_without_atc_dev` | **検出**（「how to go on」） |
| MY3-d: 案内から `--directory` を外す | 同上 | **検出**（同上） |
| MY3-e: 一覧の失敗を「拡張機能なし」とみなす | `a_removal_without_atc_dev`・`links_and_files_of_others_are_left_alone` | **生き残った**（Z-1）。実装が正しいことは S1 で確かめた |

R1 の後の実装担当の変異（14.6・15.4）と同じ変異の結果（検出の有無と、`keep_check.py` の成功の数）は一致しました。期待値は変えていません。

### 10.4 追加の場面（変えていない `install.py`、使い捨てのコピー）

| 場面 | 結果 |
| --- | --- |
| S1: `atc-dev` がなく拡張機能がある `--uninstall` で、`code` が一覧に失敗する | 成功。「VS Code cannot list its extensions」で拒否し、何も変えない。再導入の後に消せる |
| S2: 同じく、`code` が見つからない | 成功。「VS Code's `code` command was not found」で拒否し、何も変えない |
| S3: 書き戻しの代わりに Ctrl+C（`KeyboardInterrupt`）が起きる | 成功。「install.py: interrupted」と、印を書いたことを表示する。この実行の印が残り、今の `atc-dev` を名指す。`--status` は NOT COMPLETE で誤った理由を出さない。再実行で完了する |
| S3b: 書き戻しの直後に Ctrl+C が起きる | 成功。元の印がそのままのバイト列で残り、再実行で完了する |
| S4: `atc-dev.new`・`installing.json.tmp`・`installed.json.tmp` が通常のファイルとして残っている | 成功。`--status` は complete、再実行と `--uninstall` がそれらを消す |
| S5: 3 つのビルド（D1 の完全な導入 → D2 の拡張機能の失敗 → D3 の置き換えと書き戻しの失敗） | 成功。残った印は D2・D3 だけを名指し（元の印の D1 は落ちる。14.9 の制限のとおり）、今の `atc-dev`（D2）を認める。`--status` は NOT COMPLETE で誤った理由を出さない。再実行で完了する |
| S6: 空白と日本語を含む導入先とプロファイルで、Y-3 の拒否が表示した 2 つの行を `/bin/sh` にそのまま渡す | 成功。同じ導入先とプロファイルに入れ直して完了し、2 つ目の行で両方が消える |

S1〜S4 は 1 回目で成功しました。S5・S6 は 1 回目に、同時に動かしていた変異テストの `atc-dev` のために「atc-dev runs」で拒否されて失敗し（9.2 の観察）、変異テストの後に単独で動かして成功しました。

### 10.5 前後の状態

- 始める前: 関係するプロセス（`install_check.py`・`install.py`・`keep_check.py`・`vscode.py`・`check.py`・`atc-dev`・`lldb-dap`・`debugserver`）はなかった（`pgrep`）。利用者の `~/.local/share/atc-dev` はなく、`~/.vscode/extensions` に `toppoun.atc-debugger` はなかった。`TMPDIR` に確認の道具の一時ディレクトリはなかった。
- 終えた後: 同じプロセスはなく、隔離したプロファイルの VS Code も動いていない。作った一時ディレクトリ（コピー・ビルド・隔離したプロファイルを含む）は消えた。利用者の `~/.local/share/atc-dev` と `~/.vscode/extensions` は変わらない。作業ツリーに `__pycache__` はない。

## 11. NOT RUN と残る制限

**NOT RUN**

- `cargo check`・`clippy`・`test` の全体と、`check.py`・`vscode.py` の実機の確認の全体（Rust の製品のコードが R1 の後に変わっていないため。指示どおり）。
- Windows のすべて（`install.py`、Y-3 の拒否の表示の PowerShell の引用、`editor.rs` の Windows の文言と引用、`vscode.py --installed`）。`editor.rs` の Windows の部分のコンパイルと単体テストは、この push の CI が初めて行う。
- 実際の認証ダイアログを使う確認（R-B・R-E・R-C・R-F・R-D・R-J・S-G・S-H）、S-R の全体、R-J の実行と模擬、F-1 の再現。Developer mode の変更、再ログイン、OS の再起動。
- 利用者の通常の VS Code への導入と設定の変更。ゾンビを残す 6 件。
- push の後の CI の完了の確認（開始だけを確かめる）。

**残る制限**

- X-1 の書き戻しの失敗と中断は、`os.replace` を失敗させる模擬だけで確かめた。Windows で実際に使用中の `atc-dev.exe` の置き換えの失敗は未確認（U-7）。
- X-2 と Ctrl+C は代わりのもので確かめた。実際の認証ダイアログでの S-G・S-H は DBG3-C。
- Z-1〜Z-4。名前による動いているプログラムの確認（12.7。9.2 の観察）。
- Y-1・Y-2・Y-6〜Y-9、15.6 の `--report` の問題は変わっていない。F-1（個人利用の開始の前の必須の対応）と、その状態で道具が止まること（Y-1）。
- `REMOVES_AFTER_RESTART = false` は変えていない。

## 12. 文書の更新

- この記録（新規）。
- [DBG3_DESIGN.md](DBG3_DESIGN.md): 冒頭と 12 章の状態、16 章（R2 の要約）。13〜15 章と R1 の記録は変えていない。
- [DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) の DBG3 の行、[内部文書の索引](../README.md)（DBG3_DESIGN.md と R1 の状態、R2 の行）。

## 13. 判定とコミット

必須の修正はなく、R1 の結果と合わせて、DBG3-B は承認の条件（DBG3_DESIGN.md 11.2、R1 の X-1・X-2 の解消）を満たします。指示に従い、DBG3-A の設計、DBG3-B の実装、R1・R2 の記録、14・15 章の修正を 1 つのコミット（「feat: add local debugger installation and VS Code verification tools」）にして、`origin/feat/interactive-debugger` へ通常の push を行いました（force push はしない）。コミットの対象は 1 つずつ確かめ、無関係な変更・一時ファイル・個人の環境の情報が入っていないことを確かめました。DBG3-A の設計と DBG3-B の記録は 1 つのファイル（DBG3_DESIGN.md）にあるため、分けていません。

**承認の区別**

- DBG3-B: 承認（このレビュー）。
- DBG3 全体: 未完了。DBG3-C（macOS の実機の検証。Developer mode の変更などは別の承認が要る）、9 章の完了条件、Windows の確認（U-7）が残る。
- 個人利用の開始: 承認していない。F-1 の対応（必須）、R3-1 の実際の認証ダイアログでの検証と、実際の VS Code での Stop の直後の `go` の検証（必須）が先。

## 14. F-1 の対応への引き継ぎ

- F-1 は DBG3-B の回帰ではなく（R1 の 6 章）、今回の修正とも関係しません。個人利用の開始の前の必須の対応のままです。R-J と同じ危険な実験は行っていません。
- 道具は `ps` を使うので、F-1 の状態では止まり得ます（Y-1）。今回加わった `keep_check.py` も、実際の `Place` を通して同じです。Y-1 は DBG3-C の前に対応する予定です。F-1 が疑われるときは、すべてのプロセスを一覧するコマンドを避け、`pgrep`・`ps -p`・`sample` を使います。
- F-1 の修正は製品のコードを変えるので、`cargo` の全体の検証、`check.py`・`vscode.py` の実機の確認、独立レビューが必要です。直し方の候補は DBG3_DESIGN.md 12.6 にあります。
- `install.py` と `install_check.py` を使う確認は、ほかの `atc-dev` が動いていない状態で、1 つずつ動かしてください（9.2 の観察）。
- この push の CI では、`editor.rs` の Windows の部分が初めてコンパイルされ、テストされます。結果を確かめてください。
