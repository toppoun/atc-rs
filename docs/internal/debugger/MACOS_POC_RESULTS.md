# DBG0-M: macOS 実機調査の結果と再現手順

開発者向け。2026-12-12 に Apple Silicon の macOS で行ったインタラクティブデバッガの実機調査（DBG0-M）の記録です。対象は `feat/interactive-debugger` の `86a88ff`（`origin/feat/interactive-debugger` と一致）です。Windows の調査（DBG0・DBG0-W2）の結果を前提に、macOS で必要な差分を確かめました。製品コード・テスト・CI・`Cargo.toml` は変更していません。設計は確定していません。現行の仕様ではなく、DBG1 以降の判断材料です。

表記: **[公式]** は公式資料・上流の資料で確認した事項、**[Windows実機]** は DBG0・W2 で Windows 実機で確認済みの事項、**[macOS実機]** は今回の macOS 実機の検証、**[画面確認]** は実際の VS Code の画面（隔離したインスタンス）で確認した事項、**[推定]** は資料や実装からの推論、**NOT RUN** は未実施です。[macOS実機] のうち VS Code を使ったものは、拡張機能 API・DAP の記録による確認で、画面で見たものだけ [画面確認] を付けます。

## 1. 結論

1. **macOS の MVP は、Command Line Tools 付属の Apple 版 lldb-dap だけで成立します** [macOS実機]。独自の DAP アダプタ・プロキシは不要です。追加したのは、LLDB の Python で読み込む小さな起動フック（`launchCommands`）、DAP を読まない「グループガード」と「アダプタホスト」だけです。
2. **Sample の自動入力、EOF、別ターミナルなしの起動、stdout・stderr の分離は成立しました** [macOS実機]。VS Code の隔離したインスタンスで、ブレークポイント・現在行の矢印・Locals・STL コンテナの展開・Call Stack を画面で確認し、統合ターミナルが 1 つも作られないことも確かめました [画面確認]。
3. **ただし lldb-dap の `stdio` は、この版（Apple の lldb-1703.0.234.3、LLVM 17 相当）では使えません**。指定しても無視され、プログラムは stdin を待ち続けます [macOS実機]。`stdio` が文書化されたのは LLVM の 22.0 からです [公式]。代わりに `launchCommands` で LLDB の Python の起動フックを呼び、SB API でファイル（FIFO）を開いて起動します。
4. **Restart は 3 案とも VS Code の実機で成立しました**。lldb-dap は `restart` を自分で処理し、そのたびに `launchCommands` を実行し直します。起動フックが世代の要求・所有者の応答（ハンドシェイク）を行うので、**アダプタ自身の Restart（案A）でも、所有者が世代を一か所で確定できます**。DAP プロキシは要りません [macOS実機]。この挙動は lldb-dap の版に依存する可能性があり [推定]、別の版（LLVM の配布物、Windows の MSYS2）での確認が必要です。
5. **libc++ の変数表示は Windows の GDB の問題を持ちません**。未構築の値があっても Locals 全体は失敗せず、壊れた値は変数ごとの表示（`Summary Unavailable` など）にとどまりました [macOS実機]。代わりに、**未構築の `std::unordered_map`・`std::map` を件数指定なしで展開すると、lldb-dap が 60 秒以上応答しなくなる**問題があります。
6. **回収**: Job Object の代わりに、デバッグ対象のプロセスグループに入る「グループガード」と、所有者のロックを待つ「アダプタホスト」を組み合わせると、Stop、Extension Host・VS Code 本体・lldb-dap・debugserver の強制終了、所有者の消失のいずれでも、子・孫まで回収できました [macOS実機]。プロセスグループから自分で離れたプロセス（`setsid`）は回収を保証できません。
7. **パス**: 日本語・空白を含むソース・cwd・バイナリ・入力・FIFO・Workspace がすべて使えました [macOS実機]。macOS に ASCII の制限を入れる必要はありません。ただし、ブレークポイントのパスは大文字・小文字とシンボリックリンクの違いを吸収しません。
8. **MVP を妨げる問題はありません**。残るのは表示上の不具合（ブレークポイントが「未検証」と表示される、Pause が「例外」として表示される）、未構築のコンテナの展開での応答停止、開発者ツールの権限の初回設定です。

推奨構成（暫定）: Apple 版 lldb-dap（`xcrun -f lldb-dap`）＋起動フック（`launchCommands`）＋入力スナップショットのファイル＋世代ごとの FIFO 2 本＋グループガード＋アダプタホスト。代替は Homebrew LLVM の lldb-dap（`stdio` が使える版）または CodeLLDB で、いずれも NOT RUN です。

## 2. 検証環境

| 項目 | 実際の値 [macOS実機] |
| --- | --- |
| OS | macOS 26.6.2（25G83）、SIP 有効、APFS（大文字・小文字を区別しない既定の設定）、`umask` 022 |
| CPU | Apple M2（arm64、8 コア） |
| Xcode | 未導入（`/Applications/Xcode.app` なし） |
| Command Line Tools | 26.1.0.0.1.1761104275。`xcode-select -p` は `/Library/Developer/CommandLineTools` |
| Apple Clang | `/usr/bin/clang++`（シム）、Apple clang version 17.0.0（clang-1700.4.4.1）、arm64-apple-darwin25.6.0。libc++ |
| LLDB | `xcrun -f lldb` は `/Library/Developer/CommandLineTools/usr/bin/lldb`、lldb-1703.0.234.3。埋め込み Python 3.9.6 |
| lldb-dap | `xcrun -f lldb-dap` は `/Library/Developer/CommandLineTools/usr/bin/lldb-dap`（universal）。`--version` は「LLVM version 17.0.0」「liblldb lldb-1703.0.234.3」 |
| debugserver | Command Line Tools の `LLDB.framework/Resources/debugserver`。lldb-dap から `--fd=… --native-regs --setsid` で起動される |
| Homebrew LLVM | 未導入（`brew list --versions llvm` が空、`/opt/homebrew/opt/llvm` なし） |
| GCC | Homebrew の g++-16（16.1.0）。libstdc++ との比較にだけ使用 |
| VS Code | 1.142.0（commit `6d62b1d5dace93a33b3a6d3eca1317bd5e15bcb1`、arm64） |
| VS Code 拡張（既存のプロファイル） | clangd 0.6.0、cpptools 1.35.6。CodeLLDB と LLVM の「LLDB DAP」拡張は未導入。検証は一時プロファイルで行い、既存のプロファイルは使っていない |
| Python | `/usr/bin/python3` 3.9.6（Command Line Tools）、Homebrew の Python 3.14.6（PoC の実行） |
| Node.js | 22.17.0（CDP での画面取得） |
| Rust | rustc・cargo 1.97.1（今回は不使用） |

