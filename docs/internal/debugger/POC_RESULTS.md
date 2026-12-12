# DBG0: 実機検証の結果と再現手順

開発者向け。2026-12-11 に Windows 実機で行った PoC の記録です。PoC は製品コードから独立し、作業ツリーの外（セッションの一時ディレクトリ）に作りました。表記は [OVERVIEW.md](OVERVIEW.md) と同じです。 この文書は DBG0 の記録で、その後の追加調査（DBG0-W2）の結果は [WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) にあります。W2 で結論が変わった点は、該当箇所に注記しました。

## 1. 環境

| 項目 | Windows（実施） | macOS（Apple Silicon） |
| --- | --- | --- |
| OS | Windows 11 Home 10.0.26300、システムのコードページ 932 | NOT RUN |
| コンパイラ | `C:\msys64\ucrt64\bin\g++.exe`、g++ 16.1.0（Rev5、MSYS2） | NOT RUN（Apple Clang） |
| デバッガ | `C:\msys64\ucrt64\bin\gdb.exe`、GDB 17.2（`--with-python=/ucrt64`、`--with-expat`） | NOT RUN（LLDB、lldb-dap） |
| LLDB・lldb-dap・clang | 未導入（`PATH` になし、MSYS2 UCRT64 にもなし） | — |
| VS Code | 1.150.0（commit `c1c08d4bc39acf595a956a93846b9cd257d466af`、x64） | NOT RUN |
| C/C++ 拡張 | `ms-vscode.cpptools` 1.35.6（OpenDebugAD7）。CodeLLDB、LLDB DAP の拡張は未導入 | — |
| Neovim | 0.11.6（LazyVim。nvim-dap は未導入） | — |
| PoC の DAP クライアント | Python 3.14.4（`C:\msys64\ucrt64\bin\python.exe -I`）で書いた最小実装 | — |
| Linux | NOT RUN | — |

ツールの導入は行っていません。macOS で必要になる見込みの準備は [DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) 2 章を参照してください。

上の表の macOS の列は DBG0 の時点の記録です。2026-12-12 の macOS 実機調査（DBG0-M）の環境と結果は [MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) にあります。この文書の Windows の結果は変更していません。

## 2. PoC の構成

再現に必要なスクリプト・拡張機能・C++ は [poc/](poc/README.md) に保存しました（調査用の資料で、製品コード・テスト基盤ではありません）。PoC の実施時は作業ツリーの外の一時ディレクトリで動かしました。実行ログ、バイナリ、VS Code の一時プロファイルはコミットしていません。

| 場所 | 内容 |
| --- | --- |
| 作業ディレクトリの `dbg0 poc\`（空白入り） | C++ のプログラム、入力、DAP の通信ログ（`dap-*.log`）。`poc/scripts/prepare.py` が作る |
| 作業ディレクトリの `dbg0 poc\入力 テスト\` | 日本語と空白を含むパスの検証用 |
| [poc/scripts/dap_client.py](poc/scripts/dap_client.py) | DAP のフレーミング（`Content-Length`）、要求・応答・イベント・逆方向の要求を扱う最小のクライアント |
| [poc/scripts/gdb_poc.py](poc/scripts/gdb_poc.py) | GDB DAP の一連の検証（停止、変数、ステップ、式、出力、終了、回収） |
| `poc/scripts/gdb_variants.py`、`gdb_unicode.py`、`gdb_basename.py`、`gdb_utf8.py`、`gdb_drive_case.py` | リダイレクトの渡し方、パスの条件の切り分け |
| `poc/scripts/gdb_misc.py` | バッファリング、pause、Restart、入力のバイト列 |
| `poc/scripts/gdb_named_pipe.py` | 名前付きパイプへのリダイレクト、背圧 |
| `poc/scripts/gdb_locals_probe.py` | Locals の失敗の切り分け |
| `poc/scripts/cppdbg_poc.py` | OpenDebugAD7（cppdbg）を DAP で直接操作 |
| [poc/vscode-ext/](poc/vscode-ext/extension.js) | 一時的な VS Code 拡張機能（`package.json`、`extension.js`） |
| `poc/scripts/vscode_driver.py` | 隔離した VS Code で拡張機能を動かす |

検証用の C++（`poc.cpp`、20 行目 `sum = add(sum, a[i]);` にブレークポイント）:

```cpp
#include <bits/stdc++.h>
using namespace std;

