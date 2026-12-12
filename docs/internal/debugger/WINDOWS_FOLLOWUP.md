# DBG0-W2: Windows の追加調査と設計の整理

開発者向け。2026-12-11 に、DBG0（`e9f7f6b`）の調査文書のレビューを受けて行った Windows の追加調査（DBG0-W2）の記録です。製品コード・テスト・CI・`Cargo.toml` は変更していません。設計は確定していません。

表記: **[公式]** は公式資料・上流のソース、**[実機]** は今回の実機検証、**[DBG0]** は前回（DBG0）の実機検証、**[推定]** は推論、**NOT RUN** は未実施です。環境は DBG0 と同じです（Windows 11、システムのコードページ 932、MSYS2 UCRT64 の g++ 16.1.0・GDB 17.2、VS Code 1.150.0、Python 3.14.4、rustc 1.97.1）。再現手順と資料は [poc/README.md](poc/README.md) を参照してください。

## 1. 基本方針（レビュー後の前提）

- 構成 B（UI 非依存の Debugger Service、薄い VS Code 拡張機能、既存のデバッグアダプタ、エディタ非依存の起動仕様、atc-rs による入出力とセッション資源の管理）を有力候補とする。
- 独自の DAP アダプタ・プロキシは、必要性が確認されるまで実装しない。本章以降で必要になったのは、DAP を解釈しない「アダプタホスト」（4 章）と、GDB の Python で読み込むプリティプリンタの保護スクリプト（2 章）だけで、どちらもプロキシではない。

## 2. GDB DAP の Locals の失敗

### 2.1 原因 [実機・公式]

DBG0 では「未初期化の `std::string` で Locals 全体が失敗する」と記録しました。W2 で状態を作り分けた結果、原因は 2 つありました。

| 原因 | 内容 | 発生する状態 |
| --- | --- | --- |
| A. GCC 16.1 の libstdc++ プリンタの不具合 | `StdMapPrinter.num_children` と `StdSetPrinter.num_children` が `def num_children(slf):` と書かれ、本体で `self` を参照するので `NameError: name 'self' is not defined` になる（`C:\msys64\ucrt64\share\gcc-16.1.0\python\libstdcxx\v6\printers.py` の 911・953 行） | **初期化済みの `std::map`・`std::set` がスコープにあるだけで**、Locals 全体が失敗する |
| B. 未構築の値 | 宣言より前の停止で、ゴミの値を持つ `std::string` などのプリンタが `Invalid length.`、`int too big to convert`、`cannot fit 'int' into an index-sized integer` を投げる。`Cannot access memory` だけは GDB が値の `<error: …>` に変換する | 宣言より前で停止したとき（関数の入口、ループの途中など） |

GDB DAP は `num_children` と `to_string` を呼び（`varref.py` の `child_count`・`to_object`）、例外を変数ごとに分離しないので、1 つの変数の失敗が `variables` 要求全体の失敗になります。GDB の CLI（`info locals`、`print`）と GDB/MI（cppdbg）は `num_children` を呼ばず、変数ごとに `<error: …>` と表示します [実機]。

上流 GCC では 2026-07-28 に master、07-29 に releases/gcc-16 で「libstdc++: Fix parameter name in map/set printer num_children」などの修正が入っています（GitHub のミラー <https://github.com/gcc-mirror/gcc/commits/releases/gcc-16/libstdc++-v3/python/libstdcxx/v6/printers.py>）[公式]。`num_children` 自体は GCC 16 で追加され、GCC 15 にはありません。修正を含む GCC 16.x の版と、MSYS2 でその版が提供されているかは未確認です。

### 2.2 状態別の結果（GDB DAP 17.2、`poc/cpp/w2_locals.cpp`）

スタックを 41・ff・00 で埋めてから関数に入り、4 か所で停止しました。

| 停止位置 | 状態 | 回避策なし | 保護スクリプトあり |
| --- | --- | --- | --- |
| 23 行（関数の入口） | 後続の変数は未構築 | 失敗（41・00 は原因 A、ff は原因 B の `int too big to convert`） | 成功。未構築の変数は `<error: Cannot access memory …>` などの値 |
| 25 行（`string s;` の直後） | `s` は構築済み（空）、ほかは未構築 | 失敗 | 成功 |
| 13 行（`Node` のメンバー初期化子の中） | 呼び出し元の `node` は構築中 | 呼び出し元のフレームで失敗 | 成功（`node.name` は `<error: …>`） |
| 31 行（すべて構築済み） | — | **失敗（原因 A）** | 成功。vector・string・pair・map・set・vector<string> を正しく表示 |

### 2.3 VS Code の Variables ビューの表示 [実機・画面]

隔離した VS Code（一時プロファイル）で 31 行に停止し、拡張機能から VS Code 自身のコマンドで Locals を展開して撮影しました。