### 2.1 デバッグの権限

- 最初の検証で、`lldb` の `process launch` が 40 秒以上止まりました。原因は macOS の「開発者ツールのアクセス」の認証ダイアログ（SecurityAgent）です。`DevToolsSecurity -status` は無効でした [macOS実機]。
- 利用者が `sudo DevToolsSecurity -enable`（Developer mode）を自分で実行した後は、ダイアログなしで起動できました [macOS実機]。認証の規則 `system.privilege.taskport` の有効期間は 36000 秒（10 時間）で、`_developer` グループの利用者が対象です（`security authorizationdb read` で確認）[macOS実機]。
- 権限がないと、lldb-dap は画面のダイアログを待ったまま `launch` に応答しません [推定。VS Code 経由の挙動は NOT RUN]。製品では、Doctor で `DevToolsSecurity -status` を確認し、開始時の時間切れに理由を表示する必要があります。
- コード署名: clang がリンク時に付ける ad hoc 署名（`flags=0x20002(adhoc,linker-signed)`、エンタイトルメントなし、Hardened Runtime なし）のままでデバッグできました。追加の署名は不要です [macOS実機]。debugserver は Apple の署名付きです。
- Sandbox: すべてネイティブの環境（サンドボックスなし）で実行しました。サンドボックス内での比較は NOT RUN です。atc-rs は CLI で、App Sandbox の対象ではありません [推定]。

## 3. デバッグアダプタの比較

| 項目 | Apple 版 lldb-dap（CLT） | Homebrew LLVM の lldb-dap | CodeLLDB | lldb CLI（参考） |
| --- | --- | --- | --- | --- |
| 導入 | 済み（CLT に同梱） | 未導入。NOT RUN | 未導入。NOT RUN | 済み |
| `stdio` | 無視される（バイナリに `stdio` キーの文字列がなく、起動後に stdin を待つ）[macOS実機] | 22.0 から文書化 [公式] | 文書化 [公式] | `process launch -i -o -e`、`target.input-path` など |
| `console` | 文字列はあるが、既定・`internalConsole` とも入出力の切り替えにならない [macOS実機] | 21.0 から 3 値 [公式] | `terminal` [公式] | — |
| `launchCommands` | 使える。Restart のたびに再実行される [macOS実機] | 文書化 [公式] | 文書化 [公式] | — |
| Restart | `supportsRestartRequest: true`。アダプタ内で処理 [macOS実機] | NOT RUN | NOT RUN | — |
| Terminate | `supportsTerminateRequest` なし。`terminate` に応答しない（`disconnect` を使う）[macOS実機] | NOT RUN | NOT RUN | — |
| 取消 | `supportsCancelRequest` なし [macOS実機] | NOT RUN | NOT RUN | — |
| 変数の部分取得 | `start`・`count` が動作 [macOS実機] | NOT RUN | NOT RUN | — |
| 優先順位 1〜5 | すべて満たす（4 章〜9 章） | — | — | — |

初期化の能力（`initialize` の応答）[macOS実機]: `supportsRestartRequest`、`supportTerminateDebuggee`、`supportsBreakpointLocationsRequest`、`supportsDataBreakpoints`、`supportsRunInTerminalRequest`、`supportsStepInTargetsRequest` などが true。`supportsTerminateRequest`、`supportsCancelRequest` は含まれません。能力表と実際の動作の差は、5 章の各項目に記載しました。

### 3.1 未導入のツール（導入していません）

| ツール | 必要になる場面 | 導入方法 | 既存環境への影響 |
| --- | --- | --- | --- |
| Homebrew LLVM | `stdio` が使える lldb-dap との比較、Restart の挙動が版で変わるかの確認 | `brew install llvm` | keg-only で `/opt/homebrew/opt/llvm` に入り、`PATH` には自動で入らない。Apple Clang・Apple 版 LLDB は置き換わらない。ディスクを数 GB 使う |
| CodeLLDB | 代替アダプタの比較 | 隔離した VS Code の `--extensions-dir` に `vadimcn.vscode-lldb` を入れる | 隔離したプロファイルなら既存の VS Code に影響しない。初回に LLDB を含むプラットフォーム用パッケージを取得する |
| LLVM の「LLDB DAP」拡張 | 不要の見込み | — | atc-rs の拡張機能が lldb-dap を直接起動するので使わない |

## 4. 標準入出力

### 4.1 リダイレクトの方式 [macOS実機]

| 方式 | 結果 | 採否 |
| --- | --- | --- |
| `stdio: [in, out, err]` | 無視される。プログラムは stdin（何もつながっていない）を待ち、ファイルも作られない | 不可（この版） |
| `console` の既定・`internalConsole` | リダイレクトなし | 不可 |
| `preRunCommands` で `settings set target.input-path`・`output-path`・`error-path` | 動作する。バイト列も一致。ただし Restart で `preRunCommands` は再実行されず、同じパスを使い続ける | 初回だけなら可。世代を分けられない |
| `launchCommands` で `process launch -i … -o … -e …` | 動作する。`-s` なしでは「process exited during launch」と表示される場合があり、`-s` では入口で SIGSTOP（`exception`）で止まる | 可だが扱いにくい |
| `launchCommands` で起動フック（`m_lldb_gen.py`） | 動作する。SB API の `SBLaunchInfo.AddOpenFileAction` で 0・1・2 を開き、入口で止めた状態で起動してからブレークポイントで止まる | **推奨** |
| DAP の `output` イベント | stdout・stderr は来ない（LLDB のコマンドの表示だけ） | 不可 |
| PTY・匿名パイプ | 試していない。lldb-dap がパイプを受け取る経路はなく、FIFO で足りる | NOT RUN |

起動フックの `launchCommands`（拡張機能が組み立てる。要求ファイルからは受け取らない）:

```json
{
  "type": "atc-lldb", "request": "launch",
  "program": "<session>/main", "cwd": "<Contest のディレクトリ>",
  "launchCommands": ["command script import \"<拡張機能の中の m_lldb_gen.py>\"", "atc-gen-launch <session>"]
}
```

### 4.2 バイト列と EOF [macOS実機]

| 入力 | 通常の実行とデバッグ実行の比較 |
| --- | --- |
| `5\n3 1 4 1 5\n` | 一致（バイト数、ハッシュ、EOF） |
| CRLF、Ctrl-Z（0x1A）、NUL を含む入力、空の入力 | 一致。CRLF の変換なし。EOF は 1 回 |

入力は所有者がセッションのディレクトリにコピーしたスナップショット（mode 0600）です。複数行の入力も手操作なしで渡りました。Restart では同じスナップショットを先頭から読み直しました（`n=5`、`sum=0` から再開）。

