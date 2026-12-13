# DBG0 PoC の再現資料

開発者向け。[POC_RESULTS.md](../POC_RESULTS.md) の検証（Windows）と、[MACOS_POC_RESULTS.md](../MACOS_POC_RESULTS.md) の検証（macOS、下の「DBG0-M（macOS）」）、[WINDOWS_LLDB_COMPARISON.md](../WINDOWS_LLDB_COMPARISON.md) の検証（Windows の lldb-dap、下の「DBG0-W3（Windows の lldb-dap）」）を再現するための調査用の資料です。製品コード・テスト基盤ではありません。`cargo` のビルドやテスト、CI からは使いません。実行ログ・バイナリ・VS Code の一時プロファイルは、リポジトリの外の作業ディレクトリにだけ書きます（`prepare.py` と `vscode_driver.py` はリポジトリの中を作業ディレクトリにすると停止します）。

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

## DBG0-W2 の追加資料

結果は [WINDOWS_FOLLOWUP.md](../WINDOWS_FOLLOWUP.md) にあります。Python は `-I -B` で実行してください（`-B` は `__pycache__` を作らない）。

| 場所 | 内容 |
| --- | --- |
| `cpp/w2_locals.cpp` | 未構築・構築中・構築済みの locals（string、pair、map、set、vector<string>、構築中の struct）。引数の 16 進数でスタックを埋めてから関数に入る。`prepare.py` がビルドする |
| `cpp/w2_bigout.cpp` | stdout と stderr に 2 スレッドで同時に大量出力（既定は各 20 MiB） |
| `cpp/w2_spawnchild.cpp` | 子プロセス（孫）を起動して待つデバッグ対象 |
| `scripts/w2_safe_printers.py` | GDB の公開 Python API でプリティプリンタの例外を値に変える保護スクリプト（`gdb -x … -i=dap`） |
| `scripts/w2_locals.py` | Locals の取得を、回避策なし・保護スクリプト・string だけ無効化・libstdc++ 無効化で比較 |
| `scripts/w2_pipe_server.py` | 読み続けて上限で捨てる名前付きパイプの読み手（明示的な DACL、最初のインスタンスだけ、リモート拒否、重なり I/O と取消） |
| `scripts/w2_pipes.py` | 権限、有限・無限の大量出力、接続前の取消、片方だけ開けない、入力がない、読み取り待ちの解除、Restart の再接続 |
| `scripts/w2_args.py` | 文字列の `args` で、特殊文字・日本語を含むリダイレクト先 |
| `scripts/w2_nonascii.py`、`rust/w2_spawn.rs` | 非 ASCII のソース・cwd・出力でのコンパイル（Python、Rust の `std::process::Command`、Git Bash） |
| `scripts/w2_runner_check.py` | 既存の `atc test` を、日本語の Contest・`TEMP` で実行（ビルド済みの `atc.exe` が必要） |
| `scripts/w2_adapter_host.py` | 自分を Job Object に入れてからアダプタを起動する薄いホスト（DAP は読まない） |
| `scripts/w2_owner.py`、`scripts/w2_termination.py` | 終了・回収（直接起動とホスト経由、孫プロセス、起動途中の取消、所有者の強制終了） |
| `vscode-ext-w2/`、`scripts/w2_vscode.py` | ファイルプロトコル（atomic publish、排他 claim、起動前の要求、拒否条件）、世代のハンドシェイクと Restart、取消、Extension Host・本体の強制終了、Variables ビューの表示 |

```powershell
python -I -B scripts\prepare.py <work>
```

```powershell
python -I -B scripts\w2_locals.py "<poc>" baseline safe nostring nolibstdcxx
```

```powershell
python -I -B scripts\w2_pipes.py "<poc>"
```

```powershell
python -I -B scripts\w2_vscode.py <work> claim restart cancel kill_exthost_host kill_exthost_direct kill_main
```

