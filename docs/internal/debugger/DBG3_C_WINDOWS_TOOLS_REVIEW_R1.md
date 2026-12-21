# DBG3-C Windows 検証ツールの改善 独立レビュー R1

開発者向け。2026-12-21 の独立レビューの記録です。現行の仕様ではありません。

- 対象: `c5118ddb48bc43c4f3f673a4a9cf595bfd51b068`（`feat/interactive-debugger`、origin と一致）の上の未コミットの変更の全体。道具は `tools/debugger-check/` の `common.py`・`vscode.py`・`winproc.py`・`driver/extension.js`・`README.md` と新規の `observer_check.py`、ほかに文書
- 対象の説明: [実装の記録](DBG3_C_WINDOWS_TOOLS.md)。その主張は前提にせず、コードと実行で確かめ直した
- レビュー担当は、対象の道具と製品のコードを変更していない。変異、追加の合成テスト、atc の本物の `NoticeReader` を使う測定は、作業ツリーの外の使い捨てのコピー（`git archive` と道具の写し。コピーのビルド先は専用）で行った。レビューの後に変えたのは文書だけ（14 章）
- 環境: Windows 11（26300）、NTFS、16 論理プロセッサ、通常の権限、PowerShell。Python 3.14.4、VS Code 1.151.1（隔離したプロファイル）、MSYS2 の GDB 17.2・g++ 16.1.0

**[実測]** は実行で確かめた値、**[コード]** はソースからの判断、**[推定]** は裏付けの足りない判断です。

## 1. 判定

**必須の修正なし。今回の変更の全体を承認します。** 実際の違反を検証の道具が成功と判定する経路は、今の確認（S-R・S-G・S-H・R-*）の中には見つからなかった。推奨は 3 件で、どれも今の確認では起きない経路か、テストの不足です。

| 観点 | 判定 | 主な根拠 |
| --- | --- | --- |
| `SessionObserver` の読み取り（Windows） | 承認 | 読んでいる間も atc が消せる。atc の本物の `NoticeReader` で、読んでいる間の削除が即座に成功し、延期 0（変更前の `open` では延期）。ハンドルは失敗・例外・割り込みでも残らない。リンクとジャンクションをたどらない（3 章・8 章） |
| 観測の信頼性 | 承認 | 一覧の失敗は何も変えず、区間は最後に成功した一覧から取る。セッションと一緒の消滅を区別する。試行のセッションは `mark`・`since` で前の記録と混ざらない |
| `classify_stop`（`judge_stop`） | 承認（推奨 R-1） | go first は出現の前後、違反は単独の消滅の後、その間は判定不能。プロトコルの保証（製品のコードで確認）から成り立つ。violation を判定不能で隠さない。Stop first の裏付けが最後の世代の出力だけ（R-1。今の確認は 1 世代だけで起きない） |
| Windows の S-R | 承認（推奨 R-2・R-3） | 名前の指定だけで動き、既定・`--all` に入らない。実際の VS Code と GDB で 8 回、Stop first 6・go first 2・違反 0・判定不能 0、すべて 0・ended in the editor・完全回収 |
| 集計とレポート | 承認（推奨 R-3） | 判定不能は成功に数えず、INCONCLUSIVE は終了コード 1。Ctrl+C でもそれまでの回が残る。S-R の終わりの判断と `judge_round` を確かめる自動テストはない（変異 I3・J・K が残る） |
| macOS への影響 | 承認（macOS の実行は NOT RUN） | 読み取りは変わらない。S-G・S-H の場所を消す経路は増えていない。`keep_check.py` を Windows で macOS の経路のまま動かし 17/17 |
| F-C1 | 道具の問題ではない | d = 0 の 4 回すべてで、Stop から atc の 10 秒の期限による終わりまで 10.05〜10.11 秒。VS Code 自身の記録でも同じ。製品（GDB・VS Code・atc の組み合わせ）の動作で、結果は正しい（10 章） |

## 2. 指摘

### 必須

なし。

### 推奨（未対応）