- 回避策なし: Locals の下に赤字の行「name 'self' is not defined」が 1 行だけ表示され、正常な変数（`v`、`s` など）も 1 つも表示されない。
- 保護スクリプトあり: `v = std::vector of length 3, …`、`s = "hello"`、`p = None`、`m = std::map with 2 elements`、`st = std::set with 2 elements`、`vs = …`、`node`、`total` が表示される。
- 現在行の矢印（31 行）、Call Stack（Thread #1 が PAUSED ON BREAKPOINT）は表示された。
- VS Code は名前付きの変数を部分取得せず、`indexedVariables` だけを 100 件単位などで分割して取得する（VS Code のソース `debugModel.ts`）[公式]。Locals は常に一括で要求されるので、1 件ずつ取り直す回避はエディタ側ではできない。

### 2.4 回避策の比較

| 回避策 | 結果 | 失うもの・注意 |
| --- | --- | --- |
| 保護スクリプト（`poc/scripts/w2_safe_printers.py` を `gdb -x … -i=dap` で読み込む） | 原因 A・B とも解消 [実機] | GDB の公開 Python API（`gdb.pretty_printers`、`objfile.pretty_printers`、`gdb.ValuePrinter`）だけを使い、GDB と libstdc++ のファイルは変更しない。ほかのプリンタの例外も値に変える。pair の `to_string` が `None` を返すと `None` と表示される（見た目の問題。保護スクリプトで空文字に置き換えられるが未検証） |
| std::string のプリンタだけ無効化（libstdc++ モジュールの非公開の `_lookup` を操作） | 原因 A が残る。文字列が `{_M_dataplus=…, _M_string_length=5}` の生の構造体になる | 非公開の内部構造に依存する |
| `disable pretty-printer global libstdc++-v6` | 効果なし（「0 printers disabled」）。libstdc++ 16 の `Printer` は `subprinters` を公開していない | — |
| 修正済みの libstdc++ に更新 | 原因 A は消える見込み。原因 B は残る | 利用者の環境の更新が必要 |
| GDB 18.1 に更新 | 不明。18.1 のソースは取得できず、公開告知に該当する記述はない [公式] | 未導入 |
| cppdbg（GDB/MI）に変更 | DBG0 で Locals を取得できた。`a[2]` は `4` [DBG0] | 統合ターミナルのタブ、cpptools への依存（4 章） |
| LLDB 系に変更 | NOT RUN | libstdc++ のフォーマッタの品質が未確認（3 章） |

推奨: GDB DAP を使う場合は、保護スクリプトを常に読み込む。スクリプトは atc-rs または拡張機能が持ち、`-x` で渡す（利用者の `gdbinit` は変更しない）。

## 3. Windows のアダプタの再比較

評価の優先順位は 1. VS Code 標準の変数・ブレークポイント・ステップ、2. Sample の自動入力、3. 可視ターミナルを作らない、4. stdout・stderr の分離、5. 終了・回収、6. パスの互換性、7. セットアップ、8. 可視化への拡張性です。

| 観点 | GDB DAP | cppdbg | lldb-dap（Windows） | CodeLLDB |
| --- | --- | --- | --- | --- |
| 1. 変数・ブレーク・ステップ | 保護スクリプトで正常 [実機]。なしでは map・set で Locals が全滅 | Locals 正常、`a[2]` も値 [DBG0、DAP 直接]。VS Code の画面は未確認 | NOT RUN。libstdc++ のフォーマッタは LLDB の `examples/synthetic/gnu_libstdcpp.py` にあるが、既定で有効かは未確認 [公式] | NOT RUN。libstdc++ の表示は資料に記載なし |
| 2. 自動入力 | 文字列の `args` で可（文書にない挙動）[実機] | 文書化された配列の `args` で可 [DBG0] | `stdio`（22.0 から）[公式] | `stdio` [公式] |
| 3. ターミナルなし | 可 [実機] | Windows では `runInTerminal` で統合ターミナルのタブを開く [DBG0] | `console` で選べる [公式] | `terminal: console` [公式] |
| 4. 出力の分離 | 名前付きパイプへのリダイレクトで可 [実機] | 可 [DBG0] | `stdio` で可 [公式] | 可 [公式] |
| 5. 終了・回収 | アダプタホスト（4 章）で孫プロセスまで回収 [実機] | アダプタは cpptools が起動するので、拡張機能からアダプタホストで包めない（他の拡張の型には `DebugAdapterDescriptorFactory` を登録できない [公式]）。孫プロセスが残り得る [推定] | アダプタホストで包める [推定] | 同左 [推定] |
| 6. パス | 非 ASCII のプログラム・cwd・ソースは不可 [DBG0] | 同じ GDB なので同様の可能性が高い [推定] | LLDB は内部が UTF-8 だが Windows は NOT RUN | NOT RUN |
| 7. セットアップ | MSYS2 の GDB（導入済み）と atc-rs の拡張機能 | cpptools（多くの利用者は導入済み） | MSYS2 に `mingw-w64-ucrt-x86_64-lldb` 23.1.7（`lldb-dap.exe` を含む）がある [公式]。未導入 | 拡張機能（LLDB を同梱）。未導入 |
| 8. 可視化 | `customRequest` で取得 [実機] | 同様の見込み | 同様の見込み | 同様の見込み |