- `w2_pipes.py` の `finite` は `w2_bigout.exe`、`w2_termination.py` は `w2_spawnchild.exe` と `w2_grandchild.exe`（`spin.cpp` のビルドを別名にしたもの）を `<poc>` に必要とします。`g++ -std=c++23 -g -O0 w2_bigout.cpp -o w2_bigout.exe` などでビルドしてください。
- `rust/w2_spawn.rs` は `rustc --edition 2021 -O w2_spawn.rs -o <work>\w2_spawn.exe` でリポジトリの外にビルドし、`python -I -B scripts\w2_nonascii.py <work> <work>\w2_spawn.exe` に渡します。
- `w2_runner_check.py` は `cargo build --locked` でできた `target\debug\atc.exe` を使います。設定とキャッシュは作業ディレクトリに隔離します。
- `w2_vscode.py` の `hold_locals_baseline`・`hold_locals_safe` は、隔離した VS Code を `ATC_W2_HOLD` 秒（既定 45）停止させたままにし、拡張機能が VS Code 自身のコマンドで Locals を展開します。画面の確認は手動です（W2 では画面のキャプチャで確認し、画像は保存していません）。
- `w2_vscode.py` は、自分のプロファイルのディレクトリをコマンドラインに含む Code.exe と、作業ディレクトリにコピーした実行ファイルだけを終了させます。`ATC_DBG0_BASH` で Git Bash の場所を変更できます。

## DBG0-M（macOS）

結果は [MACOS_POC_RESULTS.md](../MACOS_POC_RESULTS.md) にあります。Windows の資料（上の各章）とは別のファイルで、Windows の PoC の意味は変えていません。共通に使うのは `scripts/dap_client.py` だけです。C++ は `bits/stdc++.h` を使わず、標準のヘッダーだけで書いています。

| 場所 | 内容 |
| --- | --- |
| `cpp/m_poc.cpp` | `poc.cpp` の macOS 版。24 行目（`sum = add(sum, a[i]);`）にブレークポイントを置く。`add` でステップインを確かめる |
| `cpp/m_io.cpp` | `cout`・`endl`・`cerr`・`printf`・`fprintf(stderr)` の混在。引数 `sync`・`fast`（`sync_with_stdio(false)` と `cin.tie(nullptr)`） |
| `cpp/m_bigout.cpp` | stdout と stderr に 2 スレッドで各 N MiB（既定 20）、`inf` で無限 |
| `cpp/m_spawn.cpp` | 子と孫を `posix_spawn` で起動する。`setsid` で子がグループを離れる。引数のタグでプロセスを特定する |
| `cpp/m_locals.cpp` | 宣言前・一部構築・構築途中・構築済みの locals（libc++ の各コンテナ、利用者の struct・class、2×10^5 要素の vector）。`// BP:<名前>` の印でブレークポイントを置く |
| `cpp/m_misc.cpp` | `spin`・`flood`・`abort`・`segv`・`exit7`・`sleep`・`bytes`・`cwd` |
| `scripts/m_env.py` | lldb-dap・lldb（`xcrun -f`）、clang++、VS Code の場所。`ATC_DBGM_LLDB_DAP`・`ATC_DBGM_LLDB`・`ATC_DBGM_CXX`・`ATC_DBGM_GXX`（libstdc++ の比較用。空なら省略）・`ATC_DBGM_CODE` で変更できる |
| `scripts/m_prepare.py` | 作業ディレクトリ（空白入りの `dbgm poc`、日本語と空白を含む `入力 テスト`）、入力、`-std=c++23 -g -O0` のビルド |
| `scripts/m_fifo.py` | セッションのディレクトリ（0700）、FIFO（0600）、読み続けて 8 MiB で捨てる読み手（`select` と取消用パイプ）。`selftest` は FIFO の性質をデバッガなしで確かめる |
| `scripts/m_owner.py` | 所有者（atc-rs の代わり）。`owner.lock`（`flock`）、入力スナップショット、世代の要求に応じた FIFO の用意と `gen/<n>.ready` |
| `scripts/m_lldb_gen.py` | lldb-dap の `launchCommands` で読み込む起動フック（`atc-gen-launch <session>`）。世代の要求、`SBLaunchInfo` による起動、グループガードの起動 |
| `scripts/m_group_guard.py` | 被デバッグプロセスのグループに入り、被デバッグプロセス・lldb-dap・debugserver の終了または所有者の消失で `killpg` する |
| `scripts/m_adapter_host.py` | lldb-dap を新しいグループで起動し、所有者のロックの解放でそのグループを終了する薄いホスト（DAP は読まない） |
| `scripts/m_dap.py` | 能力、リダイレクトの方式、基本操作、Restart（設定・`launchCommands`・起動フック・拒否） |
| `scripts/m_stdio.py` | バイト列、バッファリング、cwd、シグナル・終了コード、大量出力、無限出力、受け口がない、読み手の終了 |
| `scripts/m_locals.py`、`scripts/m_garbage.py` | 状態別の Locals（`states`、引数 `m_locals_gcc` で libstdc++）、Watch 式（`watch`）、部分取得（`partial`）。未構築のコンテナの展開での応答停止 |
| `scripts/m_reap.py` | プロセス木（PID・PPID・PGID・SID）と回収（ガードなし、起動フック＋ガード、アダプタホスト） |
| `scripts/m_paths.py`、`scripts/m_flags.py` | パスの条件（NFC・NFD・大文字小文字・シンボリックリンク、日本語のセッション・FIFO）、ビルドのフラグと dSYM |
| `vscode-ext-m/`、`scripts/m_vscode.py` | 隔離した VS Code（一時の `--user-data-dir`・`--extensions-dir`）での、ファイルプロトコル、ステップ実行、Restart の 3 案、取消、Stop、Extension Host・本体の強制終了、所有者の消失、画面確認 |
| `scripts/m_cdp.js` | `m_vscode.py screen` が使う。隔離したインスタンスの CDP（127.0.0.1）で、そのウィンドウの画面と DOM だけを取得する |