### 4.3 cwd [macOS実機]

被デバッグプロセスの cwd は起動フックが `SBLaunchInfo.SetWorkingDirectory` で設定し、所有者が指定した Contest 相当のディレクトリ（通常実行と同じ）になりました（`m_misc cwd` の `getcwd`）。バイナリはセッションのディレクトリにあり、cwd とは別です。VS Code の検証では、日本語と空白を含むディレクトリ（`ws 作業`）を cwd にして起動できました。

### 4.4 バッファリング [macOS実機]

`m_io.cpp`（`cout` の改行・`endl`・`cerr`・`printf`・`fprintf(stderr)` の混在、`sync_with_stdio(false)`・`cin.tie(nullptr)` の有無）を、ループ内の `fprintf(stderr)` の行（22 行目）に置いたブレークポイントで 2 回止めて、受け口の内容を見ました。

| 停止位置 | stdout の受け口 | stderr の受け口 |
| --- | --- | --- |
| 1 回目 | `cout-nl 0`、`cout-endl 0`（`endl` までの分） | `cerr 0` |
| 2 回目 | 上に加えて `printf 0`、`cout-nl 1`、`cout-endl 1` | `cerr 0`、`fprintf-stderr 0`、`cerr 1` |
| 終了後 | 全行（`printf 2`、`done` まで） | 全行 |

- 同期あり・なしで結果は同じでした。libc++ では `sync_with_stdio(false)` で `cout` と `printf` の順序が崩れることはありませんでした（`printf` の出力は後の `endl` で一緒に出る）。
- stdout が FIFO なので、`cout` も `printf` も完全バッファです。`endl` や `flush` のない出力は、停止中には見えません。**これは仕様上の制限として扱います**。利用者のソースは変更せず、デバッガから flush も強制していません。`cerr` はバッファなしで、停止中にすぐ見えます。

### 4.5 FIFO の性質（デバッガなし、`m_fifo.py selftest`）[macOS実機]

| 項目 | 結果 |
| --- | --- |
| セッションのディレクトリ | `mkdir(0700)`。既存なら `EEXIST` で拒否し、`lstat` で所有者と種類を確認 |
| FIFO の mode | `mkfifo(0600)` は `umask` 000・022・077 で 0600、277 では 0400（`umask` は権限を減らすだけ）。作成後に確認し、違えば失敗にする |
| 古い FIFO の再利用 | `mkfifo` が `EEXIST` で拒否。世代ごとに新しい名前を作る |
| 読み手を先に開く | `O_RDONLY|O_NONBLOCK` は書き手なしで成功し、`read` は 0 を返す（EOF と区別できない）。書き手がつながると `EAGAIN`（データなし）に変わる |
| 書き手を先に開く | `O_WRONLY|O_NONBLOCK` は読み手がいないと `ENXIO`。ブロッキングの `open` は読み手が来るまで待つ（debugserver の起動処理はブロッキングで開く見込み [推定]。所有者が読み手を先に開いてから `ready` を書くので待たない） |
| 取消 | 自分の取消用パイプと一緒に `select` で待つ。書き手なしの待ちの取消は 0.1 ms、接続済みで出力がない場合は 0.35 ms |
| 読み手の終了後の書き込み | `EPIPE`（被デバッグプロセスは `SIGPIPE` で終了する。4.7） |
| シンボリックリンクへの置換 | `O_NOFOLLOW` で `ELOOP`。開いた後に `fstat` の dev・ino を作成時と照合する |
| unlink | 開いた後に unlink しても読み続けられる |
| 24 MiB の書き込み | 8 MiB を保持し 16 MiB を捨てて 0.249 s。読み手の最大 RSS 27.5 MiB |

`poll` と `kqueue`（`EVFILT_READ`）は FIFO の EOF を通知しませんでした。`select` は通知します。書き手がない間は `select` が常に読み取り可能を返すので、PoC は接続前だけ 20 ms 間隔で確かめます。製品の実装は、Rust で `select`（または `poll` と短い間隔）を使う小さな読み手で足ります。汎用の I/O 基盤は不要です [推定]。

### 4.6 大量出力と上限 [macOS実機]

| 検証 | 結果 |
| --- | --- |
| stdout・stderr に 2 スレッドで各 20 MiB | 1.16 s で終了。各 `total=20971520`、`kept=8388608`、`dropped=12582912`。所有者の最大 RSS 47.8 MiB |
| 無限出力（`m_misc flood`） | 2 s で 1.51 GB を読み捨てた。Pause 中は増えない（増加 0）。Continue の 1 s で約 755 MB。`disconnect` は 127 ms で終了（終了コード 9）。所有者の最大 RSS 34 MiB |
| 上限に達した後 | 読み続け、被デバッグプロセスは止まらない。切り詰めた量を記録する |

Windows の方針（各 8 MiB を保持し、上限の後も読み続けて捨てる）は macOS でもそのまま成立しました。

### 4.7 失敗の条件 [macOS実機]

| 条件 | 結果 | 対策（案） |
| --- | --- | --- |
| stdin のファイルがない | `launch` が「No such file or directory」で失敗 | そのままエラーとして表示 |
| stdout・stderr の FIFO がない（`target.*-path` の方式） | **LLDB が通常のファイル（mode 0640）を作り、そこに出力して成功を返す** | 所有者は FIFO を作ってから `ready` を書く。起動フックは開く前に `lstat` で FIFO であることを確かめる（DBG1） |
| 読み手が途中で終了した | 次の書き込みで被デバッグプロセスが `SIGPIPE` で終了（終了コード 13）。停止しない | 所有者は世代の終了まで読み手を保つ |
| 片方だけ接続 | 起動フックは 3 つを順に開くので、片方が開けなければ起動前に失敗する [推定。`AddOpenFileAction` の失敗時の表示は NOT RUN] | 起動フックの失敗（`gen/<n>.failed`）を世代の失敗として扱う |

### 4.8 ターミナル [macOS実機・画面確認]

VS Code の `window.terminals` は、開始前・停止中・終了後とも 0 でした。画面でも Terminal のタブは作られず、自動で開いたのは Debug Console（LLDB のコマンドの表示だけ）でした。

## 5. DAP の基本機能 [macOS実機]

DAP クライアント（`dap_client.py`、Windows と共通）で直接、また VS Code の拡張機能から `DebugSession.customRequest` で確認しました。

