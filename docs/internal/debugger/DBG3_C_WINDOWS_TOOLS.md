# DBG3-C の Windows 実機検証に向けた検証ツールの改善

開発者向け。2026-12-21 に行った、検証の道具（`tools/debugger-check/`）の調査・設計・実装・検証の記録です。対象は、[P-1 の設計](P1_NOTICE_REMOVAL_DESIGN.md) 14.1 の後続タスク（`SessionObserver` の削除の共有と `classify_stop`）と、[DBG3_DESIGN.md](DBG3_DESIGN.md) 7.5 の Windows の S-R の道具です。**2026-12-21 の独立レビュー R1 で承認され（必須の修正なし。推奨 R-1〜R-3 は未対応）、コミットしました（[レビューの記録](DBG3_C_WINDOWS_TOOLS_REVIEW_R1.md)）。** 1〜10 章はレビューの前の時点の記録です（「未コミット」「レビュー待ち」の記述を含む）。**同日、利用者の指示で R-1〜R-3 に対応し（R-2 は必須として扱った）、Windows の正式な S-R の合格条件が承認されました（11 章）。限定の再レビュー R2 で必須の修正 R2-M1（回収を確かめる前の Ctrl+C・タイムアウトで場所が消える）が見つかり（[記録](DBG3_C_WINDOWS_TOOLS_REVIEW_R2.md)）、同日に R2-M1 と任意の N-2〜N-4 に対応しました（12 章）。2026-12-23 の最終の限定再レビュー R3 で、必須の修正なしに改善の全体が承認され、11・12 章の対応をコミットしました（[記録](DBG3_C_WINDOWS_TOOLS_REVIEW_R3.md)）。** 11・12 章は R3 の前の時点の記録です（「未コミット」「待っています」の記述を含む）。DBG3-C の正式な実機検証と完了の判定は行っていません。

- 基準: `feat/interactive-debugger` の `c5118ddb48bc43c4f3f673a4a9cf595bfd51b068`（origin と一致、開始時の作業ツリーは変更なし）
- 環境: Windows 11（26300）、NTFS、16 論理プロセッサ、通常の権限、PowerShell。Python 3.14.4、Node.js 24.12.0、VS Code 1.151.1、MSYS2 の GDB 17.2・g++ 16.1.0
- 製品のコード（Rust・Service・拡張機能の本体）、通信プロトコル、CI の設定は変えていません。測定のための製品のコードの変更は、使い捨てのコピーにだけ入れました

**[実測]** は実行で確かめた値、**[コード]** はソースからの判断、**[推定]** は裏付けの足りない判断です。

## 1. 結論

- **`SessionObserver` が atc の通知の削除を妨げる問題を直した。** Windows では、`CreateFileW` に `FILE_SHARE_DELETE` を付けて開く読み取り（`winproc.read_shared`）に変えた。通知 3000 件の測定で、atc の削除の延期（32・5）は、変更前の 6・7・16 件から、変更後は 0・0・0 件になった [実測]
- **`classify_stop` は、プロトコルで証明できる順序だけを確定する。** `go first` は「`go` が `disconnecting` の**現れる前**に現れた」場合だけ。現れてから消えるまでの間の `go` は判定不能にした。違反は「`disconnecting` が**単独で消えた後**に `go` が現れた」場合だけで、アダプタの一致も確かめる。Stop first は、atc の出力（「run N started」がない、プログラムの出力がない）で裏付ける
- **観測の処理を直した。** 一覧の失敗を削除と見なさない。セッションと一緒に消えたファイルを区別する。読み取りの失敗の種類を残す。観測のスレッドは例外で止まらない。試行ごとのセッションを、前の記録と混ぜずに選ぶ
- **Windows の S-R（`gdb_stop_right_after_the_launch`）を作った。** 名前を指定したときだけ動く。実際の VS Code と GDB で 8 回試し、Stop first 4、go first 3、違反 0、判定不能 1 を区別して記録した。すべての回が「ended in the editor」・0・完全回収で、何も残らなかった [実測]
- 判定不能は成功に数えない。判定不能の回がある確認は INCONCLUSIVE（終了コード 1）になる
- 新しい観察 F-C1: GDB で Stop を `launch` の直後（d = 0）に押すと、終わりまで 13〜17 秒かかった（7.4）。結果は正しい。製品の範囲なので直していない

## 2. 開始時の確認 [実測]

| 項目 | 結果 |
| --- | --- |
| HEAD・origin | どちらも `c5118dd`。`git fetch` の後も一致 |
| 作業ツリー | 変更なし |
| CI Run 50742646286（`c5118dd`） | 確認の開始時は実行中。後で確かめ、**3 つのジョブとも成功**（Windows x86_64 14 分 16 秒、macOS Apple Silicon 8 分 57 秒、リリースのメタデータ 2 分 26 秒）。Node.js 20 の非推奨の注記だけ |

## 3. 対象 A: `SessionObserver`

### 3.1 現行の問題 [コード]

| 問題 | 内容 |
| --- | --- |
| 削除を妨げる | 通知を Python の `open` で読む。Windows の `open` は削除の共有を許さないので、読んでいる間の atc の削除が 32 になる（P-1 の 3.4・3.5） |
| 一覧の失敗を削除と見なす | `_list` は、`status/` などの一覧に失敗すると、何も見つからなかったことにする。その中のファイルは、すべて「消えた」と記録される |
| 消え方を区別しない | セッションごと消えたファイルと、単独で消されたファイルが同じ「消えた」になる |
| 読み取りの失敗を区別しない | 失敗の理由（消えた、共有違反、JSON でない）を残さない |
| スレッドが止まりうる | 観測の 1 回で想定外の例外が出ると、スレッドが終わり、以後は何も記録しない |
| 前の記録を指しうる | `latest()` は最後に現れたセッションを返す。今回のセッションを観測できなかった場合、前の回のセッションを返す |
| 観測できないと例外になる | `observation` は、ファイルが何もないと `stop` を `None` にし、呼び出し側の `result["stop"][0]` が例外になる |
| 最初の観測の時刻 | 観測を始める前からあったファイルも、出現の下限を観測の開始時刻にする |

### 3.2 Windows の共有と削除 [実測]

使い捨てのスクリプトで、開いている間の削除と、セッションのディレクトリの移動（atc の `discard` と同じ名前の変更）を試しました。

| ほかのプログラムが開いている状態 | 削除（`DeleteFileW`） | 削除の直後の一覧 | ディレクトリの名前の変更 |
| --- | --- | --- | --- |
| 読み・書き・削除の共有（`FILE_SHARE_DELETE` あり） | 成功 | 名前はすぐに消える（開き直すと 2） | 5 で失敗 |
| 読み・書きの共有だけ（Python の `open`） | 32 | 残る | 5 で失敗 |
| 中のディレクトリ（`status/`）を一覧している途中 | — | — | 5 で失敗 |
| セッションのディレクトリ自身を一覧している途中 | — | — | 成功 |

- この Windows の `DeleteFileW` は、開いているハンドルがあっても名前をすぐに消す（POSIX の削除）。読み取りは、消えた後も同じハンドルで続く
- **ディレクトリの名前の変更は、共有の仕方によらず、中のファイルが開かれている間と、中のディレクトリが一覧されている間は失敗する。** 観測の道具が atc の移動を一瞬妨げることは、共有を変えても残る。atc は 5 を 20 ms ごとに 2 秒まで再試行する（`store.rs` の `retries`）[コード]

### 3.3 採用した方式

- **`winproc.read_shared(path, limit, during)`**（`winproc.py`）: `CreateFileW` を `GENERIC_READ`、共有 `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`、`OPEN_EXISTING`、`FILE_FLAG_OPEN_REPARSE_POINT`（リンクはたどらない）で開き、`msvcrt.open_osfhandle` で記述子にして読む。既存の `_declare`・`_close`・`INVALID_HANDLE` を再利用した
  - ハンドルの解放: 記述子にできなければ `CloseHandle`。`os.fdopen` に失敗したら記述子を閉じる。それ以後は `with` で閉じる。読み取りの途中の例外でも閉じる
  - 失敗は `ctypes.WinError` で、`open` と同じ `FileNotFoundError`・`PermissionError` になる
  - `during` は、開いている間に呼ぶテスト用の引数
- **`common.read_json(path, during)`**: Windows は `read_shared`、macOS は今までどおり `open`（読み取りと JSON の解釈は同じ）。読むのは最大 1 MiB（atc は 64 KiB まで）
- 外部の依存は加えていない（標準ライブラリの `ctypes`・`msvcrt` だけ）

候補として比べたもの: Python の `open` に `opener` を渡しても共有の指定はできない。`os.open` も同じ。.NET や PowerShell を呼ぶと、外部のプロセスが増え、読み取りが遅くなる。`ctypes` で `CreateFileW` を呼ぶ方式が、P-1 の設計 14.1 の第一候補で、既存の `winproc.py` の方式とも合う。

### 3.4 観測の処理

`SessionObserver` は、セッションのディレクトリ・`adapters/`・`gen/`・`status/` を約 2 ms ごとに見ます。`adapters/` は、`go` のアダプタを知るために加えました（4.3）。