### 前提

- Apple Silicon の macOS、Command Line Tools（`xcrun -f lldb-dap` が成功すること）。Xcode.app と Homebrew LLVM は不要。
- デバッグの権限: Developer mode（`DevToolsSecurity -status` が enabled）か、初回の認証。無効のままだと起動が認証ダイアログで止まる。
- Python 3（標準ライブラリだけ）。起動フックは LLDB の埋め込み Python（3.9）、グループガードは `/usr/bin/python3` で動く（`ATC_DBGM_GUARD_PYTHON` で変更）。
- `m_vscode.py` は VS Code（`/Applications/Visual Studio Code.app`）と Node.js（`screen` だけ）を使う。

### 手順

`<work>` はリポジトリの外のディレクトリ、`<poc>` は `<work>/dbgm poc` です。Python は `-I -B` で実行してください。スクリプトはリポジトリの中を作業ディレクトリにすると停止します。

```sh
python3 -I -B scripts/m_prepare.py <work>
```

```sh
python3 -I -B scripts/m_fifo.py <work> selftest
```

| 検証 | コマンドの引数 |
| --- | --- |
| 能力・リダイレクト・基本操作・Restart | `m_dap.py "<poc>" caps variants basic restart restart_lc restart_gen restart_refuse` |
| 入出力 | `m_stdio.py "<poc>" bytes buffering cwd signals bigout flood missing reader_gone` |
| 変数表示 | `m_locals.py "<poc>" states`、`m_locals.py "<poc>" watch`、`m_locals.py "<poc>" partial`（1 回に 1 つ）。libstdc++ は `ATC_DBGM_GXX=g++-16` で `m_prepare.py` を実行した後に `m_locals.py "<poc>" states m_locals_gcc` |
| 応答停止 | `m_garbage.py "<poc>" um 60` |
| 回収 | `m_reap.py "<poc>" disconnect kill_adapter kill_debugserver close_stdin exit_parent guard_disconnect guard_kill_adapter guard_owner_gone guard_host_owner_gone guard_host_kill_host` |
| パス・ビルド | `m_paths.py "<poc>"`、`m_flags.py "<poc>"` |
| VS Code | `m_vscode.py <work> claim steps restart restart_refuse restart_stop restart_recreate cancel stop kill_exthost_direct kill_exthost_host kill_main owner_gone owner_gone_host screen` |

- 各スクリプトは結果を JSON で標準出力に書き、DAP の送受信を `<poc>/dap-m-*.log` に残します。
- `m_vscode.py` は、シナリオごとに隔離した VS Code のウィンドウを一時的に開き、結果を書いた後にそのインスタンスだけ終了します。利用者の VS Code の設定・拡張機能・ウィンドウは使いません。プロセスを終了させるのは、自分が起動した VS Code の子孫か、実行ごとのタグ・状態ディレクトリをコマンドラインに含むプロセスで、開始時刻が記録と一致するものだけです。
- `m_vscode.py screen` は、隔離したインスタンスを `--remote-debugging-port`（既定 9339、`ATC_DBGM_CDP_PORT`）付きで起動し、`<work>/vsc/` に画面を保存します。実行中は 127.0.0.1 でそのポートが開くので、共有の環境では使わないでください。画像はリポジトリに入れないでください。`ATC_DBGM_HOLD` 秒だけ止めたままにできます。
- `m_reap.py` の `*_setsid` は、グループを離れた子孫が残ることを確かめるシナリオです。残ったプロセスは実行ごとのタグで特定して終了します。