| 要求・イベント | 結果 |
| --- | --- |
| `initialize`・`launch`・`setBreakpoints`・`configurationDone` | 成功。`setBreakpoints` の応答は `verified: true`、行 24、列 19 |
| `breakpoint` イベント | **起動直後に `reason: changed`、`verified: false`、`instructionReference: 0xFFFFFFFFFFFFFFFF` が送られ、その後 `true` に戻らない**。実際には止まる。VS Code ではブレークポイントが「未検証」（中空の円）と表示される [画面確認]。`target.*-path` の方式でも同じなので、起動フックとは無関係 |
| `stopped` | `reason: breakpoint`、`hitBreakpointIds: [1]` |
| `threads`・`stackTrace` | `main`、ソースのパス、行 24、列 19 |
| `scopes`・`variables` | Locals の名前・型・値・`indexedVariables` |
| `next`・`stepIn`・`stepOut` | `stepIn` で `add(long long, long long)` の 9 行目、`next` で 10 行目、`stepOut` で `main` の 24 行目、`next` で 25 行目 |
| `pause` | 成功。ただし `stopped` は `reason: exception`、`description: "signal SIGSTOP"`（`pause` ではない） |
| `continue` | 成功。古い `variablesReference` は Continue 後も**エラーにならず空の一覧を返す**（失効を検出できない） |
| `evaluate` | 6 章 |
| `breakpointLocations` | 成功。20〜27 行の列ごとの候補を返す |
| `terminate` | 応答しない（能力表にもない）。`disconnect` の `terminateDebuggee: true` を使う |
| `disconnect` | `terminateDebuggee: true` で被デバッグプロセスを終了（`exited` 9）。false なら切り離す |
| `restart` | 8 章 |
| `exited`・`terminated` | 正常終了で `exitCode: 0`、`exit(7)` で 7。`abort` は `stopped`（`exception`、`signal SIGABRT`）、NULL の参照は `stopped`（`EXC_BAD_ACCESS (code=1, address=0x0)`、`main:28`）で、Continue しても同じ場所で再び止まる（Stop が必要） |

VS Code から（`vscode-ext-m`、`m_vscode.py steps`）[macOS実機]: VS Code 自身のコマンド（`workbench.action.debug.stepInto` など）で Step Into・Step Over・Step Out・Continue が動作し、停止位置は DAP の結果と同じでした。日本語と空白を含む Workspace（`ws 作業`）のソースでブレークポイントが止まりました。

実際の通信の例（Restart、起動フック。パスは置き換え、`module` イベントは省略）:

```text
-> {"command": "restart", "arguments": {"arguments": {"program": "<poc>/m_poc", "cwd": "<poc>", "launchCommands": [...]}}}
<- {"event": "output", "body": {"category": "console", "output": "Process 68638 exited with status = 9 (0x00000009) killed\n"}}
<- {"event": "breakpoint", "body": {"reason": "changed", "breakpoint": {"id": 1, "line": 24, "verified": true}}}
<- {"event": "output", "body": {"category": "console", "output": "Running launchCommands:\n"}}
<- {"event": "output", "body": {"category": "console", "output": "(lldb) atc-gen-launch <session>\n"}}
<- {"event": "output", "body": {"category": "console", "output": "atc generation 2 pid 68641\n"}}
<- {"command": "restart", "success": true}
<- {"event": "continued", "body": {"allThreadsContinued": true}}
<- {"event": "breakpoint", "body": {"reason": "changed", "breakpoint": {"id": 1, "line": 24, "verified": false, "instructionReference": "0xFFFFFFFFFFFFFFFF"}}}
<- {"event": "stopped", "body": {"reason": "breakpoint", "hitBreakpointIds": [1]}}
```

## 6. libc++ の変数表示 [macOS実機]

`cpp/m_locals.cpp`（W2 の `w2_locals.cpp` と同じ考え方で、スタックを 0x41・0xff・0x00 で埋めてから関数に入る）を、宣言前（`BP:entry`）、一部構築済み（`BP:partial`）、構築途中（`BP:ctor`、呼び出し元のフレーム）、すべて構築済み（`BP:all`）で止めました。

| 状態 | Apple Clang・libc++ | g++-16・libstdc++（参考） |
| --- | --- | --- |
| 12 通り（3 パターン×4 か所）の Locals | **すべて成功**。壊れた値は変数ごとの表示（`std::string` は `Summary Unavailable`、`std::map` は `size=1094795585` など）にとどまる | すべて成功。ただし構築済みの `unordered_map`・`unordered_set` が `size=0`（誤り）、`queue` は要約なし。未構築の `map`・`set` は `size=4294967295` |
| 構築済みの int・long long・double・bool | 正しい | 正しい |
| `std::string`・`vector`・`vector<vector<int>>`・`vector<string>`・`deque`・`queue`・`set`・`map`・`unordered_*` | `size=N` と要素。`vector` は `indexedVariables` を持つ | 一部が誤り（上） |
| `pair`・`priority_queue`・利用者の struct・class | `型 @ アドレス` の表示（要約なし）。展開すれば中身が見える | — |
| `map`・`unordered_map` の子 | 要素は `std::__value_type<int, std::string>::value_type @ …`（map）、`std::pair<const std::basic_string<char>, int>`（unordered_map）と表示され、キーと値は展開して見る [画面確認] | — |
| 空のコンテナ | `size=0` | `size=0` |
| 2×10^5 要素の vector | `size=200000`、`indexedVariables: 200000` | — |
| スコープを抜けた変数（`scoped`） | Locals に出ない。Watch 式ではエラー | — |

**応答が止まる問題**: 未構築の（ゴミの値を持つ）`unordered_map`（`indexedVariables` を持たない）や、`map` を件数指定なしで展開すると、lldb-dap が CPU を約 78% 使い続け、60 秒以上ほかの要求にも応答しませんでした（`m_garbage.py`）。`settings set target.max-children-count 256` では改善しませんでした。`supportsCancelRequest` がないので、DAP で取り消す方法もありません。VS Code では、利用者が宣言前の行で止めてそのコンテナを開いた場合に、変数ビューと次の操作が止まります [推定。VS Code の画面では NOT RUN]。MVP では制限として記録し、Stop（`disconnect`）で抜けられるかを DBG1 で確かめます。

画面確認 [画面確認]: 隔離した VS Code を `BP:all` で止め、Variables ビューの `v`・`dp`・`m`・`um` をマウス操作（CDP の入力イベント）で展開しました。現在行の矢印（88 行目）、Locals（`i = 3`、`big = 1099511627776`、`ratio = 0.25`、`flag = true`、`s = "hello"`、`v = size=3` と `[0] = 1` など、`dp = size=4` と各行 `size=5`、`m = size=2`、`um = size=2`、`us`・`dq`・`q`・`pq`）、Call Stack（`body()` 88:17、`main` 95:17、`start`）を確認しました。画像はリポジトリに保存していません。

### 6.1 Watch 式と副作用 [macOS実機]