- CodeLLDB の Windows の wiki は、LLDB が GNU（DWARF）と MSVC（PDB）の両方に対応し、DWARF を推奨すると述べています（<https://github.com/vadimcn/codelldb/wiki/Windows>）[公式]。
- MSYS2 には GDB 18.1（2026-11-15 ビルド）もあります（<https://packages.msys2.org/packages/mingw-w64-ucrt-x86_64-gdb>）[公式]。GDB 18.1 は 2026-09-25 公開です（<https://www.sourceware.org/gdb/news/>）。

**Windows の推奨候補**: 第一候補は GDB DAP＋保護スクリプト＋アダプタホスト＋名前付きパイプです。優先順位 1〜5 を実機で満たし、追加の導入が要りません。cppdbg は 3 と 5 を満たさないので代替にとどめます。lldb-dap（MSYS2）は、macOS と同じ LLDB 系にそろえると起動仕様の変換・保守が 1 系統に減る可能性があるため、macOS の調査の後の優先比較候補にします（両 OS で成立すれば LLDB 系への統一も検討します）。導入は利用者の了承後に行い、libstdc++ の表示の品質（1）を最初に確かめます。

## 4. 終了と資源の回収

### 4.1 事象の区別

| 事象 | 何が起きるか | 検出の方法 |
| --- | --- | --- |
| atc-rs（所有者）の終了 | 被デバッグプロセスはエディタの管理下で動き続ける。所有者のロックは解放されるが、デバッグ対象の終了を意味しない [実機] | 次回起動時に所有者のロックが取れる |
| 拡張機能との通信切断・Extension Host の終了 | アダプタ（GDB）の stdin が閉じ、GDB が終了し、被デバッグプロセスも消える [実機] | アダプタのロックの解放。状態ファイルの終了通知は来ない [実機] |
| デバッグアダプタの終了 | Windows では、デバッガのスレッドが終了すると、既定でデバッグ対象も終了する（`DebugSetProcessKillOnExit` の既定は TRUE）[公式][実機] | 拡張機能の `onExit`、アダプタのロック |
| デバッグ対象の終了 | `exited` の終了コード、パイプの切断（読み手に `ERROR_BROKEN_PIPE`）[実機] | 拡張機能の通知と、世代のパイプの切断 |
| 安全に資源を削除できる | 所有者のロックとアダプタのロックが取れ、セッションのバイナリが削除できる | 実行中のバイナリは削除できない（`ERROR_ACCESS_DENIED`）[実機] |

### 4.2 検証の結果 [実機]

| 条件 | GDB・被デバッグプロセス | 被デバッグプロセスが起動した孫プロセス |
| --- | --- | --- |
| GDB を直接起動、`terminate` | 消える | **残る** |
| GDB を直接起動、GDB を強制終了 | 消える | **残る** |
| アダプタホスト経由、ホストを強制終了 | 消える | 消える |
| アダプタホスト経由、通常の終了 | 消える | 消える |
| 隔離した VS Code、Extension Host を強制終了（ホストあり） | 消える | 消える。終了通知なし。アダプタのロックは解放 |
| 同上（ホストなし） | 消える | **残る** |
| 隔離した VS Code、本体の Code.exe を強制終了（ホストあり） | 消える | 消える |
| 起動途中の取消（`configurationDone` の前後で `disconnect`、VS Code では開始直後に `stopDebugging`） | 残らない | 残らない |
| 所有者の強制終了 | 被デバッグプロセスは生き続け、続行すると正常終了した（出力パイプへの書き込みは失敗し、捨てられる） | — |

Extension Development Host では、Extension Host を強制終了するとインスタンス全体が終了しました。通常の VS Code での Extension Host の異常終了時の挙動（自動再起動）は未確認です。

### 4.3 アダプタホスト（設計案）

拡張機能が起動するアダプタの実行ファイルを、GDB ではなく薄いホスト（製品では atc-rs のサブコマンドを想定）にします。ホストは自分を `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` の Job Object に入れてから、標準入出力を継承させてアダプタを起動し、終了を待ちます。DAP は読み書きしません。Job の中のプロセスが作った子は同じ Job に入るので [公式]、ホストがどの理由で終わっても、GDB・被デバッグプロセス・その子まで終了します [実機]。ホストは世代ごとのロックファイルを共有なしで開いて保持し、所有者は PID を使わずに生存を判定できます。

アダプタの実行ファイルとホストのパスは拡張機能の設定から決め、要求ファイルからは受け取りません。

### 4.4 回収の規則（案）

1. PID は表示と記録にだけ使い、保存した PID を根拠にプロセスを終了しない（PID は再利用され得る）。
2. 終了させる手段は、エディタへの終了依頼と、アダプタホストの Job（ホストの終了）だけにする。
3. 削除は「所有者のロックが取れる」「すべての世代のアダプタのロックが取れる」「バイナリを削除できる」の 3 つがそろったときだけ行う。そろわなければ残して、次回起動時に再試行する。
4. 所有者のロックの解放だけで、デバッグ対象の終了と判断しない。

