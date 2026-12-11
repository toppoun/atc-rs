# DBG0 PoC の再現資料

開発者向け。[POC_RESULTS.md](../POC_RESULTS.md) の検証を再現するための調査用の資料です。製品コード・テスト基盤ではありません。`cargo` のビルドやテスト、CI からは使いません。実行ログ・バイナリ・VS Code の一時プロファイルは、リポジトリの外の作業ディレクトリにだけ書きます（`prepare.py` と `vscode_driver.py` はリポジトリの中を作業ディレクトリにすると停止します）。

## 内容

| 場所 | 内容 |
| --- | --- |
| `cpp/poc.cpp` | 整数と配列を読み、vector と二次元 vector を更新し、stdout と stderr に出力する。20 行目にブレークポイントを置く |
| `cpp/bytes.cpp` | stdin のバイト数と FNV-1a ハッシュ、EOF を出力する |
| `cpp/fastio.cpp` | `sync_with_stdio(false)` の `cout`、`cerr`、`printf` を混ぜる（12 行目にブレークポイント） |
| `cpp/spin.cpp`、`cpp/flood.cpp` | pause 用の無限ループ、上限の確認用の無限出力 |
| `scripts/poc_env.py` | GDB・g++・VS Code の場所。環境変数で変更できる |
| `scripts/prepare.py` | 作業ディレクトリ（空白入りの `dbg0 poc`、日本語と空白を含む `入力 テスト`）、入力、`-g -O0` のビルドを作る |
| `scripts/dap_client.py` | 最小の DAP クライアント（`Content-Length` のフレーミング、要求・応答・イベント・逆方向の要求） |
| `scripts/gdb_poc.py` | GDB DAP の一連の検証（停止、変数、ステップ、Watch 式、出力、終了、回収） |
| `scripts/gdb_variants.py` | リダイレクトの渡し方（文字列、配列、`startup-with-shell off`） |
| `scripts/gdb_unicode.py`、`gdb_basename.py`、`gdb_utf8.py`、`gdb_drive_case.py` | パスの条件（非 ASCII、空白、ファイル名だけの指定、host-charset、ドライブ文字） |
| `scripts/gdb_misc.py` | バッファリング、pause、Restart（新しいセッション）、入力のバイト列、日本語のパス |
| `scripts/gdb_locals_probe.py` | Locals の失敗の切り分け |
| `scripts/gdb_named_pipe.py` | 名前付きパイプへのリダイレクトと背圧 |
| `scripts/cppdbg_poc.py` | VS Code C/C++ 拡張のアダプタ（OpenDebugAD7）を DAP で直接操作 |
| `vscode-ext/` | 一時的な VS Code 拡張機能（`atc-gdb` 型、`gdb -i=dap` の起動、Tracker、ファイルによる開始要求） |
| `scripts/vscode_driver.py` | 隔離した VS Code（一時の `--user-data-dir`・`--extensions-dir`、`--extensionDevelopmentPath`）で拡張機能を動かす |

## 前提

- Windows、MSYS2 UCRT64 の g++ と GDB（Python 付き）。既定の場所は `C:\msys64\ucrt64\bin`。
- Python 3（標準ライブラリだけ。Windows の `_winapi` を使う）。
- cppdbg の検証には VS Code C/C++ 拡張、VS Code の検証には VS Code。

| 環境変数 | 既定値 |
| --- | --- |
| `ATC_DBG0_GDB` | `C:\msys64\ucrt64\bin\gdb.exe` |
| `ATC_DBG0_GXX` | `C:\msys64\ucrt64\bin\g++.exe` |
| `ATC_DBG0_CODE` | `%LOCALAPPDATA%\Programs\Microsoft VS Code\Code.exe` |
| `ATC_DBG0_CPPDBG_ADAPTER` | `~\.vscode\extensions\ms-vscode.cpptools-*\debugAdapters\bin\OpenDebugAD7.exe` の最新 |
| `ATC_DBG0_MODE` | `basic`（`vscode_driver.py` で `restart` を指定すると Restart を検証） |

MSYS2 UCRT64 の `bin` を `PATH` の先頭に置いた PowerShell で実行してください。Git Bash などで別の `libstdc++-6.dll` が先に見つかると、被デバッグプロセスがその DLL を読みます（[STDIO_RESEARCH.md](../STDIO_RESEARCH.md) 3.6）。

## 手順

`<work>` はリポジトリの外のディレクトリ、`<poc>` は `<work>\dbg0 poc` です。

```powershell
python -I scripts\prepare.py <work>
```

```powershell
python -I scripts\gdb_poc.py "<poc>" redirect
```

| 検証 | コマンドの引数 |
| --- | --- |
| GDB DAP の一連の検証 | `gdb_poc.py "<poc>" redirect`（ほかに `noredirect`・`stdin_only`・`unicode`） |
| 終了と回収 | `gdb_poc.py "<poc>" kill_terminate`（`kill_disconnect`・`kill_kill_gdb`・`kill_close_stdin`） |
| リダイレクトの渡し方 | `gdb_variants.py "<poc>"` |
| 非 ASCII・空白のパス | `gdb_unicode.py "<poc>"`、`gdb_misc.py "<poc>" usrc`、`gdb_basename.py "<poc>"`、`gdb_utf8.py "<poc>"` |
| ドライブ文字・区切り文字 | `gdb_drive_case.py "<poc>"` |
| バッファリング、pause、Restart、バイト列 | `gdb_misc.py "<poc>" buffering`（`pause`・`restart`・`bytes`） |
| Locals の切り分け | `gdb_locals_probe.py "<poc>" 20` |
| 名前付きパイプ | `gdb_named_pipe.py "<poc>"` |
| cppdbg | `cppdbg_poc.py "<poc>" rit`（`nort`・`avoid`） |
| VS Code | `vscode_driver.py <work>`。VS Code のウィンドウが一時的に開き、結果を書いた後にそのインスタンスだけ終了する |

各スクリプトは結果を JSON で標準出力に書き、DAP の送受信を `<poc>\dap-*.log` に残します。`poc_usrc.exe`（日本語のパスのソース）は、`prepare.py` から g++ を起動した場合と Git Bash から起動した場合で、デバッグ情報のパスの文字コードが異なる可能性があります。DBG0 の記録は Git Bash からのビルドです。

2026-12-11 の再確認では、Python から起動した MinGW の `ld` が日本語を含む出力パス（`入力 テスト\poc 2.exe`）を開けませんでした。`prepare.py` は ASCII の名前でビルドしてから移動します。atc-rs から g++ を起動する場合も同じ制約を受ける可能性があります（未検証）。同じ再確認で、`gdb_poc.py redirect`・`kill_kill_gdb`、`gdb_variants.py`、`gdb_unicode.py`、`gdb_misc.py`（`bytes`・`usrc`・`restart`）、`gdb_named_pipe.py`、`cppdbg_poc.py nort`、`vscode_driver.py`（`basic`）が [POC_RESULTS.md](../POC_RESULTS.md) と同じ結果になりました。
