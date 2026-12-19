# DBG3-B: 独立レビュー R1

開発者向け。2026-12-18 の DBG3-B（個人利用向けの導入スクリプト、CLI の案内の文言、実機の検証の道具）の独立レビューの記録です。基準は `feat/interactive-debugger` の `7442e75aee0b4ab5d1b64670e14f961929e5e73d` で、DBG3-A（設計）と DBG3-B の変更は未コミットの状態で受け取りました。実装の記録は [DBG3_DESIGN.md](DBG3_DESIGN.md) 12 章、承認の条件は同 11 章です。macOS 実機（Darwin 25.6.0）だけで行いました。

## 1. 結論

| 項目 | 判定 |
| --- | --- |
| 総合評価 | **必須の修正が 2 件ある（X-1: 導入スクリプト、X-2: 検証の道具）。** 製品のコード（`editor.rs`）に必須の修正はない。指示に従い、ここで止めた。コミット・push はしていない（11 章） |
| 導入スクリプト（`install.py`・`vsix.py`・`install_check.py`） | X-1 のほかは、11.2 の条件を満たす（3 章）。任意の改善 Y-2〜Y-4・Y-7・Y-8 |
| VS Code との連携 | 問題なし。VSIX の中身は移す前と同じ。Windows の `code.cmd` と引用は、コードを読んだだけ（4 章） |
| CLI の案内（`editor.rs`） | 問題なし。判定は変わっていない（4.5） |
| 実機の検証の道具 | X-2 のほかは条件を満たす。F-1 の状態で道具が止まる問題（Y-1）は、DBG3-C の前に直すことを推奨する（5 章） |
| F-1 | **DBG3-B の回帰ではない。** 仕組みは DBG1-M（`00dfd4a`）からある（6 章）。個人利用の開始の前の必須の対応として、DBG3-B とは別に扱う |
| F-2 | 実際の VS Code が `launch` の応答の前に `disconnect` を送った事実を記録した。今後の検証は、DBG2_DESIGN.md 17.3 の推定を前提にしない（7 章） |
| CI（Run 50076488509） | 利用者がログで確かめた結果を記録した。今回は直さない。DBG2 の完了の判定は取り消さない（8 章） |
| レビューで直したもの | 製品と道具のコードは変えていない。文書だけ（10 章） |
| NOT RUN | 13 章 |

指摘の番号は、DBG2 の I-・J-・K-、WF の O-、DBG3 の G-・U-・F- と区別するため、必須を X-、推奨と任意を Y- としました。

## 2. 範囲と方法

- 読んだもの: `install.py`・`vsix.py`・`install_check.py` の全体。`editor.rs`・`check.py`・`vscode.py`・`common.py`・`driver/extension.js` の差分と、それが呼ぶ既存の部分（`Place`・`Cli`・`Watcher`・`processes`・`expect_a_new_session`・`expect_reclaimed`）。README 2 つと文書の差分。照合のために、[store.rs](../../../src/debugger/store.rs) の `Store`（状態ディレクトリの構成）、[lldb_launch.py](../../../src/debugger/adapter/lldb_launch.py) の `create`・`start`・`end_with_host`、[fifo.rs](../../../src/debugger/platform/macos/fifo.rs)、[bridge.rs](../../../src/debugger/bridge.rs) の `Go` と通知の削除、拡張機能の `receiver.js` の `track` と `protocol.js` の `Notices`、`7442e75` の `vscode.py` の `vsix`、`00dfd4a` の `lldb_launch.py` と `commands/debugger.rs`。
- 実行したもの: 12 章。実装担当が報告した全体のテスト、`check.py` 51 件、`vscode.py` 13 件、VSIX で入れた環境の 7 件は、指示どおり全面的には再実行していません。
- 作業ツリーは変えていません。変異テストと修正案の確認は、`install_check.py` の方式で作った一時的なコピーの中だけで行いました。

## 3. 導入スクリプト

### 3.1 重点事項ごとの確認