## DBG0-W3（Windows の lldb-dap）

結果は [WINDOWS_LLDB_COMPARISON.md](../WINDOWS_LLDB_COMPARISON.md) にあります。`dap_client.py`、`w2_pipe_server.py`、`w2_adapter_host.py` の定義、`w2_safe_printers.py`、`m_lldb_gen.py`、`m_cdp.js`、`cpp/m_*.cpp` は変更せずに再利用します。

| 場所 | 内容 |
| --- | --- |
| `cpp/w3_acl.cpp` | `bits/stdc++.h`・C++23・ACL を使う、提出コードに近いプログラム。ACL がなければその部分を省く |
| `cpp/w3_spawn.cpp` | 子と孫を起動する。`breakaway` で Job からの離脱を試みる |
| `scripts/w3_env.py` | 2 つの LLDB とツールチェーンの場所、ビルド、プロセス木の列挙（親子の生成時刻を照合）。各スクリプトは最初に自分を Job に入れるので、途中で止まっても何も残らない |
| `scripts/w3_prepare.py` | 作業ディレクトリ（空白入りの `dbgw3 poc`）、入力、ビルド |
| `scripts/w3_dap.py` | lldb-dap のセッション。能力（`caps`）、起動方法（`variants`）、基本操作と Pause（`basic`） |
| `scripts/w3_locals.py` | 変数表示（`states`）、未構築のコンテナの展開と応答停止（`garbage=<変数>[,秒[,raw またはインデックス[,停止位置]]]`）、登録された表示処理（`formatters`）、Watch 式（`watch`）、ビルドのフラグ（`flags`）、要約の設定（`summaries`）、部分取得（`partial`）、GDB での同じ測定（`gdb`） |
| `scripts/w3_owner.py` | 所有者（atc-rs の代わり）。ロック、入力スナップショット、世代ごとの名前付きパイプ。`arm`・`check` は LLDB の `platform shell` から呼ぶ要求側、`serve` は強制終了の試験用 |
| `scripts/w3_lldb_gen.py` | `m_lldb_gen.py` に Windows で必要な環境変数を加えた起動フック。Python ありの LLDB 専用 |
| `scripts/w3_restart.py` | 再実行されるコマンド（`hooks`）、Restart・拒否・無応答・開けない受け口（`restart`・`refuse`・`silent`・`fault`）、`stdio` だけの場合、GDB の `main` の先頭での確認（`gdb_entry`。グローバル変数の初期化やコンストラクタより後） |
| `scripts/w3_stdio.py` | バイト列、cwd、バッファリング、大量・無限の出力、異常終了、取消 |
| `scripts/w3_adapter_host.py` | 所有者のロックの解放を待ち、Job が空になってからロックを放すアダプタホスト。LLDB と GDB で共通。正常回収の記録は残さないので、ロックだけではホストの異常終了と区別できない |
| `scripts/w3_reap.py` | 終わり方ごとの残存プロセス。`=gdb` を付けると GDB で実行する |
| `scripts/w3_paths.py` | 非 ASCII のパス、表記の違い、ジャンクション、DLL、環境変数 |
| `scripts/w3_safe_printers.py` | `w2_safe_printers.py` に、GCC 16.1 の `unordered_map` の欠落の補正を加えたもの（GDB 用） |
| `vscode-ext-w3/`、`scripts/w3_vscode.py` | 隔離した VS Code での確認。日本語と空白を含む Workspace を使う |

### 前提

- DBG0 と同じ MSYS2 UCRT64 の g++・GDB、VS Code、Python 3。画面の確認（`screen*`）には Node.js。
- LLDB の場所は環境変数で指定します。版の違う DLL が混ざらないように、23.1.7-1 は MSYS2 に入れず、別のディレクトリに展開してください。

| 環境変数 | 既定値 |
| --- | --- |
| `ATC_W3_UCRT` | `C:\msys64\ucrt64\bin` |
| `ATC_W3_LLDB22`（Python ありの LLDB） | `ATC_W3_UCRT` と同じ |
| `ATC_W3_LLDB23`（Python なしの LLDB） | なし（`23` を指定する場合は必須） |
| `ATC_W3_NODE`・`ATC_W3_CDP_PORT` | `PATH` の `node`・9341 |

引数の `22`・`23` は、それぞれ `ATC_W3_LLDB22`・`ATC_W3_LLDB23` を選ぶ名前です。新しい版を試す場合は、`ATC_W3_LLDB22` にその `bin` を指定して `22` で実行し、結果を 22.1.8 の記録と比べます。