- **区間**: 変化は「そのディレクトリを一覧して、まだ見なかった最後の観測の開始」から「見た最初の観測の終わり」までの間。一覧に成功した観測だけを数える。観測を始める前からあったものの下限は不明（`None`）
- **一覧の失敗**: そのディレクトリについて何も変えない。前に見たファイルは「ある」のまま。失敗は種類ごとに数える（`failures["listing"]`）
- **消え方**（`removed`）: ディレクトリの一覧に成功し、そこにない → `alone`（単独で消された）。ディレクトリ自身がなくなった → その中のすべてが `with the directory`。セッションは `sessions/` から丸ごと移されるので、終わりの削除は `with the directory` になる
- **読み取り**（`read`）: `ok`、`gone before it was read`、`unreadable: <エラー>`、`not JSON`。読めるまで観測ごとに読み直す（最大 100 回）。読めなかったファイルの中身は `None` のままで、何の根拠にもしない
- **例外**: 1 回の観測の例外は数えて記録し（`failures["looks"]`・`errors`）、次の観測を続ける
- **試行のセッション**: `mark()` で既知のセッションを覚え、`since(mark)` で後から現れたものだけを返す。`observation(..., since=mark)` は、新しいセッションがちょうど 1 つのときだけそれを使う。なければ `None`（判定不能）、2 つ以上なら判定不能
- `of(None)` は空、`observation` の `stop` は常に組（観測できなければ「the session was not observed」の判定不能）
- テストのために、`start=False` と `look()` で観測を 1 回ずつ行え、一覧・読み取り・時計を差し替えられる

macOS の読み取りは変えていません。区間・消え方・一覧の失敗・セッションの選び方の変更は、両方の OS に効きます。

### 3.5 変更前後の測定（通知 3000 件）[実測]

方法は [P-1 のレビュー](P1_NOTICE_REMOVAL_REVIEW_R1.md) 7 章と同じです。`c5118dd` の使い捨てのコピーに、測定だけのテスト（`bridge.rs` の tests の中。リポジトリにはない）を加え、本物の `NoticeReader::read` を 20 ms ごとに呼び、別のスレッドが製品の `publish` で通知を 5 ms ごとに 3000 件公開しました。別の Python のプロセスが、変更前（`c5118dd` の `common.py`）か変更後（作業ツリーの `common.py`）の `SessionObserver` で同じ状態のディレクトリを観測しました。コピーのビルドのディレクトリは専用で、測定の全体は Job の中で行いました。交互に 3 回ずつです。

| 実行 | atc の削除の延期（32・5） | 最長の延期 | atc が返した通知 | 観測が見た通知 | 中身を読めた通知 | 読めなかった理由 | 観測の回数 |
| --- | ---: | ---: | --- | ---: | ---: | --- | ---: |
| 変更前 1 | 6 | 26.5 ms | 3000 件、順番どおり 1 回ずつ | 3000 | 2997 | 3（理由は記録されない） | 3466 |
| 変更後 1 | **0** | — | 同上 | 2880 | 2869 | 消えた 8、5 が 3 | 4369 |
| 変更前 2 | 7 | 27.3 ms | 同上 | 2847 | 2841 | 6 | 4616 |
| 変更後 2 | **0** | — | 同上 | 2865 | 2852 | 消えた 11、5 が 2 | 4341 |
| 変更前 3 | 16 | 30.0 ms | 同上 | 2866 | 2860 | 6 | 4701 |
| 変更後 3 | **0** | — | 同上 | 2879 | 2871 | 消えた 8 | 4414 |

- どの実行も、atc の `read` の失敗は 0、期限切れ 0、残り 0。変更前の延期は、P-1 のとおり後の見回りで消えた
- **削除の競合**（atc の延期）は、変更後は 3 回とも 0。変更前は毎回起きた
- **読み取りの失敗**: 変更後は「読む前に消えた」が 8〜11 件、5（アクセス拒否）が 0〜3 件。5 は、削除の途中のファイルを開こうとした場合と見ている [推定]。どちらも atc には影響していない（延期 0）
- **観測率**: 見た通知は 95〜100%。見なかった通知は、2 回の観測の間に現れて消えたもの。中身を読めたのは、見た通知の 99.5% 以上。変更前後で大きな違いはない
- 観測の間隔の最長（区間の幅）は、変更前 14〜16 ms、変更後 12〜13 ms

### 3.6 共有の違いを決定的に確かめるテスト

自然の競合は確率的なので、`observer_check.py` に次を入れました（Windows だけ）。

- 観測の読み取り（`SessionObserver.read`）でファイルを開いている間に、`os.remove`（`DeleteFileW`）で消す。成功し、名前がすぐに消え、中身は読める
- 対照: Python の `open` で開いている間の同じ削除は 32 で失敗する（テストがこの違いを見分けられることの確認）
- 読み取りの途中の例外の後、親のディレクトリの名前を変えられる（ハンドルが残っていれば 5 で失敗する。対照も確かめる）
- 読み取り 1,200 回（成功、JSON でない、ない、途中の例外）の前後で、プロセスのハンドルの数が増えない
- 観測のスレッドを動かしたまま、通知の公開と削除を 400 回繰り返す。削除の失敗は 0、観測の失敗は 0。読めなかった通知の中身は `None`

## 4. 対象 B: `classify_stop`

### 4.1 現行の問題 [コード]

- `disconnecting` の**消滅**を「所有者が Stop を知った遅くともの時点」とし、消える前に現れた `go`（`proceed: true`）を `go first` にしていた。P-1 の後は、所有者が読んでから消すまでに最大 2 秒と 1 回の見回り（消せなければセッションの終わりまで）かかる。**Stop を読んだ後に誤って許可された `go` を、通知が消える前なら `go first` と判定しうる**（P-1 の設計 14.1）
- すべての `disconnecting` を同じに扱い、アダプタ（`start`）を区別しない。別のアダプタの Stop の後の、正当な `go` を違反にしうる
- 最初の `go` だけを見る。複数の世代を区別しない
- `go` がない、または `proceed: false` なら、それだけで Stop first にする。`go` を観測し損ねた場合と区別しない
- 通知の番号の抜け（観測し損ねた通知）を見ない
- 消え方（単独・セッションと一緒）を区別しない

### 4.2 プロトコルから言えること [コード]

| 事実 | 根拠 |
| --- | --- |
| 拡張機能は通知を番号の順に 1 件ずつ、完全な形で公開する（一時ファイルからのハードリンク）。保留が 64 件以上なら書かずに捨てる | `protocol.js` の `Notices.send`・`publish` |
| `disconnecting` は、`restart: true` のない最初の `disconnect`・`terminate` で、要求がアダプタに届く前に書く。例外は、Restart で始まったアダプタの最初の `disconnect` で、最大 1 秒保留してから書く（F-4） | `receiver.js` の `track`・`hold`・`explain` |
| 所有者は、通知を読んだ後でだけ消す。消せなければ削除だけを後で試す（P-1）。通知でない内容と、通常のファイルでないものは、何も伝えないものとして消す | `bridge.rs` の `NoticeReader::read` |
| 1 回の見回りで、所有者は通知を最初に読み、読んだ `disconnecting` を `StopNoticed` として、同じ見回りの起動フックの記録（`launched` など）より先に渡す | `owner.rs` の `collect`、DBG2_DESIGN.md 17.3 |
| `StopNoticed` は、現在のアダプタ（同じ `start`）の場合だけ、以後そのアダプタのどのプログラムも許可しない（`is_stopped`・`deny`・`proceed`）。まだ見えない次のアダプタの Stop は、そのアダプタが見えた時点で効く | `session.rs` の `handle`・`stopped`・`deny`・`proceed`・`keep`・`replace` |
| `go` は完全な形で公開する。atc は、`proceed: true` の `go` を公開できた後でだけ「run N started (process P)」を表示する | `owner.rs` の `go`・`permit`、`commands/debugger.rs`、DBG2_DESIGN.md 17.4 |
| `gen/` の記録は、セッションがある間は誰も消さない | `owner.rs` の `check_records` の説明 |
| セッションの終わりの削除は、`sessions/` から `partial/` への移動で丸ごと消える | `store.rs` の `discard_with` |
| 世代 N の要求と答え（`gen/N.request.json`・`gen/N.ready.json`）はアダプタの番号 a を、`adapters/a.started.json` はそのアダプタの `start` を持つ | `bridge.rs` の `GenerationRequest`・`Ready`・`AdapterStarted`、Windows は `host.rs` の `HostStarted`（平らにした形） |

これらから、次が言えます。

- **通知の単独の消滅は、所有者がその通知を読んだことを示す。** 消すのは所有者だけで、読んだ後にしか消さない。セッションの終わりの削除は丸ごとの移動で、単独の消滅にはならない
- **読んだ時点は、出現と消滅の間のどこか**で、外からは分からない。P-1 で、消滅は読んだ時点より遅れうる
- **`disconnecting` が現れる前に公開された `go` は、所有者がその Stop を知る前の許可**である。所有者が Stop を知る経路は通知だけ
- **`disconnecting` が単独で消えた後に現れた、同じアダプタの `proceed: true` の `go` は違反**である。同じ見回りで読んだ Stop は、その見回りの許可より先に効く
- **別のアダプタの Stop は、そのアダプタの `go` を止めない。** アダプタを区別しないと、正当な `go` を違反にする
- **`go` を見なかったことは、`go` がなかった証明にならない。** `go` は消えないが、セッションごと 2 回の観測の間に現れて消えうる。atc の出力（「run N started」がない）が証明になる

### 4.3 判定条件の一覧

`judge_stop(files, stdout, stderr)` は、判定（`classify_stop` の組）と根拠（`basis`）を返します。各 `go`（`proceed: true`）について、そのアダプタ s（`gen/N.request.json` か `ready` の `adapter` → `adapters/a.started.json` の `start`）の `disconnecting` を見ます。区間の前後は、重なりも境界の一致もない場合だけ決めます（`order`）。