| 事項 | 結果 | 根拠 |
| --- | --- | --- |
| 安定版の atc・PATH・シェルの設定・VS Code のユーザー設定を変えない | 満たす。書くのは専用のディレクトリと、`code --install-extension`・`--uninstall-extension` による拡張機能だけ。初回は親のディレクトリ（`~/.local/share` など）を作ることがあり、作ったことを表示し、消さない | [コード]。`the_users_environment_is_unchanged`（12 章） |
| 専用のディレクトリの外のファイルを上書き・削除しない | 満たす。消すのは、スクリプトが作る名前（`MANAGED`）の通常のファイル（毎回 `lstat` で確かめる）、`mkdtemp` で作った一時ディレクトリ、空になった専用のディレクトリ（`rmdir`）だけ | [コード] `Home.remove`・`uninstall` |
| リンク・ジャンクション・未知の既存のファイルを拒否する | 満たす。専用のディレクトリは `lstat` で、リンク・再解析ポイント・ディレクトリでないもの・ほかの利用者のもの・ほかの利用者が書けるもの（macOS）を拒否する。中に `MANAGED` と `.DS_Store` 以外があれば拒否する。ファイルは通常のファイルだけを扱い、開くときは `O_NOFOLLOW`、作るときは `O_EXCL`。記録にない `atc-dev` は拒否する。Windows には `O_NOFOLLOW` がなく、`lstat` と `open` の間の差し替えは防がない（個人用。実機で未確認） | [コード]、`links_and_files_of_others_are_left_alone`、変異 M2・M4 |
| 更新・アンインストールの同時の実行を防ぐ | 満たす（`flock`、Windows は `msvcrt.locking`。待たずに拒否する）。`--uninstall` がロックのファイルを消す手順に、3 つの実行が重なった場合の隙間がある（Y-2。任意） | `one_run_at_a_time`、変異 M3 |
| デバッグセッション・回収未確認の記録があれば拒否する | 満たす。`sessions/`・`requests/`・`partial/`・`live/`（macOS）のどれかに何かあれば拒否する。`Store` の構成と一致する。回収未確認のセッションは `sessions/` と `live/` に残るので拒否される。記録は消さない | [コード] `store.rs` の `Store`、`sessions_stop_an_update_and_a_removal` |
| 状態を確認できない場合も拒否する | 導入は満たす（`atc debugger state` が答えない・`ready` でない・一覧を読めない場合に拒否。`atc-dev` がまだなければ新しいビルドで確かめる）。`--uninstall` は、`atc-dev` がないと状態を確かめずに拡張機能と記録を消す（そう表示する。Y-3。任意） | [コード] `check_sessions`・`uninstall` |
| 実際の変更の直前に状態を確かめ直す | 満たす。ディレクトリの同一性、チェックアウト、`atc-dev` のハッシュ、動いている `atc-dev`、新しいビルドでの状態ディレクトリ、プロトコルの一致。確かめた直後に始まるセッションは、承認済みの運用上の制限（完全な排他は保証しない） | `changes_during_the_build_are_seen_before_anything_is_changed`、変異 M1 |
| セッションの確認を回避するオプションがない | 満たす。引数は `--status`・`--uninstall`・`--directory`・`--code`・`--extensions-dir`・`--user-data-dir` だけ | [コード] `main` |
| 実行中のプロセスを終了させない | 満たす。終了の操作はない。動いている `atc-dev` を見つけたら拒否する | [コード] |
| ビルド・VSIX の作成・`code` の発見の失敗で既存の導入を変えない | 満たす。順番は、`code` の発見 → VSIX → ビルド → 再確認 → 変更。初回の導入だけは、空の専用のディレクトリとロックのファイルが残る（表示する。`--uninstall` で消える） | `failures_leave_the_install_as_it_was` |
| 部分的な導入の失敗・記録の書き込みの失敗を正常な導入と扱わない | 満たす。`installing.json` が残り、`--status` は NOT COMPLETE と 1 を返す | 同上 |
| 再実行で復旧できる | **X-1 の場合に満たさない**（3.2・9.1） | 再現（12 章） |
| アンインストールで管理対象の外を消さない | 満たす。拡張機能は、記録（`installed.json` か `installing.json`）があり、一覧にあるときだけ、記録のプロファイルで消す | [コード] |
| `--status` で意図しない変更をしない | 満たす。ファイルを作らず、書かない。ただし、ロックが空いているかを確かめるために一瞬ロックを取る（その瞬間に始めた導入は拒否される。説明の「ロックも取りません」とは少し違う。Y-4）。`git status` は Git の索引の更新を書くことがある（Y-7） | [コード] `status`・`Home.busy` |
| 更新の前に `atc-dev` と VS Code を終了する条件 | 保たれている（実行の最初の表示と README） | [コード] `caution` |

### 3.2 記録とハッシュが違う場合と、途中の失敗からの復旧

`installed_atc` は、`atc-dev` の SHA-256 が「最後の完全な導入の記録（`installed.json`）」か「終わっていない導入の印（`installing.json` の `atcSha256`）」にあるときだけ、それをスクリプトのファイルと認めます。印には、その実行が置こうとするビルドと、その時点の `atc-dev` の両方を入れます。この仕組みで、次の場合はどれも正しく扱われることを、コードと確認で確かめました。

| 場合 | 結果 |
| --- | --- |
| 置き換えの前の失敗（ビルド・VSIX・`code`・プロトコル・再確認） | 印を書く前に止まる。何も変わらない |
| 置き換え（`os.replace`）の失敗（完全な導入からの更新） | 一時ファイルと印を消す。`atc-dev` は記録のハッシュのまま |
| 置き換えの後の失敗（拡張機能・記録の書き込み・強制終了） | 印が残り、新しいハッシュを含む。再実行はそれを認めて完了する |
| 導入の後に `atc-dev` を書き換えた、記録にない `atc-dev` | 導入も削除も拒否し、触れない。`--status` は NOT COMPLETE |