### 手順

`<work>` はリポジトリの外のディレクトリ、`<poc>` は `<work>\dbgw3 poc` です。Python は `-I -B` で実行してください。

```powershell
python -I -B scripts\w3_prepare.py <work>
```

| 検証 | コマンドの引数 |
| --- | --- |
| 能力・起動方法・基本操作 | `w3_dap.py "<poc>" 22 caps variants basic` |
| 変数表示 | `w3_locals.py "<poc>" 22 states formatters watch flags summaries partial` |
| 応答停止 | `w3_locals.py "<poc>" 22 garbage=um,20 garbage=um,20,raw garbage=m,20,1900000000` |
| GDB との比較 | `w3_locals.py "<poc>" 22 gdb gdb=w2_safe_printers.py` |
| 起動・Restart・世代 | `w3_restart.py "<poc>" 22 hooks once=script restart=script refuse=script silent=script fault=script:no-stdin fault=script:no-stderr fault=script:no-stderr-2 stdio_fault stdio_restart gdb_entry` |
| 入出力 | `w3_stdio.py "<poc>" 22 bytes cwd buffering bigout flood reader_gone crash not_started` |
| 回収 | `w3_reap.py "<poc>" 22 direct_disconnect host_disconnect host_kill_host host_owner_killed host_hang host_cancel owner_stalled host_owner_killed=gdb` |
| パス・DLL | `w3_paths.py "<poc>" 22 compiler nonascii source_map spelling dll environment` |
| VS Code | `w3_vscode.py <work> 22 claim steps restart restart_refuse restart_silent cancel stop kill_adapter kill_host kill_exthost kill_main owner_killed` |
| VS Code の画面 | `w3_vscode.py <work> 22 screen screen_summaries screen_garbage screen_pause` |

- 各スクリプトは結果を JSON で標準出力に書き、DAP の送受信を `<poc>\dap-w3-*.log` に残します。
- `garbage` の `raw`・大きいインデックスと `partial` は、CPU とメモリを使い続ける要求を出します。時間（既定 60 s）とメモリ（2 GiB）の上限で、アダプタを強制終了します。
- `w3_vscode.py` は隔離した VS Code のウィンドウを一時的に開き、そのインスタンスだけを終了します。`screen*` の実行中は 127.0.0.1 でデバッグ用のポートが開きます。画像は `<work>\vscw3` に保存されるので、リポジトリに入れないでください。

## DBG1-WC-3A（Windows の回収の契約とホストの設計）

結果は [DBG1_WC3_MEASUREMENTS.md](../DBG1_WC3_MEASUREMENTS.md)、設計案は [DBG1_WC3_DESIGN.md](../DBG1_WC3_DESIGN.md) にあります。

| 場所 | 内容 |
| --- | --- |
| `rust/wc3_win.rs` | 1 ファイルの調査用プログラム。Job の完了ポートの通知と `TotalProcesses`（負荷と読み手の優先度を変えた場合を含む。WC-3B-1 で追加）、封鎖で拒否された作成、通知と物理的な終了の順番、自分の権利を外す子、入れ子の Job、終わったプロセスを持ち続ける資源（WC-3B-1 で追加）、トークンと整合性レベルの違い（同じトークンの Low の写し）、`NtQuerySystemInformation`。場面の一覧、必要な `Cargo.toml`、実行方法は先頭にある。リポジトリの外の空のパッケージに写して実行する。管理者の権限は使わない |
| `rust/wc3_owner_rights_probe.rs` | `dad5e77` の写しの `job/tests.rs` に加えるテスト。`OWNER RIGHTS` で所有者の権利を外し、終了を命じられて止められた一員について、`Job::end` が `Confirmed` を返すかを確かめる。手順は先頭にある |

どちらも、自分を kill-on-close の Job に先に入れたスクリプトから、出力をファイルに書き、期限を付けて実行しました。`wc3_win.rs` は自分でも最初に Job に入ります。

## DBG1-WC-2（Windows の Job Object・プロセスの作成・名前付きパイプ）

結果は [DBG1_WC2_MEASUREMENTS.md](../DBG1_WC2_MEASUREMENTS.md)、契約は [DBG1_WINDOWS_SPEC.md](../DBG1_WINDOWS_SPEC.md) 3.2・15.8 にあります。