## 5. Restart と実行世代

### 5.1 VS Code の Restart の挙動 [実機・公式]

- `supportsRestartRequest` を持たないアダプタ（GDB DAP）では、VS Code は `terminate`（`restart: true`）→ `disconnect` → **同じ `DebugSession.id` のまま** アダプタを作り直して `launch` を送る。`createDebugAdapterDescriptor` は世代ごとに呼ばれ、`resolveDebugConfiguration` は最初の 1 回だけ（インラインの設定は再解決されない）。
- Tracker はアダプタの起動ごとに作られる（VS Code のソース `extHostDebugService.ts` の `$startDASession`）[公式]。W2 の状態通知も世代 2 の Tracker から出た。
- 1 世代目の終了でも `onDidTerminateDebugSession` が発火する。セッションの終了と誤認しないこと。
- `supportsRestartRequest` を持つアダプタ（lldb-dap）では、VS Code は同じアダプタに、保存済みの設定を付けた `restart` を送る（VS Code のソース `debugSession.ts`）[公式]。アダプタは作り直されない。

### 5.2 世代を一か所で確定する設計（案）

- **確定点**: 拡張機能の `createDebugAdapterDescriptor`（非同期にできる）で、世代 `n` の要求ファイル `gen/<n>.request` を排他作成し、所有者が `gen/<n>.ready` を書くまで待つ。所有者は前の世代の受け口を閉じてから、世代 `n` の名前付きパイプのインスタンスを作り、`ready` を書く。
- **結び付け**: 入力（同じスナップショットを先頭から読む）、stdout・stderr（世代 `n` のインスタンスだけが存在する）、アダプタの起動（ホストのロック `adapter-<n>.lock`）、デバッグ対象プロセス（`process` イベントの PID は表示用）、終了通知（世代 `n` の Tracker が `gen: n` を付ける）を、すべてこの `n` に結び付ける。
- **推測しない**: stdout・stderr の個々の接続から世代を推測しない。名前付きパイプのクライアントは GDB 自身で、被デバッグプロセスではない（`GetNamedPipeClientProcessId` が GDB の PID を返した）[実機] ので、接続元からも世代を判別できない。
- **混入の防止**: 同じ名前のパイプでも、前の世代のインスタンスは閉じてから次を作る（`FILE_FLAG_FIRST_PIPE_INSTANCE`）。古い世代の終了通知は `gen` で捨てる。W2 の Restart で、世代 1（停止中に終了、出力なし）と世代 2（全出力）が混ざらないことを確認した [実機]。
- **未解決**: アダプタが `restart` を自分で処理する場合（lldb-dap）は、`createDebugAdapterDescriptor` が呼ばれず、Tracker は `restart` 要求を観察できても待てない。macOS で、(a) `restart` の前後で受け口を切り替える方法、(b) `initialize` の応答から `supportsRestartRequest` を外す最小の層（拡張機能の `DebugAdapterInlineImplementation`）、(c) Restart を MVP で無効にする方法を比べる。→ DBG0-M（2026-12-12）で、lldb-dap は Restart のたびに `launchCommands` を再実行するので、起動フックで世代を要求すれば (a) が DAP プロキシなしで成立した。(b)・(c) も VS Code で確認した（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 8 章）。

## 6. 出力の上限と名前付きパイプ

### 6.1 方式の修正

DBG0 の「上限に達したら読むのをやめる」案は、デバッグ対象を書き込みで止めるので採用しません。既存の runner と同じく、stdout と stderr を別々に読み続け、上限（8 MiB）まで保持し、超過分は読み捨てて、切り詰めの発生（捨てたバイト数）を記録します。上限に達しただけではプログラムを止めません。

### 6.2 結果 [実機]

| 検証 | 結果 |
| --- | --- |
| 有限の大量出力（stdout と stderr に 2 スレッドで各 20 MiB を同時に） | 0.26 秒で正常終了。各系統 20,971,840 バイトを受け取り、8,388,608 バイトを保持、残りを破棄、切り詰めを記録 |
| 無限の出力 | 2 秒で約 1.8 GB を読み続けた。プログラムは止まらない。pause 中は増えず、continue で再開、terminate で回収 |
| 接続前の取消 | 重なり I/O の接続待ちを 0.2 ms で取消（`ERROR_OPERATION_ABORTED`）。閉じた後はクライアントの `CreateFile` が `ERROR_FILE_NOT_FOUND` |
| 読み取り待ちの解除 | 停止中（出力なし）の読み取り待ちを 0.2 ms で取消 |
| 読み手が先に閉じた | デバッグ対象は書き込みに失敗するが動き続け、続行で正常終了した。stderr は正常に届いた |
| 片方だけ開けない（stderr のパイプがない） | GDB は **エラーを出さずに、すべてのリダイレクトなしで**実行した（入力なしで `no input`）。stdout のパイプには接続して何も書かずに閉じた |
| 入力ファイルがない | 同様に、すべてのリダイレクトなしで実行した |
| Restart の再接続 | 同じ名前で、世代ごとに新しいインスタンスを作って受け付けられた |
| 権限 | 既定の DACL は `D:(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;<user>)(A;;FR;;;WD)(A;;FR;;;AN)`（Everyone と Anonymous に読み取り）。明示的に `D:P(A;;FA;;;<user>)` を付けられた。同じ名前の 2 つ目のインスタンスは `ERROR_PIPE_BUSY`（231）で作れない |

