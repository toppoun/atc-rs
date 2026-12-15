# DBG1-WE: VS Code 拡張機能の独立レビュー R1

開発者向け。2026-12-15 の DBG1-WE（VS Code 拡張機能の Windows 対応、GDB の起動設定、Restart・終了通知・登録の寿命、Q-3・L-2、WD レビューの R-1・R-3〜R-5、WC-2 のテストの補助）の独立レビューの記録です。基準は `feat/interactive-debugger` の `458a96ebf6146484c46cea452199b095107e79f2` で、実装担当の変更は未コミットの状態で受け取りました。実装の記録は [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 17 章です。

## 1. 結論

| 項目 | 判定 |
| --- | --- |
| 総合評価 | **製品の必須の修正なし。コミットしてよい。** WE を完了とし、WF へ進む |
| 拡張機能の Windows 対応 | 状態ディレクトリ・ファイルの読み取り・パス・実行ファイル・GDB の起動設定は、契約（仕様 8.1・17.3〜17.6）どおり。保証の範囲の説明も実装を超えていない（3 章） |
| Restart・終了通知・登録 | 仕様 4.5・2.5 のとおり。古いアダプタから遅れて届く `onError`・`onExit` は、新しいアダプタの通知の判定に影響しない（4 章）。L-2 も契約どおり |
| Q-3 | 両側とも契約どおり。通常でないものを消せないときは、セッションを失敗として終える（5 章） |
| R-1・R-3・R-4・R-5 | 契約どおり。実機の `gdb_` テスト 18 件を再実行して成功（6 章） |
| WC-2 のテストの修正 | 妥当。追加の修正は不要（7 章） |
| 任意の改善 | E-1〜E-3（10 章）。どれも安全性に関わらないか、状態ディレクトリに書ける者だけが起こせるもの。E-4 は文書の訂正で対応した |
| 公開の条件 | 変えていない。`adapter::select` は Windows で GDB を選ばず、`REMOVES_AFTER_RESTART = false` |

レビューで変えたものは、拡張機能の回帰テスト 1 件の追加（4 章）と文書（12 章）です。製品のコードは変えていません。

## 2. 範囲と方法

範囲は WE の変更と、その影響が及ぶ経路です。WC・WD までの確認済みの基盤は、WE で変わった部分と、拡張機能からの使われ方だけを見ました。

- 読んだもの: `extensions/vscode/` の全体（`extension.js`、`lib/`、`test/`、`test-support/`、`package.json`、README）、`bridge.rs` の `NoticeReader`、`store.rs` の `read`・`is_regular_file`・`remove_entry`、`safe_file.rs` の読み取りの経路、`owner.rs` の `state_answer`・`collect`・`run`、`owner_windows.rs` の `state_directory`、`session.rs` の `notice`・`adapter_never_came`・`is_announced`、`adapter/gdb.rs`・`adapter/gdb_launch.py`・`adapter.rs` の差分、`platform/windows/host.rs` の `outside_of_session`、`job/tests.rs` の `children` と使われ方、`process.rs` の `with_number`・`open`、`editor.rs`・`cli.rs`・`commands/debugger.rs`・`tests/debugger_cli.rs`・`host/tests.rs`・`owner_windows_gdb_tests.rs`・`verify.yml` の差分、仕様 2.5・4・5・7・8・17 章、WC-4・WD のレビュー R1。
- 実行したもの: 8 章。すべて PowerShell から、kill-on-close の Job に自分から入るスクリプトで、期限を付け、出力をファイルに書いて実行した。拡張機能の追加の確認は、リポジトリの外に置いたテスト（`test-support` を使う）と、拡張機能の写しで行った。利用者の VS Code と状態ディレクトリには触れていない。

## 3. 拡張機能の Windows 対応と保証の範囲

### 3.1 状態ディレクトリ

| 要件 | 確認した実装 | 確認の方法 |
| --- | --- | --- |
| Rust 側のアクセス制御を使う | `atc debugger state` は `Store::open`（7.3 の DACL で作り、あるものは所有者・DACL・リパースポイントでないことを確かめ、直さない）と `check_store_for_tools` の後、`tool_path::of_existing` の形を返す。使えなければ `rejected` と理由。どちらも終了コード 0 | `the_state_directory_is_made_checked_and_reported_for_the_extension`（作成・形・繰り返し・非 ASCII・ジャンクションの拒否） |
| 拡張機能は DACL も場所も作らない | Windows の `openStateFor` は `atc debugger state` を実行して `adoptState` に渡すだけ。`adoptState` は、絶対パスであることと、その場所と `editors`・`requests`・`sessions` が `lstat` でディレクトリであること（ジャンクション・リンクはディレクトリにならない）を確かめ、何も作らない | `a state directory that atc names is taken as it is, without links`、`a state directory that atc refuses keeps the window from registering` |
| 確かめられない権限を確かめたとしない | コード・README・仕様 17.3・17.4 とも、非公開の根拠を atc の確認としている。公開したファイルの mode の確認は macOS だけ | 読解 |
| 版・欠損・拒否 | `ENOENT` は `atc.executablePath` の案内、JSON でない・版が違うは「この版と合わない」、`rejected` は atc の理由。どれも出力と警告の通知に出し、登録しない | 上のテストと `a window that cannot find atc says how to set it, and starts once it is set` |
| 設定の変更で古い監視・登録が残らない | 受信を始めた後は、設定が変わっても作り直さない（`check`・ホストは、そのつど設定を読む）。開けなかったときは何も作っていないので、残るものはない。`dispose` は監視・タイマー・登録を消す | 読解、上のテスト |

保証の範囲: 拡張機能が確かめるのは、atc が名前を返した時点で、その場所と中の 3 つがリンクでないディレクトリであることだけです。上位のディレクトリ（`%LOCALAPPDATA%\atc` など）がその後でジャンクションに置き換えられても検出しません（E-2）。その場合も、要求は `atc debugger check` が受け付けない（atc は `atc` がリパースポイントでないことを確かめる）ので、セッションは始まりません。

受信を始めた後で `atc.executablePath` を変えると、状態ディレクトリは前の atc が答えた場所のまま使い、`check` と `adapter-host` は新しい設定の atc を使います。状態ディレクトリは環境（`%LOCALAPPDATA%`）から決まり、atc の場所によらないので、同じ場所です。版が違えば `check` が「この版と合わない」と答えます。開いている最中の変更が失われることは E-1 です。

### 3.2 ファイルの読み取り

| 要件 | 確認した実装 |
| --- | --- |
| `lstat` と `fstat` による同一性 | `read`: `lstat`（`bigint`）→ 通常のファイルで 64 KiB 以下 → 開く（macOS は `O_NOFOLLOW`・`O_NONBLOCK` も）→ `fstat` で通常のファイルで 64 KiB 以下 → `dev`・`ino` が `lstat` と同じ → 64 KiB + 1 バイトまで読む → JSON |
| リンク・通常でないファイル・大きすぎるものの拒否 | `InvalidFile`。ファイルへのリンク、ディレクトリへのリンク（Windows はジャンクション）、ディレクトリ、`.`、65 KiB、壊れた JSON を両 OS のテストで確かめる |
| 一時的な失敗と恒久的な不正の区別 | `InvalidFile` 以外はそのまま投げる。`receive` は、前者なら `seen` に残して読み飛ばし、後者なら `seen` から外して次の確認（2 s ごと）で読み直す。今は読めないファイルは、Windows では共有なしで開いたままの別のプロセスで、macOS では mode 000 で作ってテストする |
| 確認から open までの置き換え | `fstat` の `dev`・`ino` が違えば、ただのエラー（今は読めない）にして、次の確認の `lstat` で区別する |

Windows の Node.js には `O_NOFOLLOW` がないので、確認と open の間に名前がリンクに置き換えられると、**リンク先を開くこと自体は防げません**。防いでいるのは、リンク先の内容を正しい記録として受け入れることです（`fstat` の同一性で拒否する）。仕様 8.1・17.4 と INVARIANTS 12 章の説明は、この範囲に収まっています。開いたものが通常のファイルでない場合は、同一性より先に種類で `InvalidFile` になりますが、そのとき名前は通常のファイルを持たないので、次に読んでも同じ判定になり、違いは生じません。名前を置き換えられるのは、状態ディレクトリに書ける者（同じ利用者・SYSTEM・Administrators）だけです。

### 3.3 パスと実行ファイル

| 項目 | 結果 |
| --- | --- |
| `path.relative` による対応 | `contains`: `relative` が空か、絶対パスでも `..`・`..\` で始まるものでもない。`..lib` のような名前は中として扱う。最も内側のフォルダを選ぶ |
| 大文字小文字 | Windows の `path.relative` は大文字小文字を区別しない。VS Code の小文字のドライブ文字（`c:\`）も同じ場所になる。未保存の確認も `samePath` で同じ規則になり、以前の完全一致では見逃していた、小文字のドライブ文字で名づけられた文書を検出する |
| 別ドライブ・似た名前 | `relative` が絶対パス・`..\abc` になるので含めない（単体テスト） |
| ジャンクション・`subst` | 登録のフォルダは `realpathSync.native`（ジャンクションも `subst` も実体のパスになる）で、画面のパスは `join(フォルダの表示, relative(実体, Contest))`。`gdb` の `problem` は `path.win32.relative(画面のパス, Contest) !== ""` なら拒否し、実体のパスを開き直すよう書く。ジャンクションはテスト、`subst` は別ドライブの形の単体テストで確認（`subst` の実物は NOT RUN） |
| System32 を cwd にすること | 妥当。ホストの cwd はセッションの外でなければならず（ホストが拒否する）、atc のある場所にすると atc の置き換えを妨げる。libuv は名前だけのプログラムを先に cwd で探すので、管理者しか書けない場所が安全。`SystemRoot` がなければホーム（同じ利用者しか書けない）。ホスト自身も `outside_of_session` で確かめる |
| 同じ atc | `state`・`check`・`adapter-host` は、どれも `atc.executablePath`（`scope: machine` なので Workspace の設定は効かない）を、同じ cwd と同じ `PATH` で解決する。途中で設定が変わった場合は 3.1 |
| macOS への影響 | `contains` は posix の `relative` で大文字小文字を区別し、以前の前方一致と同じ結果になる（`/` のフォルダも同じ）。lldb-dap のホストの cwd はセッションのまま。`runAtc` は macOS では cwd を指定しない（以前どおり） |

### 3.4 GDB の起動設定

17.6 の設定そのものを、Windows の `the launch configuration is the one of the adapter that atc asked for` と両 OS の `GDB launches main.exe …` が完全一致で確かめています。

- `program` は `<セッション>\program\main.exe`、`args` は `< "<セッション>\input" > \\.\pipe\atc-debugger-<id>-out 2> \\.\pipe\atc-debugger-<id>-err`。実機の `gdb_` テストの `redirections`（すべてのパスに空白を含む一時ディレクトリ）と同じ形で、WD で確かめた文字列の契約と一致する。入力のパスは引用符で囲む。`"` は Windows のパスに使えず、GDB が特別に扱う `\"` も生じない（閉じる引用符の前は `\input`）。パイプ名は `pipe_name` と同じことを、テストが Rust のソースで照合する。
- プログラムの `cwd` は要求の `contestDirectory`（ツール用のパス）。`env`・`sourceMap`・`stopAtBeginningOfMainSubprogram` はない。
- ホストの cwd は `systemDirectory()`、`--start` は `starts + 1`。
- lldb-dap の設定は以前と同じ（`program`・`launchCommands`・`sourceMap` の条件）。

## 4. Restart・終了通知・登録の寿命

| 要件（仕様 4.5・2.5） | 確認した実装 |
| --- | --- |
| `restart: true` で `restartRequested` を送る | `terminate`・`disconnect` の `restart === true` で `replaced` と `session.replacing` を立てて送る |
| 同じアダプタの後続の `disconnecting` を抑制する | `replaced` の後は、そのトラッカーの要求を何も通知しない |
| 古いアダプタの終わりで新しいアダプタの登録を消さない | Restart 中の `onDidTerminateDebugSession` は 20 s のタイマーを置くだけ。VS Code は、古いアダプタを止める処理の中で終わりを伝え、その後で次のアダプタを作る（VS Code の実装の読解による。実機での確認は WF） |
| 20 s の期限 | `RESTART_LIMIT = 20000`。`describe` がタイマーを止める。期限が来れば `starts + 1` で `ended` を送り、登録を消す |
| `stop.json`・セッションの消失・確かめられない場合 | `describe` は例外にする（4.1）。0.2 s ごとの確認は、確かめられた場合だけ `stopDebugging` を呼ぶ |
| `onError`・`onExit` の後の `terminate`・`disconnect` を通知しない | トラッカーごとの `failed` |
| 正常な Stop の通知を維持する | `onWillReceiveMessage` は要求を送る前に呼ばれるので、`disconnecting` はホストの終わり（Windows の VS Code はホストをプロセスツリーごと終わらせる）より先に出る。後の `onError`・`onExit` は取り消さない |
| 異常終了を後から正常な Stop に変えない | 上の抑制。`failed` の後の Restart も `restartRequested` にしないので、次の `describe` はセッションを知らずに例外になり、失敗として終わる |

**古いアダプタから遅れて届く `onExit`・`onError`**: `failed`・`replaced`・`start` はトラッカーごとの変数で、セッションで共有するのは `replacing` と `starts` だけです。`replacing` は、`replaced` の後の古いトラッカーから立つことはなく、`describe` が下ろします。したがって、遅れて届いた古いアダプタの失敗は、新しいアダプタの通知の判定にも、2 回目の Restart にも、Restart の期限にも影響しません。リポジトリの外のテストで次の 4 つを確かめました。

1. 新しいアダプタが動いた後で古いアダプタの `onError`・`onExit` が届いても、新しいアダプタの Stop は `disconnecting`（start 2）になる。
2. その後の 2 回目の Restart は `restartRequested`（start 2）になり、次のアダプタは `--start 3` になる。
3. 古い終わりで置いた期限のタイマーは、新しいアダプタのセッションを終えない（期限を 100 ms にして 400 ms 待つ）。
4. `describe` で停止の確認ができない（`isAskedToStop` が `undefined`）場合も、L-2 のとおり `ended`（start 1）を送って片付く。

既存のテストは、古いアダプタの終わりを次のアダプタの前に置いていて、遅れて届く順番を直接は確かめていませんでした。1 を `receiver.test.js` の回帰テスト `a late failure of the replaced adapter changes nothing for the next one` として加えました（製品は変えていない）。`failed` をセッションで共有して `describe` で下ろす変異を拡張機能の写しに入れると、このテストだけが失敗し、既存の 30 件は成功することを確かめました。

### 4.1 L-2

- `describe` が例外になると、来なかったアダプタの番号 `starts + 1` で `ended` を送ります。所有者は、受付の後（`Requested`・`Claimed`）でも Restart の隙間（`is_replaced` の `Attached`・`Between` で、番号が 1 つ次 = `is_announced`）でも、`adapter_never_came` で終えます。今の番号で送ると、`Between` では古いアダプタの通知として無視されるので、+1 が正しい。
- 登録（`sessions` の項目）、0.2 s ごとの停止の確認、Restart のタイマーは `forget` で消え、後から届く `onDidTerminateDebugSession` は何もしません。`startDebugging` が後から失敗を返しても `startFailed` を足しません。
- `Notices.send` はすべての例外を自分で受けるので、セッションのディレクトリが消えていて公開に失敗しても、`forget` は実行されます（`an adapter that is refused leaves nothing of the session behind` の `removed`）。

## 5. Q-3

| 要件 | 結果 |
| --- | --- |
| 通常のファイルでない通知をたどらない | 所有者: `read` はリンクをたどらない開き方で失敗し、`is_regular_file`（`symlink_metadata`。Windows ではリパースポイントの属性も見る）で判定する。`remove_entry` は、ディレクトリなら中ごと（cap-std の `remove_dir_all` はリンクをたどらない）、それ以外は `remove_file_or_symlink`（Windows のディレクトリへのリンク・ジャンクションもリンクだけを消す）。リンク先が残ることをテストで確かめる |
| 以後の処理が永久に止まらない | 読み飛ばして番号を進める。リンク・ジャンクション・ディレクトリ（Unix は FIFO も）の後の通知を読むことをテストで確かめる |
| 一時的に読めない通常のファイルを消さない | 通常のファイルなら消さず、番号を進めずに止まる（`a_notice_that_cannot_be_read_for_a_moment_is_read_later`） |
| 番号を誤って進めない | 進めるのは、通知（または完全だが通知でない通常のファイル）を消した後と、通常でないものを消した後だけ |
| 不正な通知を Stop・Restart の根拠にしない | 読み飛ばしたものは通知として数えない |
| 欠番・競合 | 拡張機能は `EEXIST` のときだけ次の番号に書き、ほかの失敗では番号を使わない。Windows の `linkSync` は、名前がディレクトリやリンクでも `EEXIST` になることをテストで確かめる |

**通常でないものを消せない場合**: `remove_entry` の失敗は `read` の失敗になり、所有者の `collect` の失敗（「the files of the debug session cannot be used」）として、セッションを失敗として終えます。永久に止まることも、成功として扱うこともありません。同じ回に読んで消した前の通知はそのとき失われますが、終わり方は失敗です。以前からの「通知でない通常のファイルを消せない」場合と同じ扱いです。

**通知が失われる場合（E-4。文書を訂正）**: 通常のファイルでないものが番号 N を占め、拡張機能がまだ N に書いていないうちに所有者がそれを消して先へ進むと、その後で拡張機能が N に書いた通知は読まれません。そのようなものを置けるのは状態ディレクトリに書ける者だけで、失われるのは Stop・Restart の根拠になる通知なので、判定は失敗の側に寄ります。仕様 17.8 の「後の通知が失われません」に、この場合を除くことを書き加えました。

## 6. R-1・R-3・R-4・R-5

### 6.1 R-1: 起動フックの多重の防御

- 印は `install` の最後の手順（`new_thread.connect` の後、`return launch` の直前）で `setattr(gdb, MARK, session.nonce)` として置く。単体テストが、ほかの手順より後であることを確かめる。
- 引数は `-nh -q -x <フック> -ex <確認> -i=dap`。GDB は `-x`・`-ex` を順に実行してから DAP を読む。
- 確認は `python exec("…")` で、`try` の中で `gdb` の印と `os.environ['ATC_DEBUGGER_NONCE']` を比べ、違う・ない・例外なら `os._exit(9)`。フックの `unset environment` はプログラムの環境だけを変え、GDB の `os.environ` は変えない。`import os` は `try` の外だが、Python は起動時に `os` を読み込んでいて失敗しない。引数の引用（Rust の `Command` と GDB の引数の解析）は実機で通る。
- 実機: 設置の失敗のテストが 9 通り（文法の誤り・例外・nonce なし・セッションなし・印なし・別の要求の印・ファイルがない・ディレクトリ・共有なしで開かれていて読めない）のすべてで、GDB が 9 で終わり、DAP に一度も答えず、`launched` がなく、`main` に着かないことを確かめる。レビューでも成功。
- 16 進の包み（設置の失敗で 9）と、ホストがフックを読み取り共有だけで開いたまま起動することは変わっていない。

### 6.2 R-3: 機能の確認の取消

`probe` は `runner::execute_with_cancel_in` を使います（`runner.rs` は変更なし）。上限は `PROBE_TIMEOUT = 20 s` のまま。取消は `io_error_is_clean_cancellation` で `DebuggerError::Cancelled` に、それ以外は従来の失敗になります。runner はプロセスツリーを終わらせて待ってから戻ります。`is_cancelled` は `start_with` の Ctrl+C の判定です。テストは応答しない偽の GDB（g++ で静的にリンク）で、取消が上限の半分より前に戻ることと、戻った後で実行ファイルを消せること（Windows は実行中のファイルを消させない）を確かめます。レビューでも成功しました。

### 6.3 R-4: cwd の照合

`outside_of_session` は、作業ディレクトリとセッションのディレクトリをどちらも `fs::canonicalize` し、成分ごとの `starts_with` で比べます。どちらかを正規化できなければ「外だと示せない」として起動しません。ホスト自身の cwd（手順 1）とアダプタの cwd（手順 4）の両方に使います。`canonicalize` は大文字小文字・8.3 の名前・ジャンクション・`subst` を実体のパスにするので、同じ表現で比べられます。テストは大文字小文字・ジャンクション・存在しないディレクトリを、ホスト自身とアダプタの両方で確かめます（`subst` の実物は NOT RUN）。

### 6.4 R-5: 失敗の後の続行の防止

`fail` は、記録（`failed`）とメッセージを最善を尽くして一度だけ書き、成否に頼りません。そのうえで、プロセスが番号と生成時刻で特定され、`TerminateProcess` が受け付けられた場合だけ戻り（GDB の中で止めたまま）、それ以外は `os._exit(9)` で GDB を終わらせます。経路ごとに確かめました。

| 経路 | 結果 |
| --- | --- |
| プログラムができた時点（`created`）で特定できない | `fail(…, None)` で GDB が 9 で終わる |
| `created` で `launched` の公開に失敗 | 特定したプロセスを終わらせる。受け付けられなければ 9 |
| `main` の `Gate.stop` で特定に失敗 | 例外 → `fail(…, identify())` も失敗 → 特定なしの `fail` → 9 |
| `go` の拒否・期限・所有者の消失・別の要求・別のプロセス | 今のプロセスを終わらせる。受け付けられなければ 9 |
| `fail` の中の例外 | 公開・書き出し・`end` はそれぞれ `try` の中にあり、終了の判断はその後で必ず行う |

`OpenProcess` と `failed` の公開の二重の障害は、新しい実機テストが製品のフックに注入し、特定できない場合と終了できない場合の両方で、GDB が 9 で終わり、`failed` がなく、プログラムが `main` に着かないことを確かめます。GDB の終了は回収の証明にしていません。製品は、ホストの記録した終了コードと（あれば）`failed` で失敗と判定し、回収は従来どおり Job と台帳で決まります。テストは Job を使わないので、プログラムの終わりは観測であって保証ではないと明記しています。`main` より前の初期化・コンストラクタの扱い（仕様 5.3）は変わっていません。

## 7. WC-2 のテストの修正

`children` は、スナップショットで親の番号を持つプロセスを集めて `Process::with_number` で開き、親より前に生成されたものを除き、開けないものは標準エラーに書いて除きます。

- 親の番号の再利用: 呼び出し元は、親のハンドル（`held`・`start_process`）を持ったまま `children` を呼びます。Windows はハンドルが残るプロセスの番号を使い直さないので、親より後に生成され、その番号を親とするプロセスは本当の子だけです。親より前のもの（WD レビュー 6 章の Discord）は除かれます。
- 開けない本当の子を除くことで、元の回帰テストが不当に成功しないか: 子はテストの補助が同じ利用者・同じトークンで作るので、`PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE` で開けない理由がなく、作成の途中で止められたプロセスも、オブジェクトが残る間は開けます。開けないのは、番号を受け継いだ他人のプロセスです（以前は `unwrap` でテストが失敗していた）。残る理論上の穴は、親と子の生成の間にシステムの時計が戻った場合だけで、無視できます。追加の修正は不要と判断しました。
- 無関係なプロセスを終了しない: このリストは `wait`・`has_ended`・`exit_code`・`job.contains` に使うだけで、終わらせるのは Job の一員だけです（`job.end`）。
- 製品の変更とは別のコミットにしました（13 章）。

## 8. テストと検証

すべて PowerShell から、kill-on-close の Job に先に入るスクリプトで、期限を付け、出力をファイルに書いて実行しました（2026-12-15、この PC、Windows 11 26300、Node.js 24.12.0、GDB 17.2、GCC 16.1）。

| 検証 | 結果 |
| --- | --- |
| `node --test`（`extensions/vscode`、Windows） | 実装の 43 件がすべて成功、飛ばしたものなし。レビューで 1 件を加えた後は 44 件すべて成功 |
| リポジトリの外のテスト（4 章の 1〜4、E-1） | 4 件成功。E-1 を再現 |
| 変異（拡張機能の写しで 1 件） | `failed` をセッションで共有し `describe` で下ろす → 加えたテストだけが失敗 |
| 関係する単体テスト（`bridge`・`editor`・`adapter`・`store`・`platform::windows::host`・`platform::windows::job`） | 成功 75、無視 5（子プロセス用の補助） |
| `tests/debugger_cli.rs` | 2 件成功（`state` を含む） |
| 実機の `gdb_` テスト（ビルドした `atc.exe`、`ATC_TEST_GDB_ROUNDS=1`） | 18 件と補助 1 件がすべて成功（46 s） |
| 全体のテスト（`cargo test --locked --all-features --no-fail-fast`） | 単体テストは成功 2783、失敗 0、無視 50。結合テストはすべて成功。今回は既知の Watch・TUI のテストも失敗しなかった |
| `cargo fmt --all -- --check`・`cargo check --locked --all-features` | 成功（警告なし） |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告 12 件は、すべて変更していないファイル（`commands/watch_tui.rs`・`stress.rs`・`tui/view.rs`・`workspace.rs`・`commands/stress.rs`）の既存のもの |
| `aarch64-apple-darwin` 向けの `check`・`clippy`（`--all-targets --all-features`。C コンパイラの代わりを使う） | 成功。`check` の警告は macOS だけの既存の `settings_store.rs:223` だけ、`clippy` はそれと上の 12 件。デバッガのコードに警告はない |
| `git diff --check`（新しいファイルを含む） | 成功 |

Node.js のテストについて:

- 製品の経路を通る: テストは `receiver.activate`（`extension.js` と同じ入口）から `openStateFor`・`Receiver`・`protocol`・`adapters` をそのまま使います。偽物は VS Code の API と atc の答えだけです。atc は実際に子プロセスとして起動され（`execFile`。Windows では System32 の cwd）、ファイルは実際の状態ディレクトリの形で読み書きされます。
- 偽の atc: Node.js の写し（リンクではない。macOS では APFS の複製）を `atc(.exe)` にし、`NODE_OPTIONS=--require "<fake-atc.js>"` で先に読ませます。両 OS で同じ仕組みで、`.cmd` もシェルも使いません。
- `NODE_OPTIONS` の範囲: テストのファイルごとの子プロセスの `process.env` に置くだけで、`node --test` の親や、ほかのテストのファイルには及びません。製品のコードは `NODE_OPTIONS` を使いません。先に読ませるファイルは、`ATC_FAKE` があり、最初の引数が `debugger` の場合だけ答えます。
- macOS で飛ばす 3 件（大文字小文字、atc が見つからない窓の再開、`state` の拒否）は、どれも Windows だけの規則です。共通のテストは飛ばしていません。
- CI: Windows・macOS の両方で、Rust のテストの後に Node.js 22 と `node --test` を `if: ${{ !cancelled() }}` で実行します。Rust の手順と既存の検証は変えていません。

`%TEMP%` の `atc-extension-*` は、レビューの前後とも 133 個で（WA の時点のもの。消していない）、レビューの実行は何も残していません。

### NOT RUN

- macOS での `node --test`（41 件の実行と 3 件の飛ばしの見込み）と Rust のテスト、macOS 実機の回帰。CI は push の後で、待っていない。
- 実際の VS Code での拡張機能から GDB までの経路（WF）。`subst` の実物、OS の再起動・休止状態、管理者としての実行、負荷の下の Restart。
- 変異 15 件の再実行、WC・WD の大規模な実測（指示による）。

## 9. macOS への影響

macOS の動作は、仕様 17.13 のとおり、次の共通の変更を除いて変わっていません [コード]。

- `NoticeReader`: 通常のファイルでない通知を読み飛ばす（以前は永久に止まった）。読めない通常のファイルの扱いは同じ。Unix の FIFO もテストに含む。
- 拡張機能: 状態ディレクトリの作り方・確かめ方、ホストの cwd、lldb-dap の設定、`runAtc` の cwd は同じ。`read` の `lstat`・`fstat` の照合、通知の名前が使われていれば次の番号に書くこと、`onError`・`onExit` の後の抑制、L-2、停止を確かめられないときの扱い、読めない要求の読み直しが加わった。どれも安全側の変更。
- `atc debugger state` は macOS でも動き、`Store::open` の場所（正規化しないパス）を返す。macOS の結合テストの期待値（`<temp>/state/atc/debugger`）はこれと合う。拡張機能は使わない。

macOS でのテストの実行は NOT RUN です（CI と WF の実機）。

## 10. 必須の修正と任意の改善

製品の必須の修正はありません。

| 番号 | 内容 | 時期 |
| --- | --- | --- |
| E-1 | `activate`: 最初の `atc debugger state` が終わる前に `atc.executablePath` を変えると、その変更は進行中の処理にまとめられ、処理が失敗しても新しい設定で開き直さない。窓は、次の変更か再読み込みまで要求を受け付けない（リポジトリの外のテストで再現）。安全性には関わらない。開き終えた後で、使った設定と今の設定が違えば開き直すのが簡単 | 任意（WF 以降） |
| E-2 | `adoptState` は、atc が返した場所の上位がジャンクションに置き換えられたことを検出しない。登録は別の場所に書かれるが、要求は atc の `check` が拒否するのでセッションは始まらない。`realpathSync.native(場所)` が返された場所と（大文字小文字を除いて）同じことを確かめれば、開く時点の置き換えは検出できる。`%LOCALAPPDATA%` に書ける者（同じ利用者・管理者・7.3 のアプリ用の SID）だけが起こせる | 任意 |
| E-3 | `Receiver.start()` が途中で失敗すると（Windows では登録の置き換えが、ほかのプログラムの一時的な共有違反で失敗しうる）、その窓は再読み込みまで要求を受け付けない。macOS でも以前からの構造。恒久的に読めない要求は、2 s ごとに読み直してログに 1 行書く | WF で観測 |
| E-4 | 仕様 17.8 の「後の通知が失われません」は、通常でないものを所有者が先に消した場合を除く（5 章） | 文書を訂正済み |

## 11. WF への申し送り

| 事項 | 段階 |
| --- | --- |
| 実際の VS Code で 2・4・5 章の全経路（拡張機能から GDB まで）。Restart の終わりと次のアダプタの順番（4 章）を実際の VS Code で確かめる | WF |
| `tools/debugger-check` の Windows 対応（`common.py` は `adapters.configuration` の `place` に `session` を渡していない。`gdb` ではパイプ名に要る） | WF |
| 統合ターミナルを閉じた場合、通常の VS Code での Extension Host の異常終了 | WF |
| S-8 と N-5 の VS Code に固有の部分を実際の VS Code で | WF |
| 負荷の下の Restart（`REPLACEMENT_LIMIT` との余裕） | WF |
| R-2（`gdb.json` の中身の同一性）、Q-2 | WF |
| macOS の Node.js・Rust のテストと macOS 実機の回帰（9 章の共通の変更） | WF（CI は次の push） |
| GDB 18.1・GCC 16.2（導入は別に承認を得る） | WF |
| 再起動・休止状態からの復帰と C-8（OS の再起動は別に承認を得る） | WF |
| 以前から残っている macOS のテスト固有の競合（`a_program_that_ends_with_its_host_shows_no_exit_code`。WC-3B-2 レビュー 7 章の修正案） | WF |
| E-1〜E-3 | WF 以降（任意） |
| `adapter::select` で GDB を選ぶこと、`REMOVES_AFTER_RESTART` | WF の後、利用者の判断。一般の利用者向けの Windows の開始は、それまで無効のまま |

## 12. 文書

- この記録を作りました。
- [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md): 冒頭と 11 章の WE の行に完了を、17.8 に E-4 の訂正を、17.10 にレビューで加えたテストを書き、17.16 にこのレビューの要約を加えました。
- [DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md)、[内部文書の索引](../README.md) に、WE の完了とこの記録を加えました。
- INVARIANTS・ARCHITECTURE・利用者向けの文書は、実装担当の更新のままで、レビューの結果と食い違いがないので変えていません。

## 13. コミット

- `test: count only real children in the job test helper`（WC-2 のテストの補助 `children` だけ。`job/tests.rs`）
- `feat: support Windows debugging in VS Code extension`（WE の実装、レビューで加えたテスト、この記録と文書の更新）

通常の push まで行い、CI の完了は待っていません。WF への着手、一般の利用者向けの有効化、merge、force push、リリース、管理者としての実行、OS の再起動・設定の変更は行っていません。