| 式（`context: watch`） | 結果 |
| --- | --- |
| `v[1]`・`a[i]` | `2`・`3` |
| `dp[1][2]`・`dp[i][2]`・`dp[i][0]` | `42`・`0`・`0` |
| `v.size()`・`a.size()` | `3`・`5`（関数呼び出し） |
| `sum + v[1]`・`sum + a[i]` | `8`・`3` |
| `huge[199999]` | `399998` |
| `fw.sum(7)` | `5`（利用者のメンバー関数の呼び出し） |
| `v[k]`・`scoped` | エラー（スコープ外） |

- 関数呼び出しを含む式（`v.size()`、`fw.sum(7)`）は、被デバッグプロセスの中で関数を実行しますが、`continued`・`stopped` イベントは出ませんでした。
- **副作用**: `fw.add(0, 100)` を評価すると、続く `fw.sum(7)` が 5 から 105 に変わりました。DAP のイベントは何も出ません。利用者が明示した Watch・REPL の評価は許容し、将来の自動可視化では関数呼び出しを使わない方針を維持します。
- `context: hover` は変数のパスだけ（`frame variable` 相当）で、関数呼び出しはしません。`repl` は `watch` と同じでした。

## 7. 変数の部分取得と将来の可視化 [macOS実機]

| 操作 | 時間 |
| --- | --- |
| 2×10^5 要素の vector の `variables`（`start: 150000, count: 3`） | 0.3 ms |
| 先頭 100 件 | 6.7 ms |
| 件数指定なし（全件） | 10.9 s |
| Locals 全体 | 40 ms |

- `start`・`count` による部分取得が動作し、毎回全件を取る必要はありません。全件の取得は 10 秒以上かかるので、可視化では取得予算が必須です。
- `variablesReference` は停止ごとに新しい番号（増え続け、再利用しない）になります。古い番号は Continue の後も**エラーではなく空の一覧**を返すので、失効をアダプタに頼れません。Windows で決めた StopEpoch（停止ごとの識別子）を atc-rs 側で持ち、古い停止の応答を捨てる方針が必要です。
- `stopped`・`stackTrace`・`scopes`・`variables`・`evaluate` は、拡張機能の `customRequest` から VS Code 本体と同じ接続で取得できました。VS Code 本体の変数要求との競合（同時要求の順序）は NOT RUN です。

## 8. Restart と実行世代

### 8.1 lldb-dap の Restart の挙動（DAP）[macOS実機]

| 起動方式 | Restart の結果 |
| --- | --- |
| `target.*-path`（`preRunCommands`） | 古いプロセスを終了（status 9）し、同じ設定で再起動。`process`・`exited`・`terminated` は出ない。`preRunCommands`・`initCommands` は再実行されず、`restart` の新しい引数も反映されない。**同じ FIFO のパスを再び開く**ので、世代 1 の受け口に世代 2 の出力が続けて入る |
| `launchCommands`（`process launch -s …`） | `launchCommands` は再実行される。入口の SIGSTOP で止まる |
| `launchCommands`＋起動フック | 起動フックが `gen/2.request` を排他作成し、所有者が世代 2 の FIFO を作ってから `gen/2.ready` を書き、フックがそれを開いて起動する。応答まで約 1.1 s。世代 1 の受け口は停止中の出力だけ、世代 2 は全出力で、混ざらない |
| 起動フックが拒否（所有者が `refuse` を返す） | `restart` の応答は `success: true`。古いプロセスは終了し、新しいプロセスはない。Debug Console に「atc: Restart is not supported…」と表示され、セッションはプロセスなしで残る |

### 8.2 VS Code での挙動 [macOS実機]

| 項目 | 案A（lldb-dap の Restart） | 案B（アダプタの再生成） | 案C（Restart で終了） |
| --- | --- | --- | --- |
| 実現方法 | そのまま | Tracker が `initialize` の応答の `supportsRestartRequest` を false に書き換える（API が保証しない方法。PoC だけ） | Tracker が `restart` 要求を見たら `stopDebugging`。起動フックも世代 2 を拒否 |
| `DebugSession.id` | 同じ | 同じ | 同じ |
| `createDebugAdapterDescriptor` | 1 回だけ | Restart ごとに呼ばれる | 1 回だけ |
| `DebugConfigurationProvider` | 1 回だけ | 1 回だけ（再実行されない） | 1 回だけ |
| Tracker | 1 個 | Restart ごとに新しく作られる | 1 個 |
| `onDidStart`・`onDidTerminateDebugSession` | 1 回ずつ | Restart ごとに同じ id で 1 回ずつ | 1 回ずつ |
| VS Code が送る要求 | `restart` | `disconnect`（`terminateDebuggee: true`）→ 新しいアダプタに `initialize`・`launch` | `restart` → `disconnect`（`terminateDebuggee: true`） |
| 古いプロセスの終了 | `restart` の処理中（`exited` は出ない） | `exited` 9 → `terminated` → アダプタの終了 | 同左（案A） |
| 新しいプロセス | `restart` の応答の前に起動。`process` イベントは出ない | 新しいアダプタの `launch` で起動。`process` イベントが出る | なし |
| 世代 | 起動フックで 2（`gen/2.started` に PID） | 起動フックで 2 | 2 は拒否 |
| 出力の分離 | 世代 1 は停止中の分だけ、世代 2 は全出力 | 同左 | 世代 1 だけ |
| 入力 | 先頭から読み直す | 先頭から読み直す | — |
| 古い終了通知の遅れ・混入 | なし（古い世代の通知が出ない） | 世代 1 の `exited` は世代 2 の要求より前 | — |

- 案A・案B とも、世代は起動フックの要求に対する所有者の応答で決まり、FIFO の接続から推測していません。`process` イベントの PID は表示用で、案A では出ないので、世代の PID は `gen/<n>.started`（起動フックが書く）を使います。
- 案B は、Windows の GDB と同じ形（アダプタの再生成）にそろいますが、そのためにメッセージを書き換える層（Tracker の書き換え、または `DebugAdapterInlineImplementation` による中継）が必要です。Tracker の書き換えは VS Code の API が保証しない挙動です [推定]。
- 案C は、拒否だけではセッションがプロセスなしで残るので、拡張機能が `restart` を見て終了させる必要があります。VS Code の Restart ボタンを型ごとに隠す・無効にする設定は見つかっていません [推定]。

**推奨**: macOS の MVP は **案A（lldb-dap の Restart＋起動フック）**。DAP プロキシが不要で、PoC の範囲で最も単純でした。lldb-dap の版によって `launchCommands` を再実行しない場合に備えて、拡張機能は「`restart` 要求の後、期限内に `gen/<n>.request` が来なければ `stopDebugging`」（案C への切り替え）を持ちます。案B は MVP では採らない。