### 6.3 設計（案）

- 名前は `\\.\pipe\atc-dbg-<推測できない乱数>-out|err`。`FILE_FLAG_FIRST_PIPE_INSTANCE`、最大 1 インスタンス、`PIPE_REJECT_REMOTE_CLIENTS`、現在のユーザーだけの DACL（既定の DACL は Everyone に読み取りを許す [公式][実機]）。
- 接続と読み取りは重なり I/O にし、停止・取消で待ちを解除する。
- **リダイレクトの失敗の検出**: GDB は失敗を報告しないので、所有者は世代 `n` の stdout と stderr の両方への接続を、`process` イベントまでに受けたことを確かめる。欠けていれば「リダイレクトに失敗した」としてセッションの終了を依頼する。入力ファイルは開始前に存在と種類を確認する。stdin もパイプにすれば 3 つすべてを接続で確認できる（未検証）。
- 読み続けると CPU を使う（無限出力で約 0.9 GB/s）。表示は保持分だけにする。

## 7. GDB DAP の文字列の `args`

| 項目 | 内容 |
| --- | --- |
| 公式仕様 | `args` は文字列の配列で、`set args` のように使われる（GDB マニュアル）[公式] |
| 17.2 の実装 | `launch(..., args: Sequence[str] = (), ...)` が `inf.arguments = args` を代入する。型検査（`typecheck.py`）は `isinstance(value, Sequence)` と要素の型を調べ、Python の `str` は文字の `Sequence` として通る [実機・実装] |
| 配列で渡した場合 | 要素ごとにエスケープされ、`<` などはリテラルの引数になる [DBG0] |
| 利用できる版 | 17.2 で確認。DAP は 14.1 で導入され、16.1 で `launch` が書き直された（公開告知）[公式]。14〜16 と 18.1 の実装は未確認（上流のソースを取得できなかった） |
| 将来の可能性 | 型検査で `str` を拒むように変われば使えなくなる。GDB の版を固定するか、atc-rs 側で起動時に検査（入力が届かなければ失敗）する必要がある |
| 正式な代替 | GDB DAP には入出力を指定する正式な項目がない [公式]。正式な手段は cppdbg の配列の `args`（文書には書式の記載なし）、lldb-dap・CodeLLDB の `stdio` |
| 引用 | 二重引用符で囲めば、`& ^ % ' ( ) ; , = ! # $ @ [ ] { } ~ \` +` と日本語を含むパスで成功した。空白を含むパスを囲まないと、エラーなしで入力なしの実行になった [実機]。Windows のファイル名に `"` は使えない。パイプ名は atc-rs が ASCII だけで作る |
| 失敗の検出 | 6.3 のとおり。GDB は失敗を報告しない |

## 8. 非 ASCII のパス

### 8.1 コンパイラ側（g++ 16.1.0、MSYS2）[実機]

| 条件 | Python の `subprocess` | Rust の `std::process::Command` | Git Bash |
| --- | --- | --- | --- |
| ソースが日本語のディレクトリ | 成功 | 成功 | 成功 |
| cwd が日本語のディレクトリ | 成功 | 成功 | 成功 |
| 出力（`.exe`）が日本語のディレクトリ | **失敗**（`ld: cannot open output file`） | **失敗**（同じ） | 成功 |
| `-c` の出力（`.o`）が日本語のディレクトリ | **失敗**（`as: Fatal error: can't create`） | — | — |
| 既存の runner の形（ソースと cwd が日本語、出力は ASCII） | 成功 | 成功 | 成功 |

アセンブラ（`as`）とリンカ（`ld`）が、非 ASCII の出力パスを開けません。Python と Rust の `Command`（どちらも `CreateProcessW`）は同じ結果で、起動方法の問題ではありません。Git Bash から起動すると成功します（理由は未調査）。

### 8.2 既存の runner（デバッガとは別の問題）[実機]

ビルドした `atc`（`target/debug/atc.exe`）で `atc test A --language cpp` を実行しました。

| 条件 | 結果 |
| --- | --- |
| Contest が ASCII、`TEMP` が ASCII | AC |
| Contest が日本語のディレクトリ、`TEMP` が ASCII | AC |
| Contest が ASCII、`TEMP` が日本語（ユーザー名が日本語の環境を想定） | **Compile Error**（`Fatal error: can't create …\ccXXXXXX.o`） |

