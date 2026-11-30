# rc14 の CI 失敗の調査記録

開発者向け。2026-11-30 時点の調査結果を引き継ぐための記録です。現行の仕様ではありません。この記録の時点で、製品コードは修正していません。

- 対象: `v0.1.0-rc.14`（`d0793e12d0e5dba8c15294851cb4b931658c1498`）の [Release ワークフロー](https://github.com/toppoun/atc-rs/actions/runs/46140981159)
- CI 環境: Windows は `windows-2025-vs2026`、macOS は `macos-26-arm64`。どちらも rustc 1.100.1
- ローカル環境: Windows 11（build 26200）x86_64。再確認時は rustc 1.97.1、Python 3.14.4
- 生ログと計測スクリプトは `target/rc14-investigation/` に置いた一時ファイルです。Git では管理せず、消える可能性があります。判断に必要な値はこの文書に転記しています

根拠は次のように区別します。**実測**はログまたは実行で確認した値、**コード**はソースの記述、**推測**は未確認の解釈です。

## 要点

- Windows の 8 件は、テスト用の親ディレクトリの DACL に `SE_DACL_AUTO_INHERITED` がない状態にすると、ローカルで再現する（実測）
- この状態では、`ReplaceFileW` の後に置換先の DACL へ継承 ACE が追加される。Registry の置換後の照合が差を検出して失敗する（実測とコード）
- 調査に使った PC の通常の `%TEMP%` では再現しない。**通常環境でテストが通っても、解消の確認にならない**
- ある条件では、置換によって実効権限が広がる。読み取りと削除だけを許可したファイルが、書き込み可能になった（実測）
- macOS の 1 件は CI ログだけが根拠で、ローカルでは再現していない

## Windows

### CI の結果（実測）

単体テストは 2,219 件成功、8 件失敗、15 件除外でした。統合テストは成功しています。失敗した 8 件は次のとおりです。

| テスト | 失敗の形 |
| --- | --- |
| `commands::watch_tui::tests::launcher::displayed_recent_order_includes_unopened_entries_without_inspecting_their_folders` | 下記のエラー |
| 同 `removed_entry_is_never_recreated_by_a_stale_launcher_or_open_callback` | 下記のエラー |
| 同 `remove_from_list_confirms_only_after_success_and_never_touches_workspace_files` | 「Removed from list.」の表示有無の assert。エラー本文は出ない |
| `workspace_registry::store::tests::idempotent_register_does_not_replace_and_stale_references_do_not_revive` | 下記のエラー |
| 同 `initial_noclobber_collision_rereads_and_applies_to_winner` | 下記のエラー |
| 同 `missing_read_is_side_effect_free_and_first_save_round_trips` | 下記のエラー |
| 同 `native_workspace_paths_round_trip_without_touching_workspace_files` | 下記のエラー |
| 同 `processes_serialize_register_and_record_against_latest_snapshot` | 子プロセス `registry_child_process` が下記のエラーで失敗 |

```text
AfterPublish { step: Verify, source: "Registry metadata differs after replacement", observed: CandidatePresent }
```

（`source` の表記は省略しています。）ログには `registry_child_process ... FAILED` の行もありますが、これは子プロセスの出力で、8 件には含みません。

### 関係するコード

- [store.rs](../../src/workspace_registry/store.rs) の `apply_with`: 公開後に読み直し、置換前の `metadata` と一致しなければ上のエラーを返す。新しい内容はこの時点で公開済みで、元には戻さない
- [files.rs](../../src/workspace_registry/store/files.rs) の `FileMetadata::read` と `read_dacl`: 保護対象の属性と、DACL のセキュリティ記述子の全バイト（制御ビットを含む）を比較する
- 同 `preserve_metadata`: Windows では何もせず、`ReplaceFileW` の引き継ぎに任せる
- [safe_file.rs](../../src/safe_file.rs) の `replace_file_platform`: `ReplaceFileW` をフラグ 0、バックアップなしで呼ぶ

### 再現条件（実測）

テストプロセスの `TEMP` と `TMP` を、次のディレクトリに向けます。制御ビットの `0x0400` が `SE_DACL_AUTO_INHERITED`、`0x1000` が `SE_DACL_PROTECTED` です。

| 親ディレクトリ | 作り方 | 制御ビット | 結果 |
| --- | --- | --- | --- |
| 旧式の継承（`legacy`） | `SetFileSecurityW` で `D:(A;OICI;FA;;;<自分の SID>)(A;OICI;FA;;;SY)(A;OICI;FR;;;BU)` を設定 | `0x8004` | CI の 8 件が失敗 |
| Python の一時ディレクトリの子（スクリプト上の名前は `native-default`） | `tempfile.TemporaryDirectory` の下に `mkdir` | `0x8004` | CI の 8 件が失敗 |
| 自動継承（`auto-inherited`） | `icacls <dir> /grant *S-1-5-32-545:(OI)(CI)(R)` | `0x8404` | 8 件とも成功 |
| 通常の `%TEMP%` | 変更なし | `0x9404` | Registry ストアの 21 件が成功 |

- `native-default` は、この PC の通常の既定条件ではありません。Python 3.14.4 の `TemporaryDirectory` で作った親は `0x9004`、その子は `0x8004` でした
- `windows_replacement_preserves_hidden_and_explicit_dacl` はどの条件でも成功します。置換前に `icacls /inheritance:d` で DACL を保護するため、この問題を検出できません
- 2026-11-30 の再確認で、`windows-probe.py --tests` の 3 条件 × 9 テストの成否は保存ログと一致しました。末尾の手順でも、`legacy` で Registry ストアの 5 件が失敗しました（CI の残る 3 件は launcher のテスト）

### ローカルの全回帰（実測、保存ログ）

`cargo test --locked --all-features --no-fail-fast --offline` の単体テストの結果です。単体以外のターゲットは失敗していません。

| ログ（先頭の `windows-local-` を省略） | 親の DACL | `TEMP` の場所 | 成功 / 失敗 / 除外 | CI の 8 件以外の失敗 |
| --- | --- | --- | --- | --- |
| `full-legacy` | `legacy` | システムの一時領域（長いパス） | 2218 / 9 / 15 | A |
| `full-auto-inherited` | `auto-inherited` | 同上 | 2226 / 1 / 15 | A のみ（8 件は成功） |
| `full-short-legacy` | `legacy` | リポジトリの `target/` 下（短いパス） | 2218 / 9 / 15 | B |
| `full-short-legacy-repeat` | `legacy` | 同上 | 2218 / 9 / 15 | C |
| `full-short-auto-inherited` | `auto-inherited` | 同上 | 2227 / 0 / 15 | なし |

追加の失敗は CI の 8 件とは別に扱います。

- A: `tui::view::tests::open_source_modal_renders_fixed_languages_current_missing_destination_and_actions`。描画に `A.py` が含まれない。長いパスの 2 回だけで出たので、パス長による表示の切れと考えられる（推測）
- B: `commands::contest::tests::missing_contest_creation_uses_the_passed_config_and_live_template`
- C: `commands::tests::workspace_new_flow_creates_a_nested_mapped_parent_hierarchy`
- B と C は、Contest 配置の rename が `PermissionDenied`（OS error 5）で失敗した。実行ごとに対象が変わった。原因は未調査で、`legacy` の DACL との関係も未確認

### `ReplaceFileW` 単体の挙動（実測、`windows-local-replacefile.log`）

置換先と一時ファイル（staged）を用意し、本番と同じくフラグ 0、バックアップなしで呼んだ結果です。比較は DACL が対象で、成功した例では所有者とグループは変わりませんでした。この表は保存ログからの転記で、再実行していません。

| 条件 | DACL の変化 | ACE 数 | 制御ビット |
| --- | --- | --- | --- |
| 親 `0x8004`、置換先は非保護 | 元の ACE の後に継承 ACE（フラグ `0x10`）を追加 | 3 → 6 | `0x8004` → `0x8404` |
| 同上で Hidden / System 属性つき | 同上。属性は保持 | 3 → 6 | 同上 |
| 親が `legacy` | 同上 | 3 → 6 | 同上 |
| 親 `0x8004`、置換先は明示 ACE のみで非保護 | 親由来の ACE を追加 | 2 → 5 | 同上 |
| staged だけが保護、置換先は非保護 | 追加あり | 3 → 6 | 同上 |
| **親が `legacy`、置換先は読み取りと削除のみ（`0x130089`）** | **追加あり。書き込みで開けるようになった** | 1 → 4 | 同上 |
| 置換先が保護された DACL（`/inheritance:d`） | 変化なし | 3 → 3 | `0x9404` のまま |
| 親と置換先が自動継承済み | 変化なし | 4 → 4 | `0x8404` のまま |
| 置換先が読み取り専用属性 | `ReplaceFileW` が error 5 で失敗 | — | — |

### 影響と修正時の注意

- Registry は差を公開後に検出します。該当する環境では、新しい内容と変化した DACL が残り、呼び出し側にはエラーが返ります（コードと実測からの帰結）
- 照合を緩めるだけの修正は、上の権限が広がる例を成功扱いにします。[INVARIANTS](INVARIANTS.md) の契約 9・10 と照合してください
- Global Settings の保存（[settings_store.rs](../../src/settings_store.rs)）も同じ `safe_file::replace_file` を使います。Windows の照合は保護対象の属性だけなので、DACL が変化しても検出しないと考えられます（コードからの推測。Settings の経路では未計測）。回帰テスト `windows_custom_dacl_survives_replacement` は保護された DACL を使うため、この条件を通りません

### 未検証事項

- CI ランナーの一時ディレクトリの DACL（ログに記録がない）。CI も同じ条件だったというのは、失敗の一致からの推測
- `SE_DACL_AUTO_INHERITED` の有無で結果が変わる、Windows 内部の理由
- 実際の利用者環境で、状態ディレクトリがこの条件になる頻度と経緯
- 置換を繰り返したときに ACE が増え続けるか
- 拒否 ACE、監査 ACL、所有者が異なるファイル、ネットワークドライブや NTFS 以外
- 修正方法（今回は検討・実装していない。後続の検討は [Windows の DACL 保全方式の設計・検証記録](rc14-windows-dacl-replacement-design.md)）

## macOS

### CI の結果（実測）

単体テストは 2,233 件成功、1 件失敗、17 件除外でした。失敗は `commands::watch_tui::saved_view::tests::newest_save_supersedes_a_view_prepared_for_an_earlier_contest` です。[saved_view.rs](../../src/commands/watch_tui/saved_view.rs) のテスト用の待機関数 `await_value` が、`saved source navigation did not settle` で時間切れになりました。

### 原因の仮説（推測。再現していない）

- macOS は、初回の指紋照合を Ready の後に行う（[workspace_watch.rs](../../src/commands/workspace_watch.rs) の `initialize_after_registration`。コード）
- 照合が通知より先に書き込みを受け付けると `Reconciliation` 扱いになり、同じ書き込みの後着通知は重複受付しない。`latest_after` は通常通知だけを返す（コード）
- その順序になると、テストの `save()` が時間切れになる
- 回収した変更で表示を切り替えないのは、[INVARIANTS](INVARIANTS.md) の契約 5 の動作。仮説が正しければ、テストが通知順に依存していることになる

### 未検証事項

- macOS 実機での再現と、受付の `SaveOrigin` の記録
- どの `await_value` 呼び出しで止まったか（ログの行番号は共通の関数を指す）
- 同じ `save()` を使うほかのテストへの影響

## 再現手順（Windows）

次を Python ファイルに保存し、リポジトリのルートで `python -I <保存先>` を実行します。`target/` の下に作る専用ディレクトリの DACL だけを変更し、`%TEMP%` や状態ディレクトリの権限は変更しません。

このスクリプトが実行するのは Registry ストアのテストです。修正の確認では、同じ `TEMP` で launcher のテスト（フィルターは `commands::watch_tui::tests::launcher`）も実行してください。

```python
import ctypes as c
from ctypes import wintypes as w
import os
import struct
import subprocess
import tempfile

advapi = c.WinDLL("advapi32", use_last_error=True)
kernel = c.WinDLL("kernel32", use_last_error=True)
to_sd = advapi.ConvertStringSecurityDescriptorToSecurityDescriptorW
to_sd.argtypes = [w.LPCWSTR, w.DWORD, c.POINTER(w.LPVOID), w.LPVOID]
set_sd = advapi.SetFileSecurityW
set_sd.argtypes = [w.LPCWSTR, w.DWORD, w.LPVOID]
get_sd = advapi.GetFileSecurityW
get_sd.argtypes = [w.LPCWSTR, w.DWORD, w.LPVOID, w.DWORD, c.POINTER(w.DWORD)]
kernel.LocalFree.argtypes = [w.LPVOID]


def check(ok):
    if not ok:
        raise c.WinError(c.get_last_error())


def describe(path):
    needed = w.DWORD()
    get_sd(str(path), 4, None, 0, c.byref(needed))
    raw = c.create_string_buffer(needed.value)
    check(get_sd(str(path), 4, raw, needed, c.byref(needed)))
    control = struct.unpack_from("<H", raw.raw, 2)[0]
    dacl = struct.unpack_from("<I", raw.raw, 16)[0]
    count = struct.unpack_from("<H", raw.raw, dacl + 4)[0]
    return f"control=0x{control:04x} aces={count}"


# Run from the repository root.
user = subprocess.check_output(["whoami", "/user", "/fo", "csv", "/nh"], text=True)
sid = user.strip().split('","')[-1].rstrip('"')

print("normal TEMP      ", describe(os.environ["TEMP"]))
with tempfile.TemporaryDirectory(prefix="atc-acl-") as root:
    print("python mkdtemp   ", describe(root))

# os.mkdir with the default mode inherits from target/ instead of using mkdtemp's DACL.
parent = os.path.abspath(os.path.join("target", f"acl-{os.getpid()}"))
os.mkdir(parent)
try:
    print("plain mkdir      ", describe(parent))
    descriptor = w.LPVOID()
    check(to_sd(f"D:(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)(A;OICI;FR;;;BU)", 1, c.byref(descriptor), None))
    try:
        check(set_sd(parent, 4, descriptor))
    finally:
        kernel.LocalFree(descriptor)
    print("legacy parent    ", describe(parent), flush=True)
    env = dict(os.environ, TEMP=parent, TMP=parent)
    result = subprocess.run(
        ["cargo", "test", "--locked", "--all-features", "--bin", "atc", "workspace_registry::store"],
        env=env, capture_output=True, text=True, encoding="utf-8", errors="replace",
    )
    for line in result.stdout.splitlines():
        if line.endswith("FAILED") or line.startswith("test result:"):
            print(line)
    print("cargo exit", result.returncode)
finally:
    os.rmdir(parent) if not os.listdir(parent) else print("left behind:", parent)
```

2026-11-30 の出力では、通常の `%TEMP%` が `control=0x9404`、`legacy` の親が `control=0x8004`、テストが `16 passed; 5 failed`（`cargo exit 101`）でした。