## 9. 終了と資源の回収

### 9.1 プロセスの関係 [macOS実機]

| プロセス | 親 | プロセスグループ |
| --- | --- | --- |
| lldb-dap | VS Code の Extension Host（またはアダプタホスト） | 親と同じ（アダプタホスト経由なら lldb-dap のグループ） |
| debugserver | lldb-dap | 自分（`--setsid`） |
| 被デバッグプロセス | debugserver | 自分（PID と同じ）。状態 `SX`（トレース中） |
| 子・孫 | 被デバッグプロセス・子 | 被デバッグプロセスと同じ |
| グループガード | lldb-dap（起動フックが起動） | 被デバッグプロセスと同じ（`setpgid`） |

lldb-dap と debugserver は別のグループなので、親のグループを終了しても被デバッグプロセスには届きません。

### 9.2 ガードなし（lldb-dap を直接起動）[macOS実機]

| 終わり方 | 被デバッグプロセス | 子・孫 |
| --- | --- | --- |
| `disconnect`（`terminateDebuggee: true`） | 終了 | **残る** |
| lldb-dap の強制終了、stdin を閉じる | debugserver が終了し、被デバッグプロセスは**切り離されて動き続ける**（親が 1 に） | 残る |
| debugserver の強制終了 | 終了 | 残る |
| 被デバッグプロセスが子を残して終了 | — | 残る |

### 9.3 グループガードとアダプタホスト（PoC）

- **グループガード**（`m_group_guard.py`）: 起動フックが、入口で止めた被デバッグプロセスの PID を使い、`setpgid(0, pid)` でそのグループに入れて起動する。kqueue の `EVFILT_PROC`・`NOTE_EXIT` で被デバッグプロセス・lldb-dap（親）・debugserver を、別スレッドで所有者のロック（`flock`）を待ち、どれかが起きたら `killpg(0, SIGKILL)` で自分のグループ全体を終了する。ガードの準備ができてから被デバッグプロセスを再開するので、子を作る前にガードがいる。
- **アダプタホスト**（`m_adapter_host.py`）: lldb-dap を自分の子として新しいグループで起動し、所有者のロックを共有ロックで待つ。所有者が消えたら lldb-dap のグループを `SIGKILL` で終了する。DAP は読まない。所有者のロックがすでに解放されていれば起動しない。

### 9.4 結果（DAP、ガードあり）[macOS実機]

| 終わり方 | 結果 |
| --- | --- |
| `disconnect`、lldb-dap の強制終了、stdin を閉じる、被デバッグプロセスが子を残して終了、Restart（世代 1 の木） | 子・孫まで回収 |
| debugserver の強制終了 | 子・孫は回収。被デバッグプロセスとガードはゾンビ（親が回収するまで） |
| 所有者の消失（ガードだけ） | 子・孫は回収。**ブレークポイントで止まった被デバッグプロセスは `SX` のまま残る**（停止中のプロセスへの `SIGKILL` は再開まで保留される） |
| 所有者の消失（ガード＋アダプタホスト） | すべて回収 |
| アダプタホストの強制終了（stdin も閉じる） | すべて回収 |
| 子が `setsid` で離脱 | 離脱した子・孫は残る（保証外） |

### 9.5 VS Code での結果（`m_vscode.py`。すべてガードあり）[macOS実機]

| 終わり方 | アダプタホスト | 結果 |
| --- | --- | --- |
| Stop（`stopDebugging`） | なし | `disconnect`（`terminateDebuggee: true`）→ `exited` 9。子・孫まで回収 |
| 開始直後の取消 | なし | 世代 1 は起動済みで、`exited` 9。残りなし |
| Extension Host の強制終了 | なし・あり | 4 s 以内にすべて回収 |
| VS Code 本体の強制終了 | あり | すべて回収 |
| 所有者の消失 | なし | 子・孫は回収。止まった被デバッグプロセス・lldb-dap・debugserver が残り、VS Code のセッションも残る |
| 所有者の消失 | あり | lldb-dap が終了（137）し、VS Code がセッションを終える。すべて回収 |

いずれの場合も、実行中のバイナリの unlink は成功しました。**unlink の成功はプロセスの終了の証拠になりません**。

### 9.6 保証の範囲（案）

| 区別する状態 | 判断の根拠 |
| --- | --- |
| 所有者が終了した | 所有者のロック（`flock`）が解放された。ロックは `O_CLOEXEC` で開き、所有者が起動する子（コンパイラなど）に継承させない。継承すると所有者の死後もロックが残る [推定] |
| エディタとの通信が切れた | 拡張機能の状態通知が止まる。単独では終了の根拠にしない |
| アダプタが終了した | アダプタホストが子の終了を `wait` で知る。ガードは lldb-dap の `NOTE_EXIT` |
| デバッグ対象が終了した | 起動フックが書いた PID への `NOTE_EXIT`（ガード）、または `exited` イベント。PID は `gen/<n>.started` の値と開始時刻で照合し、保存した PID だけで終了させない |
| 子が回収された | ガードが自分のグループに `killpg` した。グループから離れたプロセスは対象外 |
| 入出力の受け口が閉じた | 所有者が世代の読み手を閉じ、FIFO を unlink した |
| セッションの資源を削除できる | 上のすべてが確定し、ガード・アダプタホストのロックも解放された後 |

- **プロセスの回収**の保証: 被デバッグプロセスのグループに残っているプロセスは、所有者・アダプタ・debugserver・被デバッグプロセスのどれが消えても、ガードがまとめて終了させる。グループを離れたプロセス、ガード自体が強制終了された場合は保証しない。
- **資源の回収**の保証: セッションのディレクトリ（FIFO、入力、バイナリ、状態ファイル）は所有者が消す。所有者の異常終了で残ったものは、次の起動時に、ロックが解放され、ガード・アダプタのロックも空いているセッションだけを消す。
- PID の再利用: ガードは PID を保存せず、自分のグループに `killpg(0, …)` を送るので、再利用の影響を受けない。XNU はプロセスグループが残っている間、そのグループ ID と同じ PID を割り当てない [推定]。

## 10. パスとビルド

### 10.1 パス [macOS実機]

| 条件 | 結果 |
| --- | --- |
| 空白を含むプログラム・cwd・入力（`dbgm poc`） | 動作 |
| 日本語と空白を含むソース・バイナリ（`入力 テスト/デバッグ 対象`）・入力（`サンプル 1.in`） | 動作 |
| 日本語を含むセッションのディレクトリ・FIFO（`出力`・`エラー`） | 動作 |
| 日本語と空白を含む VS Code の Workspace（`ws 作業`） | ブレークポイントで止まり、矢印・Locals を表示 [画面確認] |
| Unicode の正規化 | APFS 上の名前は NFC のまま。NFD で指定したブレークポイントも `verified` で止まった |
| 大文字・小文字（`M_POC.CPP`） | **ブレークポイントが `verified` にならない**（LLDB のパスの照合は大文字・小文字を区別する） |
| シンボリックリンク経由のディレクトリ | **ブレークポイントが `verified` にならない**（デバッグ情報は実体のパス）。`/tmp` は `/private/tmp` へのリンクなので、Workspace のパスは実体で渡す必要がある |