long long add(long long s, long long x) {
    long long r = s + x;
    return r;
}

int main() {
    int n;
    if (!(cin >> n)) {
        cerr << "no input" << endl;
        return 2;
    }
    vector<long long> a(n);
    for (auto& x : a) cin >> x;
    vector<vector<int>> dp(n + 1, vector<int>(3, 0));
    long long sum = 0;
    for (int i = 0; i < n; ++i) {
        sum = add(sum, a[i]);
        dp[i + 1][i % 3] = dp[i][i % 3] + (int)a[i];
        cout << "prefix " << i << " " << sum << "\n";
        cerr << "debug i=" << i << "\n";
    }
    string rest;
    int extra = 0;
    while (cin >> rest) ++extra;
    cout << "sum " << sum << " extra " << extra << endl;
    return (int)(sum % 2);
}
```

ほかに、入力のバイト数とハッシュを出す `bytes.cpp`、`sync_with_stdio(false)` と `printf` を混ぜた `fastio.cpp`、無限ループの `spin.cpp`、無限に出力する `flood.cpp` を使いました（いずれも [poc/cpp/](poc/cpp/poc.cpp)）。入力 `in.txt` は `5\n3 1 4 1 5\n` です。

## 3. 再現手順（Windows）

手順の詳細とスクリプトごとの引数は [poc/README.md](poc/README.md) を参照してください。概要は次のとおりです。

1. MSYS2 UCRT64 の g++ と GDB を `PATH` の先頭に置いた PowerShell を開く（Git Bash から実行すると Git 同梱の DLL を読む場合がある。[STDIO_RESEARCH.md](STDIO_RESEARCH.md) 3.6 参照）。ツールの場所は `ATC_DBG0_GDB`・`ATC_DBG0_GXX`・`ATC_DBG0_CODE` で変更できる。
2. `python -I poc\scripts\prepare.py <作業ディレクトリ>` で、リポジトリの外に入力と `-g -O0` のビルドを作る。
3. `python -I poc\scripts\gdb_poc.py "<作業ディレクトリ>\dbg0 poc" redirect`。ほかのシナリオは `kill_terminate`・`kill_disconnect`・`kill_kill_gdb`・`kill_close_stdin`、`gdb_misc.py` の `buffering`・`pause`・`restart`・`bytes`・`unicode`・`usrc`。
4. cppdbg: `python -I poc\scripts\cppdbg_poc.py "<作業ディレクトリ>\dbg0 poc" rit|nort|avoid`。
5. VS Code: `python -I poc\scripts\vscode_driver.py <作業ディレクトリ>`（`ATC_DBG0_MODE=restart` で Restart の検証）。作業ディレクトリに `--user-data-dir`・`--extensions-dir` を作り、`--extensionDevelopmentPath` で拡張機能を読み込み、Workspace Trust と更新確認を無効にしたプロファイルで起動します。利用者の VS Code の設定・拡張機能は読み書きしません。拡張機能は結果を書いた後に `workbench.action.quit` でそのインスタンスを終了します。

## 4. 結果（項目別）

| # | 項目 | GDB DAP（直接） | cppdbg（直接） | VS Code（隔離、GDB DAP） |
| --- | --- | --- | --- | --- |
| 1 | デバッグ用コンパイル | `-g -O0` で成立 | 同左 | Workspace 内でコンパイル（下の注 1） |
| 2 | 入力ファイルの自動供給 | 文字列の `args` で成立。配列は不成立 | 配列の `args` で成立 | 成立 |
| 3 | 別の可視ターミナルなし | 成立（そもそも作らない） | `runInTerminal` を要求（VS Code では統合ターミナル）。非対応のクライアントでも成立 | 成立（`vscode.window.terminals` は前後とも 0 件） |
| 4 | ブレークポイントで停止 | 成立（pending → verified → `stopped` reason `breakpoint`） | 成立 | 成立（拡張機能の `addBreakpoints`） |
| 5 | ステップ実行 | `next` 3 回で 21→22→23 行。`stepIn` は `std::vector::operator[]`（libstdc++ のヘッダー 1253 行）に入り、`stepOut` で 20 行に戻った。最外のフレームでの `stepOut` はエラー | 未実施 | UI コマンド `workbench.action.debug.stepOver` で 21 行 |
| 6 | 現在行の取得 | `stackTrace` の先頭フレーム（`main`、20 行、ソースのフルパス） | 成立 | 成立（パスは小文字のドライブ文字 `c:\…`） |
| 7 | ローカル変数 | Locals 全体の要求は `Invalid length.` で失敗（未構築の `std::string`。W2 で、GCC 16.1 の libstdc++ の map・set のプリンタの不具合でも失敗することと、保護スクリプトで回避できることを確認。[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 2 章）。1 件ずつ（`start`・`count`）なら `rest` 以外を取得 | 成立（`rest` は `""`） | 同じ失敗を `customRequest` で確認 |
| 8 | vector の要素 | `indexedVariables: 5`、`start: 1, count: 2` で `[1]=1, [2]=4` | 成立 | 成立 |
| 9 | 二次元 vector | 6 行、各行 3 要素を取得 | 未実施 | 成立 |
| 10 | Watch 式 | `sum`・`i`・`n * 2`・`a.size()` は値。`a[2]` は `@0x70efc0`（型は参照、展開すると値）。関数呼び出しで `continued`・`stopped(function call)` が出る | `a[2]` は `4` | `sum + n` は `5` |
| 11 | stdout・stderr | リダイレクトで別ファイル。名前付きパイプでも別々に取得 | リダイレクトで別ファイル | リダイレクトで別ファイル |
| 12 | Restart で入力を再供給 | 新しいセッションで `n=5`、`a[0]=3` を再確認 | 未実施 | Restart で同じ `DebugSession.id` のままアダプタを作り直し、入力を先頭から読んだ |
| 13 | 正常終了と強制停止 | `exited`（exitCode 0）→`terminated`。`terminate`、`disconnect(terminateDebuggee)` で停止 | 正常終了 | 正常終了 |
| 14 | 子プロセスの回収 | `terminate`、`disconnect`、GDB の強制終了、DAP の接続切断のいずれでも、停止中の被デバッグプロセスが消えた | GDB・`WindowsDebugLauncher.exe`・OpenDebugAD7 の残存なし | GDB の残存なし。VS Code のインスタンスも終了 |

注 1: 最初の VS Code の試行では、別のディレクトリでコンパイルした実行ファイルを複製したため、デバッグ情報のソースパスと VS Code のブレークポイントのパスが一致せず、停止しませんでした。PoC の誤りで、Workspace 内でコンパイルし直すと停止しました。ドライブ文字の大小（`C:`・`c:`）と区切り文字（`\`・`/`）は、どの組み合わせでも解決しました。デバッグ用ビルドでは、ソースのパスとデバッグ情報のパスを一致させる必要があります。

### 4.1 そのほかの検証

| 検証 | 結果 |
| --- | --- |
| pause | 無限ループに `pause` を送ると、新しいスレッド（`ntdll!DbgBreakPoint` ← `DbgUiRemoteBreakin`）で停止した。`main` のスレッドを見るには切り替えが必要 |
| 古い `variablesReference` | Continue 後に前回の参照で `variables` を送ると `invalid variablesReference` で失敗した |
| VS Code の `DebugAdapterTracker` | `initialize`・`launch`・`setBreakpoints`・`setFunctionBreakpoints`・`setInstructionBreakpoints`・`setExceptionBreakpoints`・`configurationDone`・`threads`・`breakpointLocations` の順の要求と、`stopped`・`output`・`exited`・`terminated` のイベントを観察できた |
| VS Code の Restart | `onDidStartDebugSession` が同じ ID で 2 回、`createDebugAdapterDescriptor` も 2 回呼ばれた。インライン設定の独自項目 `atcSessionId` は 2 回目にも残った |
| 非 ASCII のパス | [STDIO_RESEARCH.md](STDIO_RESEARCH.md) 3.2 の表のとおり |

## 5. 実際の通信例（GDB DAP、抜粋）

`launch`（文字列の `args`）と、遅延して返る応答:

```json
-> {"seq": 2, "type": "request", "command": "launch", "arguments": {"program": "C:\\…\\dbg0 poc\\poc.exe", "args": "< in.txt > out.txt 2> err.txt", "cwd": "C:\\…\\dbg0 poc", "stopAtBeginningOfMainSubprogram": false}}
<- {"type": "event", "event": "initialized", "seq": 2}
-> {"seq": 3, "type": "request", "command": "setBreakpoints", "arguments": {"source": {"path": "C:\\…\\dbg0 poc\\poc.cpp"}, "breakpoints": [{"line": 20}]}}
<- {"request_seq": 3, "type": "response", "command": "setBreakpoints", "success": true, "body": {"breakpoints": [{"id": 1, "verified": false, "reason": "pending"}]}}
-> {"seq": 4, "type": "request", "command": "configurationDone"}
<- {"request_seq": 2, "type": "response", "command": "launch", "success": true}
<- {"type": "event", "event": "process", "body": {"isLocalProcess": true, "startMethod": "process", "name": "C:\\…\\poc.exe", "systemProcessId": 25400}}
<- {"type": "event", "event": "breakpoint", "body": {"reason": "changed", "breakpoint": {"id": 1, "verified": true, "line": 20, …}}}
<- {"type": "event", "event": "stopped", "body": {"threadId": 1, "allThreadsStopped": true, "hitBreakpointIds": [1], "reason": "breakpoint"}}
```

GDB DAP は `launch` を `configurationDone` まで遅らせ、その後に応答します（`launch.py` の `_LaunchOrAttachDeferredRequest`）。`process` イベントの `systemProcessId` で被デバッグプロセスの PID を得られます。

変数の部分取得と失敗:

```json
-> {"command": "variables", "arguments": {"variablesReference": 5, "start": 1, "count": 2}}
<- {"command": "variables", "success": true, "body": {"variables": [{"variablesReference": 0, "name": "[1]", "value": "1", "type": "long long"}, {"variablesReference": 0, "name": "[2]", "value": "4", "type": "long long"}]}}
-> {"command": "variables", "arguments": {"variablesReference": 1}}
<- {"command": "variables", "success": false, "message": "Invalid length."}
```

関数呼び出しを伴う Watch 式:

```json
-> {"command": "evaluate", "arguments": {"expression": "a[2]", "frameId": 0, "context": "watch"}}
<- {"type": "event", "event": "continued", "body": {"threadId": 1, "allThreadsContinued": true}}
<- {"type": "event", "event": "stopped", "body": {"threadId": 1, "allThreadsStopped": true, "reason": "function call"}}
<- {"command": "evaluate", "success": true, "body": {"variablesReference": 25, "result": "@0x70efc0", "namedVariables": 1, "type": "__gnu_cxx::__alloc_traits<std::allocator<long long>, long long>::value_type &"}}
```

Continue 後の古い参照:

```json
<- {"command": "variables", "success": false, "message": "invalid variablesReference"}
```

GDB 自身のメッセージも `output`（category `stdout`）で届きます（`No source file named …`、`Breakpoint 1 (…) pending.`、`[Thread 24432.0x4b74 exited with code 0]`）。

## 6. 実際の通信例（cppdbg、`runInTerminal`）

```json
<- {"type": "request", "command": "runInTerminal", "arguments": {"kind": "integrated", "title": "cppdbg: poc.exe", "cwd": "", "args": ["…\\debugAdapters\\bin\\WindowsDebugLauncher.exe", "--stdin=Microsoft-MIEngine-In-…", "--stdout=Microsoft-MIEngine-Out-…", "--stderr=Microsoft-MIEngine-Error-…", "--pid=Microsoft-MIEngine-Pid-…", "--dbgExe=C:\\msys64\\ucrt64\\bin\\gdb.exe", "--interpreter=mi"], "env": {"DEBUGINFOD_URLS": ""}}}
```

PoC のクライアントはこのコマンドをウィンドウなし（`CREATE_NO_WINDOW`）で起動し、`processId` を返しました。`avoidWindowsConsoleRedirection: true` でも同じ要求が来ました。

## 7. VS Code の拡張機能（抜粋）

```js
vscode.debug.registerDebugAdapterDescriptorFactory("atc-gdb", {
  createDebugAdapterDescriptor(session) {
    return new vscode.DebugAdapterExecutable(GDB, ["-q", "-i=dap"], { cwd: session.configuration.cwd });
  },
});
// 要求ファイルを検出したら:
vscode.debug.addBreakpoints([new vscode.SourceBreakpoint(new vscode.Location(uri, new vscode.Position(line - 1, 0)))]);
await vscode.debug.startDebugging(folder, {
  type: "atc-gdb", request: "launch", name: "atc debug " + id,
  program, args: "< in.txt > out-s-0001.txt 2> err-s-0001.txt", cwd, atcSessionId: id,
});
// 停止時（Tracker の onDidSendMessage で stopped を受けたあと）:
const st = await session.customRequest("stackTrace", { threadId, startFrame: 0, levels: 5 });
```

`package.json` は `contributes.debuggers` に `atc-gdb` を宣言し、`activationEvents` は `onStartupFinished` です。

## 8. 制限事項

- 画面の目視確認（現在行の矢印、Variables・Watch・Call Stack の表示）は行っていません。VS Code の検証は、拡張機能の API と DAP の送受信による確認です。（W2 で、現在行の矢印・Call Stack・Variables ビューの Locals を画面で確認した）
- Locals 全体の失敗の表示は、W2 で確認した（Locals の下に赤字のエラー行が 1 行だけ表示され、ほかの変数は表示されない）。
- `cppdbg` の VS Code 上での起動（統合ターミナルのタブの表示）は、隔離したプロファイルに cpptools を入れていないため未実施です。
- 1 回ずつの実施で、反復による安定性の評価はしていません。

## 9. 未確認事項

| 事項 | 確認方法の案 |
| --- | --- |
| macOS の lldb-dap の版、`stdio`、FIFO、Restart、変数の部分取得、Xcode の有無 | DBG0-M で確認済み（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md)。DAP クライアントは共通） |
| Linux の GDB DAP の文字列の `args` | Linux の実機または CI で実施 |
| GDB DAP の Locals の失敗を、プリティプリンタの例外の包み込み（GDB の Python API）で避けられるか | W2 で確認済み（保護スクリプトで回避） |
| 非 ASCII のパスの回避策（ASCII の作業場所、`-fdebug-prefix-map`、パスの写像） | W2 で方針を比較（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 8 章）。写像は未検証 |
| cppdbg での非 ASCII のパス | DBG1 |
| 名前付きパイプの既定のセキュリティ、パイプが開けないときの GDB の挙動、Restart での再接続 | W2 で確認済み（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 6 章） |
| 拡張機能の活性化前に置かれた要求の処理、複数ウィンドウでの要求の取り合い | W2 で確認済み（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 11 章） |
| VS Code の Variables ビューの表示、ブレークポイントの UI 操作 | Variables ビューは W2 で確認。ブレークポイントの UI 操作は未確認 |
| CodeLLDB の Windows（MinGW のバイナリ）対応 | 導入して確認（無断では導入しない） |
| nvim-dap・Vimspector からの起動 | MVP 後 |