ただし、**終わっていない導入からの更新で置き換えが失敗すると、印を消すため、スクリプト自身が置いた `atc-dev` が「記録にないファイル」になり、再実行で復旧できません**（X-1）。復旧と未知のファイルの保護が両立しないのは、この 1 つの経路だけです。

### 3.3 そのほか

- **ロックのファイルの削除（Y-2）**: `--uninstall` は、ロックを外してから `install.lock` を消します。その間に別の実行が同じファイル（同じ inode）のロックを取り、`--uninstall` がファイルを消し、ディレクトリが残った（`.DS_Store` など）ところへ 3 つ目の実行が新しいファイルを作ってロックを取ると、2 つが同時に動けます。3 つの実行がほぼ同時に重なる必要があり、個人用では実害は小さいと見ています。直すなら、ロックを持ったまま消し、ロックを取った後に記述子とパスが同じファイル（`fstat` と `lstat`）かを確かめます。
- **削除の確認（Y-3）**: `atc-dev` がなく記録だけがある場合（利用者が手で消したなど）、`--uninstall` は状態を確かめずに拡張機能を消します。動いているウィンドウの拡張機能は再読み込みまで動き続け（12.7 の観察どおり、ディレクトリは次の起動まで残る）、`atc-dev` のないホストは動いていないはずなので、所有者とホストのビルドがずれる危険はありません。11.2 の「読み取れない状態では拒否する」に厳密に合わせるなら、この場合は拡張機能を消さずに止めます。
- 初回の導入で `code` が見つからないと、`--uninstall` も止まります（`Code` の発見が先）。安全側です。
- 記録の `tool`・`format` は正しいが項目が欠けた場合、`--status` は Python の例外で終わります（Y-8。スクリプトが書いた記録では起きない）。

## 4. VS Code との連携

### 4.1 VSIX の作成

`vsix.py` の `vsix` の本体は、`7442e75` の `vscode.py` の `vsix` と同じです（`import zipfile` を関数の中からモジュールの先頭へ移しただけ）[コード: 差分を突き合わせた]。中身は今までどおり、`extensions/vscode` から `test`・`test-support`・`node_modules` を除いたもので、作業ツリーの未追跡のファイルも入ります（記録の `dirty` と `changes` に残る）。

### 4.2 macOS の VS Code での導入・更新・削除

`install_check.py` が、実際の VS Code 1.142.0 の `code` で、隔離したプロファイル（`--extensions-dir`・`--user-data-dir`）に、新規の導入、同じ版の入れ直し（拡張機能のディレクトリは 1 つ）、`--uninstall`、再導入を行い、すべて成功しました（12 章）。VSIX で入れた拡張機能での代表的なデバッグの操作も、隔離した環境で確かめました（12.4）。利用者の既定のプロファイルへの導入は、範囲外として行っていません。

### 4.3 安定版との共存とプロトコル

- 名前（`atc-dev`）と場所（専用のディレクトリ）で分け、安定版の `atc`・PATH・シェルには触れません。`the_users_environment_is_unchanged` は、PATH の各 `atc`、シェルの設定ファイル、VS Code のユーザー設定と拡張機能の一覧が前後で同じことを確かめます。
- 導入は、新しいビルドの `atc debugger state` が答えるプロトコルと、`extensions/vscode/lib/protocol.js` の `PROTOCOL` が違えば、変える前に拒否します（`failures_leave_the_install_as_it_was`）。版が違う場合の CLI の案内は 4.5 のとおりです。
- 導入の後は、`atc.executablePath` の値（JSON の文字列）と、すべてのウィンドウの再読み込みを表示します。

### 4.4 パスに空白・引用符・特別な文字がある場合（macOS）