Windows の GDB・MinGW の非 ASCII の制約は、macOS では再現しませんでした。macOS に ASCII の制限は入れません。大文字・小文字とシンボリックリンクについては、atc-rs がソースのパスを実体で渡し、拡張機能は Workspace のフォルダーを大文字・小文字まで一致で照合します（PoC の実装）。利用者が別名のパスでファイルを開いた場合のブレークポイントの扱いは、DBG1 で決めます。

### 10.2 デバッグ用ビルドのフラグ [macOS実機]

| フラグ | 結果 |
| --- | --- |
| atc の既定（`-std=c++23 -O2 -Wall -Wextra`）の後に `-g -O0` | 後の `-O0` が優先され、Locals はすべて見える |
| 既定の後に `-g -Og` | `n`・`a`・`extra` などが「variable not available」、フレームは `main [opt]` |
| `-O2 -g` | 同上 |
| `-g -O0 -fno-omit-frame-pointer`、`-gdwarf-4` | 問題なし（arm64 の macOS はフレームポインタを既定で使う [推定]） |
| 1 段階のビルド（`clang++ … -o main`） | dSYM（`main.dSYM`）が自動で作られる |
| 1 段階のビルドで dSYM を消す | **ブレークポイントが `verified` にならない** |
| コンパイルとリンクを分ける | `.o` が残っていれば動作（デバッグマップ）。`.o` を消すと失敗 |

推奨（暫定）: 利用者のフラグの後に `-g -O0` を加える（後勝ち）。バイナリと dSYM は同じセッションのディレクトリに 1 段階のビルドで作り、別の場所へコピーしない。`-DLOCAL`・`debug.hpp`（既存の Debug 機能）は別機能として残し、インタラクティブデバッガのビルドに含めるかは DBG1 で決めます。`_GLIBCXX_ASSERTIONS` は libstdc++ 用のマクロで、libc++ には効かない見込みです（libc++ の相当は `_LIBCPP_HARDENING_MODE`）[推定]。Apple Clang と Homebrew LLVM の組み合わせは NOT RUN です。macOS では Apple Clang（libc++）を推奨し、g++（libstdc++）の表示は 6 章のとおり一部が誤ります。

## 11. エディタ連携プロトコル [macOS実機]

Windows と同じファイル方式（`vscode-ext-m`、`m_vscode.py claim`）を、隔離した 2 つの VS Code ウィンドウで確かめました。

| 項目 | 結果 |
| --- | --- |
| 要求の公開 | 一時ファイルを書いてから `link`（`EEXIST` なら失敗）で `request.json` を作る。同じセッションへの 2 回目の公開は `EEXIST` で拒否（no-clobber）。製品では `safe_file` の macOS の no-clobber（`renamex_np(RENAME_EXCL)`）を使う |
| 排他 claim | `claim` を `O_EXCL`（Node の `wx`）で作る。2 ウィンドウのうち片方だけが claim し、もう片方は `EEXIST` |
| 起動前に置かれた要求 | 拡張機能の起動時の走査で処理 |
| 起動後に置かれた要求 | Workspace の外の状態ディレクトリへの `FileSystemWatcher` で検出（FSEvents） |
| 拒否 | 所有者のロックがない（古い要求）、プロトコルの版 2、別の Workspace、セッション外のプログラム（`/bin/sh`）、セッション内のシンボリックリンクのプログラム |
| 所有者の生存確認 | Node には `flock` がないので、拡張機能は小さな補助（PoC は Python）で共有ロックを非ブロッキングで試す。製品では atc-rs のサブコマンドなどにする |
| 状態通知 | 1 事象 1 ファイル（時刻・連番・インスタンス・事象の名前）を一時ファイルからの `rename` で書く |
| Workspace Trust | 拡張機能は信頼されていない Workspace では動かない（`untrustedWorkspaces: false`）。PoC は一時プロファイルで信頼の確認を無効にした |
| 権限 | 状態ディレクトリ・セッションのディレクトリは 0700。拡張機能は所有者（uid）と mode を確かめる |

macOS の `flock` は、プロセスの終了で解放され、`fork` で継承されたファイル記述子が残る間は解放されません [推定。BSD の `flock` の性質]。Windows のファイルの共有モードとは意味が違うので、生存確認は「ロックが取れるか」だけで判断し、ロックの解放をデバッグ対象の終了とはみなしません（9.6）。

## 12. Windows との比較

### 12.1 共通化できる部分

Debugger Service、DebugTarget、`SourceName` による対象の識別、入力スナップショット、デバッグ用ビルドの手順（フラグはコンパイラごと）、セッション ID、実行世代とハンドシェイク（`gen/<n>.request` → `ready` → `started`）、Command・Query・Event、状態遷移、出力の保持上限（各 8 MiB）と切り詰めの記録、エラーの分類、ファイルプロトコル（atomic publish、排他 claim、版、Workspace の照合、状態通知）、VS Code 拡張機能の大部分、資源の回収の契約（9.6 の状態の区別）。

### 12.2 OS 固有の部分

| 項目 | Windows | macOS |
| --- | --- | --- |
| 出力の受け口 | 名前付きパイプ（DACL、最初のインスタンス、重なり I/O） | FIFO（0700 のディレクトリ、0600、`O_NOFOLLOW`、`select` と取消用パイプ） |
| 権限 | DACL | 所有者と mode、`lstat`・`fstat` の照合 |
| プロセスの回収 | Job Object（アダプタホスト） | グループガード（被デバッグプロセスのグループ）＋アダプタホスト（所有者のロック） |
| 所有者のロック | 共有モード | `flock` |
| no-clobber の公開 | `MoveFileEx` 系 | `renamex_np(RENAME_EXCL)`（PoC は `link`） |
| 実行ファイルの探索 | MSYS2 の場所 | `xcrun -f lldb-dap` |
| デバッグの権限 | 不要 | Developer mode または認証（2.1） |
| 非 ASCII のパス | GDB・MinGW の制約あり | 制約なし。大文字・小文字とリンクに注意 |
| 実行中のバイナリの削除 | 失敗する（使用中） | 成功する（終了の証拠にならない） |

### 12.3 アダプタ固有の部分