| 判定 | 条件 |
| --- | --- |
| **violation** | s が分かり、s の `disconnecting` のどれかが**単独で消えた区間**が、`go` の**出現の区間**より明確に前 |
| **go first**（その `go`） | s の最初の `disconnecting`（最小の番号）の**出現**より、`go` の出現が明確に前。かつ、それより小さい番号の通知をすべて見ていて、中身を読んだか、`go` より明確に後に現れた。s が分からない場合は、すべての `disconnecting` について同じ |
| 関係しない（その `go`） | s が分かり、s の `disconnecting` を見ていない。最後に見た通知より `go` が明確に前に現れ、それまでの通知をすべて見て読んだ（それより後の通知は `go` の後） |
| **判定不能**（その `go`） | 上のどれでもない。例: `disconnecting` の出現から消滅の間の `go`、区間の重なり・同じ境界、`disconnecting` が単独で消えなかった（最後まで残った、セッションと一緒に消えた）、`disconnecting` を 1 つも見ていない、前の番号の通知を見ていない・読めていない、s が分からないのに `disconnecting` の消滅の後、同じファイルが 2 回現れた |
| **判定不能**（全体） | `go` の中身を読めなかった、`proceed` が真偽値でない、セッションを観測できなかった、新しいセッションが 2 つ以上 |

全体の判定は、次の順です。