runner は `tempfile::tempdir()`（`TEMP`）に出力し、gcc も中間ファイルを `TEMP` に作るので、ユーザー名が日本語などで `TEMP` が非 ASCII の環境では、**既存の C++ の Sample Test がコンパイルできない可能性があります**。デバッガ固有ではない既存の問題として報告し、今回は修正していません。

### 8.3 デバッガ側（GDB 17.2）[DBG0]

プログラムのパス、cwd、ソースのパスが日本語だと失敗し、リダイレクト先のファイルのパスは日本語でも成功します。

### 8.4 方針の比較

| 案 | 内容 | 評価 |
| --- | --- | --- |
| 事前に拒否する | Debugger の開始時だけ、ソースのパスと成果物の置き場所を調べ、非 ASCII なら理由を表示して開始しない | MVP に推奨。通常の機能は制限しない |
| 成果物だけ ASCII に置く | セッションのディレクトリ（バイナリ・入力）と cwd を ASCII のパスにし、コンパイラの `TEMP` もそこに向ける | 拒否と組み合わせる。ユーザー名が日本語のときの置き場所（設定、短い 8.3 形式の名前）は未検証。ソースのパスの問題は残る |
| パスを写像する | ソースを ASCII の場所へコピーし、`-fdebug-prefix-map` と、エディタ・GDB 間のパスの写像を作る | 写像にプロキシが必要になる見込み。初期版では避ける |
| 新しい GDB | GDB 18.1 で改善しているかは不明 | DBG1 で、利用者の了承後に確認 |
| cppdbg・LLDB 系 | cppdbg は同じ GDB。LLDB は Windows で NOT RUN | 3 章の比較に含める |

推奨（MVP）: セッションのディレクトリ（成果物の保存先）を ASCII のパスにし、コンパイル時の `TEMP`・`TMP` もそのディレクトリ内にします。被デバッグプロセスの cwd は成果物の保存先とは区別し、原則として通常実行と同じ Contest のディレクトリにします（15 章 4）。ソースのパス（Contest の場所）が非 ASCII の場合は、Debugger の開始時だけ「Windows の GDB は日本語などを含むパスに対応していないため、デバッガを開始できません」と表示して拒否します。通常の Sample Test・Watch・提出は制限しません。成果物の置き場所が ASCII にできない場合も同様に拒否します。

## 9. UI 非依存性

- Debugger Service は `src/tui/message.rs` の `RunScope`・`RunGeneration`・`RunId` に依存しない。対象は `DebugTarget { contest_dir, contest_id, task_id, problem_index, source: SourceName, binding }` のように独自に持ち、`binding` は `workspace.rs` の `ContestTaskSnapshot`（TUI 外の型）で、準備の直前に再検証する。
- TUI の接続層が、`RunScope`・選択中の `SourceState`・サンプルの番号を `DebugTarget` と `InputSelector` に変換して Command を送り、サービスの Event を TUI の `Message` に変換する。
- 既存の型の移動や実行基盤の再設計はしない。`SourceName`（`src/source_name.rs`）、`ContestTaskSnapshot`、`check_source_file`、`load_test_samples` は TUI 外にあり、そのまま使える。`RunContext::resolve_source`（`pub(super)`）と同じ検証は、サービス側で同じ部品から組み立てる。
- アーキテクチャ改善の総合調査報告書は提供されていないため、照合していません。

## 10. 通常 Watch との共存（条件）

| 条件 | 実現方法（案） |
| --- | --- |
| デバッグ用バイナリを通常実行と完全に分離 | セッションのディレクトリにだけビルドし、通常実行の一時ビルド・`debug.hpp` のキャッシュと共有しない |
| 通常の保存・実行でデバッグを取り消さない | デバッグは RunScheduler・RunResultStore の外にあり、要求・取消・先取り・失効の対象にならない |
| ビルド時点と現在のソースが違うときの通知 | 準備時にソースの内容のハッシュと実体を記録し、Watch の保存の通知（または表示時の照合）で異なれば「ソースが変わった（再ビルドが必要）」と表示する。M2 の削除通知でも「ソースが削除された」と表示する |
| デバッグの出力を Sample の結果に混ぜない | 出力はサービスの世代つきのバッファに入り、RunResultStore に書かない |
| 物理 attempt 最大 1 件の契約の維持 | 通常実行の契約として変えない。デバッグ用のビルドと被デバッグプロセスは別枠（同時に 1 セッション）と INVARIANTS に明記する |
| CPU 競合によるタイムアウトへの影響 | 全 16 論理 CPU を埋めると `atc test`（コンパイル＋実行）が約 1.5〜2.0 秒から約 3.2〜3.6 秒になった [実機]。停止中のデバッグ対象は CPU を使わない。走行中の無限ループ 1 本は 1 コアを使う。デバッグ用ビルドの優先度を下げる（アダプタホストの Job の優先度クラス）ことは可能だが未検証。タイムアウトに近い Sample では、デバッグ中の判定がずれ得ることを表示で知らせる |
| Contest 切り替え | Cross-Contest Watch の通常の切り替えではセッションを続ける（Workspace の実行時間に属する） |
| Refresh | 対象 Contest のメタデータ・サンプルが変わり得るので、セッションに「Contest のデータが更新された」と表示する。入力はスナップショットなので影響しない |
| Home | MVP では終了の確認を出して終了する案を推奨（判断事項） |
| atc-rs の終了 | 拡張機能に終了を依頼し、一定時間待つ。応答がなければエディタ側に残し、回収は 4.4 の規則で次回に行う |