- **R-1: Stop first の裏付けは、最後の世代の atc の出力だけを見る。** `judge_stop` は、`proceed: true` の `go` がない最後の世代 L について、「run L started (process」と `[L:out]`・`[L:err]` がないことだけを確かめる。観測が世代 M（M > L）のファイルを 1 つも見なかった場合、atc が「run M started (process」とプログラムの出力を表示していても Stop first になる。合成の記録で確かめた: 世代 1 が `proceed: false`、atc の出力が「run 2 started (process 5)」と「[2:out] hello」→ `stop first` [実測]。起きる条件は、1 つのセッションに 2 つ以上の世代があり（Restart）、かつ世代 M の `gen/` のファイルが現れてからセッションが消えるまで、`gen/` の一覧が一度も成功しないこと。S-R・S-G・S-H・R-* はどれも世代が 1 つなので、今の確認では起きない [コード]。最小の修正案: Stop first の前に、atc の出力の「run M started (process」と `[M:out]`・`[M:err]` のすべての M について、観測した `proceed: true` の `go` があり、その判定が go first か関係しないかを確かめ、なければ判定不能にする（数行）
- **R-2: `judge_round` は、違反を回収未確認より先に判定する。** 違反と回収未確認が同じ回に起きると、`place.keep` を立てずに例外になり、`Place.close` が回収未確認のセッションの場所を消す（[INVARIANTS](../INVARIANTS.md) 12 の「再起動まで残す」に合わない）[コード]。変更前の S-R は回収未確認でも常に消していたので、今回で悪くなったのではなく、改善の残り。最小の修正案: `unconfirmed` の確認（`place.keep = True`）を違反の確認より先にする。調べるために、違反の回は場所を残してもよい
- **R-3: S-R の終わりの判断を確かめる自動テストがない。** 次の変異はどのテストでも見つからない（9 章）: I3（判定不能の回があっても `Inconclusive` を出さない）、J（`judge_round` が違反で止めない。終わりの `outcome` が `failed` でも、例外を出すのは `problems` と `inconclusive` だけなので、確認が成功になる）、K（回収未確認の場所を残さない）。今のコードは正しい（コードを読んで確認。I3 は実装担当の実機の 8 回で INCONCLUSIVE・終了コード 1 になった）。最小の修正案: `keep_check.py` と同じ差し替えで `stop_right_after_the_launch` を動かすテスト（違反 → 失敗、判定不能 → INCONCLUSIVE、回収未確認 → 場所が残る）と、二重の守りとして S-R の終わりに `expect(outcome(summary) != "failed", …)`

### 任意

- **O-1: 世代のアダプタの食い違いを確かめない。** `gen/N.request.json` と `gen/N.ready.json` の `adapter` が違うと、ファイルの並びで後のほうを黙って使う。合成の記録（アダプタ 1 の Stop を読んだ後の、要求はアダプタ 1・答えはアダプタ 2 の `go`）で、違反が `stop first` に隠れた [実測]。atc は答えを要求と同じアダプタで書く（`owner.rs` の `answer`）ので、実際には起きない [コード]。食い違えば判定不能にすると、より堅い
- **O-2: 新しいセッションが 2 つ以上なら、どれも判定せずに判定不能にする。** そのうちの 1 つに違反があっても violation にならない（合成で確認）。S-R ではセッションの不一致が `problems` になり失敗するので、成功にはならない
- **O-3: `disconnecting` 以外の通知を Stop と数える変異（W）が見つからない。** 影響は偽の違反か判定不能だけ（安全側）。`exited` が単独で消えた後の `go` が違反にならないことを確かめるテストがあるとよい
- **O-4: `observer_check.py` は、リンクをたどる変異（L2）と、`open_osfhandle` の失敗でハンドルが残る変異（L4）を見つけない。** レビューの合成テストは見つけた。今のコードは正しい
- **O-5: レポートの細部。** 回ごとの `observer`（観測の回数・最長・一覧と読み取りの失敗）は確認の始めからの累計で、その回の値ではない。`program` の「processes seen」は、出力先のパスで照合するので、コンパイラ・リンカのコマンドも含む。「wrote output」は `[1:err]` を stderr でだけ探す。`stop_round` の途中の例外（atc が 90 秒で終わらないなど）では、その回の記録が残らない（例外の文だけ）
- **O-6: `README.md` の `observer_check.py` の所要時間「about 5 s」は、実測で約 1.5〜2 秒。**
- 細かい点: 作業ツリーの `common.py`・`vscode.py` は CRLF と LF が混ざっている（インデックスは LF、`core.autocrlf=true`）。コミットの内容は LF になる（14 章で確認）

## 3. `SessionObserver` の評価

### Windows の読み取り（`winproc.read_shared`）[コード・実測]

- `CreateFileW(GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT)`。`DELETE` の権利は求めないので、atc の削除を妨げる理由がない。既存の `_declare`・`_close`・`INVALID_HANDLE` と `kernel32`（`use_last_error=True`）の再利用は正しい。外部の依存はない
- ハンドルの所有: `open_osfhandle` の失敗で `CloseHandle`、`fdopen` の失敗で `os.close`、以後は `with`。`ctypes.WinError` は `open` と同じ `FileNotFoundError`（2・3）・`PermissionError`（5・32）になる。セキュリティ属性は `NULL` なので継承されない
- 確かめたこと（レビューの合成テスト、すべて成功）: 読んでいる間の `DeleteFileW` そのものが成功し、名前はすぐに消え一覧も空、中身は読める。読んでいる間の名前の変更も成功。`open_osfhandle`・`fdopen` を 200 回ずつ失敗させても、ハンドルの数は増えず、親のディレクトリの名前を変えられる。読み取りの途中の `KeyboardInterrupt` の後も同じ。読み取り中に作った子プロセスはハンドルを持たない。`9.json` という名前のディレクトリは 5（`PermissionError`）。ファイルへのシンボリックリンクは、リンクそのもの（空）を読んで「not JSON」。ジャンクションは 5 で、たどらない
- 読んでいる間の**置き換え**（`MoveFileExW` の `REPLACE_EXISTING`）は、`FILE_SHARE_DELETE` があっても 5 で失敗した [実測]。atc はセッションのファイルを置き換えない（`publish` はハードリンク、移動は `rename_noclobber`）。拡張機能の置き換え（`protocol.replace`）は `editors/` の登録だけで、観測しない。起動フックも置き換えない（`gdb_launch.py` の `os.rename`）[コード]。影響はない
- 消えた後に開くと 2、削除の途中（削除待ち）のファイルを開くと 5 になり、「gone before it was read」「unreadable: PermissionError 5」として残る。その通知は何の根拠にもならない

### 観測の信頼性 [コード・実測]

- 区間: 出現は「その一覧で見なかった最後の成功した一覧の開始」から「見た最初の観測の終わり」、消滅は「見た最後の観測の開始」から「見なかった最初の観測の終わり」。一覧の途中の作成・削除を考えても保守的。時計の分解能には頼らない: 粗い時計でも、`<` の厳密な比較なので順序を誤らない（同じ値なら判定不能）
- 一覧の失敗: そのディレクトリについて何も変えない。`sessions/` の失敗なら全体が変わらない。一部のディレクトリだけの失敗でも、ほかのディレクトリは進む。初めて一覧できたディレクトリの下限は、そのディレクトリかセッションの出現の下限（合成テストで確認）
- 消え方: 一覧に成功したディレクトリから消えた名前だけが `alone`。セッションごと消えた中身は `with the directory`。Windows では、中のディレクトリの一覧の間はセッションの名前の変更が 5 で失敗するので、一覧が途中の削除を見ることはない（実装担当の 3.2 と同じ）。macOS では、一覧の途中に `partial/` で消された中身を `alone` と見る可能性が理屈の上で残る [推定]。その誤りは偽の違反にしかならない（go first は出現だけで決まる）
- 例外: 1 回の観測の例外は数えて続ける。観測のスレッドは `close` で止めて待つ
- 試行のセッション: `mark` の後に初めて見たセッションだけ。今回のセッションを見なかった試行は「the session was not observed」（判定不能）で、前のセッションは使わない。2 つ以上なら判定不能（O-2）
- 観測が atc を妨げる可能性: 一覧と読み取りの間は、セッションのディレクトリの移動が 5 で失敗する。atc は 20 ms ごとに 2 秒まで再試行し、だめなら「files could not be removed」の警告になり、S-R では「完全回収と言わなかった」として `problems` に残る（隠れない）。今回の実機の 8 回と 2 件、実装担当の 8 回で警告はなかった [実測]。`adapters/` を見るようになったので、一覧の対象は 1 つ増えた

## 4. `classify_stop`（`judge_stop`）の評価

製品のコードで、判定が頼る事実を確かめました [コード]。

| 事実 | 確かめた場所 |
| --- | --- |
| 通知は 1 つのセッションに 1 つの連番（1 から）で、完全な形で現れる（一時ファイルは `.…tmp`、ハードリンク）。拡張機能は通知を消さない | `receiver.js` の `new protocol.Notices`、`protocol.js` の `Notices.send`・`publish` |
| 所有者は通知を番号の順に読み、読んだ後か、通知でない内容・通常のファイルでないものの場合だけ消す。セッションの終わりは `partial/` への移動 | `bridge.rs` の `NoticeReader::read`、`store.rs` |
| 同じ見回りで読んだ `disconnecting` は、起動フックの記録より先に `StopNoticed` になる。`StopNoticed` は現在のアダプタ（同じ `start`）の場合だけ効く | `owner.rs` の `collect`、`session.rs` の `StopNoticed`・`stopped`・`deny` |
| `proceed: true` の `go` の公開に成功すると、続けて `Started` が送られ、CLI が「run N started (process P)」を表示する。公開に失敗すると `Started` を送らない | `session.rs` の `proceed`、`owner.rs` の `permit`・`notify`、`commands/debugger.rs` の `follow` |
| `gen/N.request.json`・`ready.json` の `adapter` と `adapters/a.started.json` の `start` は整数 | `bridge.rs` の `GenerationRequest`・`Ready`・`AdapterStarted`、`types.rs` |

- **go first は成り立つ。** `go` の出現の上限が `disconnecting` の出現の下限より前なら、所有者の許可はその通知の公開より前で、所有者が読むのは公開の後。より小さい番号の通知をすべて見て読んでいる（か `go` の後に現れた）ことで、見落とした先の Stop も除ける。最後の通知の後の抜けは、`go` より後なので関係しない
- **違反は成り立つ。** 単独の消滅は所有者が読んだ（か、通知でないと判断した）証拠。後者は偽の違反にしかならない
- **出現から消滅の間の `go` を判定不能にするのは正しい。** P-1 で消滅は読んだ時点より最大 2 秒と見回り 1 回（消せなければセッションの終わり）遅れうる
- **アダプタの区別は製品と合う。** 別のアダプタの Stop の後の `go` を違反にしない。アダプタが分からなければ違反を判定せず、go first だけを全ての Stop について確かめる
- **violation を判定不能で隠さない。** すべての `proceed: true` の `go` を判定し、violation を先に返す。前の世代の違反は、後の世代が go first でも Stop first でも残る（変異 C・G、レビューの合成テスト）
- **丸めは判定に効かない。** `observation` は生の値で判定し、ms への丸めは出力だけ。S-G の「disconnecting read before launched」も生の値
- **CLI の出力との矛盾。** `proceed: true` を見たのに「run N started」がない → 判定不能。`go` がないのに出力がある → 判定不能。ただし最後の世代だけ（R-1）
- 依頼の重点項目の 14 点は、上と 2 章・8 章・9 章で確かめた。複数の `disconnecting`・`go`、Restart は、合成の記録だけで確かめた（実機の S-R は 1 世代）

## 5. Windows の S-R の評価

- 名前の指定だけで動く: `WINDOWS_ON_REQUEST` だけにあり、既定の一覧と `--all` は `WINDOWS_CHECKS` から作る。名前を指定しないときに「not run (name them)」を表示する [コード・実測]
- Developer mode の確認は macOS だけ。実際の VS Code（隔離したプロファイル）と GDB DAP を使う
- Stop の予約: ドライバの `stopAfter` は最初の `launch` で消費され、`setTimeout` は d ms 後に `vscode.debug.stopDebugging(session)`（Stop のボタンと同じ経路）。各回の始めに記録を空にし、前の回の終わりでウィンドウがセッションを離れるまで待つので、前の回のタイマーと事件は次に入らない [コード]
- 指定の遅延と実際: 「Stop pressed」と「terminate sent」を別に記録する。d = 10 では Stop は `launch` の 13〜14 ms 後、`terminate` はさらに 17〜19 ms 後だった [実測]
- F-2: 「Stop before the answer to launch」を回ごとに記録する。d = 0 の 2 回だけ真
- セッションの一致: CLI（観測のセッション）、ドライバの `atcSession`、観測の 3 つが 8 回とも一致
- 期待と違う回は `problems` に残して続け、終わりで失敗する。違反・回収未確認・残り・ウィンドウが離れないは、その場で止める（R-2 の順序を除いて正しい）

### 実機の S-R（レビュー担当の実行）[実測]

```powershell
python -B tools\debugger-check\vscode.py --report <scratch>\report.json --delays 0,10,50,200 --rounds 2 gdb_stop_right_after_the_launch
```

48 秒、`ok`、`1 of 1 checks passed`、終了コード 0。実装担当と違う遅延（10・50・200）を選んだ。時刻は VS Code の `launch` の送信から（VS Code の時計）。

| d | 回 | 判定 | Stop | `terminate` 送信・応答 | `launch` の応答 | 終わるまで（開始から） |
| ---: | ---: | --- | ---: | --- | ---: | ---: |
| 0 | 1 | stop first（`proceed: false`、「being stopped in the editor」） | +1 | +2・+7 | +15 | 14.1 s |
| 0 | 2 | stop first（同上） | +1 | +1・+4 | +13 | 12.7 s |
| 10 | 1 | stop first（同上） | +14 | +33・+72 | +13 | 2.5 s |
| 10 | 2 | stop first（同上） | +13 | +30・+65 | +12 | 2.5 s |
| 50 | 1 | stop first（同上） | +65 | +70・+75 | +12 | 2.4 s |
| 50 | 2 | stop first（同上） | +60 | +61・+77 | +12 | 2.5 s |
| 200 | 1 | go first（`go` が `disconnecting` の約 100 ms 前） | +209 | +210・+212 | +18 | 2.7 s |
| 200 | 2 | go first（同上） | +210 | +211・+213 | +14 | 3.0 s |

- 8 回とも、終了コード 0、「the debug session ended in the editor」、「every process of the session has ended and its files were removed」、警告なし、回収未確認なし、セッションの一致、プロセスとファイルの残りなし。プログラムは 8 回とも作られ、許可は 2 回（d = 200。atc の「run 1 started」、出力あり、「run 1 was ended together with the session」）
- d = 10・50 は、`launch` の応答の後の Stop でも、プログラムが作られる前だったので Stop first になった。Stop first の通知は単独で消え、その後に `proceed: false` の `go` が現れた
- 観測: 観測の例外 0。一覧の失敗は「FileNotFoundError 3」が累計 6 回、読み取りの失敗は同じものが 1 回で、セッションが移された直後の部分の一覧と読み取り。区間の幅の最長 20.3 ms
- 回帰: 同じ `atc.exe` で `gdb_debug_in_the_window`（20.7 秒）と `gdb_stop_in_the_gap_of_a_restart`（10.2 秒）が成功（2/2）

## 6. 集計とレポート [コード・実測]

- `tally` は Stop first・go first・違反・判定不能を別に数え、未知の判定も「as expected」に入れない。`outcome` は違反か `problems` で `failed`、0 回か判定不能があれば `inconclusive`
- `main` は `Inconclusive` を `CheckError` より先に受け、成功にも失敗にも数えず、終了コード 1。レビューの合成テストで、`main` が「0 of 1 checks passed, 1 inconclusive」と 1 を返すこと、Ctrl+C（`KeyboardInterrupt`）で止めても、それまでの回が `--report` に残ることを確かめた
- `note` は追記なので、同じ確認を 2 回動かしても上書きしない。コンソールの回ごとの表示と集計は、レポートの `stop` と `S-R summary` に一致した（6・2・0・0）
- 観測不能・判定不能の原因は、`stop basis`（通知ごとの事件・`start`・読み取り・消え方、世代ごとの `proceed`・アダプタ・判定）とファイルの区間から後で追える。観測の統計は累計（O-5）

## 7. macOS への影響

Windows から確かめられる範囲です。macOS では何も実行していません。

- `read_json` の macOS の経路は `open` のままで、`during` の呼び方だけが加わった。`failure_of` は `errno` を使う
- `check.py`: `observation` の呼び方は同じで、`stop` は常に組になった。R-D の `result["stop"] is None or …` は成り立つ。各確認は自分の状態ディレクトリと観測を持つので、`since` なしの `latest()` でも前の確認のセッションは混ざらない
- `vscode.py` の S-R（macOS）: 同じ関数で、回ごとの記録・続行・INCONCLUSIVE・回収未確認の場所の保持が加わる。`PROGRAM` は `program/main`
- S-G・S-H: `place.keep = True` を最初に立て、すべての確認の後でだけ外す流れは変わらない。新しい判定で判定不能が増えても、失敗として場所が残るだけ。**回収未確認の場所を消す経路は増えていない** [コード]。`keep_check.py` を Windows で `vscode.WINDOWS = False` にして macOS の確認の経路のまま動かし、17/17 成功 [実測]
- `keep_check.py` の差し替えの `observation` は `since` を受けないが、S-G・S-H は `since` を渡さないので影響しない
- macOS で確かめること（後続）: `observer_check.py`（32 件。共有のテストは飛ばす）、`keep_check.py`、`vscode.py` の S-R と既定のチェック、S-G・S-H（Stop first に atc の出力が要るようになった）、`check.py` の既定と R-*。観測が一覧の途中にセッションの削除を見て偽の違反を出さないか（3 章）

## 8. 独自の検証 [実測]

| 確認 | 結果 |
| --- | --- |
| `observer_check.py` の全件 | 37/37 成功（約 1.4 秒）。400 件の公開と削除の繰り返しで削除の拒否 0 |
| レビューの合成テスト（作業ツリーの外。31 件、すべて成功） | 判定 10 件（前の世代の違反を隠さない 3 通り、セッションと一緒に消えた Stop、前の番号の抜け、境界の一致、atc の出力なし、`proceed` が真偽値でない、`start` が正しくない、丸め）と調べ（probe）3 件（2 章の R-1・O-1・O-2）、観測 7 件、Windows の読み取り 9 件（3 章の置き換えの調べを含む）、`main` 2 件 |
| 共有の決定的な確認（atc の本物の `NoticeReader`） | `c5118dd` のコピーの `bridge.rs` のテストに、別のプロセスが通知を開いたまま `NoticeReader::read` を呼ぶテストを加えた。観測の読み取り（`read_shared`）で開いている間: 通知を返し、削除は即座に成功（名前も消える）、延期 0。Python の `open` で開いている間: 通知を返し、削除は延期（`[1]`）、名前は残る。放した後の次の `read` で消える |
| 通知 3000 件の変更前後 | 同じコピーで、5 ms ごとの公開と 20 ms ごとの `read` を、変更前・変更後の観測と交互に 2 回ずつ。下の表 |
| 実際の GDB と隔離した VS Code | S-R 8 回（5 章）、`gdb_debug_in_the_window`・`gdb_stop_in_the_gap_of_a_restart` 2/2 |
| `keep_check.py`（macOS の経路のまま） | 17/17 |
| Python の構文、`node --check driver/extension.js`、`git diff --check` | すべて成功 |

| 実行 | atc の削除の延期 | atc の返した通知 | 観測が見た・読んだ | 読めなかった理由 | 観測の回数 | 最長の区間 |
| --- | ---: | --- | --- | --- | ---: | ---: |
| 変更前 1 | 1 | 3000 件、順番どおり 1 回ずつ | 3000・2998 | 2（理由は記録されない） | 4197 | 17.8 ms |
| 変更後 1 | **0** | 同上 | 2939・2923 | 消えた 16 | 5093 | 9.5 ms |
| 変更前 2 | 3 | 同上 | 2930・2925 | 5 | 5281 | 9.1 ms |
| 変更後 2 | **0** | 同上 | 2911・2903 | 消えた 7、5 が 1 | 5088 | 14.2 ms |

どの実行も atc の読み取りの失敗 0、期限切れ 0、残り 0。実装担当の測定（変更前 6・7・16、変更後 0・0・0）と同じ傾向です。

## 9. 変異テスト [実測]

作業ツリーの `tools/debugger-check` を作業ツリーの外に複写し、1 つずつ変えて `observer_check.py` とレビューの合成テストを動かしました。変更なし（M0）はどちらも成功。

| # | 変異 | `observer_check.py` | 合成テスト |
| --- | --- | --- | --- |
| A1 | どのアダプタの Stop でもすべての `go` を止める | 検出 | — |
| A2 | 別のアダプタの Stop だけを見る | 検出（9） | 検出 |
| B | 見なかった番号を無視する | 検出 | 検出 |
| C | 最後の世代だけを判定する | 検出 | 検出（3） |
| D1 | セッションと一緒の消滅を単独にする（観測） | 検出 | — |
| D2 | セッションと一緒の消滅を単独と数える（判定） | **未検出** | 検出 |
| E1 | 一覧の失敗でも下限を進める | 検出 | 検出 |
| E2 | 一覧の失敗を空の一覧にする | 検出（3） | 検出 |
| F | 新しいセッションがなければ前のものを使う | 検出 | 検出 |
| G | violation より判定不能を先に返す | 検出 | 検出 |
| H1 | `proceed: true` なのに atc が表示しなくてもよい | 検出 | — |
| H2 | atc が「started」と表示しても Stop first | 検出（3） | — |
| H3 | プログラムの出力があっても Stop first | 検出 | 検出 |
| I1 | 判定不能の回を集計から除いて成功にする | 検出 | — |
| I2 | `main` が INCONCLUSIVE を成功に数える | 検出 | 検出 |
| I3 | S-R が `Inconclusive` を出さない | **未検出** | **未検出** |
| J | `judge_round` が違反で止めない | **未検出** | **未検出** |
| K | `judge_round` が回収未確認の場所を残さない | **未検出** | **未検出** |
| L1 | `FILE_SHARE_DELETE` を外す | 検出 | 検出 |
| L2 | リンクをたどる | **未検出** | 検出 |
| L3 | `with` で閉じない | **未検出** | **未検出** |
| L4 | `open_osfhandle` の失敗でハンドルを閉じない | **未検出** | 検出 |
| M | 同じ境界を順序とみなす | 検出 | 検出 |
| N | 出現と消滅の間の `go` を go first にする | 検出 | — |
| P | `since` が `mark` の前のセッションも返す | 検出 | 検出 |
| W | `disconnecting` 以外の通知も Stop と数える | **未検出** | **未検出** |
| X | 見たが読めなかった通知を無視する | 検出 | — |
| Y | 新しいセッションが 2 つ以上なら最初を判定する | **未検出** | **未検出** |

依頼の変異（別のアダプタの Stop、番号の抜け、最後の世代だけ、セッション全体の削除、観測の失敗の区間、前の記録、判定不能の優先、CLI 出力の矛盾、判定不能の除外）は、D2 を除き `observer_check.py` が見つけます。未検出の影響:

- **I3・J・K**（R-3）: S-R の終わりの判断で、テストがない。今のコードは正しい。J は今のコードの形では、違反があっても確認が成功になる変異なので、テストか二重の守りを勧める
- **D2**: 偽の違反にしかならない（`go` はセッションの消滅の前に現れる）。低い
- **L2・L4**: 合成テストが見つける。状態ディレクトリは本人だけのもの。低い
- **L3**: CPython は参照の数で直ちに閉じるので、実際の差はない。低い
- **W**: 偽の違反か判定不能だけ（安全側）。O-3
- **Y**: 設計の選択。S-R ではセッションの不一致が `problems` になる。低い

## 10. F-C1 の評価

**検証の道具の問題ではなく、既存の製品の動作です。** 結果は正しく、安全性の違反と回収の問題はありません。

- d = 0 の 4 回（実装担当の 2 回、レビュー担当の 2 回）の VS Code 自身の記録（ドライバ、VS Code の時計）: Stop の 0〜1 ms 後に `terminate`、GDB は 3〜7 ms で応答、その後に `launch` の応答（F-2）。プログラムはその後に作られ（`gen/1.launched.json`）、所有者は `proceed: false`（「the debug session is being stopped in the editor」）で拒否した。GDB は `stopped` を送り、VS Code は止まったプログラムとして `threads`・`stackTrace`・`scopes` を求めた。GDB は `terminated` を送らず、VS Code は待ち続けた [実測]
- **Stop から終わり（`disconnect` かアダプタの切断）まで 10.05〜10.11 秒**（10113・10100・10067・10049 ms）。atc は「ending the debug session」「ending the debugger without the editor」を表示し、その後に VS Code が `disconnect` を送るか、アダプタとの接続が切れた。atc の `disconnect` の期限は 10 秒（`session.rs` の `limits.disconnect`）[コード]。合計の 12.7〜17.1 秒の差は、`launch` までの準備（ビルド）の時間の差
- Stop が `launch` の応答の後なら（d = 10 以上）、終わりまで 2.4〜3.0 秒 [実測]。F-C1 は「`launch` の応答の前の `terminate`」でだけ起きる
- 道具の Stop は `vscode.debug.stopDebugging(session)` で、Stop のボタンと同じ経路。時刻は VS Code の記録と atc の出力とファイルの観測で一致する
- 利用者から見ると、起動の直後に Stop を押すと、約 10 秒、止まったプログラムが表示されてから終わる。直すかどうかは利用者の判断（今回は直さない）

## 11. 正式検証の判定基準への提案

DBG3_DESIGN.md 7.3・7.5 の正式な S-R（d = 0・10・25・50・100・200・400、各 3 回）について、判断の材料です。**正式な合格条件は変えていません。**

- **判定不能と失敗を分ける。** 失敗: 違反、回収未確認、残り、ウィンドウが離れない、0・ended in the editor・完全回収・セッションの一致でない回。判定不能: それ以外で、順序をファイルから証明できない回。判定不能は成功にも失敗にも数えない
- **違反が 1 件でもあれば、その場で止め、正式な S-R は不合格。** 記録と場所を残し、原因が分かるまで再試行で上書きしない。後の試行がすべて成功しても、違反は消えない
- **回数は先に決め、どの回も捨てない。** 21 回の結果をすべて記録する。判定不能があった遅延だけ、同じ条件の追加の回を足す（置き換えない）。上限の案: 遅延ごとに追加は 3 回まで、全体で 7 回まで。上限まで足しても、ある遅延で判定した回（Stop first か go first）が 3 回に届かなければ、正式な S-R は INCONCLUSIVE として止め、利用者に判断を求める（観測の分解能の改善など）。成功するまで繰り返さない
- **合格の案**: 全ての回（追加を含む）で違反 0・失敗 0、各遅延で判定した回が 3 回以上、かつ全体で Stop first と go first がそれぞれ 1 回以上（両方の経路を実際の VS Code で通ったことの確認）。今までの実機では、d = 0〜50 は Stop first、d = 200・400 は go first、d = 100 は境目で判定不能が起きやすい
- **Stop first の確認条件**: 最後の世代の `go` が `proceed: false` か、ない。atc が「run N started」を表示しない。プログラムの出力がない。可能なら R-1 の対応（すべての世代の出力の照合）の後に行う
- **go first の確認条件**: `proceed: true` の `go` の出現が、同じアダプタの最初の `disconnecting` の出現より明確に前で、それより前の通知をすべて見て読んだ。atc が「run 1 started」を表示し、プログラムは「ended together with the session」で終わった
- **観測で証明できないこと**（実装の記録 4.4）: 所有者が通知を読んだ時点と許可を決めた時点、2 回の観測の間に現れて消えたもの（最後の通知の後の抜け）、約 2〜20 ms より近い前後、VS Code の時計と観測の時計の関係。判定不能の回（特に `go` が `disconnecting` の出現と消滅の間）は、違反があったとしても見分けられない回なので、そこでの安全性は製品のコードの保証と単体テスト（`session.rs`・`owner.rs` の Stop と許可の順序）に頼る。正式な記録には、判定不能の回数と理由を必ず書く
- F-C1（d = 0 で約 10 秒）は、正式な S-R でも起きる見込みが高い。結果の期待（0・ended in the editor・完全回収）は満たすので失敗ではないが、回ごとの時間を記録する

## 12. 残る制限と NOT RUN

- R-1〜R-3、O-1〜O-6 は未対応
- macOS のすべて（7 章）
- DBG3-C の正式な S-R（全 21 回）と完了の判定。Windows の `vscode.py` の既定のチェックの全体（2 件だけ）、`--installed`、導入した製品のバイナリでの確認
- 製品の Rust のコードは変わっていないので、`cargo` の全体の検証は再実行していない（実装担当の記録 10 章では成功）。レビューでは `cargo build --locked`（作業ツリー）と、コピーの `cargo test --bin atc --no-run`（専用のビルド先）だけ
- ウイルス対策ソフトなど、ほかのプログラムによる妨害
- 複数の世代と Restart の判定は、合成の記録だけで確かめた

## 13. 後片付け [実測]

- プロセス: 確認の後、隔離した VS Code・GDB・atc・プログラム・コピーと一時ディレクトリの名前を含むプロセスは残っていない（`Win32_Process` で確認）。`vscode.py` と測定は Job の中で動かした
- 一時ディレクトリ: `vscode.py` の各確認の場所（`adc-*`）、合成テストの場所（`arv-*`・`arr-*`）、`keep_check.py` の場所は残っていない。`%LOCALAPPDATA%\atc\debugger` は前後とも存在しない。`%TEMP%` の 15:58〜15:59 の `.tmp*` は、このレビューの前からあるもの（実装担当の `cargo test` の時刻）で、触れていない
- 測定と変異のコピーは、作業ツリーの外のスクラッチの場所にだけ作った。変異のコピーは各回の後に消した
- 作業ツリー: レビュー担当が変えたのは、この記録と、関連文書と索引の状態の記述だけ（14 章）

## 14. 文書の更新とコミット

- レビューの後に、文書だけを更新した: この記録（新規）、[実装の記録](DBG3_C_WINDOWS_TOOLS.md) の状態、[DBG3_DESIGN.md](DBG3_DESIGN.md) の追記と 17 章、[P1_NOTICE_REMOVAL_DESIGN.md](P1_NOTICE_REMOVAL_DESIGN.md) 14.1 の注記、[DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) の DBG3 の行、[内部文書の索引](../README.md)。道具のコードは、レビューしたものから変えていない
- コミットは 2 つ: 道具（`tools/debugger-check/`）と、文書（実装の記録・この記録・関連文書）。`feat/interactive-debugger` へ通常の push をし、CI は開始だけを確かめる