| 場所 | 内容 |
| --- | --- |
| `rust/wc2_win.rs` | 1 ファイルの調査用プログラム。作成と同時の Job への割り当て、終了の確認の競合、封鎖、所有者とホストの同時消失、名前付きパイプの挙動。場面の一覧、必要な `Cargo.toml`、実行方法は先頭にある。リポジトリの外の空のパッケージに写して実行する。GDB・VS Code は使わない |

最初に自分を Job に入れるので、途中で止めても何も残りません。`hunt`・`escape`・`last load` は CPU を使い切る負荷をかけ、数分かかります。

## DBG1-WA（Windows の実装契約）

結果と契約は [DBG1_WINDOWS_SPEC.md](../DBG1_WINDOWS_SPEC.md) にあります。LLDB は使いません。`dap_client.py`、`w2_pipe_server.py`、`w2_adapter_host.py` の定義、`w2_safe_printers.py`・`w3_safe_printers.py`、`w3_env.py` は変更せずに再利用します。

W3 の PoC との主な違いは、Job を所有者がアダプタごとに作ること、ホストが世代を要求すること、`main` の先頭の確認を GDB の内部ブレークポイントで行うことです。W3 のホストは Job の稼働数が 0 になったことを回収の確認にしていましたが、`wa_job.py terminate` のとおり正しくないので、`wa_win.py` の `Job.wait_gone` に替えました。

| 場所 | 内容 |
| --- | --- |
| `cpp/wa_main.cpp` | 終わり方（`exit <n>`・`abort`・`segv`・`loop`・`spawn`）と、コンストラクタ・`main` の最初の文などの印 |
| `scripts/wa_win.py` | Job、ロック、プロセスの同定、no-clobber の公開。`Job.wait_gone` が回収の確認 |
| `scripts/wa_owner.py` | 所有者（atc-rs の代わり）。世代の要求に応じて、古い Job の終了の確認、パイプと Job の用意、接続の確認、許可を行う。`serve` は強制終了の試験用 |
| `scripts/wa_host.py` | アダプタホスト。`started`・`process`・`end`・`result` を、分かった時点で別々に記録する |
| `scripts/wa_hook.py` | GDB の起動フック（保護スクリプトと `main` の確認） |
| `scripts/wa_end.py` | エディタなしの GDB DAP で、終わり方ごとの終了コードと記録、`main` の確認 |
| `scripts/wa_job.py` | Job とプロセスの寿命、所有者とホストの同時の強制終了、コンパイル中の atc の強制終了 |
| `scripts/wa_store.py` | セッションの公開の順番、ロック、開いたハンドルと rename・削除、通知を書き続ける相手、アクセス制御 |
| `rust/wa_pubread.rs` | 公開中のファイルを Rust の `std::fs` で読んだときの失敗の有無 |
| `vscode-ext-wa/`、`scripts/wa_vscode.py` | 隔離した VS Code での終了・Restart・`main` の確認。VS Code の要求、DAP、ホストの記録、所有者の動作を 1 つの時計で並べて表示する |

### 手順

PowerShell から実行してください。`<work>` はリポジトリの外のディレクトリです。`prepare` は各スクリプトが自分で行います。シナリオの一覧は各スクリプトの先頭にあり、`wa_end.py`・`wa_job.py`・`wa_store.py` は省略すると全部を実行します。

```powershell
python -I -B scripts\wa_end.py <work>
```

```powershell
python -I -B scripts\wa_job.py <work>
```

```powershell
python -I -B scripts\wa_store.py <work>
```

```powershell
python -I -B scripts\wa_vscode.py <work> exit7 stop api_stop stop_running exit0_slow stop_slow restart restart_running restart_slow restart_then_stop restart_unanswered
```

```powershell
python -I -B scripts\wa_vscode.py <work> kill_host kill_gdb kill_exthost kill_main owner_killed hang_stop hang_owner gate gate_first gate_ctor gate_no_stderr
```

- 同じウィンドウで繰り返すには `exit0=80`・`stop=40` のように回数を付けます。ホストの記録がそろった回数を数えます。
- `wa_job.py kill_build` は `target\debug\atc.exe` を使います。なければ NOT RUN と表示します。設定・キャッシュ・`TEMP` は作業ディレクトリに隔離します。
- 各スクリプトは最初に自分を Job に入れるので、途中で止めても何も残りません。終了させるのは、自分が起動したプロセスだけです。
- venv の `python.exe` は別のプロセスを起動するので、内部では元の Python（`sys._base_executable`）を使います。