| 項目 | GDB DAP（Windows） | Apple 版 lldb-dap（macOS） |
| --- | --- | --- |
| 入出力の指定 | 文字列の `args`（文書にない） | `launchCommands`＋起動フック（`stdio` は 22.0 から） |
| 補助スクリプト | プリティプリンタの保護スクリプト | 起動フック（LLDB の Python） |
| Restart | アダプタを作り直す（案B の形） | アダプタ内で処理（案A）。`launchCommands` を再実行 |
| 変数表示 | 保護スクリプトなしでは Locals 全体が失敗 | 変数ごとに失敗を分離。未構築のコンテナの展開で停止 |
| 部分取得 | 動作 | 動作 |
| 古い参照 | Continue 後に無効 | 空の一覧を返す |
| 終了 | `terminate` あり | `terminate` なし（`disconnect`） |
| 表示上の不具合 | `a[2]` が参照の表示 | ブレークポイントが未検証の表示、Pause が `exception` |

### 12.4 LLDB への統一の可能性

macOS では lldb-dap が安定して動作したので、次に Windows（MSYS2 の LLDB）で lldb-dap を比較する価値があります。ただし今回の結果は Windows の LLDB の互換性を保証しません。Windows で特に確かめる点:

1. MSYS2 の lldb-dap が `stdio` を持つか（版が 22.0 以上なら文書上は対応）。`stdio` が使えれば、起動フックなしで初回の起動ができる。
2. `stdio` を使う場合、Restart で同じパスを再び開くか（8.1 の `target.*-path` と同じ問題）。世代を分けるには、Windows でも起動フック（`launchCommands`）が使えるか、つまり MSYS2 の LLDB に Python のスクリプト機能があるか。
3. Restart で `launchCommands` を再実行するか。
4. libstdc++ の表示（6 章で macOS の LLDB は `unordered_*` の件数を誤った）と、未構築の値での応答停止。
5. 非 ASCII のパス（LLDB は UTF-8 の見込み。MinGW の `as`・`ld` の制約は残る）。
6. 名前付きパイプを `AddOpenFileAction`・`stdio` で開けるか。
7. ブレークポイントの未検証表示が上流の版で直っているか。

## 13. アーキテクチャとの整合

詳細は [ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md) 11 章（アーキテクチャ改善 総合調査報告書との照合）にあります。要点:

- Debugger Service は TUI の型（`RunScope`・`RunGeneration`・`RunId`）に依存せず、セッション・世代・停止の識別子を自分で持つ。TUI の型との変換は接続層で行う。
- アダプタ固有の設定（`launchCommands`、起動フックのパス、GDB の文字列の `args`）は起動仕様の変換層に閉じ込め、Service の状態に入れない。
- OS 固有の資源（FIFO と名前付きパイプ、グループガードと Job Object、`flock` と共有モード）は、共通の契約（9.6）を満たす別モジュールにする。
- エディタ連携のファイル形式（要求・状態通知）は、Service の内部状態と別の型にする。
- 世代は所有者（Service）が起動フックの要求に応えて一か所で確定し、FIFO の接続から推測しない。

## 14. 未解決事項の分類

| 分類 | 事項 |
| --- | --- |
| MVP の成立を妨げる問題 | なし |
| DBG1 で解決する問題 | 起動フックの製品形（atc-rs が同梱する LLDB の Python か、`platform shell` などで Python を避ける形か）、FIFO であることの確認（4.7）、`restart` の後に世代の要求が来ない場合の打ち切り（8.2）、未構築のコンテナで応答が止まったときに Stop で抜けられるか、所有者の生存確認の補助（Node に `flock` がない）、ガード・アダプタホストを atc-rs のサブコマンドにする形、Developer mode が無効なときの検出と表示、`-DLOCAL`・`debug.hpp` の扱い |
| 製品実装時に解決する問題 | 状態通知の回収・順序・重複・上限、セッションの資源の後始末（9.6）、ブレークポイントのパスの別名（大文字・小文字、リンク）、拡張機能の配布、VS Code 本体の変数要求との競合 |
| MVP 後に対応できる問題 | ブレークポイントの未検証表示、Pause が `exception` と表示される点（いずれも lldb-dap の版の更新で直る可能性）、`pair`・`priority_queue`・struct の要約、Homebrew LLVM・CodeLLDB の対応、独自可視化 |
| 現時点では非対応とする条件 | プロセスグループから離脱する子孫の回収、flush されていない出力の停止中の表示、g++（libstdc++）でビルドしたプログラムの正確な表示、Developer mode も認証もない環境 |

レビュー後に確定した DBG1 以降への申し送り（DAP に依存しない強制終了の経路、起動フックの世代管理を正本とすること、アダプタと実行世代の寿命の区別など）は、[DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) の「DBG0-M のレビュー後の申し送り」にまとめました。

## 15. 再現手順

資料は [poc/README.md](poc/README.md) の「DBG0-M（macOS）」にあります。`<work>` はリポジトリの外のディレクトリ、`<poc>` は `<work>/dbgm poc` です。スクリプトはリポジトリの外を作業ディレクトリにしないと停止します。

```sh
python3 -I -B docs/internal/debugger/poc/scripts/m_prepare.py <work>
```

```sh
python3 -I -B docs/internal/debugger/poc/scripts/m_dap.py "<poc>" caps variants basic restart restart_lc restart_gen restart_refuse
```

```sh
python3 -I -B docs/internal/debugger/poc/scripts/m_vscode.py <work> claim steps restart restart_refuse restart_stop restart_recreate
```

- 成功の条件: 各スクリプトの JSON に `error` がなく、本書の各表と同じ値・事象が出ること。`m_vscode.py` は隔離した VS Code のウィンドウを一時的に開き、結果を書いた後にそのインスタンスだけ終了します。
- 失敗の条件: Developer mode が無効で認証もない（起動が止まる）、Command Line Tools がない（`xcrun -f lldb-dap` が失敗）、作業ディレクトリがリポジトリの中。

## 16. 未検証事項（NOT RUN）

- Homebrew LLVM の lldb-dap（`stdio`、Restart、表示上の不具合）、CodeLLDB、LLVM の「LLDB DAP」拡張、Xcode.app 付属の lldb-dap。
- Apple Clang と Homebrew LLVM の組み合わせ。
- Developer mode が無効なときに VS Code の画面で何が起きるか。
- 未構築のコンテナの展開を VS Code の画面で行ったときの挙動と、Stop で抜けられるか。
- VS Code の Watch ビューへの式の追加（`customRequest` の `evaluate` で同じ経路を確認済み）。
- VS Code 本体と拡張機能の変数要求の競合。
- サンドボックス内での実行、他の利用者からのアクセス（別アカウントでの確認）。
- Windows の lldb-dap（12.4）。