Cross-Contest Watch の受付・基準指紋・保存順序・通知集約・世代管理は変更しません。

## 11. エディタ連携プロトコル（ファイル方式）

### 11.1 構成（案）

```text
<状態ディレクトリ>/debug/sessions/<session-id>/
  request.json        所有者が一時名で書き、rename で公開（既存のファイルは置き換えない）
  owner.lock          所有者が共有なしで開いて保持
  claim               拡張機能が排他作成（wx）。中身はインスタンス名
  gen/<n>.request     拡張機能が排他作成（世代の要求）
  gen/<n>.ready       所有者が受け口を用意してから作成
  adapter-<n>.lock    アダプタホストが保持
  status/<時刻>-<連番>-<インスタンス>-<事象>.json   拡張機能が一時名で書いて rename（1 事象 1 ファイル）
  main.exe, input.bin セッションの成果物（ASCII のパス）
```

### 11.2 規則と検証の結果 [実機]

| 項目 | 規則 | 結果 |
| --- | --- | --- |
| atomic publish | `request.json.tmp` を書いてから、既存のファイルを置き換えない rename で公開する（PoC は Python の `os.rename`。製品では `safe_file` の no-clobber 移動を使う。Rust の `std::fs::rename` は Windows でも置き換えるので使わない） | 部分書き込みの要求を読まない |
| 複数ウィンドウの排他 | 自分の Workspace が一致した拡張機能だけが `claim` を排他作成し、作れたものが受け持つ | 2 つの隔離インスタンスが同時に処理し、一方だけが claim した（もう一方は `EEXIST`） |
| 拡張機能の起動前の要求 | 活性化時に `sessions/` を走査し、以後は `FileSystemWatcher`（Workspace 外のパスに `RelativePattern` で設定） | 起動前に置いた要求を両インスタンスが処理した |
| 古い要求の再実行防止 | 所有者のロックが取れる（保持されていない）要求は拒否。`claim` 済みは再処理しない | 所有者のロックなしの要求を拒否した |
| 受付後の拡張機能の終了 | 状態の通知は来ない。所有者はアダプタのロックと 6.3 の接続で判断する | Extension Host の強制終了で、状態は `stopped` で止まり、ロックは解放された |
| セッション ID と世代 | 要求は session ID、世代は 5.2 のハンドシェイク | 世代 1・2 を区別した |
| 部分書き込み | 状態は 1 事象 1 ファイルで、一時名から rename | 読み手は完成したファイルだけを読む |
| プロトコルの版 | `protocol: 1`。未知の版は拒否 | `protocol: 2` を拒否した |
| Workspace の照合 | `workspaceRoot` が自分の Workspace フォルダと一致する場合だけ（Windows は大小文字を無視） | 別の Workspace の要求を拒否した |
| アクセス権限 | 状態ディレクトリはユーザー単位（`%LOCALAPPDATA%` 配下）。名前付きパイプは明示的な DACL | ディレクトリの ACL の確認は未実施 |
| Workspace Trust | 拡張機能は `capabilities.untrustedWorkspaces.supported: false` | PoC は信頼を無効にしたプロファイルで実行したので、制限モードでの挙動は未確認 |
| 任意のコマンドを起動させない | 要求にコマンド・アダプタのパスを含めない。プログラムと入力はセッションのディレクトリ内の通常ファイル、パイプ名は形式を照合し、`args` は拡張機能が組み立てる | `program` に `C:\Windows\System32\cmd.exe` を指定した要求を拒否し、`cmd.exe` は起動しなかった |

ファイル方式で MVP の起動・受付・世代・状態通知が成立したので、常駐サーバーや汎用 IPC は先行しません。可視化でイベントの遅延が問題になった時点で、トークン付きのローカル IPC を検討します。

## 12. 将来の可視化

[VISUALIZATION_EXTENSION.md](VISUALIZATION_EXTENSION.md) の方向性（StopEpoch、停止中だけ有効な参照、部分取得、取得予算、アダプタ非依存のスナップショット、可視化層との分離）を維持します。W2 で加わった点は、スナップショットの取得でも 1 変数の失敗を全体に広げないこと（GDB DAP では保護スクリプトが前提）と、VS Code は名前付きの変数を部分取得しないことです。MVP で可視化エンジンや未使用の API は実装しません。

## 13. macOS へ引き継ぐ事項

各項目の結果は DBG0-M（2026-12-12）の [MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) にあります（1: 3〜4 章、2: 8 章、3: 6 章、4: 9 章、5: 4.5 節、6: 10 章、7: 12 章）。