1. どれかの `go` が違反なら **violation**（ほかの判定不能な記録で隠さない）
2. 判定不能な `go` があれば **判定不能**
3. `proceed: true` の `go` があるのに、atc が「run N started (process」を表示していなければ **判定不能**（観測と出力が合わない）
4. 最後の世代（`gen/` のどの記録でもよい、最大の番号）が `proceed: true` なら、その判定が go first のときだけ **go first**。それ以外は判定不能
5. 最後の世代に `proceed: true` がない場合（`proceed: false`、`go` がない、世代がない）:
   - atc の出力がなければ **判定不能**
   - atc がその世代を「run N started (process」と表示していれば **判定不能**（`go` を見落とした）
   - プログラムの出力（`[N:out]`・`[N:err]`）があれば **判定不能**
   - それ以外は **stop first**（理由: `proceed: false` とその文言、`go` がない、世代がない）

試行の結果は、判定と別に確かめます（7.4）: 終了コード 0、「ended in the editor」、「every process of the session has ended」、VS Code が扱ったセッションと観測したセッションの一致、残りなし。

### 4.4 外からのファイルの観測だけでは証明できないこと

- **所有者が通知を読んだ時点。** 出現と消滅の間としか言えない。P-1 で消滅が遅れると、その間は 2 秒以上になりうる
- **所有者が許可を決めた時点。** `go` の出現は公開の後
- **2 回の観測の間に現れて消えたものの存在。** 通知は番号の抜けで分かる場合があるが、最後の通知の後の抜けは分からない。`go` はセッションごと消える場合がある
- **消したのが所有者であること。** プロトコルと、状態のディレクトリが本人だけのものであることからの判断で、ファイルの観測からは分からない
- **読めなかったファイルの中身。** 所有者は読めたかもしれない
- **プログラムが `main` より先に進んだか。** プログラムの出力と atc の表示から判断する。出力のないプログラムでは分からない
- **VS Code の時刻と観測の時刻の関係。** ドライバの記録は VS Code の時計（`Date.now()`）で、観測の時計（`time.monotonic()`）とは別。前後の判定には使わない
- 観測の道具の JSON の解釈が、atc（serde）の解釈と同じであること。拡張機能が書くファイルでは同じと見ている [推定]

### 4.5 保証できる順序と、実測からの推定

| 区別 | 内容 |
| --- | --- |
| プロトコルで保証 | 4.2 の各行。判定の規則は、これと区間の明確な前後だけを使う |
| 実測からの推定（判定には使わない） | 所有者の見回りは 20 ms ごと。拡張機能の通知は、VS Code が要求を送ってから数 ms で現れる。DBG3_DESIGN.md 7.3 の「読んだ後に `proceed: true` が出れば、少なくとも見回り 1 回分遅れて現れるはず」も推定で、判定には使わない |

## 5. 対象 C: Windows の S-R

### 5.1 現状 [コード]

- `stop_right_after_the_launch` は `ON_REQUEST` にあり、`main` は Windows で `ON_REQUEST` を加えない。名前を指定しても Windows では動かない
- 最初に `developer_mode()`（macOS の `DevToolsSecurity`）を確かめる
- 観測したセッションを `latest()` で選ぶ
- 期待と違う回があると、その場で例外になり、それまでの回の記録（`note("S-R", rounds)` は最後）が残らない
- 判定不能の回も、確認としては成功になる

### 5.2 実装

- **`gdb_stop_right_after_the_launch`**（`WINDOWS_ON_REQUEST`）: 名前を指定したときだけ動く。既定のチェックにも `--all` にも入らない。中身は macOS の S-R と同じ関数で、Windows では Developer mode を確かめない（macOS の認証ダイアログの確認は持ち込まない）
- 既存のドライバの `stopAfter`（VS Code が `launch` を送ってから d ms 後に Stop）、隔離した VS Code（`Editor`）、Job、`--delays`・`--rounds` を使う
- 1 回ごと（`stop_round`）: ドライバの記録を空にし、`mark()` の後に問題 B（子と孫を作るプログラム）を開始し、atc の終わりとウィンドウのセッションの終わりを待ち、`observation(..., since=mark)` で観測を取る。記録するもの:
  - 判定と理由（`stop`）、根拠（`stop basis`: 通知ごとの事件・`start`・読み取り・消え方、世代ごとの `proceed`・文言・アダプタ・判定）、ファイルの区間（atc の開始からの ms）、観測の統計（観測の回数、最長の区間、一覧と読み取りの失敗、観測の例外）
  - VS Code の順序（`editor`）: `launch` の送信、Stop、`terminate`・`disconnect` の送信と応答、`launch` の応答と成否、アダプタの終了、デバッグセッションの終了、「`launch` の応答の前の Stop」（F-2）、ドライバが記録した atc のセッション
  - プログラム（`program`）: 作られた（`gen/1.launched.json`）、この回に見えたプロセス、許可された世代、atc の「run N started」、出力、atc の終わりの表示
  - atc の出力・終了コード・「ended in the editor」・完全回収・回収未確認・警告、ウィンドウがセッションを離れるまでの時間、VS Code と観測のセッションの一致
- 判定（`judge_round`）: 違反、回収未確認（その場所は OS の再起動まで残す）、プロセスかファイルの残り（`expect_nothing_left`）、ウィンドウがセッションを離れない場合は、**その場で止める**（DBG3_DESIGN.md 7.1 のすぐに止める条件）。終了コード・終わり方・回収の表示・セッションの一致が違う回は `problems` に記録し、次の回に進む（残りがないことを確かめた後なので、次の回に影響しない）
- 集計（`tally`・`outcome`）: Stop first・go first・違反・判定不能を別に数える。違反か `problems` があれば失敗、判定不能の回があれば（1 回も動かなかった場合も）INCONCLUSIVE、それ以外が成功
- `main`: `Inconclusive`（`CheckError` の一種）を失敗とも成功とも別に数え、「INCONCLUSIVE (判定不能)」と表示し、終了コードを 1 にする。`--report` は確認ごとの `finally` で書くので、Ctrl+C で止めても、それまでの回の記録が残る（回の記録は終わるごとに `REPORT` に入る）。Windows でも、名前を指定しないときに「not run (name them)」を表示する
- ドライバ（`driver/extension.js`）: アダプタの記録（`tracker`）に、その VS Code のデバッグセッションの atc のセッション（`atcSession`）を加えた

macOS の S-R も同じ関数なので、同じ変更（回ごとの記録、続行、INCONCLUSIVE）が効きます。macOS では実行していません（9 章）。

### 5.3 GDB と LLDB の違い

- GDB の DAP は `terminate` に対応するので、VS Code の Stop は先に `terminate` を送り、拡張機能はそこで `disconnecting` を書く [実測]
- Windows では Restart ごとに新しいアダプタになる。複数のアダプタの通知の区別（4.3 の s）は、この場合のため
- 起動フックは GDB の中の `gdb_launch.py`。`main` の内部のブレークポイントで止めて `go` を待つ。プログラムは `go` の前から作られている（Stop first の回でもプロセスが見える）
- macOS の認証ダイアログの確認（S-G・S-H・R-*）は Windows にない

### 5.4 F-2（`launch` の応答の前の Stop）

`editor` の「Stop before the answer to launch」に回ごとに記録します。7.4 の試行では、d = 0 の 2 回とも、VS Code は `launch` の応答の約 30 ms 前に `terminate` を送りました [実測]。d = 25 以上では応答の後でした。

## 6. 変更したファイル

| ファイル | 変更 |
| --- | --- |
| `tools/debugger-check/winproc.py` | `read_shared`（削除を許す読み取り）と `CreateFileW` の宣言 |
| `tools/debugger-check/common.py` | `Inconclusive`、`read_json`、`failure_of`、`SessionObserver` の書き直し（3.4）、`order` の不明な境界、`judge_stop`・`classify_stop`（4.3）、`event_of`・`stop_of`・`was_read`、`observation` の `since` と根拠・統計 |
| `tools/debugger-check/vscode.py` | S-R の書き直し（`stop_round`・`judge_round`・`tally`・`outcome`・`editor_order`）、`gdb_stop_right_after_the_launch`、`WINDOWS_ON_REQUEST`、`main` の INCONCLUSIVE と報告の書き込み、S-G の消滅を単独のものに限った |
| `tools/debugger-check/driver/extension.js` | `tracker` の記録に `atcSession` |
| `tools/debugger-check/observer_check.py`（新規） | 自動テスト（7.1） |
| `tools/debugger-check/README.md` | 判定の規則、Windows の S-R、`observer_check.py` |
| 文書 | この文書、[DBG3_DESIGN.md](DBG3_DESIGN.md) 17 章、[P1_NOTICE_REMOVAL_DESIGN.md](P1_NOTICE_REMOVAL_DESIGN.md) 14.1 の注記、[DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) の DBG3 の行、[内部文書の索引](../README.md) |

`check.py`（macOS の R-*）は変えていません。`observation` の呼び方は同じで、`stop` が `None` にならなくなっただけです（R-D の条件 `result["stop"] is None or ...` はそのまま成り立つ）。`keep_check.py` も変えていません（`observation` と `SessionObserver` を差し替えるので、影響しない）。

## 7. 検証

### 7.1 自動テスト（`observer_check.py`）[実測]

`python -B tools\debugger-check\observer_check.py`: **37 件すべて成功**（約 2 秒）。

| 区分 | 件数 | 内容 |
| --- | ---: | --- |
| `Order` | 1 | 重なり、同じ境界、不明な下限 |
| `Rules`（判定の規則） | 21 | `go` が Stop の出現より前（go first）、消滅より後（違反）、出現と消滅の間（判定不能）、区間の重なり（5 通り）、同じ境界、削除の延期（延期中は判定不能、消滅の後は違反）、Stop の中身を読めない、`go` を読めない、Stop が最後まで残る・セッションと一緒に消える、`go` がない（atc の出力で Stop first・判定不能・出力なしは判定不能・世代なし）、`proceed: false`、atc が許可を表示しない、Stop を見ない、前の番号の通知を見ない・読めない・`go` の後に現れた、違反を判定不能で隠さない、複数の通知と世代（Restart の後の Stop）、別のアダプタの Stop、アダプタが不明、`start` のない通知、2 回現れたファイル、観測できなかったセッション |
| `Observer`（観測） | 8 | 出現と消滅の区間、一覧の一時的な失敗（削除と見なさない、区間の下限）、`sessions/` の一覧の失敗、セッションと一緒の消滅、読み取りの失敗の種類と再読、試行のセッション（前のセッションの記録が残る場合、`mark`・`since`・`latest`・`of(None)`）、観測できなかった試行の `observation`、観測のスレッドの例外 |
| `Tally`（S-R の集計） | 2 | 判定不能・0 回・未知の判定は INCONCLUSIVE、違反と `problems` は失敗、`main` が INCONCLUSIVE を成功に数えない（終了コード 1） |
| `SharedReading`（Windows） | 5 | 3.6 のとおり |

### 7.2 変異テスト（隔離したコピー）[実測]

作業ツリーの `tools/debugger-check` をスクラッチの場所に複写し、1 つずつ変えて `observer_check.py` を動かしました。

| # | 変異 | 結果 | 失敗したテスト（主なもの） |
| --- | --- | --- | --- |
| M0 | 変更なし | 37/37 成功 | — |
| M1 | `classify_stop` を `c5118dd` のものに戻す | 検出（15 件） | 出現と消滅の間、削除の延期、重なり、`go` がない、別のアダプタ など |
| M2 | 通知の出現と削除を取り違える | 検出（5 件） | 出現と消滅の間、削除の延期、最後まで残る、重なり、同じ境界 |
| M3 | 区間の重なりを中点で確定する | 検出（3 件） | `Order`、重なり、同じ境界 |
| M4a | 判定不能を期待どおりに数える（集計） | 検出（1 件） | `test_outcomes` |
| M4b | INCONCLUSIVE の確認を成功に数える（`main`） | 検出（1 件） | `test_the_runner_does_not_pass_a_check_that_is_inconclusive` |
| M5 | 違反を見逃す | 検出（5 件） | 違反、削除の延期、隠さない、複数の世代、別のアダプタ |
| M6a | `FILE_SHARE_DELETE` を外す | 検出（2 件） | 決定的なテストと、公開と削除の繰り返し |
| M6b | Windows でも Python の `open` で読む | 検出（2 件） | 同上 |
| M7 | 一覧の失敗を削除として扱う | 検出（3 件） | 一覧の失敗、`sessions/` の失敗、セッションと一緒の消滅 |
| M8 | 試行のセッションを最後に見たものにする | 検出（1 件） | 観測できなかった試行 |
| M9 | atc の出力なしで Stop first にする | 検出（3 件） | `go` がない、`proceed: false`、複数の世代 |
| M10 | セッションと一緒の消滅を単独の消滅にする | 検出（1 件） | セッションと一緒の消滅 |

**12 種類すべてを検出しました。** M6a・M6b は決定的なテスト（3.6 の 1 つ目）だけでも検出します。

### 7.3 `SessionObserver` の測定

3.5 のとおりです。

### 7.4 Windows の S-R の動作確認 [実測]

`target\debug\atc.exe`（作業ツリーの製品のコードのまま `cargo build --locked`）で、次を実行しました。隔離した VS Code のプロファイル・拡張機能のディレクトリ・`LOCALAPPDATA`・`APPDATA`・Contest は、すべて一時ディレクトリで、利用者の VS Code・設定・状態のディレクトリは使っていません（`%LOCALAPPDATA%\atc\debugger` は前後とも存在しない）。

```powershell
python -B tools\debugger-check\vscode.py --report <scratch>\report-1.json --delays 0,25,100,400 --rounds 2 gdb_stop_right_after_the_launch
```

結果: 55 秒、`INCONCLUSIVE (判定不能): 1 of 8 rounds are 判定不能`、終了コード 1（設計どおり）。

| d | 回 | 判定 | 根拠（atc の開始からの ms） | `launch` の応答の前の Stop | プログラム | 終わるまで |
| ---: | ---: | --- | --- | --- | --- | ---: |
| 0 | 1 | stop first | `disconnecting` 出現 6512〜6515、単独で消滅 6535〜6538、`go` は `proceed: false`（「the debug session is being stopped in the editor」）6598〜6601 | はい | 作られたが許可なし | 17.1 s |
| 0 | 2 | stop first | 同じ形 | はい | 同上 | 13.1 s |
| 25 | 1 | stop first | `disconnecting` 2508〜2511、消滅 2537〜2541、`go` は `proceed: false` 2540〜2544 | いいえ | 同上 | 2.8 s |
| 25 | 2 | stop first | 同じ形 | いいえ | 同上 | 2.8 s |
| 100 | 1 | go first | `go`（`proceed: true`）2589〜2593 が `disconnecting` 2610〜2613 より前 | いいえ | 許可、出力なし、「run 1 was ended together with the session」 | 2.9 s |
| 100 | 2 | **判定不能** | `go` と `disconnecting` が同じ観測で現れた（どちらも 2662.5〜2666.2） | いいえ | 許可、出力なし | 2.9 s |
| 400 | 1 | go first | `go` 2567〜2571、`disconnecting` 2871〜2874 | いいえ | 許可、出力あり（子・孫あり）、同上 | 3.2 s |
| 400 | 2 | go first | `go` 2649〜2652、`disconnecting` 2965〜2968 | いいえ | 同上 | 3.2 s |

- **8 回とも**: 終了コード 0、「the debug session ended in the editor」、「every process of the session has ended and its files were removed」、警告なし、VS Code のセッションと観測のセッションが一致、プロセスとファイルの残りなし、ウィンドウがセッションを離れた。プログラムは 8 回とも作られ（`gen/1.launched.json`）、許可は 4 回
- 観測: 一覧と読み取りの失敗 0、観測の例外 0、区間の幅の最長 18.1 ms
- **F-C1（観察。製品の範囲）**: d = 0 の 2 回は、終わるまで 13〜17 秒かかりました。VS Code は Stop の 1 ms 後に `terminate` を送り、GDB は 7 ms で応答しましたが、プログラムはその後に作られ（`launch` の処理の続き）、所有者は `proceed: false` で拒否しました。GDB はプログラムを止めた状態（`stopped`）を報告し、VS Code は `terminated` を待ち続けました。約 10 秒後に atc が「ending the debug session」「ending the debugger without the editor」を表示し、その後に VS Code が `disconnect` を送りました [実測]。所有者の `disconnect_by`（10 秒、DBG2_DESIGN.md 17.3）による終わりと見ています [推定]。結果は正しく（ended in the editor、0、完全回収）、違反ではありません。直すかどうかは利用者の判断です（DBG3-C の正式な S-R で回数を増やして確かめる）
- 回帰: 同じ `atc.exe` で Windows の既定のチェックから `gdb_debug_in_the_window` と `gdb_stop_in_the_gap_of_a_restart`（DBG3_DESIGN.md 7.5 にあるもの）を動かし、**2/2 成功**

### 7.5 そのほかの確認

| 確認 | 結果 |
| --- | --- |
| `vscode.py`・`common.py`・`check.py` の読み込み（Windows） | 成功 |
| `node --check driver/extension.js` | 成功 |
| AGENTS.md の全体の検証 | 10 章 |

## 8. 既知の制限

- 4.4 のとおり、外からの観測だけでは証明できないものがあり、判定不能はなくならない。7.4 では 8 回に 1 回だった
- 観測の道具は、まだ atc に影響しうる: 一覧と読み取りの間は、atc のセッションのディレクトリの移動（終わりの削除）が 5 で失敗する（3.2）。atc は 2 秒まで再試行するので、7.4 では警告は出なかったが、直接は測っていない
- 削除の途中のファイルを開くと 5 になり、「unreadable」と記録する（3.5）。その通知は判定の根拠にならない
- 観測の分解能は約 2〜4 ms で、区間の幅は最長 18 ms だった。それより近い変化の前後は判定不能
- 通知の番号の抜けで見落としを知るのは、後の番号を見た場合だけ
- macOS で、`observer_check.py` の Windows 以外のテストを含め、何も実行していない（9 章）
- `vscode.py` の `main` は、`Place` の作成の途中で失敗すると、その一時ディレクトリを残す（以前からの動作。変異テストの最初の不完全なコピーで起き、作った 13 個の空のディレクトリを消した）。直していない

## 9. NOT RUN

- DBG3-C の正式な S-R（d = 0・10・25・50・100・200・400 を各 3 回）と、その完了の判定
- macOS のすべて: `observer_check.py`、`vscode.py` の S-R・S-G・S-H・既定のチェック、`check.py`（R-* を含む）、`keep_check.py`、`install_check.py`。macOS の読み取りは変えていないが、観測と判定の変更は macOS にも効く
- Windows の `vscode.py` の既定のチェックの全体（2 件だけ実行）、`--installed`、導入した製品のバイナリでの確認（DBG3_DESIGN.md 7.5 の他の項目）
- 実際のウイルス対策ソフトなど、ほかのプログラムによる妨害
- CI（push していない）

## 10. AGENTS.md の検証と後片付け [実測]

作業ツリーそのもので、PowerShell から行いました。Rust のコードは変えていません。

| 確認 | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功 |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告は以前からのもの（`stress.rs`・`commands/stress.rs`・`watch_tui.rs`・`workspace.rs`・`tui/view.rs`）だけ |
| `cargo test --locked --all-features --no-fail-fast` | 成功。本体 2,820 件成功・0 件失敗・54 件無視。ほかのテストのバイナリもすべて成功 |
| `git diff --check` | 成功（改行の変換の注記だけ） |

後片付け:

- プロセス: 確認の後、隔離した VS Code・GDB・atc・プログラム・一時ディレクトリの名前を持つプロセスは残っていない（`Win32_Process` の一覧で確かめた）。実行は Job の中で行った
- 一時ディレクトリ: `vscode.py` の各確認は自分の一時ディレクトリを消した。8 章の 13 個の空のディレクトリ（変異テストの不完全なコピーのもの）は、作った時刻と中身を確かめてから消した。利用者の `%LOCALAPPDATA%\atc\debugger` は存在しないまま
- 測定のコピー（`c5118dd` の展開、専用のビルドのディレクトリ）と変異のコピーは、作業ツリーの外のスクラッチの場所にだけ作り、結果の JSON を残して消した

## 11. 独立レビュー R1 の R-1〜R-3 への対応と、正式な S-R の合格条件（2026-12-21）

利用者の指示で、R1 の推奨 R-1・R-2・R-3 に対応しました。R-2 は、回収未確認の保護に関わるので必須として扱いました。O-1〜O-6 と F-C1 の製品の修正は対象外です。製品のコード（Rust・Service・拡張機能の本体）、通信プロトコル、CI の設定は変えていません。[レビューの記録](DBG3_C_WINDOWS_TOOLS_REVIEW_R1.md)の判定と検証の結果は、当時のまま残しています。**未コミットで、R-1〜R-3 の限定の再レビューを待っています。**

### 11.1 開始時の確認 [実測]

| 項目 | 結果 |
| --- | --- |
| HEAD・origin | どちらも `89ee821`（`git fetch` の後も一致） |
| 作業ツリー | 変更なし |
| CI Run 50754273795（`89ee821`） | 開始時は実行中。後で確かめ、**3 つのジョブとも成功**（Windows x86_64 13 分 5 秒、macOS Apple Silicon 11 分 11 秒、リリースのメタデータ 2 分 43 秒） |
| レビューの記録 | `DBG3_C_WINDOWS_TOOLS_REVIEW_R1.md` を読んだ（R-1〜R-3 は 2 章、変異 I3・J・K は 9 章、正式な S-R の提案は 11 章） |

### 11.2 R-1: atc の出力のすべての世代の照合（`common.py` の `judge_stop`）

- **変更**: atc の出力に現れる世代をすべて集める（`runs_in_output`: stderr の「run N started (process」、stdout と stderr の「[N:out]」「[N:err]」）。どの世代にも、観測した `proceed: true` の `go` があり、その判定が go first か関係しない（別のアダプタの Stop より前）でなければ判定不能にする。判定の根拠（`stop basis`）に「runs in the output」を残す
- **go first にも同じ見落としがあった。** 観測した最後の世代が go first でも、その後の世代のファイルを観測できていなければ、その世代の違反を見逃しうる。同じ照合を、go first を確定する前にも行う
- **atc の出力がなければ、violation 以外は確定しない。** 前は、出力がなくても go first を確定していた。観測できなかった世代は出力にしか現れないので、出力がなければ判定不能にする（S-R・S-G・S-H・R-* は、いつも出力を渡す）
- **violation は先に返す。** 照合は violation と判定不能な `go` の後に行うので、確定した violation を判定不能で隠さない（出力がなくても violation になる）
- **正当な過去の世代の出力で誤判定しない。** Stop の前に許可された世代（go first）や、別のアダプタの世代（関係しない）の「run N started」と出力は、その `go` が観測されていれば照合を通る
- 回帰テスト（`observer_check.py` の `Rules`、5 件）: レビューの合成の記録（世代 1 が `proceed: false`、出力に「run 2 started」と「[2:out]」→ 前は Stop first、今は判定不能）、`[N:err]` だけ・世代がない場合、go first の後の観測できなかった世代、atc の出力なし、Restart（同じアダプタ）の後の Stop で前の世代の出力がある場合（Stop first のまま）、GDB の Restart（別のアダプタ）の後の Stop、拒否された世代を atc が「started」と表示した場合、出力の不一致があっても violation

### 11.3 R-2: 回収未確認の場所の保護（`vscode.py`、`common.py` の `Place`）

- **認識したらすぐに保護する**（`protect`）: `stop_round` は、atc が終わった直後に、出力の「could not confirm」で回収未確認を認識し、`place.keep = True` にする。観測の後に violation を認識したら、場所を調査のために残す（`Place.held` に「the investigation of a violation」）。どちらも、ウィンドウの待ち・観測・判定・例外・Ctrl+C より前
- **`judge_round` も最初に同じ保護をする**（二重の守り）。その後で、回収未確認と violation の**両方**を確かめ、両方の理由を記録（`stopped the run`）してから止める。前は violation の `expect` が先で、回収未確認の場所を残さずに止まった
- **記録を残す**: 回は atc が終わった時点で `rounds` に入り（`--report` の対象）、観測の結果は同じ記録に足す。場所が残る場合は、`Place.close` の前に全部の回を場所の中の「S-R rounds.json」に書く（`keep_rounds`。`--report` を付けなくても調べられる）
- **`Place.held`**: 回収未確認以外の理由（violation）で場所を残す。`Place.close` は「kept for the investigation of a violation: <場所>」と表示する。回収未確認の「kept until the system restarts」とは別の表示で、こちらは再起動を待たずに消してよい。`keep` の動作は変えていない
- 後続の試行は始めない（`judge_round` が例外で止める）。回収未確認の場所は自動では消さない
- S-G・S-H の保護（最初に `keep = True`、すべての確認の後でだけ外す）は変えていない。`keep_check.py` を Windows で macOS の経路のまま動かし、17/17 成功 [実測]

> **追記（R2 の後、2026-12-21）**: R2-M1 に対応し、保護の開始を atc の起動の前に移しました。atc の終了の直後の認識より前の Ctrl+C・タイムアウトでも、場所は残ります。保護を外すのは、atc が回収を表示し、道具も何も残っていないと確かめた後だけです（12.2）。**回収未確認と violation が同じ回なら、再起動まで残す扱いが優先します。** 上の「再起動を待たずに消してよい」は、violation だけの場合です。両方のときの 2 行目の表示は「also kept for the investigation of a violation」に変えました（N-4。12.4）。

### 11.4 R-3: S-R の最終判定の自動テスト（`observer_check.py` の `StopRightAfterTheLaunch`）

`keep_check.py` と同じ方法で、`vscode.main` から `stop_right_after_the_launch`・`stop_round`・`judge_round` の実際の流れを動かします。本物の `Place`（一時ディレクトリ、`Place.close`）を使い、VS Code（`Editor`）、atc（`Place.start` と CLI）、観測（`SessionObserver`・`observation`）を代役にします。`--report` も本物です。2 つの遅延 × 2 回の 4 回で、回ごとの観測の判定と atc の出力を与えます。

| テスト | 確かめること |
| --- | --- |
| 全試行が正常 | 成功（終了コード 0）。4 回とも開始、場所は消える。集計・表示・JSON が一致 |
| 判定不能を含む | INCONCLUSIVE、終了コード 1、「0 of 1 checks passed, 1 inconclusive」。集計・表示・JSON が一致 |
| violation | FAILED、2 回目で止まり 3 回目を始めない。JSON に 2 回と violation の理由。場所が残り（調査のため）、「S-R rounds.json」がある |
| 回収未確認 | FAILED、次の回を始めない。場所が「kept until the system restarts」で残る |
| violation と回収未確認が同じ回 | 両方の理由を記録。両方の表示で場所が残る |
| 通常の失敗と判定不能 | FAILED（INCONCLUSIVE で隠れない）。集計の「with problems」が 1 |
| 残ったもの | FAILED、その場で止まる |
| 途中の例外・Ctrl+C | それまでの回が JSON に残る。Ctrl+C では「checks passed」の行を出さない |
| 回収未確認・violation を認識した後の Ctrl+C | 場所が残り、記録がある |

**最終判定の二重の守り**: S-R の終わりは `expect(not problems)` の代わりに `expect(outcome(summary) != "failed", …)` にしました（`problems` があれば `outcome` は `failed` なので、重複はない）。途中の violation の判定が将来誤って外されても、最後の集計で失敗になり、成功にはならない。

### 11.5 変異テスト（隔離したコピー）[実測]

作業ツリーの `tools/debugger-check` をスクラッチの場所に複写し、変えて `observer_check.py`（51 件）を動かしました。変更なし（M0）は 51/51 成功。

| # | 変異 | 結果 | 検出したテスト |
| --- | --- | --- | --- |
| I3 | S-R が `Inconclusive` を出さない（レビューの I3） | 検出 | 判定不能を含む |
| J | `judge_round` が violation で止めない（レビューの J） | 検出 | violation、両方が同じ回 |
| K1 | `judge_round` が場所を残さない（`stop_round` は残す） | **影響なし（想定どおり）** | 二重の守りの片方だけの変異 |
| K2 | `judge_round` も `stop_round` も場所を残さない（レビューの K と同じ結果） | 検出 | violation、回収未確認、両方、Ctrl+C |
| K3 | 回収未確認で `keep` を立てない（`protect`） | 検出 | 回収未確認、両方、Ctrl+C |
| R1 | R-1 の前の判定に戻す | 検出 | 11.2 の 3 件 |
| R2a | `judge_round` を R-2 の前の順序に戻す（`stop_round` は残す） | 検出 | violation、両方（理由の記録がない） |
| R2b | R2a に加えて、`stop_round` の保護も外す | 検出 | violation、両方、Ctrl+C |
| U | 判定不能を成功扱いにする（集計） | 検出 | 判定不能を含む、`test_outcomes` |
| J+F | violation を無視して試行を続け、最終判定の `failed` も無視する | 検出 | violation、両方、通常の失敗 |
| D | 回収未確認の場所を消す（`Place.close` が `keep` を見ない） | 検出 | 回収未確認、Ctrl+C |
| F | 最終判定の `failed` を無視する | 検出 | 通常の失敗と判定不能 |

- **レビューの I3・J・K は、リポジトリの自動テストで検出される。** K は、片方だけの変異（K1）では二重の守りのため結果が変わらず、両方を外す組み合わせ（K2）で検出する。J は、単独でも「次の回を始めない」の確認で検出し、最終判定の守りがあるため失敗のまま（成功にはならない）
- 変異のコピーは各回の後に消した

### 11.6 実際の VS Code での代表の確認 [実測]

```powershell
python -B tools\debugger-check\vscode.py --report <scratch>\report-r1fix.json --delays 0,200 --rounds 1 gdb_stop_right_after_the_launch
```

26.2 秒、`ok`、`1 of 1 checks passed`、終了コード 0。d = 0 は Stop first（`proceed: false`、`launch` の応答の前の Stop）、d = 200 は go first（atc の出力の世代 1 の開始と出力が、観測した go first の `go` と照合を通った）。2 回とも 0・ended in the editor・完全回収・セッションの一致・回収未確認なし。プロセスと一時ディレクトリの残りなし。

F-C1 の値（VS Code の記録から）: d = 0 は、アダプタの `terminated` の事件がなく、Stop からデバッグセッションの終わりまで 10,592 ms。d = 200 は、Stop の 10 ms 後に `terminated`、終わりまで 267 ms。`editor_order` に「Stop to the end of the debug session (ms)」と「adapter sent terminated」を加えた（この実行の後に加えたので、この実行の値は記録の `editor log` から求めた。新しい欄の計算は合成の記録で確かめた）。

### 11.7 Windows の正式な S-R の合格条件（2026-12-21 承認）

レビューの記録 11 章の提案を、利用者が次の内容で承認しました。**今回は条件を記録しただけで、追加の試行の自動化と正式な S-R の実行はしていません。**

- 遅延は d = 0・10・25・50・100・200・400 ms、各 3 回、合計 21 回を基本とする
- 判定不能が出た遅延だけ、追加の試行を認める。追加は各遅延で最大 3 回、全体で最大 7 回。基本と追加を合わせて最大 28 回。追加は置き換えではない
- すべての試行の記録を残す
- violation が 1 件でもあれば、その場で止め、不合格
- その他の失敗（0・ended in the editor・完全回収・セッションの一致でない回）が 1 件でもあれば不合格
- 回収未確認、残ったプロセスなどがあれば、直ちに止める
- 判定不能は、成功にも失敗にも数えない
- 各遅延で、判定でき（Stop first か go first）、かつ正常な結果が 3 件以上要る
- 全体で、Stop first と go first がそれぞれ 1 件以上要る
- 上限まで行っても条件を満たせなければ、正式な S-R は INCONCLUSIVE とする

**道具の判定と正式な検証の判定は別です。** 道具（`gdb_stop_right_after_the_launch`）の 1 回の実行は、今までどおり、判定不能の回があれば INCONCLUSIVE・終了コード 1、violation か失敗があれば FAILED です（変えていない）。正式な検証は、基本の 21 回と追加の試行の記録を合わせて、上の条件で判定します。追加の試行は、判定不能の出た遅延を `--delays` に指定して道具を再び動かす形を想定しています（自動化していない）。

この条件は Windows のものです。macOS の正式な合格条件には、自動的には当てはめません。

### 11.8 F-C1 の扱い（2026-12-21 の利用者の判断）

- 製品の修正は、今は延期する。既存の期限の短縮や、製品のコードの変更はしない
- 正式な Windows の S-R では、試行ごとに、Stop から終わりまでの時間、`launch` の応答との順序、`terminated` の有無を記録する。道具の `editor` に「Stop pressed」「launch answered」「Stop before the answer to launch」「adapter sent terminated」「Stop to the end of the debug session (ms)」「debug session ended」がある
- 2 つの時間を区別する（N-2 で直した。12.5）。「Stop to the end of the debug session (ms)」は、VS Code の時計で、ドライバの Stop からデバッグセッションの終わりまで。記録の `seconds` は、atc の開始から観測を取った時点までで、観測はウィンドウがデバッグセッションを離れるのを待った後（最大 20 秒）に取るので、atc の終わりとウィンドウの終わりの遅いほうになる（「window left the session after (s)」と同じ値になることが多い）。atc 自身の終わりの時刻は、回ごとには記録していない
- 安全性、終了理由、回収の条件を満たす場合は、約 10 秒の待ち時間だけを理由に不合格にしない

### 11.9 変更したファイル

| ファイル | 変更 |
| --- | --- |
| `tools/debugger-check/common.py` | `judge_stop` の atc の出力の照合（R-1）と `runs_in_output`。`Place.held` と `Place.close` の表示（R-2） |
| `tools/debugger-check/vscode.py` | `protect`・`keep_rounds`、`stop_round` の早い記録と保護、`judge_round` の順序（R-2）、S-R の最終判定の守り（R-3）、`editor_order` の F-C1 の 2 欄 |
| `tools/debugger-check/observer_check.py` | R-1 の 5 件、R-3 の 9 件（計 51 件） |
| `tools/debugger-check/README.md` | 判定と場所の保持の説明 |
| 文書 | この章、[DBG3_DESIGN.md](DBG3_DESIGN.md) 7.5 の注記と 17 章、[DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) の DBG3 の行、[内部文書の索引](../README.md) |

`driver/extension.js`、`winproc.py`、`keep_check.py`、`check.py` は変えていません。

### 11.10 検証 [実測]

| 確認 | 結果 |
| --- | --- |
| `observer_check.py` の全件 | **51/51 成功**（約 2 秒。前回の 37 件と、R-1 の 5 件、R-3 の 9 件） |
| `keep_check.py`（Windows で `vscode.WINDOWS = False`、macOS の経路のまま） | 17/17 成功 |
| 変異テスト | 11.5。12 種類のうち 11 種類を検出、1 種類（K1）は二重の守りのため想定どおり影響なし |
| 実際の VS Code と GDB | 11.6（2 回、成功） |
| Python の構文（`py_compile`） | `common.py`・`vscode.py`・`observer_check.py`・`winproc.py`・`keep_check.py`・`check.py` で成功 |
| `node --check` | JavaScript を変えていないので行っていない |
| `git diff --check` | 成功 |

### 11.11 残る制限と NOT RUN

- 1〜10 章と、レビューの記録 12 章の制限は変わらない（外からの観測だけでは証明できないこと、観測が atc の移動を一瞬妨げうること、O-1〜O-6）
- R-1 で、atc の出力がない場合は go first も判定不能になった。今の確認はすべて出力を渡すので、影響はない
- R-3 のテストは代役を使う。実際の回収未確認と violation は発生させていない（11.6 の実機の 2 回は正常な回だけ）
- 正式な S-R の追加の試行は自動化していない（11.7）
- NOT RUN: 正式な S-R（21〜28 回）と完了の判定、macOS のすべて（`observer_check.py`、S-R・S-G・S-H、`check.py`、`keep_check.py` の macOS での実行）、通知 3000 件の再測定、`cargo` の全体の検証（Rust のコードは変えていない）、CI（push していない）

### 11.12 後片付け [実測]

- プロセス: 確認の後、隔離した VS Code・GDB・atc・プログラムのプロセスは残っていない（`Win32_Process` で確認）。実機の確認は Job の中で動かした
- 一時ディレクトリ: `adc-*`（`vscode.py`・R-3 のテストの場所）、`asr-*`（R-3 のテストの一時ディレクトリ）は残っていない。R-3 のテストは、残す場合の場所も最後に消す。`%LOCALAPPDATA%\atc\debugger` は存在しないまま
- 変異のコピーは、作業ツリーの外のスクラッチの場所にだけ作り、各回の後に消した

## 12. 限定再レビュー R2 の R2-M1・N-2〜N-4 への対応（2026-12-21）

利用者が、[R2](DBG3_C_WINDOWS_TOOLS_REVIEW_R2.md) の必須の修正 R2-M1 と、任意の N-2・N-3・N-4 を承認しました。この範囲だけに対応しています。N-1・N-5、O-1〜O-6、F-C1 の製品の修正は対象外です。R1 で承認したほかの処理、製品のコード（Rust・Service・拡張機能の本体）、通信プロトコル、CI の設定は変えていません。R1・R2 のレビューの記録と判定は、当時のまま残しています。**未コミットで、R2-M1 を中心とする限定の再レビュー R3 を待っています。**

### 12.1 開始時の確認 [実測]

| 項目 | 結果 |
| --- | --- |
| ブランチ・HEAD・origin | `feat/interactive-debugger`。HEAD と origin はどちらも `89ee821` |
| 作業ツリー | R-1〜R-3 の未コミットの変更（8 ファイル）と、R2 の記録（新規、未追跡）。そのまま残した |
| 上書きの事故の防止 | 編集の前に、変更のある 8 ファイル・R2 の記録・`git diff` を、作業ツリーの外（スクラッチの場所）に控え、SHA-256 を記録した。作業ツリーのファイルは、置き換えの編集でだけ変えた。ファイルを書き込み用に開いてから読む一括の処理は使っていない |
| レビューの記録 | `DBG3_C_WINDOWS_TOOLS_REVIEW_R2.md` を読んだ（R2-M1・N-1〜N-5 は 2 章） |

### 12.2 R2-M1: 回収を確かめる前の中断に対する保護（`vscode.py`）

R2 の指摘: 保護は `cli.finish(90)` が正常に戻った後に始まっていた。Windows では、回の途中の Ctrl+C は atc が終わった直後に `finish` から出る（`Popen.wait` は子が終わるまで SIGINT を処理しない）。そのため、atc が「could not confirm」と表示していても、場所が消え、回の記録も残らなかった。

- **保護の開始**: `stop_round` は、回の始めに回を `rounds` に入れる（`reclaim` は「atc was not started」）。`place.start("B")` の直前に、回を「not known」・`unconfirmed: true` にし、`place.keep = True` にする（`protect`）。ここから後の中断では、場所は再起動まで残る
- **回収の確認（既存の契約）**: atc が終わった後に、atc 自身の行（「atc: 」で始まる行）だけで判断する（`reclaim_of`）。[INVARIANTS.md](../INVARIANTS.md) 12 の「回収の結果」のとおり、完全回収（「every process of the session has ended」）と警告付き回収（「nothing of the session runs any more」）だけを確認とする。**「could not confirm」がないことは確認にしない**
- **保護の解除**: atc の確認だけでは外さない。`judge_round` が、道具自身でも何も残っていないこと（`expect_nothing_left`）を確かめた後で、回の前の値に戻す。S-G・S-H と同じく、確認がすべて済んだ後でだけ外す。violation は `Place.held` で残る（調査のため）
- **止める理由**: 回収未確認（「could not confirm」）、atc が回収を言わずに終わった場合、何かが残った場合は、再起動まで残し、その場で止める。violation と同じ回なら、両方の理由を `stopped the run` に記録して表示する
- **起動しなかったことが確実な場合**は、保護を外す（不要に残さない）
  - ウィンドウの操作など、atc の起動の前に失敗した場合は、保護を始めていない
  - `place.start` が `OSError` になり、監視（`Watcher`）にプロセスが渡っていない場合は、`Popen` がプロセスを作れなかった。前の値に戻す。`Cli` は、プロセスを作った直後に監視に渡すので、作った後の失敗はこの条件に当たらず、残す
  - atc が要求を公開する前に終わり（「waiting for VS Code」がない。`Reclaim::NotStarted` で、エディタ・アダプタ・プログラムは起動していない）、状態ディレクトリの `sessions`・`partial`・`requests`・`live` が空で、デバッグのプロセスも動いていない場合（「nothing started」）。回は失敗として記録し、次の回に進む
- **中断**: Ctrl+C、`finish` のタイムアウト、atc の異常終了、起動の直後の例外、観測の例外、レポートの書き込みの失敗のどれでも、確認の前なら場所は残る。`KeyboardInterrupt` は捕まえずに通し、ほかの失敗に置き換えない
- **中断した回の記録**: `reclaim` が「not known」で、atc がそれまでに出した出力（`output so far`）だけを持つ。判定（`stop`）・終了コード・`problems` は作らない。それまでの回の記録はそのまま。後続の回は始めない（例外がループを抜ける）
- S-G・S-H の保護は変えていない

| `reclaim` | 状況 | 場所 |
| --- | --- | --- |
| atc was not started | atc の起動の前の失敗、`Popen` の失敗 | 回の前の値（通常は消える） |
| not known: the round ended before atc did | atc の起動から `finish` が戻るまでの中断 | 再起動まで残す |
| atc said that nothing of the session runs any more | atc の回収の表示（完全・警告付き） | 道具が何も残っていないと確かめた後で、回の前の値。その前の中断と、何かが残った場合は再起動まで |
| atc ended before it published the session, and nothing of a session is left | 公開の前の終了で、何も残っていない | 回の前の値。回は失敗 |
| atc could not confirm the end of the session | 「could not confirm」 | 再起動まで。その場で止める |
| atc ended without saying that nothing of the session runs any more | 上のどれでもない終わり（atc の異常終了など） | 再起動まで。その場で止める |

### 12.3 レポートと `S-R rounds.json` の書き込みの失敗（N-3 と Ctrl+C）

- **N-3**: `keep_rounds` は、`S-R rounds.json` を書けなければ「warning: the rounds could not be written to <パス>: <理由>」と表示する。例外にしないので、場所の保持、本来の失敗の理由、`KeyboardInterrupt`、`--report` のレポートは変わらない
- **`--report` の書き込みの失敗**: 前は `main` の `finally` から例外が出て、Ctrl+C の `KeyboardInterrupt` と確認の本来の結果を置き換えた [コード、変異 W で実測]。`write_report` にまとめ、失敗は「warning: the report could not be written to <パス>: <理由>」と表示する。その確認の行に「(the report could not be written)」を付け、最後に「the report could not be written: <パス>」を出して、終了コードを 1 にする。`KeyboardInterrupt` はそのまま通る。場所は、前から `Place.close` が先なので残っていた（R2 で確認済み）
- 振る舞いの変化: 前は、レポートを書けないと、その時点で例外で実行が終わった。今は、警告の後に次の確認に進み、最後に終了コード 1 になる

### 12.4 N-4: 回収未確認と violation が同じ回の場合

- **再起動まで残す扱いが優先する。** 11.3 の「調査用の場所は再起動を待たずに消してよい」は、violation だけの場合に限る
- 表示: 両方のとき、`Place.close` は「kept until the system restarts: <場所>」の次に「also kept for the investigation of a violation: <場所>」と出す。前は 2 行目が「kept for …」で、再起動を待たずに消せる場所と同じ表示だった。violation だけなら「kept for the investigation of a violation: <場所>」のまま
- violation だけの回でも、道具が回収を確かめる前に中断した場合は、再起動まで残す（同じく「also kept for」）

### 12.5 N-2: 11.8 の `seconds` の説明

11.8 を直しました。`seconds` は、atc の開始から観測を取った時点までの時間です。観測は、ウィンドウがデバッグセッションを離れるのを待った後（最大 20 秒）に取るので、atc の終わりとウィンドウの終わりの遅いほうになります。atc 自身の終わりの時刻は、回ごとには記録していません。今回の実機でも、d = 0 は `seconds` と「window left the session after (s)」がどちらも 16.0、d = 200 はどちらも 2.6 でした [実測]。「Stop to the end of the debug session (ms)」は、VS Code の時計で、ドライバの Stop からデバッグセッションの終わりまでです。

### 12.6 回帰テスト（`observer_check.py` の `StopRightAfterTheLaunch`）[実測]

本物の `vscode.main`（`--report` も本物）、S-R の流れ、本物の `Place` と `Place.close` を通し、VS Code・atc・観測を代役にします。代役の atc は、要求の公開（「waiting for VS Code」）、回収の表示（完全・警告付き・回収未確認・なし）、`finish` の例外を、回ごとに変えられます。全体で 57 件（前回の 51 件に 6 件を追加）。

| テスト | 確かめること |
| --- | --- |
| 全試行が正常（更新） | 成功。各回の `reclaim` が確認済み、場所が残らない（「kept」の表示もない） |
| finish からの Ctrl+C（新規。atc の表示が回収未確認・なし・完全回収の 3 通り） | Ctrl+C で終わる。2 回目で止まり、3 回目を始めない。場所は再起動まで残り、`S-R rounds.json` に 2 回。中断した回は「not known」で、`stop`・終了コード・`problems` がない。atc の出力は `output so far` にそのまま |
| finish のタイムアウトと、4 回のうち 3 回目の Ctrl+C（`test_the_rounds_before_a_failure_or_ctrl_c_stay_in_the_report` を新しい契約に改めた） | それまでの 2 回と中断した 3 回目が JSON と `S-R rounds.json` に残る。4 回目を始めない。場所は再起動まで残る（前は消えることを期待していた）。タイムアウトは FAILED、Ctrl+C は Ctrl+C |
| 起動と起動の直後（新規。5 通り） | ウィンドウの失敗・atc を起動できない（`Popen` の失敗）は、場所が消え、回は「atc was not started」。起動の後の `OSError`・起動中の Ctrl+C・`finish` の例外は、再起動まで残る |
| 回収を確かめる前の例外（新規。観測の例外、atc の終了の後の Ctrl+C） | atc が完全回収と表示していても、道具が確かめる前なら再起動まで残る |
| atc の終わりの表示（新規。4 通り） | 警告付き回収は確認で、場所は消え、回は失敗で次へ進む。表示なしは「atc ended without saying …」でその場で止め、残す。公開の前の終了で何も残らなければ「nothing started」で消え、次へ進む。セッションのディレクトリが残っていれば止めて残す |
| レポートを書けない（新規。回収未確認・Ctrl+C・全試行が正常） | 警告が出る。本来の理由（回収未確認）・Ctrl+C・場所・`S-R rounds.json` を失わない。正常でも終了コード 1 |
| `S-R rounds.json` を書けない（新規。回収未確認・Ctrl+C） | 理由つきの警告が出る。本来の理由・Ctrl+C・場所・レポートの回の記録を失わない |
| violation だけ（更新） | 「kept for the investigation of a violation」だけで、「kept until the system restarts」は出ない（道具が回収を確かめた後なので） |
| violation と回収未確認が同じ回（更新） | 両方の理由を記録・表示。「kept until the system restarts」と「also kept for …」 |
| 何かが残った（更新） | その場で止め、再起動まで残す。理由を `stopped the run` に記録 |
| 回収未確認・violation を認識した後の Ctrl+C（更新） | どちらも、道具が確かめる前の中断なので再起動まで残る。violation は「also kept for …」も |

S-G・S-H の既存の保護は、`keep_check.py`（17 件）で確かめます。

### 12.7 変異テスト（隔離したコピー）[実測]

作業ツリーの `tools/debugger-check` を作業ツリーの外に複写し、変えて `observer_check.py`（57 件）を動かしました。変更なし（M0）は 57/57 成功。

| # | 変異 | 結果 | 検出したテスト（主なもの） |
| --- | --- | --- | --- |
| R2M1-0 | R2-M1 の修正の前の `vscode.py`・`common.py` に戻す | 検出 | 12 件（finish からの Ctrl+C、途中の失敗、起動の直後、確認の前の例外ほか） |
| P1 | 保護の開始を `finish` の正常な戻りの後に戻す | 検出 | 8 件 |
| P2 | 「could not confirm」がないことを確認とみなす | 検出 | atc の終わりの表示 |
| P3 | 道具が確かめる前（atc の終了の時点）に保護を外す | 検出 | 確認の前の例外、何かが残った、認識の後の Ctrl+C |
| C1 | Ctrl+C のときに場所を消す | 検出 | finish からの Ctrl+C、途中の Ctrl+C、書き込みの失敗 2 件 |
| C2 | タイムアウトのときに場所を消す | 検出 | 途中の失敗 |
| R | 中断した回の記録を残さない | 検出 | finish からの Ctrl+C、起動の直後、途中の失敗ほか |
| B | violation と回収未確認が同じ回で保護を外す | 検出 | 同じ回 |
| G | `KeyboardInterrupt` を通常の失敗として次の回に進む | 検出 | 7 件 |
| I3 | `Inconclusive` を出さない（R1 の I3） | 検出 | 判定不能を含む |
| J | violation で止めない（R1 の J） | 検出 | violation、同じ回 |
| K1 | `judge_round` だけ保護しない | **影響なし（想定どおり）** | 二重の守りの片方。開始前の保護が残る |
| K2 | すべての `protect` を外す（R1 の K と同じ結果） | 検出 | 12 件 |
| K3 | `protect` が `keep` を立てない | 検出 | 11 件 |
| S | 起動のどの `OSError` でも保護を外す | 検出 | 起動の直後 |
| NS | 「nothing started」で状態ディレクトリを見ない | 検出 | atc の終わりの表示 |
| N3 | `S-R rounds.json` の失敗を表示しない | 検出 | `S-R rounds.json` を書けない |
| W | レポートの失敗を例外にする（前の動作） | 検出 | レポートを書けない（Ctrl+C が `OSError` に置き換わる） |
| N4 | 両方のときの 2 行目を「kept for」に戻す | 検出 | 同じ回、認識の後の Ctrl+C |

19 種類のうち 18 種類を検出し（R3 で数を直した。前は変更なしの M0 を含めて数えていた）、1 種類（K1）は二重の守りのため想定どおり影響がありませんでした。レビューの I3・J・K（K2）の検出は保たれています。変異のコピーは各回の後に消しました。

### 12.8 実際の割り込みでの確認（独立した検証用のプロセスの中だけ）[実測]

R2-M1 の起きる順序を、本物の `Cli`（`Popen.wait`・別のプロセスグループ・読み取りのスレッド）と本物の SIGINT で確かめました。atc の代わりの子プロセスは、2 秒後に「could not confirm」を表示して終わります。SIGINT は、検証用の Python のプロセスの中で、タイマーのスレッドから `signal.raise_signal` で起こしました（コンソールの事件ではないので、ほかのプロセスには届かない）。VS Code と観測は代役です。

| | 修正の前（作業ツリーの外のコピー） | 修正の後 |
| --- | --- | --- |
| SIGINT を起こした時点 | 0.30 秒 | 0.31 秒 |
| `KeyboardInterrupt` が出た時点 | 2.08 秒（子が終わった後） | 2.07 秒（同じ） |
| 実行の終わり | `KeyboardInterrupt` | `KeyboardInterrupt` |
| 場所 | **消えた** | 残った（「kept until the system restarts」、`S-R rounds.json` あり） |
| レポートの回 | 0 | 1（「not known」、`output so far` に「could not confirm」） |

R2 の観察（遅れて届く Ctrl+C）と R2-M1 の現象を、修正の前のコードで再現し、修正の後に起きないことを確かめました。

### 12.9 実際の VS Code と GDB での代表の確認 [実測]

atc の本物の出力の行を、回収の確認として正しく読むことを確かめるために、1 回だけ動かしました。

```powershell
python -B tools\debugger-check\vscode.py --report <scratch>\report-r2m1.json --delays 0,200 --rounds 1 gdb_stop_right_after_the_launch
```

24.3 秒、`ok`、`1 of 1 checks passed`、終了コード 0。d = 0 は Stop first、d = 200 は go first。2 回とも `reclaim` は「atc said that nothing of the session runs any more」、0・ended in the editor・完全回収・セッションの一致。場所は残らず（保護は回ごとに外れた）、プロセスと一時ディレクトリの残りもない。F-C1 の値: d = 0 は Stop から終わりまで 10,481 ms でアダプタの `terminated` なし、d = 200 は 200 ms。

### 12.10 変更したファイル

| ファイル | 変更 |
| --- | --- |
| `tools/debugger-check/vscode.py` | `reclaim` の値、`nothing_of_a_session`・`reclaim_of`、`stop_round` の保護の開始と記録、`judge_round` の保護の解除と停止の理由、`keep_rounds` の警告（N-3）、`write_report` と `main` の書き込みの失敗の扱い |
| `tools/debugger-check/common.py` | `Place.close` の両方のときの表示（N-4） |
| `tools/debugger-check/observer_check.py` | 代役の atc と場所の拡張、6 件の追加と 9 件の更新（計 57 件） |
| `tools/debugger-check/README.md` | S-R の場所の保持と書き込みの失敗の説明 |
| 文書 | この章、11.3 の追記と 11.8 の修正（N-2）、冒頭の状態、[DBG3_DESIGN.md](DBG3_DESIGN.md) の追記と 17 章、[DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) の DBG3 の行、[内部文書の索引](../README.md)（R2 の記録の行を加えた） |

`driver/extension.js`、`winproc.py`、`keep_check.py`、`check.py` は変えていません。

### 12.11 検証 [実測]

| 確認 | 結果 |
| --- | --- |
| `observer_check.py` の全件 | **57/57 成功**（約 3.5 秒） |
| `keep_check.py`（Windows で macOS の経路のまま） | 17/17 成功 |
| 変異テスト | 12.7。19 種類のうち 18 種類を検出、K1 は想定どおり影響なし |
| 実際の割り込み | 12.8（修正の前は再現、修正の後は成功） |
| 実際の VS Code と GDB | 12.9（2 回、成功） |
| Python の構文（`py_compile`） | `common.py`・`vscode.py`・`observer_check.py`・`winproc.py`・`keep_check.py`・`check.py` で成功 |
| `node --check` | JavaScript を変えていないので行っていない |
| `git diff --check`、変更した文書の相対リンク | 成功 |

### 12.12 残る制限と NOT RUN

- 「could not confirm」は、atc の行に限らず探す（プログラムの出力も数える）。残す側に倒れるだけで、消す側にはならない。回収の確認は「atc: 」で始まる行に限る
- 「nothing started」は、atc の「waiting for VS Code」の表示と、状態ディレクトリと、監視で決める。atc が要求を公開した直後、表示の前に強制終了された場合は、セッションのディレクトリが残るので、残す側になる
- `Popen` の失敗の判断は、`Cli` がプロセスを作った直後に監視に渡す実装に頼る。`Cli` を変えるときは見直す
- 道具が回収を確かめる前の中断では、atc が回収を表示していても再起動まで残す（S-G・S-H と同じ、安全側）。その場合も「kept until the system restarts」と表示する
- macOS では、Ctrl+C は atc にも届き、Python はすぐに `KeyboardInterrupt` になる。場所は残る（`keep` は atc の起動の前から立っている）が、macOS では動かしていない [コード]
- 本物の回収未確認と violation は発生させていない（代役）。本物の SIGINT は、検証用のプロセスの中だけで起こした。コンソールの Ctrl+C そのものは使っていない
- N-1（F-C1 の欄の細部）・N-5（atc の表示とプログラムの出力の区別）、O-1〜O-6 は未対応
- NOT RUN: 正式な S-R（21〜28 回）と完了の判定、macOS のすべて、通知 3000 件の再測定、`cargo` の全体の検証（Rust は変えていない）、CI（push していない）、`node --check`

### 12.13 後片付け [実測]

- 隔離した VS Code・GDB・atc・プログラムのプロセスは残っていない。`adc-*`・`asr-*`・`akc-*` の一時ディレクトリは残っていない。`%LOCALAPPDATA%\atc\debugger` は存在しないまま
- 変異のコピー、修正の前のコピー、割り込みの確認の場所は、作業ツリーの外のスクラッチの場所にだけ作り、消した。編集の前の控えはスクラッチの場所に残している（作業ツリーには入れていない）