- `editor.rs` の `shell_quoted` は、Python の `shlex.quote` と同じ規則です（`[A-Za-z0-9_@%+=:,./-]` だけならそのまま、ほかは単一引用符で囲み、`'` は `'"'"'`）。単体テストは `/bin/sh` で、`check.py` は実際の atc の表示を `/bin/sh` で確かめます。
- このレビューで、同じ規則の引用が、`zsh -f`・`zsh`・`bash` でも 1 つの引数に戻ることを確かめました（空白、日本語、`'`・`"`・`$`・`` ` ``・`\`・`*`・`?`・`[`・`~`・`^`・`#`・`!`・`=`・`%`・`{a,b}`・タブ、`=` で始まる成分、空の文字列）。
- `install.py` は、端末で使うコマンドを `shlex.quote` で、`atc.executablePath` の値を `json.dumps` で表示します。

### 4.5 `editor.rs` の案内

変えたのは `Display` の文言と、文言のために `NotRunning` が Contest のパスを持つことだけです。`check` の判定は、`NotRunning` を作るときにパスを渡すだけで変わっていません [コード]。

- 未導入: 公開していないこと、リポジトリの根での `install.py` の実行、`atc.executablePath` の設定、その atc での再実行。
- 未起動・別の Workspace: Contest（またはそれを含むフォルダ）を開くこと、`code --new-window <Contest>`、Restricted Mode では動かないこと、導入・更新の前から開いていたウィンドウの再読み込み。Windows の未起動では `%LOCALAPPDATA%\atc-dev\atc-dev.exe` を例示。
- 版の不一致: 同じリポジトリからの入れ直しと、すべてのウィンドウの再読み込み。

単体テスト 6 件と `check.py editors_that_cannot_take_a_session` が成功しました（12 章）。

### 4.6 Windows の `code.cmd` と引用（コードを読んだだけ。実機で未確認）

- `install.py` は `code.cmd` を通さず、`Code.exe` と `cli.js` を `ELECTRON_RUN_AS_NODE=1` で直接起動します。`cmd.exe` の引用の問題はスクリプト自身にはありません。`cli.js` がちょうど 1 つ見つからなければ拒否します（VS Code の更新の途中で 2 つある場合も拒否。安全側）。
- `editor.rs` が表示する `code --new-window …` は、利用者が貼り付けると `code.cmd`（`cmd.exe`）を通ります。次は確かめていません。
  - PowerShell は、空白のない引数を引用符なしで `.cmd` に渡します。パスに空白がなく `&`・`^`・`(`・`)` を含むと、`cmd.exe` がそれを解釈するおそれがあります。
  - コマンドプロンプトでは `%` が展開され、単一引用符は引用になりません（コードのコメントのとおり、`$`・`` ` ``・`%` を含むパスは PowerShell だけを想定）。
  - PowerShell は `‘`・`’` も単一引用符として扱います。Contest のパスは ASCII に限る（DBG1_WINDOWS_SPEC.md 7 章）ので Contest には関係しませんが、`install.py` が表示する `atc-dev.exe` のパス（利用者名を含む）には関係し得ます。
- `tasklist`・`msvcrt.locking`・再解析ポイントの検出・使用中の `atc-dev.exe` の置き換えの失敗・`%LOCALAPPDATA%` も、実機で未確認です（U-7 のとおり、Windows で使い始める前に確かめる）。

OpenEditor の実装、Config・Doctor の変更、ビルドの識別子による照合は、行われていないことを確かめました（`git diff`）。

## 5. 実機の検証の道具

| 事項 | 結果 |
| --- | --- |
| 認証ダイアログを伴う確認が既定で動かない | 満たす。`check.py` の `BY_HAND`、`vscode.py` の `ON_REQUEST` は、既定にも `--all` にも入らず、名前を指定したときだけ動く。ダイアログを使うもの（R-B〜R-J、S-G、S-H）は Developer mode が有効なら何も始めずに拒否し、S-R は有効なときだけ動く |
| 利用者の日常の環境からの隔離 | 満たす。`Place` の `XDG_STATE_HOME`・`XDG_CONFIG_HOME`・`XDG_CACHE_HOME`・Contest、ウィンドウごとのプロファイル。観測は読むだけ |
| 回収未確認の記録を誤って消さない | R-C・R-F は残し、R-B・R-E・R-D・R-J は次の開始まで確かめてから外す。**S-G は次の開始の前に外すので、次の開始が回収未確認になると消す**（X-2）。予期しない回収未確認（S-R や既存の確認）では消す（以前からの方式。Y-6） |
| 観測できなかったことと、存在しなかったことを混同しない | おおむね満たす。`disconnecting` を見なかった、中身を読めなかった通知がある、区間が重なる場合は判定不能。`go` を見なかった場合は「no go」（Stop が先）とするが、`go` のファイルはセッションのディレクトリが消えるまで消されず（`bridge.rs` が消すのは通知だけ）、CLI の「started (process」がないことも合わせて確かめるので、誤りは検出される。README の「2 回の観測の間に現れて消えたファイルは判定不能」は、`go` については言い過ぎ（Y-5） |
| Stop の通知と `go` の順序を決められない場合は判定不能 | 満たす。20 ms の見回りの間隔は使っていない。合成のデータ 11 通りで期待どおり（12 章） |
| 検証用のプロセスが終わらない場合も、道具が無期限に待たない | 通常の場合は満たす（`finish(limit)`、`until(limit)`、`expect_nothing_left` の 15 s、片づけで実行のプロセスだけに SIGKILL。人の答えを待つ `ask` は設計どおり）。**F-1 の状態（すべてのプロセスの一覧が戻らない）では満たさない**（Y-1） |

- `driver/extension.js` の `stopAfter` は、指定した要求の d ms 後に一度だけ Stop を押し、`launch` の応答も記録します。検証用の拡張機能だけの変更です。
- `SessionObserver` は、出現・消滅を「見なかった最後の観測の開始」から「見た最初の観測の終わり」の区間で残します。一覧は複数のディレクトリを順に読むので、下限を前の観測の開始とするのは安全側です。一時ディレクトリでの試験で、区間が実際の作成・削除の時刻を含むことを確かめました。

## 6. F-1 の扱い

### 6.1 報告された事実

DBG3_DESIGN.md 12.6 のとおりです。所有者（atc）が終わった後に LLDB がプログラムを作ると、`posix_spawn` が出力の FIFO の接続で止まり、アダプタホストの `kill(-pgid, SIGKILL)` が `U` 状態で止まり、すべてのプロセスを一覧する `ps` が戻らなくなりました。lldb-dap に SIGKILL を送ると戻りました。今回、同じ実験は繰り返していません。R-J も実行していません。

### 6.2 DBG3-B の回帰か

**回帰ではなく、以前からある製品の問題です。**

- DBG3-B が変えた製品のコードは `src/debugger/editor.rs` の文言だけです（`git diff --stat 7442e75 -- src/`）。起動フック、ホスト、FIFO、所有者、`session.rs` は変わっていません。
- 止まる仕組みは、DBG1-M（`00dfd4a`）の時点からあります。
  - 起動フックの `create` は、プログラムの標準出力・標準エラーを FIFO にして作ります（`AddOpenFileAction(1, …, False, True)`・`(2, …)`）。読み手のいない FIFO を書き込みで開く操作は、読み手が現れるまで戻りません。読み手は所有者です（`fifo.rs`）。
  - `create` は `SHARED.creating` のロックの中で呼ばれ、ホストの終了を受けた `end_with_host` のスレッドも同じロックを待つので、作成の途中で止めることはできません。
  - 所有者は、3 回目の Ctrl+C の `exit(130)`（`00dfd4a` の `commands/debugger.rs`）、強制終了、端末を閉じることなどで、ホストより先に終わり得ます。
- DBG2-1（`f7aff68`）の案 W と、DBG2-2（`bfc0edc`）の I-2（作成の前の `SHARED.ending` の確認）は、作成の前に終了を知った場合を止めるもので、隙間を狭めはしますが、作り出してはいません。案 W より前も、ホストは期限の後に同じ `kill(-pgid)` を使います。
- DBG3-B で初めて観察されたのは、作業ツリーの外の模擬（作成の直前に 8 秒の待ちを入れた起動フック）で、この隙間を広げたためです。

実際の利用で起きる条件は、プログラムの作成の直前に所有者が終わる場合です（3 回目の Ctrl+C、端末を閉じる、atc の強制終了）[推定]。通常は隙間が数 ms なので起きにくいと見ていますが、実際の認証ダイアログが作成のどの時点で出るかは確かめていません [未確認]。

### 6.3 扱い

F-1 は、利用者の判断どおり、**個人利用の開始の前の必須の対応**とし、DBG3-B とは別の対応として記録します。今回は製品を直していません。直し方の候補（ホストが FIFO の読み手を持ち続ける、フックが所有者の生存を確かめてから作る、など）は DBG3_DESIGN.md 12.6 のとおりで、選ぶのは利用者です。R-J は実行しません。同じ危険な実験の繰り返し、同じ状態での長い待ち、無関係なプロセスの終了、OS の再起動、Developer mode の変更もしていません。

検証の道具が F-1 の状態で止まる問題は、道具の側の指摘として扱います（Y-1）。

## 7. F-2 の記録

**事実**: DBG3-B の S-R の試行（d = 0・50・200 ms、各 1 回）で、実際の VS Code 1.142.0 は、Stop を押すとすぐに `disconnect` を送り、`launch` の応答はその後でした（3 回とも）[実測: DBG3_DESIGN.md 12.6]。

- DBG2_DESIGN.md 17.3 の「VS Code は `launch` の応答の後にしか `disconnect` しない」は、実際の VS Code では成り立ちません。**今後の検証では、この推定を前提にしません。** 17.3 に注記を加えました。
- 影響を受ける記述: 17.3 の表の「Stop の前に書かれた起動フックの失敗は失敗のまま（`LaunchFailed`）」は、この推定を理由にしています。Stop の通知の後に書かれた本物の起動の失敗は、Stop の結果として扱われ得ます（「ended in the editor」と 0。プログラムは動かない側の違い）[文書: 17.3 の 2 段階目]。
- 3 回とも所有者が先に Stop を読み、`go` は出ないか `proceed: false` で、プログラムは動かず、完全回収でした。回数を増やした確認は DBG3-C の S-R で行います。

## 8. CI（Run 50076488509）の記録

`7442e75`（文書だけのコミット）の CI の Windows x86_64 の Test の段階の失敗を、利用者がログで確かめました。

| 項目 | 結果 |
| --- | --- |
| 本体のテスト | 2,795 件成功、3 件失敗、52 件無視 |
| `commands::user_input_run::tests::cpp_compiles_and_runs_without_loading_or_judging_samples` | `CompileTimedOut`（期待は `Finished`） |
| `tui::global_home::tests::cookie_symlink_is_rejected_without_exposing_or_opening_the_target` | Status `Invalid` の描画の確認に失敗 |
| `tui::global_home::tests::global_home_production_loop_keeps_authentication_paste_out_of_path_input` | `REVEL_SESSION` のマスク表示の確認に失敗 |

- 3 件ともデバッガの外のテストです。親の `bfc0edc` の Run 50072409729 は全ジョブ成功でした。
- 後の 2 件は以前にも不安定さが報告されていますが、**3 件すべてをテストに固有の問題とは断定しません**。製品の問題、OS の違い、テストの移植性、並行性のどれかは確かめていません。
- 今回は直しません。DBG2 の完了の判定は取り消しません。

## 9. 指摘

### 9.1 必須の修正

#### X-1: 終わっていない導入の後の更新で置き換えが失敗すると、スクリプトが置いた `atc-dev` を「記録にない」として拒否し、再実行で復旧できない

**再現（隔離したコピー。12 章）**

1. 導入する（`atc-dev` = D1、`installed.json` = D1）。
2. ソースを変えて、拡張機能の導入だけが失敗する更新をする。`atc-dev` は D2 に置き換わり、`installing.json` に D1・D2 が残る（ここまでは設計どおり）。
3. 置き換えが失敗する更新をする（`atc-dev.new` をディレクトリにしておく）。「atc-dev was not replaced … The installed one, if any, is unchanged」で止まり、**`installing.json` が消える**。
4. `--status`: 「atc-dev … is not the file that install.py put there」と、事実と違う「atc-dev is missing」で NOT COMPLETE。
5. 再実行: 同じ理由で拒否される。利用者が `atc-dev` を手で移さない限り復旧しない。

**原因**: `install` の `put_atc` の失敗の処理が、`STAGING` と一緒に `MARKER` を消します。完全な導入からの更新ならそれで正しい（`atc-dev` は記録のハッシュのまま）のですが、前の実行が終わっていなかった場合、その印だけが今の `atc-dev`（D2）のハッシュを持っていました。印を消すと、D2 を知る記録がなくなります。

**影響**: 安全側（上書き・削除はせず拒否する）ですが、11.2 の「再実行で復旧できること」に反し、拒否の文言（スクリプトが置いたものではない）も事実と違います。2 回の失敗が続く必要があります。Windows では、新しい `atc-dev.exe` をウイルス対策が開いている間の置き換えの失敗などで起こり得ます [推定]。

**修正案**（`install.py` の 1 か所。新しい仕組みは作らない）

```python
        except (OSError, Refused) as error:
            # os.replace either replaced atc-dev or did nothing: it is still the one that the
            # records read at the start name. Put them back as they were.
            for undo in (lambda: home.remove(STAGING),
                         lambda: home.write(MARKER, marker) if marker else home.remove(MARKER)):
                try:
                    undo()
                except (OSError, Refused):
                    pass
```

あわせて、`status` で `installed_atc` が拒否した場合に「atc-dev is missing」を加えないようにします（`atc` が `None` になる理由を分ける）。`install_check.py` には、ソースを変えて 2 回の失敗を続ける確認（上の再現）を加えます。同じビルドのままだとハッシュが変わらず、この問題は現れません。

**修正案の確かめ**: 隔離したコピーの `install.py` にだけ上の修正を当てて同じ手順を行い、3 の後に印が元のバイト列のまま残ること、`--status` が「an install has not ended」で NOT COMPLETE になること、再実行で完了すること、完全な導入からの置き換えの失敗では印が残らないこと（今までどおり）を確かめました（12 章）。

#### X-2: S-G が、次の開始の前に回収未確認の場所を残す印を外す

`vscode.py` の `stop_while_macos_asks` は、最初のセッションの完全回収を確かめると `place.keep = False` にして戻ります。S-G（`stop_while_macos_asks_then_answer`）は、その後に同じ場所で次の開始（`place.start("A")`）を行い、ダイアログが出ずに実行が終わることを期待します。資格情報の共有は推定（DBG3_DESIGN.md 7.2）で、ダイアログが再び出て答えられなかった場合などに、次のセッションは起動の期限で回収未確認になり得ます。そのとき確認は失敗し、`Place.close` が場所を消します。11.2 の「回収未確認の記録を誤って消さない」に反します。

**修正案**: `place.keep = False` を `stop_while_macos_asks` から呼び出し側へ移し、S-H では戻った後に、S-G では次の開始の `ended(place, editor)` の後に外します。DBG3-C で S-G を動かす前に必要です。

### 9.2 推奨と任意の改善

| 番号 | 内容 | 扱い |
| --- | --- | --- |
| Y-1 | F-1 の状態では、すべてのプロセスを一覧する `ps` が戻らない。`common.py` の `processes()` は `ps` に期限がなく（DBG1 からの既存のコード）、`Watcher` のスレッド・`alive`・`kill_all`・`Place.close`（`Watcher.close` は期限なしの `join`）・`programs_of` がそこで止まる。期限を付けても、`subprocess.run` は期限の後に終了させた子を待つので戻らない。`install.py` の `refuse_running` も同じ（変える前なので害はなく、Ctrl+C で止められる）。道具が止まれば、人が lldb-dap を終わらせるまで続かない | **DBG3-C の前に直すことを推奨**（F-1 の製品の修正と合わせて判断）。一覧は子を待たずに見捨てられる形（`Popen` と `communicate(timeout)` の後に待たない、または別のスレッド）にし、一覧できないことを判定不能として止める |
| Y-2 | `--uninstall` のロックのファイルの削除と、3 つの実行の重なり（3.3） | 任意 |
| Y-3 | `atc-dev` がない場合の `--uninstall` は状態を確かめずに拡張機能を消す（3.3） | 任意（表示はしている） |
| Y-4 | `--status` は一瞬ロックを取る。説明（DBG3_DESIGN.md 12.2）の「ロックも取りません」を直すか、ロックを取らずに確かめる方法にする | 任意 |
| Y-5 | `go` を観測しなかった場合の「no go」と、README の言い過ぎ（5 章） | 任意（CLI の表示で補われている） |
| Y-6 | 回収未確認を予期しない確認（S-R、既存の確認）は、予期せず回収未確認になっても場所を消す。CLI が「not confirmed」を表示した、または `live/` が残った場合は残す、という共通の規則にできる | 任意（以前からの方式） |
| Y-7 | `checkout()` の `git status` は、Git の索引の更新を書くことがある（`GIT_OPTIONAL_LOCKS=0` で避けられる） | 任意 |
| Y-8 | 記録の項目が欠けると `--status` などが Python の例外で終わる（スクリプトが書いた記録では起きない） | 任意 |
| Y-9 | Windows の引用の未確認の場合（4.6） | Windows で使い始める前に確かめる |

## 10. レビューで直したもの

製品・道具・テストのコードは変えていません。文書だけです。

- この記録（新規）。
- [DBG3_DESIGN.md](DBG3_DESIGN.md): 冒頭の状態、12.6 の F-1（回帰でないこと）と F-3（CI のログの結果）、12.8、13 章（独立レビュー R1 の要約）。
- [DBG2_DESIGN.md](DBG2_DESIGN.md) 17.3: F-2 の注記。
- [DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) の DBG3 の行、[内部文書の索引](../README.md)。

## 11. 判定とコミット

DBG3-B の変更に必須の修正（X-1・X-2）が見つかったため、指示に従い、修正案を報告して止めました。コミット・push はしていません。X-1・X-2 を直した後に、限定の再レビュー（X-1・X-2 と、その確認の追加）を行うことを推奨します。F-1 が残っているため、DBG3 全体と個人利用の開始は、どちらにしても承認の対象ではありません。

## 12. 検証

すべて macOS 実機（Darwin 25.6.0）で、隔離した一時ディレクトリ（短い `TMPDIR`）で行いました。

### 12.1 一覧

| 確認 | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功（警告は以前からのもの 1 件） |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告は `watch_tui.rs`・`commands/stress.rs`・`stress.rs`・`workspace.rs`・`settings_store.rs`・`tui/view.rs` の以前からのものだけで、`editor.rs` にはない |
| `git diff --check` | 成功 |
| `cargo test --locked --all-features debugger::editor` | 6/6 成功（新規 3 件を含む） |
| `check.py editors_that_cannot_take_a_session`（実際の atc の文言と、表示した `code --new-window` の行を `/bin/sh` に通す確認） | 1/1 成功 |
| `install_check.py`（隔離した全 6 件と、利用者の環境の前後の比較） | **7/7 成功**。同じ版の入れ直しの後の拡張機能のディレクトリは 1 つ |
| X-1 の再現（隔離したコピー。`install_check.py` の `Copy`・`Case` を使う一時的なスクリプト） | 再現した（9.1） |
| X-1 の修正案の確かめ（同上。コピーの `install.py` にだけ当てた） | 期待どおり（12.3） |
| 変異テスト（同上。コピーの `install.py` を変え、関係する確認を 1 つ動かす） | 4 件すべて検出（12.2） |
| 道具の静的な確認 | 変えた Python のファイル 7 つの構文の解析、`node --check driver/extension.js`。成功 |
| `classify_stop`・`order`・`SessionObserver` の合成の試験 | 11 通りの判定がすべて期待どおり。接した区間は順序を決めない。実際の一時ディレクトリで、出現と消滅の区間が実際の時刻を含む |
| 引用の確認 | `shlex.quote` と同じ規則の引用が、`zsh -f`・`zsh`・`bash` で 1 つの引数に戻る（4.4） |
| VSIX で入れた隔離した環境での代表的な確認 | 導入・`--status`・`vscode.py --installed` 3/3・更新・`--uninstall` がすべて成功（12.4） |

### 12.2 変異テスト

| 変異 | 確認 | 結果 |
| --- | --- | --- |
| M1: 変える直前のセッションの確認をやめる（状態ディレクトリを聞くだけにする） | `changes_during_the_build_are_seen_before_anything_is_changed` | 検出 |
| M2: 記録にない `atc-dev` もスクリプトのものと認める | `links_and_files_of_others_are_left_alone` | 検出 |
| M3: ロックが常に取れる | `one_run_at_a_time` | 検出 |
| M4: 専用のディレクトリの知らないファイルを認める | `links_and_files_of_others_are_left_alone` | 検出 |

### 12.3 X-1 の修正案の確かめ

新しいコピーの `install.py` にだけ 9.1 の修正を当て、再現と同じ手順を行いました。

| 段階 | 結果 |
| --- | --- |
| 拡張機能だけが失敗する更新の後 | `atc-dev` のハッシュが D1 から D2 に変わった |
| 置き換えが失敗する更新の後 | `installing.json` が、失敗の前と同じバイト列で残った |
| `--status` | 「an install has not ended (installing the extension, …)」と「atc-dev is not the one in installed.json」で NOT COMPLETE（`atc-dev` を記録にないものとは言わない） |
| 再実行 | 完了した（`expect_complete`） |
| 完全な導入からの置き換えの失敗 | 今までどおり印は残らず、導入は完全なまま |

作業ツリーの `install.py` は変えていません。

### 12.4 VSIX で入れた隔離した環境での代表的な確認

このチェックアウトから、`install.py` で一時ディレクトリ（`--directory`、隔離した `XDG_STATE_HOME`、`--extensions-dir`・`--user-data-dir`）に入れ、その `atc-dev` で `vscode.py --installed` を動かしました（各ウィンドウの隔離したプロファイルに VSIX で入れた拡張機能。開発用の読み込みではない）。VS Code 1.142.0、Developer mode は有効のまま。

| 段階 | 結果 |
| --- | --- |
| 新規の導入 | 成功。状態ディレクトリは「made just now by `atc debugger state`」、`atc.executablePath` の値と再読み込みの案内を表示 |
| `--status` | complete |
| `vscode.py --installed --atc <atc-dev>` の `debug_in_the_window`・`stop_in_the_window`・`refusals_reach_the_terminal` | **3/3 成功** |
| 同じ版の更新 | 成功 |
| `--uninstall` | 成功。`atc-dev`・記録・ロック・専用のディレクトリを消し、隔離したプロファイルの一覧から拡張機能が消えた。状態ディレクトリと `atc.executablePath` は残すと表示 |
| 後片付け | 隔離した場所のプロセスは残っていない（`pgrep`）。利用者の `~/.vscode/extensions` に拡張機能はない |

実装担当の 7 件のうち、代表の 3 件だけを行いました。

## 13. NOT RUN と残る制限

**NOT RUN**

- 実装担当が報告した全体のテスト（`cargo test` の全体）、`check.py` の既定の 51 件、`vscode.py` の既定の 13 件、VSIX の環境の 7 件の全面的な再実行（指示どおり。代表だけを行った）。
- Windows のすべて（`install.py`、`editor.rs` の Windows の文言と引用、`vscode.py --installed`）。
- 実際の認証ダイアログを使う確認（R-B・R-E・R-C・R-F・R-D・R-J・S-G・S-H）、S-R の全体、R-J の模擬。
- 利用者の通常の VS Code（既定のプロファイル）への導入。Developer mode の変更、再ログイン、OS の再起動。
- F-1 の再現と製品の修正。ゾンビを残す 6 件。DBG3-C。OpenEditor・TUI の統合。master への merge、タグ、リリース。
- push の後の CI（push していない）。

**残る制限**

- 確認の直後に始まるセッション（承認済みの運用上の制限。完全な排他は保証しない）。
- F-1（個人利用の開始の前の必須の対応）と、その状態で道具が止まること（Y-1）。
- DBG3_DESIGN.md 12.7 のそのほかの制限（名前による動いているプログラムの確認、既定以外のプロファイル・Settings Sync・Insiders、`--uninstall` の後に残る拡張機能のディレクトリ）。
- `REMOVES_AFTER_RESTART = false` は変えていません。