1. lldb-dap の版（Xcode 付属と LLVM）、`stdio`（22.0 から）、`console`、FIFO を使った stdout・stderr の分離と、読み続けて捨てる方式。
2. lldb-dap の `restart`（`supportsRestartRequest`）と世代の確定方法（5.2 の未解決）。
3. libc++（Apple Clang）の `std::map`・`std::set`・未構築の値で、Variables ビューが失敗しないか。
4. 子プロセスの回収（macOS には Job Object がない。プロセスグループやアダプタの終了時の挙動）と、アダプタホストの代替。
5. 状態ディレクトリと名前付きパイプに相当する FIFO の権限（mode 0600 など）。
6. 非 ASCII のパス（LLDB は UTF-8 の見込み）。
7. 同じ PoC（`dap_client.py`、拡張機能）を使えるかと、Windows との差。

## 14. 残る課題と判断が必要な事項

| 事項 | 内容 |
| --- | --- |
| GDB の libstdc++ プリンタの不具合 | 保護スクリプトで回避するか、修正済みの GCC を要件にするか |
| 文字列の `args` | 文書にない挙動への依存を受け入れるか（GDB の版を固定し、失敗を検出する）、または cppdbg・LLDB 系に切り替えるか |
| 非 ASCII のパス | 8.4 の推奨（成果物を ASCII に置き、ソースが非 ASCII なら開始時に拒否）でよいか。成果物の置き場所を設定できるようにするか |
| 既存の runner の `TEMP` の問題 | デバッガとは別の不具合として扱うか（今回は未修正） |
| lldb-dap（Windows）の比較 | macOS 調査の後の優先比較候補とする（15 章 7）。導入は利用者の了承後 |
| Home・終了時のセッション | 終了確認で終える案でよいか |
| 拡張機能の配布 | Marketplace、Release の VSIX、開発者向けのみ |
| lldb-dap の Restart | 5.2 の (a)〜(c) のどれを採るか（macOS の結果待ち） |

## 15. 未確定の設計上の注意点（W2 のレビュー後）

W2 の結果の確認を受けて追記した、詳細設計で検討する事項です。いずれも未確定で、追加の実機調査は行っていません。

1. **所有者の消失の検知**: アダプタホストが atc-rs（所有者）の消失を検知し、デバッグ対象を終了できる方式を検討する。W2 では所有者を強制終了してもデバッグ対象が動き続けた（4.2）。候補は、ホストが所有者のロック（`owner.lock`）を待つ、所有者と結んだパイプの切断を待つ、など。所有者が一時的に応答しない場合との区別と、エディタ側の操作中に終了させる是非も決める。
2. **起動途中のアダプタとの競合**: 資源の回収は、所有者とアダプタのロックの解放だけで判断しない。アダプタホストがロックを取る前（起動途中）や、世代の要求（`gen/<n>.request`）を出した直後のアダプタと、回収処理が競合しないように設計する。例: 回収の開始を記録して新しい世代の受付を止める、`claim`・世代の要求があるセッションはアダプタのロックの取得まで待つか期限付きで判断する。
3. **リダイレクト失敗の判定**: `process` イベント（拡張機能の状態通知）とパイプの接続通知（所有者）は別の経路で届くので、到着順序が入れ替わることを前提にする。接続した後にすぐ切断される場合（W2 の「片方だけ開けない」では、stdout に接続して何も書かずに閉じた）も失敗として扱えるよう、接続の有無だけでなく切断の時点と世代の終了通知を合わせて判定する。判定の期限も決める。
4. **成果物の保存先と cwd の区別**: デバッグ用の成果物（バイナリ、入力のスナップショット）の保存先と、被デバッグプロセスの cwd を区別する。cwd は原則として通常実行と同じ（runner は Contest のディレクトリを cwd にする）にし、相対パスでファイルを開くプログラムの挙動を通常実行と一致させる。W2 の PoC は cwd をセッションのディレクトリにしていたので、この点は PoC と異なる。Windows の GDB は非 ASCII の cwd で失敗するが、Contest のディレクトリが非 ASCII ならソースのパスも非 ASCII で、開始時の拒否（8.4）に含まれる。
5. **status ファイルの管理**: 消費済みの通知ファイルの回収、順序（時刻と連番の付け方、複数インスタンスの混在）、重複（同じ事象の再送や再起動後の再処理）、セッションあたりの保存件数の上限を詳細設計で決める。
6. **世代の記述の統一**: STDIO_RESEARCH.md の旧記述（1 回の接続を 1 回の実行世代とする）を、5.2 の世代のハンドシェイク方式に修正した。
7. **Windows の lldb-dap**: macOS の調査の後で、Windows の lldb-dap（MSYS2 の LLDB）を優先して比較する。両 OS で成立すれば、LLDB 系への統一（起動仕様の変換・回避策・検証の 1 系統化）を検討する。
8. **既存の runner の非 ASCII の `TEMP`**: 8.2 の問題は、デバッガとは別件の既存の不具合として記録する。今回は修正しない。
