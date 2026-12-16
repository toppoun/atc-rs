# DBG1-WF: Windows 実機検証の独立レビュー R1

開発者向け。2026-12-16 の DBG1-WF（Windows 実機の総合検証、前回の CI の改行の修正、F-1〜F-4、R-2、E-1〜E-3、`tools/debugger-check` の Windows 対応、実機テストの修正）の独立レビューの記録です。基準は `feat/interactive-debugger` の `88597768786ae3ba9f49dfe6b38bfefa76692d71` で、実装担当の変更は未コミットの状態で受け取りました。実装の記録は [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 18 章、検証の記録は [DBG1_WF_WINDOWS_RESULTS.md](DBG1_WF_WINDOWS_RESULTS.md) です。範囲は WF の Windows 側で、macOS 実機の回帰は後続です（8 章）。

## 1. 結論

| 項目 | 判定 |
| --- | --- |
| 総合評価 | **製品の必須の修正なし。コミットしてよい。** WF の Windows 側をレビュー済みとし、macOS 実機の回帰へ進む |
| F-3（GDB の無応答からの復旧） | 原因の実測と GDB 17.2 の DAP のコードの読解は妥当。復旧は、予告のあるアダプタの、確かめた記録のプログラムだけを、番号・生成時刻・Job の一員を確かめたハンドルで 1 回だけ終わらせ、期限・回収の証明・終わり方の判定を変えない（3 章） |
| F-4（Restart の連続操作） | 保留の条件・判定は指示の組み合わせどおりで、明示的な Stop と atc からの中断を Restart にしない。保留した通知は「通知は要求より先」の前提の例外だが、先に判定された場合は予告のない終わりになり、安全側（4 章。仕様に追記した） |
| 残る VS Code の制限 | Restart の連続操作の後に VS Code 自身がセッションを終えること、完全に固まった GDB の Restart の後にツールバーが残ることは、どちらも安全側。後者はウィンドウの再読み込みで通常の操作に戻ることを確かめた（7.3） |
| CI の改行・F-1・F-2・R-2・E-1〜E-3 | 契約どおり。期待値は弱めていない（5 章） |
| 検証の道具・テストの修正 | プロセスの操作は番号・生成時刻・実行の Job の一員の確認つき。テストの修正は期待値を弱めていない（6 章） |
| 任意の改善 | O-1〜O-3（10 章）。どれも製品の安全性には関わらない |
| 公開の条件 | 変えていない。`adapter::select` は Windows で GDB を選ばず、`REMOVES_AFTER_RESTART = false`。DBG1 の完了は記録しない |

レビューで変えたものは文書だけです（11 章）。製品のコードとテストは変えていません。

## 2. 範囲と方法

範囲は WF の変更と、その影響が及ぶ経路です。WA〜WE の確認済みの基盤は、WF で変わった部分と、そこからの使われ方だけを見ました。過去の測定と変異テストは、指示どおり全面的には繰り返していません。

- 読んだもの: 差分の全体（`owner.rs`・`owner_windows.rs`・`platform/windows/job.rs`・`host.rs`・`adapter/gdb.rs`・`adapter/gdb_launch.py`・`commands/debugger.rs`・各テスト、`extensions/vscode/lib/`・テスト、`tools/debugger-check/`、`.gitattributes`、文書）。照合のために `session.rs` の `is_dismissed`・`notice`・`disconnected`・`adapter_finished`・`outcome`、`owner.rs` の `collect`、`process.rs` の `open`・`from_handle`、`lock.rs` の `is_locked`、仕様 2.5・4.5・18 章、GDB 17.2 の DAP の Python（MSYS2 の `share/gdb/python/gdb/dap` の `launch.py`・`threads.py`・`server.py`）。
- 実行したもの: 7 章。すべて PowerShell から、kill-on-close の Job に自分から入るスクリプトで、期限を付け、出力をファイルに書いて実行した。実際の VS Code の確認には、作業ツリーの写しで `adapter::select` の 1 行だけを変えた検証用ビルドを、リポジトリの外の作業用のディレクトリで、別の target ディレクトリに作って使った（記録や DAP のログの追加はしていない）。利用者の VS Code・設定・状態ディレクトリには触れていない。

## 3. F-3: GDB の無応答からの復旧

### 3.1 原因の確認

- 実装担当の実測（atc なしの GDB で `threads` を送ると 20 回中 2 回 `terminate` に答えない、送らなければ 40 回すべて答える。atc の経路の実機テストで、復旧を外すと負荷ありで 20 回中 8 回答えない）は、記録の数値と手順が対応しており、分母も区別されています。
- GDB 17.2 の DAP の Python（MSYS2 の `share/gdb/python/gdb/dap`）を読んで確かめました [コード]。`launch` は `_do_launch`（`run`）を `send_gdb` で GDB のメインスレッドに投げて待たない（`launch.py`）。`threads` は `on_dap_thread` でない要求なので、DAP のスレッドが `send_gdb_with_response` でメインスレッドの答えを待つ（`server.py`）。`terminate` 自体もメインスレッドの `kill` で、DAP のスレッドが前の要求を待っている間は読まれない。`gdb.post_event` で投げた処理をメインスレッドがまとめて取り出して順に実行する点（`run_on_main_thread`）は GDB の C++ の側で、ここでは読んでいない [推定のまま]。観測（`run` と同じ回に取り出された `threads` だけが止まる、止まったプログラムでは起きない、ログを有効にすると起きにくい）と矛盾しません。
- 「GDB の `kill` の `ContinueDebugEvent` の失敗（error 87）は原因ではない」は、DAP のログで毎回起き、答えのある回にも起きていることから妥当です。

### 3.2 復旧の処理（`end_programs_left_running`・`Job::end_member`）

| 観点 | 判定 [コード] |
| --- | --- |
| 予告がある場合だけ | `Session::is_dismissed` は、現在のアダプタに `is_replaced`（Restart の予告）か `is_disconnected`（`disconnecting`）があるときだけ真。`ended` だけでは真にならない。予告の前・別のアダプタには何もしない |
| 2 s の期限 | 予告を初めて見た時刻を `Permitted.dismissed` に 1 回だけ記録し、そこから 2 s。予告の時刻ではなく所有者が見た時刻なので、最大で 1 回の見回り（約 20 ms）だけ遅れる |
| 現在の実行世代のプログラム | `Permitted` は世代ごとで、`program` は Q-1 の `check_program` が nonce と Job の一員を確かめて `Ok` にした記録だけ。確かめられなかった記録・別の要求の記録は終わらせない |
| PID・生成時刻・Job | `end_member` は番号で開き、生成時刻を含む `ProcessId` が記録と同じで、`IsProcessInJob` でその世代の Job の一員であることを、開いたハンドルで確かめる |
| 確かめたハンドルで終わらせる | `TerminateProcess` は確かめたハンドルに対して呼ぶ。番号で開き直さない |
| 別の世代・無関係なプロセス | 世代の Job ごとに別の `Job`。GDB・ホスト・プログラムの子は対象にしない |
| 繰り返さない | `ended` を先に真にしてから 1 回だけ試す。失敗しても再試行しない |
| 確認不能なものを終わらせない | 開けない・生成時刻が違う・Job の照合の失敗・ロックの確認の失敗（`is_locked` が `Ok(true)` でない）は、どれも何もしない |
| 期限を延ばさない | Session の期限（Restart 20 s・`disconnect` 10 s・交代 5 s）には触れない。処理はシステムコールだけで待たない |
| 終了コードの混同 | 復旧は予告の後だけなので、GDB が送る `exited`（終了コード 1）は、Restart なら `is_replaced` で無視、Stop なら `disconnect_by` があるので「終わらされた」と表示される（`session.rs` の `Exited`）。通常の終了コードとしては表示されない |
| 終了理由と回収 | 復旧はプログラムを終わらせる指示だけで、終わりの証明は従来どおり台帳（`Proof`）。プログラムの終わりも GDB の終わりも証明にしない |
| 古い Job の証明の前に次の世代 | `collect_settling` と `session.rs` の `settled` は変わっていない。次の世代は古い Job の証明の後だけ |
| 完全に固まった GDB | 復旧はプログラムを終わらせるが GDB は答えない。Restart の期限（20 s）でセッションを終え、`finish` の有限の終了処理が Job を終わらせて証明する（実装担当の実機の確認 22.8〜22.9 s。このレビューでも 23.0 s・22.9 s で完全回収。7.2・7.3） |

決定的なテストは `Job::end_member` の単体テスト（生成時刻の違うもの・別の Job の一員を終わらせない、記録のものだけを終わらせる）です。所有者の側の条件（予告・2 s・1 回・確かめた記録・ロック）は、無視される実機テスト `gdb_a_terminate_soon_after_the_run_started_is_answered` だけが通します。コードは短く上の表のとおりなので必須とはしませんが、決定的なテストを加えるのが望ましい（O-1）。

## 4. F-4: Restart の連続操作

### 4.1 保留の条件と判定 [コード]

| 観点 | 判定 |
| --- | --- |
| Restart で始まった GDB のアダプタだけ | `byRestart` は `describe` で、直前の Restart の予告（`replacing`）か重なった Restart（`overlapped`）があったときだけ真。`isReplacedByRestart` は `gdb` だけ真 |
| `terminate` の前の、`restart` のない最初の `disconnect` だけ | `restart === true` の要求は先に Restart として扱われる。`terminate` が先に来ていれば `disconnecting` は既に送られている。`terminated` イベントの後もすぐ Stop |
| 同じセッションの次のアダプタ | 保留はセッション（atc のセッション 1 つ＝VS Code のデバッグセッション 1 つ）ごとに 1 つ。`explain(true)` は `describe` の中だけで、保留したアダプタが現在のアダプタ（`dismissal.start === session.starts`）の場合だけ |
| atc からの終了要求がない | `describe` は `stop.json`・ディレクトリの確認（確かめられなければ「求められた」扱い）の結果で `explain(session, !asked)` を呼び、求められていれば Stop を送ってから例外にする。次のアダプタは起動しない |
| 既存の Restart の文脈 | `replacing` と `overlapped` は `byRestart` に合わせるだけで、`restartTimer`・`ended` の扱いは変わらない。保留中に同じアダプタへ `restart: true` が来れば、従来どおりすぐ `restartRequested`（後の重複は `session.rs` の `restart_announced` が無視する） |
| 次のアダプタだけでは許可しない | 拡張機能が送るのは従来と同じ `restartRequested` だけ。所有者は予告・番号の順・nonce・古い Job の証明・交代の期限を従来どおり確かめる（所有者と `session.rs` は変わっていない） |
| 明示的な Stop | VS Code の Stop は、GDB（`supportsTerminateRequest`）には `terminate` から送るので保留に入らない。Stop を 2 回押したときの `disconnect` も `terminate` の後。VS Code が `terminate` なしに `restart` のない `disconnect` だけを送る操作（切断など）は保留に入るが、次のアダプタは来ないので、GDB の終わり（`onError`・`onExit`）か 1 s で Stop として送られる。無視はされない |
| 保留中の atc の中断 | `stopIfAsked` が VS Code に止めさせ、`ended` か `onError`・`onExit` で Stop として送る。`describe` が来ても上のとおり起動しない |
| 保留中の異常終了 | `onError`・`onExit` の時点で Stop（`disconnecting`）を送ってから `failed` にする。`disconnect` は異常の前に受け取ったものなので、従来なら異常の前に送られていた通知と同じ。終わり方は WE の判定（仕様 2.5）どおり、ホストの記録が NTSTATUS の形なら Stop にならない。`Exited 1`・記録なしが予告で Stop に見えるのは、従来からの残る曖昧さ（2.5）と同じ |
| `onError`・`onExit` の後の抑制 | `failed` の後は何も送らない（保留の説明は `failed` の前）。古いアダプタの `onError`・`onExit` は、自分の `start` の保留だけを説明する |
| 古いアダプタ・タイマー | 保留のタイマーは `explain`・`forget`・次の `hold` で消える。次のアダプタのトラッカーは `describe` の後にしかできず、`describe` が先に古い保留を説明するので、保留が別のアダプタのものに置き換わることはない |
| 期限切れ・登録解除・例外 | 期限切れは Stop。`describe` の例外の経路では、例外の前に説明済み。`forget` はタイマーを消す。`Receiver.dispose`（窓を閉じる・再読み込み）だけはタイマーを消さない（O-2） |
| lldb-dap の `WithinAdapter` | `isReplacedByRestart("lldb-dap")` は偽で、保留に入らない。保留がなければ `explain` は何もしない。テスト `only GDB has an adapter that a Restart replaces` |

### 4.2 通知の時期の契約との関係

仕様 2.5 と `owner.rs` の `collect` は、「拡張機能は要求をアダプタへ渡す前に通知を書くので、原因は結果より先にある」ことを前提にしています。保留した `disconnect` はこの前提の例外で、アダプタへは先に渡り、通知（Restart か Stop）は後から書かれます。レビューでは次を確かめました [コード]。

- 所有者がアダプタの終わりを、保留の通知より先に判定した場合、その終わりは予告のない終わりとして判定されます（仕様 2.5 の 5〜7: エディタが終わっていなければ記録のまま、記録がなければ失敗）。Restart も Stop も付かないので、失敗を Stop や Restart として隠す方向には働きません。重なった Restart では、セッションが「プログラムが動く前に終わった」として終わる（F-4 の対応の前と同じ、安全側）。
- 実測では `disconnect` から次のアダプタの `describe` まで約 3 ms、GDB の終わりはそれより後で、26 回すべて Restart として伝わりました。順番の保証ではないので、負荷の高い環境で F-4 の対応の前の失敗に戻ることはありえます（安全側）。

製品の修正は要りません。この例外を仕様 2.5・4.5 と INVARIANTS に書き加えました（11 章）。

### 4.3 残る制限

- Restart を続けて押した後の VS Code 自身によるセッションの終了: VS Code の `restartSession` の構造によるもので、拡張機能の API では止められないという実装担当の分析（仕様 18.9）に同意します。atc は「エディタで終わった」か「プログラムが動く前に終わった」と表示し、どちらも完全回収で、明示的な Stop を無視せず、回収未確認を回収済みにしない。指示どおり、これ以上の方式の検討はしていません。
- 保留した `disconnect` のアダプタが、`describe` の直前に異常終了した場合、その終わりは Restart の一部として扱われます（`Between`）。VS Code が捨てたアダプタで、その Job は次の世代の前に従来どおり証明されます。通常の Restart の予告の後の異常終了と同じ扱いです。

## 5. そのほかの変更

### 5.1 CI の改行の修正

- `.gitattributes` の `src/debugger/adapter/gdb_launch.py text eol=lf` で、作業ツリーも索引も LF（`git ls-files --eol` は `i/lf w/lf attr/text eol=lf`）。`core.autocrlf=true` の取り出しでも LF になり、`include_str!` で埋め込む本体は同じバイトです。
- テストは、先に `BODY` が CR を含まないことを原因の分かる文言で確かめるだけで、R-1 の照合（印・失敗のコード・`install` の最後に印を置くこと）はそのままです。弱めていません。

### 5.2 F-1: `go` の読み取り

- `CreateFileW` は読み取りで、読み取り・書き込み・削除をすべて共有して開きます（atc の Rust の読み取りと同じ）。`restype` は `HANDLE` で宣言済み、失敗は `INVALID_HANDLE` で判定します。
- 2・3（ない）と 32（共有違反）だけを「まだない」とし、ほかのエラーは失敗です。待つ側は `go` の期限（10 s）と所有者のロックの確認を従来どおり続け、期限が過ぎれば失敗としてプログラムを止めます。
- 開いた後は `open_osfhandle` が失敗すればハンドルを閉じ、成功すれば `fdopen` の `with` がハンドルごと閉じます。`fstat` の通常のファイル・64 KiB 以下の確認、`json` の読み取り、nonce と `proceed is True` の確認は変わっていません。読めない・壊れた `go` は例外になり、`Gate.stop` が失敗として止めます。許可としては扱いません。
- リンクをたどる点は以前の `open` と同じです（状態ディレクトリの保護は所有者の側の契約）。

### 5.3 F-2: 出力の CR LF

- 行末の LF と CR LF を行の終わりとし、読み取りの区切りが CR と LF の間に来ても同じ表示になります（単体テスト）。単独の CR は従来どおり `\r` と表示します。
- 続きを待つバイト（文字の途中・行末の CR）は世代と一緒に覚え、別の世代の出力が来たとき・世代の終わり（`Expired`）・セッションの終わり（`Completed`）にその世代の行として表示します。次の世代の行には混ざりません。
- 表示だけの変更で、保持・切り捨て（8 MiB）・世代の判定は変わりません。macOS も同じコードを通り、行末の CR を次のバイトまで待つことだけが変わります（表示の遅れは次の読み取りまで）。
- 細部: 別のストリームの行が間に入ると、待っていた CR は次の行の先頭の `\r` として表示されることがあります（テストの期待値どおり）。表示だけの問題で、直す必要はありません。

### 5.4 R-2: GDB の同一性

- 所有者は、機能の確認の前に `gdb.exe` を読み取り共有だけ（書き込み・削除を共有しない）・リパースポイントをたどらずに開き、そのハンドルで `FileStamp`（ボリューム・ファイル番号・大きさ・更新時刻）を読み、確認が終わるまで開いておきます。確認したファイルと記録したファイルは同じです。
- ホストは、パスの形の照合の後に同じ方法で開いて比べ、違えば起動しません。比べたハンドルは `Suspended::create` の直後に放します（成功・失敗とも）。プロセスの実行イメージは作成の時点で決まるので、比べたファイルが起動されます。ハンドルは継承されません。
- 開けない・比べられない・違う場合は、どれも起動しない側です。
- 保証の範囲は `gdb.exe` だけで、DLL・GDB の Python・`gdbinit` を含むツールチェーン全体の保証ではないことが、仕様 18.4・INVARIANTS・モジュールの説明に正しく書かれています。
- 単体テストは、置き換え（同じ内容・同じ時刻の別のファイルを含む）・その場での書き込みの拒否と、開いている間の置き換え・削除・書き込みの拒否、読み取りの許可を確かめます。

### 5.5 E-1〜E-3

- E-1: `open` は使った設定がまだ今の設定かを返し、違えば（受け付けていなければ）開き直します。`opening` は 1 つだけで、開き直しは前の処理が終わった後です。テストで、開いている間に設定を変えても受け付けることを確かめています。
- E-2: `realpathSync.native` の結果と atc が返した場所を `path.relative`（Windows では大文字小文字を区別しない）で比べ、違えば拒否します。atc の `check` による拒否は残ります。
- E-3: `start` の各部分は作った順に `disposables` に入り、途中の失敗では `dispose` で登録のファイルまで消してから例外を返します。atc 以外の理由の失敗だけ、2 s から倍にして最大 60 s で開き直します。再試行のタイマーは `begin` の最初に消すので重複しません。`dispose` の後は、進行中の処理が終わっても受け手を作らず（`disposed`）、タイマーも置きません。設定の変更は受け手がないときだけ開き直します。
- テストは 2 件（E-1・E-3）と既存のテストへの E-2 の追加で、どれも製品の入口（`receiver.activate`）から通ります。

## 6. 検証の道具とテストの修正

### 6.1 `tools/debugger-check` の Windows 対応

- プロセスを終わらせる・止める・再開する・調べるのは `winproc.open_exact` だけで、番号で開いた後に、生成時刻が見たときと同じことと、実行の Job の一員であることを確かめ、そのハンドルで操作します。PID だけでは判断しません。
- 対象は `Watcher` が見つけた実行の子孫だけで、子孫の判定は「親より後に生成され、間に親の番号を受け継いだプロセスがない」ことで、番号の使い回しを除きます。Extension Host の強制終了も、登録の番号に生成時刻を付けて、実行の子孫であることを確かめてから終わらせます。
- `vscode.py` は何かを起動する前に kill-on-close の Job に入り、すべての待ちに期限があります。`Popen` の `kill` は、自分が起動したプロセスのハンドルを使います。利用者の VS Code はこの Job の外なので、終わらせる・止める対象になりません（このレビューの実行中も利用者の VS Code が動いていたが、触れていない）。
- 細部: `open_exact` は `JOB` が `None`（`join_job` を呼んでいない）のとき Job の確認を飛ばします。今の入口はどれも最初に `join_job` を呼ぶので影響はありませんが、確認できないときは何もしない方が安全です（O-3）。
- macOS の経路: `common.py` の変更は、Windows の分岐、`start_host` の cwd を `adapters.hostDirectory` から取ること（lldb-dap ではセッションのディレクトリで以前と同じ）、`configuration` に `session` を渡すこと（lldb-dap では使わない）、`Cli` の出力の時刻の記録です。`check.py` は `fcntl` を任意にしただけです。`vscode.py` の `Editor`（窓ごとのプロファイル、登録の見つけ方、`debugging` の `editor` 引数とパスの比較）は macOS でも通る変更で、macOS では実行していません（8 章）。

### 6.2 テストの修正

- `SessionDir::open` の再試行は、テストの補助 `files` だけで、エラー 32 のときだけ 2 s まで開き直し、ほかのエラーと期限切れは従来どおり失敗です。所有者の経路ではありません。期待値は変わっていません。
- `gdb_measure_how_often_the_end_of_a_session_is_proved` は、「実行中の Stop」で `stop_when_asked` が既に終わりの通知を書くので、2 回目を書かないようにしただけです。完全回収の期待値と失敗の集計は変わっていません。このレビューで 5 条件 × 2 回を実行し、すべて完全回収でした。

## 7. テストと検証

すべて PowerShell から、kill-on-close の Job に先に入るスクリプトで、期限を付け、出力をファイルに書いて実行しました（2026-12-16、この PC、Windows 11 Home 10.0.26300、MSYS2 UCRT64 の GCC 16.1.0・GDB 17.2、Node.js 24.12.0、Python 3.14）。

### 7.1 自動のテストと静的な確認

| 検証 | 結果 |
| --- | --- |
| `node --test`（`extensions/vscode`、Windows） | 50 件すべて成功、飛ばしたものなし |
| 関係する単体テスト（`debugger::platform::windows::job`・`debugger::session`・`debugger::adapter`・`commands::debugger`） | 成功 96、無視 2（子プロセス用の補助）。`only_the_recorded_member_is_ended`・`a_line_may_end_with_cr_lf_and_what_a_run_left_stays_with_it`・`a_gdb_that_changed_after_the_check_is_not_started`・`gdb_ends_after_the_hook_unless_the_hook_marked_its_installation` を含む |
| 所有者と Windows の部品の単体テスト（`debugger::owner::`・`debugger::platform::windows`） | 成功 161、無視 36（実機の `gdb_` テストと補助） |
| 全体のテスト（`cargo test --locked --all-features --no-fail-fast`） | 単体テストは成功 2785、失敗 1、無視 52。失敗は以前から基準のコミットでも記録のある TUI のテスト `global_home_production_loop_keeps_authentication_paste_out_of_path_input`（デバッガのコードを使わない）で、単独で 3 回続けて成功。結合テストはすべて成功 |
| `cargo fmt --all -- --check`・`cargo check --locked --all-features` | 成功（`check` は警告なし） |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告 12 件は、すべて変更していないファイル（`commands/stress.rs`・`commands/watch_tui.rs`・`stress.rs`・`tui/view.rs`・`workspace.rs`）の既存のもの |
| `aarch64-apple-darwin` 向けの `cargo check`・`clippy`（`--all-targets --all-features`。C コンパイラの代わりを使う） | 成功。`check` の警告は macOS だけの既存の `settings_store.rs:223` だけ、`clippy` はそれと上の 12 件 |
| `git diff --check` | 成功 |

### 7.2 実機の確認

| 検証 | 結果 |
| --- | --- |
| 実機の `gdb_a_terminate_soon_after_the_run_started_is_answered`（負荷なし、10 回） | 10 回すべて `terminate` に答えた。2 回は所有者の復旧（2.06 s・2.08 s）の後に答えた。F-3 の復旧の経路を実際に通った |
| 同（論理プロセッサ 16 個すべてに負荷、10 回） | 10 回すべてすぐに答えた（この回は GDB が止まらず、復旧は要らなかった） |
| 実機の `gdb_the_hook_reads_the_answer_while_its_move_still_holds_it` | 成功 |
| 実機の `gdb_measure_how_often_the_end_of_a_session_is_proved`（修正したテスト、5 条件 × 2 回） | 10 セッションすべて完全回収。「実行中の Stop」も失敗しない |
| 実際の VS Code（`vscode.py`、検証用ビルド、VS Code 1.151.0） | `gdb_restart_in_the_window`・`gdb_restart_pressed_again_and_again`・`gdb_stop_in_the_gap_of_a_restart`・`gdb_restart_without_an_answer`・`gdb_stop_without_an_answer`・`gdb_ends_that_nobody_asked_for` の 6 件すべて成功 |
| 再読み込みの確認（このレビューのスクリプト。7.3） | 成功 |

実際の VS Code の確認の細部 [実測]:

- VS Code の版: 最初の実行では、利用者の VS Code の背景の更新（Inno Setup）が更新の排他を持ったままで、新しい VS Code が起動を待ち続けました。利用者に VS Code を閉じてもらい、更新（1.150.0 → 1.151.0）が終わってから実行しました。利用者の VS Code と更新の処理には触れていません。WF の記録は 1.150.0、このレビューは 1.151.0 です。
- Restart の順番（2 回の停止中の Restart と 2 回の実行中の Restart）: どの回も古いアダプタのホストの終わり（要求から 33〜41 ms）が次のアダプタの開始（305〜321 ms）より前でした。WF の記録と同じです。実行中の Restart から次の世代の出力まで 685・706 ms。
- 連続の Restart（4 回）: 3 回押しの実行中の 1 回で、閉じられたアダプタ 2 と 3 の `disconnect` が Restart として伝わり、run 4 が動きました（F-4 の保留が 1.151.0 でも働く）。ほかの 3 回は、VS Code が最新のアダプタを `configurationDone` の前に `restart` のない `disconnect` で閉じ（18.9 の (b) の形）、atc は `the program could not be started: the debug session ended before the program ran`（終了コード 1）で終えました。どれも完全回収で、確認が許す結果です。WF の記録（4 回中 3 回で次の世代が動いた）より少ないのは、VS Code の版か時間の違いによるもので、残る制限の範囲です。
- 「VS Code がセッションを終えるまで」の値（WF の記録では 4.9〜5.6 s、このレビューでは 5.4〜5.6 s）は、確認が次の世代か終わりを見た後に入れる 4 s の待ちと後始末を含みます（`gdb_restart_pressed_again_and_again` の `ended by VS Code after`）。VS Code が実際に終えたのは、最初に押してから約 1.6 s 以内です。記録と仕様 18.9 の表を訂正しました。
- 答えない GDB: Restart は 23.0 s で `the restart of the program was not confirmed`（終了コード 1）・完全回収、ウィンドウは 30 s たってもセッションを残した。Stop は 12.9 s で `ending the debugger without the editor` の後 `the debug session ended in the editor`・完全回収。
- 異常終了: GDB の 0xC0000005 は `the debug adapter failed: it ended unexpectedly (exit code -1073741819)`、ホストの強制終了は `the debug adapter host disappeared`。どちらも Stop にならず、完全回収。

測定の分母について: F-3 の実装担当の数値（実際の VS Code で負荷なし 48 回・負荷あり 30 回の Restart、実機テストで負荷ありの 20 回）と、このレビューの数値（実機テストで負荷なし・負荷ありの各 10 回、実際の VS Code で実行中の Restart 2 回と連続の Restart 4 回）は、条件と分母が違うので足し合わせていません。有限回の成功で、どの環境でも失敗しないことの保証ではありません。F-3 の復旧が働かない場合（GDB 自体が固まった場合）も、従来の有限の終了処理で終わります。

### 7.3 完全に固まった GDB の後の再読み込み

指示の限定的な確認として、リポジトリの外のスクリプト（`tools/debugger-check` を部品として使う。同じ隔離・Job・プロセスの規則）で次を確かめました [実測、1 回、VS Code 1.151.0]。

1. 子と孫を作るプログラムで止まっている間に、GDB の全スレッドを一時停止して Restart を押す。atc は 22.9 s で `the restart of the program was not confirmed`（終了コード 1）・完全回収で終わり、残るプロセスはない。
2. 3 s 後も、ウィンドウはデバッグセッションを持ち、デバッグのツールバーが表示されている（画像でも確認）。
3. Reload Window（`workbench.action.reloadWindow`）を実行すると、1.2 s でデバッグセッションがなくなり、ツールバーが消える。拡張機能は新しい Extension Host で登録し直し、古い登録は残らない。
4. 同じウィンドウで、通常のセッション（ブレークポイントで停止、Step Over、Restart、run 2 の停止、Stop）が動き、`the debug session ended in the editor`・完全回収で終わる。

完全に固まった GDB の Restart の後のツールバーは、ウィンドウの再読み込みで通常の操作に戻れます。atc の側の後始末は再読み込みを必要としません（再読み込みの前に完全回収で終わっている）。

### 7.4 NOT RUN

- macOS の Rust・Node.js のテストと、`check.py`・`vscode.py` の macOS 実機の回帰（8 章）。CI は push の後で、待っていない。
- GDB 18.1・GCC 16.2、MSYS2 の更新、OS の再起動・休止状態と C-8、管理者としての実行、`subst` のドライブ（承認なし、または指示による）。
- 過去の大規模な測定（S-8 の全条件、Restart の数十回の繰り返し、F-3 の 20 回の比較）と変異テストの再実行（指示による）。`vscode.py` の Windows のチェックのうち、このレビューで選ばなかった 16 件と測定 `gdb_measure_ends_and_restarts`。

## 8. macOS 実機への引き継ぎ

Windows 側のレビューの後に、macOS 実機で次を確かめます。どれもこの PC では実行できません（`aarch64-apple-darwin` の型の確認と clippy だけは行った）。

| 事項 | macOS で確かめること |
| --- | --- |
| Rust の全体のテスト | `cargo test --locked --all-features --no-fail-fast` が macOS で通ること。WF の共通の変更は `commands/debugger.rs`（F-2）と、`owner.rs` の Windows だけの分岐 |
| Node.js の共通のテスト | `node --test`（`extensions/vscode`）。F-4 の 4 件のうち、重なりと Stop の 2 件は GDB だけで macOS では飛ばす。`only a bare disconnect…` は最初のアダプタの部分だけ、`only GDB has…` は全体が macOS でも走る。E-3 のテストは両 OS、E-1 は Windows だけ |
| `check.py`・`vscode.py` の実機の回帰 | `common.py`（`start_host` の cwd を `adapters.hostDirectory` から取る。lldb-dap ではセッションのディレクトリ）、`vscode.py` の `Editor`（窓ごとのプロファイル、登録の見つけ方、`debugging` の `editor` 引数、パスの比較）、`check.py` の `fcntl` の読み込み |
| `NoticeReader`・Session・共通の所有者の処理 | WE からの申し送り（通常でない通知の読み飛ばし、`onError`・`onExit` の後の抑制、L-2）。WF では共通の `session.rs` を変えていない |
| Restart・Stop・異常終了の通知 | lldb-dap の Restart（`WithinAdapter`）と Stop の通知が変わらないこと。F-4 の保留に入らないこと（`isReplacedByRestart("lldb-dap")` は偽） |
| F-2 の出力 | lldb-dap のプログラムの LF の行、行末の CR を次のバイトまで待つこと、世代の終わりの表示。単独の CR の `\r` の表示 |
| E-1〜E-3 の共通部分 | E-3 の `start` の途中の失敗と再試行は両 OS（E-1・E-2 は Windows だけの経路） |
| 以前から残る macOS の通知の公開時のテストの競合 | `a_program_that_ends_with_its_host_shows_no_exit_code`（WC-3B-2 レビュー 7 章の修正案、未適用） |
| macOS 向けの検証の道具の変更 | 上の `common.py`・`vscode.py`・`check.py` を macOS の `vscode.py`・`check.py` の全チェックで通す |

## 9. Windows の有効化の前に残る条件

`adapter::select` で GDB を選ぶ前に、次が残ります。

| 条件 | 状態 |
| --- | --- |
| macOS 実機の回帰（8 章）と、Windows・macOS の CI | 後続（CI は今回の push の後で、待っていない） |
| 残る VS Code の制限を受け入れるかの判断（Restart の連続操作の後に VS Code 自身がセッションを終えること、完全に固まった GDB の Restart の後のツールバー。後者は再読み込みで戻る） | 利用者の判断。どちらも安全側 |
| `REMOVES_AFTER_RESTART` と C-8（OS の再起動・休止状態） | 別に承認を得る。それまで所有者とホストの同時の消失の後は、利用者がファイルを消すまで新しいセッションを始められない |
| GDB 18.1・GCC 16.2、MSYS2 の更新 | 別に承認を得る（R-2 で、更新の後の Restart は拒否される） |
| 管理者としての実行、`subst` のドライブ | 未確認（拒否の側） |
| Step Into が libstdc++ に入る | 使い勝手の改善の候補で、有効化の条件ではない |

DBG1 の正式な完了は記録していません。

## 10. 必須の修正と任意の改善

製品の必須の修正はありません。

| 番号 | 内容 | 時期 |
| --- | --- | --- |
| O-1 | F-3 の所有者の側の条件（予告・2 s・1 回・確かめた記録・ホストのロック）を通す決定的なテストがない。`Job::end_member` の単体テストと、無視される実機テストだけが通す。`end_programs_left_running` を、記録・予告・時刻を与えて呼ぶ所有者のテストを加えるのが望ましい | 任意（最終の確認まで） |
| O-2 | `Receiver.dispose`（窓を閉じる・再読み込み・無効化）は F-4 の保留のタイマーを消さない（`restartTimer` は消す）。1 s 以内に `disconnecting` が書かれることがあるが、VS Code が実際に送った `disconnect` についての通知で、害はない。後始末をそろえるなら `dispose` で消す | 任意 |
| O-3 | `winproc.open_exact` は、`join_job` を呼んでいないとき（`JOB` が `None`）に Job の一員の確認を飛ばす。今の入口はすべて最初に `join_job` を呼ぶので影響はないが、確かめられないときは何もしない方がよい | 任意（検証の道具） |

## 11. 文書

- この記録を作りました。
- [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md): 冒頭と 11 章の WF の行にこのレビューを、2.5 と 4.5 に F-4 の保留の通知の時期の例外（4.2）を書き、18.7・18.8 に再読み込みの結果を、18.9 の表に時間の値の訂正（7.2）を書き、18.10 にこのレビューの要約を加えました。
- [DBG1_WF_WINDOWS_RESULTS.md](DBG1_WF_WINDOWS_RESULTS.md): 冒頭・10 章・11 章に、このレビューと再読み込みの確認の結果を書き、6.5 の表の時間の値を訂正しました（7.2）。
- [INVARIANTS.md](../INVARIANTS.md) 12 章: 有効化の条件の書き方と、F-4 の保留の通知の時期を更新しました。
- [DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md)（フェーズの表の DBG1-W の行と WF の申し送り）、[内部文書の索引](../README.md) に、WF の Windows 側のレビューとこの記録を加えました。
- ARCHITECTURE・利用者向けの文書は、実装担当の更新のままで、レビューの結果と食い違いがないので変えていません。

## 12. コミット

CI の改行の修正とテストに固有の修正は、別のコミットにしました。

- `fix: check out the GDB launch hook with LF on every system`（`.gitattributes` と、`gdb.rs` のテストの CR の確認だけ）
- `test: retry a held session directory and drop a duplicate end notice in GDB tests`（`owner_windows_gdb_tests.rs` の `files` の再試行と、S-8 の測定の 2 回目の終わりの通知だけ）
- `fix: stabilize Windows debugger lifecycle and validate VS Code integration`（ほかのすべての変更、この記録と文書の更新）

通常の push まで行い、CI の完了は待っていません。macOS 実機の検証、Windows の一般向けの有効化、merge、force push、リリース、MSYS2 の更新、管理者としての実行、OS の再起動は行っていません。
