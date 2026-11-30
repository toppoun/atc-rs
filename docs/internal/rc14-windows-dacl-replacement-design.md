# rc14 Windows の DACL 保全方式の設計・検証記録

開発者向け。2026-11-30 時点の設計と試作による実測の記録です。現行の仕様ではありません。この記録の時点では製品コードを変更していません。実装と検証の結果は[実装記録](rc14-windows-dacl-implementation.md)を参照してください。前提となる再現条件と CI の失敗は[rc14 の CI 失敗の調査記録](rc14-ci-failure-investigation.md)を参照してください。

- 対象コード: `974b9dc`（`v0.1.0-rc.14` の `d0793e1` と Windows の置換処理は同じ）
- 環境: Windows 11 Home（build 26200）x86_64、NTFS、管理者でない Medium 整合性レベルのトークン、開発者モード有効、Python 3.14.4
- 試作は `target/rc14-dacl-prototype/` に置いた一時ファイルです（`proto.py`、`settings_probe.py`、`results.json`、`settings-probe.json`）。Git では管理せず、消える可能性があります。判断に必要な値はこの文書に転記しています
- 根拠の区別: **実測**は今回の実行結果、**公式**は Microsoft Learn の記述、**コード**はソースの記述、**推測**は未確認の解釈

## 要点

- `safe_file::replace_file`（`ReplaceFileW`）の本番呼び出し元は Workspace Registry と Global Settings の 2 経路だけ（コード）
- `ReplaceFileW` の DACL の扱いは公式文書に記載がなく、親と置換先の ACL の組み合わせで結果が変わる。通常の `%TEMP%` 直下の子でも、読み取りと削除だけを許可したファイルに書き込みを許した（実測）
- Global Settings は 16 条件すべてで保存に成功し、そのうち 14 条件で DACL が変化した。権限が広がった 1 条件も成功として報告した。Registry と同じ `legacy` の条件でも単体テストは失敗しない（実測）
- 公開前に一時ファイルへ元の DACL を低水準 API でそのまま設定し、同じディレクトリでハンドル相対の rename（置換あり、POSIX セマンティクス）で公開する方式（M2P）は、50 ケースで DACL のバイト列・所有者とグループ・属性・代替データストリームの差がゼロ、実効権限の変化もゼロだった。保全できない条件では、既存ファイルを変更せずに停止した（実測）
- 推奨は M2P。高水準 API（`SetSecurityInfo`）で DACL を複製する方式は、継承 ACE が加わって権限が広がるので採用できない（実測）

## 1. 影響を受ける本番経路

`safe_file::replace_file` の呼び出しを全ソースで確認しました（コード）。

| 経路 | 置換方式 | 置換前に保全・記録するもの | 置換後の照合 | DACL 変化の検出 |
| --- | --- | --- | --- | --- |
| Workspace Registry（[files.rs](../../src/workspace_registry/store/files.rs) の `StagedFile::publish`） | `ReplaceFileW` | 内容・ファイル ID・保護対象の属性（Hidden、Read-only、System）・DACL の記述子の全バイト。`preserve_metadata` は Windows では何もしない | 公開後に読み直し、属性と DACL を比較する | する。ただし公開後なので、変化した DACL と新しい内容が残る |
| Global Settings（[settings_store.rs](../../src/settings_store.rs) の `save_existing`） | `ReplaceFileW` | 内容・ファイル ID・保護対象の属性。DACL は記録しない | 内容と属性だけ | しない |

`ReplaceFileW` を使わない書き込みも確認しました。次の経路は今回の問題の対象外です。

- 認証 Cookie（[auth.rs](../../src/auth.rs) の `replace_cookie_file_with_hook`）と既存 User Input の保存（[user_input.rs](../../src/user_input.rs) の `StagedFile::replace_with_hook`）は、新しく作った一時ファイルを cap-std の `rename` で置き換える。結果の DACL は、元のファイルではなく状態ディレクトリ・問題ディレクトリから継承したものになる（コード）。元ファイルの DACL を保つ契約はなく、[INVARIANTS](INVARIANTS.md) の契約 8 は Windows の実効 ACL を未確認としている。今回は変更しない
- Workspace・Contest のメタデータ、Config・テンプレート・Stress 補助ファイルの初期化、Contest 配置、User Input の新規作成は、no-clobber の公開（`install_noclobber`、`rename_noclobber`、`MoveFileExW` の置換なし、`FileRenameInformation` の置換なし）だけを使う（コード）。既存ファイルの DACL を書き換えない

### 経路ごとの影響

| 経路 | ACL 継承の問題の影響 | データ保護への影響 |
| --- | --- | --- |
| Registry | `legacy` などの条件で照合が失敗し、CI の 8 件が落ちる。エラーは公開後なので、新しい内容と変化した DACL は残る | 権限が広がる条件でも書き込みは完了する。エラーで気づけるが、戻さない |
| Settings | テストは失敗しない。DACL の変化を検出しない | 権限が広がる条件でも `Saved` と報告する（実測）。利用者は気づけない |
| Cookie・User Input | 対象外（もともと親から継承した DACL になる） | 元ファイルに付けた個別の制限は保存のたびに失われる（コード）。今回の範囲外の既存の挙動 |

## 2. Global Settings での再現

隔離した HEAD のコピー（`target/rc14-dacl-prototype/settings-probe/`）に、本番の `SettingsStore::load` → 変更 → `save` を呼ぶだけの `#[ignore]` テストを足して実行しました。製品のソースは変更していません。

| 親 | ファイルの DACL | 置換前 → 置換後（制御ビット / ACE 数） | 自分の実効権限 | 書き込みで開けるか | 結果 |
| --- | --- | --- | --- | --- | --- |
| 通常の `%TEMP%` の子（`0x8404`） | 既定（継承） | `0x8404/7` → 同じ | 変化なし | 可 → 可 | `Saved` |
| 同上 | 明示 ACE のみ・非保護（`D:(A;;FA;;;ME)(A;;FR;;;WD)`） | `0x8004/2` → `0x8404/9` | 変化なし | 可 → 可 | `Saved` |
| 同上 | **読み取りと削除のみ・非保護（`D:(A;;0x130089;;;ME)`）** | **`0x8004/1` → `0x8404/8`** | **`0x130089` → `0x1f01ff`** | **不可 → 可** | **`Saved`** |
| 同上 | 保護（`D:P(A;;FA;;;ME)(A;;FA;;;SY)`） | `0x9004/2` → `0x9404/2` | 変化なし | 可 → 可 | `Saved` |
| `legacy`（`0x8004`） | 既定 | `0x8004/3` → `0x8404/3`（ACE に継承フラグが付く） | 変化なし | 可 → 可 | `Saved` |
| 同上 | 読み取りと削除のみ・非保護 | `0x8004/1` → `0x9404/1`（保護に変わる） | 変化なし | 不可 → 不可 | `Saved` |

親が `auto-inherited` と保護された DACL の場合も、それぞれ 4 条件すべてで `Saved` を返しました。DACL が変わらなかったのは、親が通常の `%TEMP%` の子と `auto-inherited` で、ファイルが既定の DACL のときだけです。

同じ `legacy` の `TEMP` で既存の単体テストを実行すると、`settings_store::` は 18 件成功、`workspace_registry::store` は 5 件失敗（16 件成功）でした（実測）。Settings は Registry と同じ条件で DACL を変えますが、照合しないのでテストは失敗しません。

## 3. 比較した置換方式

| 方式 | 内容 |
| --- | --- |
| M0（現行） | 既定の DACL で一時ファイルを作成し、内容を書いて閉じ、`ReplaceFileW`（フラグ 0、バックアップなし）で置換する |
| M1 | 一時ファイルを作り、`SetSecurityInfo` で元の DACL（保護の有無も指定）を設定し、ハンドル相対の rename で置換する |
| M2 | 一時ファイルを所有者だけに許可した保護 DACL（`D:P(A;;FA;;;<自分>)`）で作成する。内容・代替データストリーム・設定可能な属性を書き、最後に `SetKernelObjectSecurity` で元の DACL の記述子をそのまま設定する。照合が一致したら、保持したハンドルから `NtSetInformationFile(FileRenameInformationEx, FILE_RENAME_REPLACE_IF_EXISTS)` で親ディレクトリのハンドル相対の名前に置換する |
| M2P | M2 に `FILE_RENAME_POSIX_SEMANTICS` を加える |

すべての方式で、公開の直前に置換先を読み直し、内容・ファイル ID・属性・DACL・所有者とグループ・ストリームが基準と一致しなければ停止しました（両ストアの既存の再照合に相当）。

### 公式仕様（Microsoft Learn）

- [`ReplaceFileW`](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-replacefilew): 作成日時、短い名前、オブジェクト ID、DACL、security resource attributes、暗号化、圧縮、置換後のファイルにない名前付きストリームを保つと記載する。所有者、ACL 継承の扱い、原子性、読み取り専用や他のプロセスが開いている場合の挙動は記載がない。置換されるファイルは共有モード `READ | WRITE | DELETE` と `GENERIC_READ | DELETE | SYNCHRONIZE` で、置換後のファイルは共有なしで開く
- [`SetSecurityInfo`](https://learn.microsoft.com/en-us/windows/win32/api/aclapi/nf-aclapi-setsecurityinfo) と[自動継承](https://learn.microsoft.com/en-us/windows/win32/secauthz/automatic-propagation-of-inheritable-aces): 継承可能な ACE を自動で伝播し、継承 ACE を非継承 ACE の後に置く。許可と拒否の相対順は動かさない
- [`SetKernelObjectSecurity`](https://learn.microsoft.com/en-us/windows/win32/api/securitybaseapi/nf-securitybaseapi-setkernelobjectsecurity): 伝播の記載はない。ファイルシステムのオブジェクトには使わず `SetSecurityInfo` を使うよう勧めている。M2 はこの推奨に反して使う。継承の再計算をせずに記述子をそのまま設定することが目的で、対象は子を持たないファイルに限る
- [制御ビット](https://learn.microsoft.com/en-us/windows/win32/secauthz/security-descriptor-control): `SE_DACL_PROTECTED` は継承 ACE による変更を防ぐ。`SE_DACL_AUTO_INHERIT_REQ` は自動継承の要求。低水準 API で `SE_DACL_AUTO_INHERITED` が保たれるかは記載がない
- [`FILE_RENAME_INFORMATION`](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information): rename にはファイルの `DELETE` が必要。`FILE_RENAME_POSIX_SEMANTICS` と置換を併用すると、開いているハンドルがある既存ファイルも置換できる。読み取り専用のファイルは、`FILE_RENAME_IGNORE_READONLY_ATTRIBUTE` がなければ置換に失敗する。相対名は単純なファイル名に限る。rename が記述子を変えるかは記載がない
- `MoveFileExW`: ボリュームをまたぐ移動では記述子を持っていかないと記載する。同じボリュームと原子性は記載がない

## 4. 実測結果

親は 4 条件、ファイルの DACL は 7 条件、ファイルの状態は 10 条件、繰り返しは 2 条件です。各方式 50 ケースで、置換前、一時ファイル作成後、メタデータ設定後、公開後を記録しました。

- 親: 通常の `%TEMP%` の子（`0x8404`）、`legacy`（`0x8004`）、`auto-inherited`（`icacls /grant`、`0x8404`）、保護（`D:P(...)`、`0x9004`）
- DACL: 既定、保護、非保護の明示許可、非保護の明示拒否（低水準で設定、`0x8004`）、`icacls /deny` の拒否（`0x8404`）、読み取りと削除のみ（非保護・保護）
- 状態: Hidden、System、Read-only、NTFS 圧縮、代替データストリーム（`Zone.Identifier`）、別プロセスが開いている（共有 `READ|WRITE` と `READ|WRITE|DELETE`）、公開直前の内容変更、公開直前の DACL 変更、シンボリックリンク

### 集計（実測）

| 方式 | 公開 | 公開後のメタデータ差 | 実効権限の変化 | 失敗時に置換先が変化・一時ファイルが残存 |
| --- | --- | --- | --- | --- |
| M0 | 40 / 50 | 29 件 | 1 件（拡大） | 0 件 |
| M1 | 38 / 50 | 29 件 | 7 件（拡大を含む） | 0 件 |
| M2 | 36 / 50 | 0 件 | 0 件 | 0 件 |
| M2P | 38 / 50 | 0 件 | 0 件 | 0 件 |

失敗時の「変化」からは、テストの仕掛けで意図的に加えた変更を除いています。メタデータの差は、DACL の記述子の全バイト、所有者とグループ、全属性ビット、名前付きストリームの名前と内容で判定しました。

### M0（`ReplaceFileW`）の DACL（実測）

置換前 → 置換後の制御ビットと ACE 数です。

| ファイルの DACL | 通常の `%TEMP%` の子 | `legacy` | `auto-inherited` | 保護された親 |
| --- | --- | --- | --- | --- |
| 既定 | 変化なし | `0x8004/3` → `0x8404/3`（継承フラグ付与） | 変化なし | `0x8004/3` → `0x8404/3` |
| 保護（低水準で設定） | `0x9004` → `0x9404` | 同左 | 同左 | 同左 |
| 非保護・明示許可 | `0x8004/2` → `0x8404/9`（継承 ACE を追加） | `0x8004/2` → `0x9404/2`（保護に変更） | `0x9404/2`（保護に変更） | `0x9404/2` |
| 非保護・明示拒否 | `0x8004/4` → `0x8404/11` | `0x8004/4` → `0x8404/4` | `0x9404/4` | `0x8404/4` |
| `icacls /deny` | 変化なし | 変化なし | 変化なし | 変化なし |
| 読み取りと削除のみ・非保護 | **`0x8004/1` → `0x8404/8`、書き込み可能に** | `0x9404/1` | `0x9404/1` | `0x9404/1` |
| 読み取りと削除のみ・保護 | `0x9004` → `0x9404` | 同左 | 同左 | 同左 |

- 継承 ACE を追加する、既存の ACE に継承フラグを付ける、保護に変える、の 3 通りが条件によって起きた。どれも公式文書に記載がない。通常の `%TEMP%` の子と `auto-inherited` は同じ `0x8404` だが、結果が分かれた。原因は未特定（追記: 実装時の実測で、同じ ACL でも C: と D: で結果が分かれることを確認した。この表の `%TEMP%` の子は C:、ほかの親は D: の `target/` 配下。[実装記録](rc14-windows-dacl-implementation.md#replacefilew-のボリューム依存実測設計記録の補足)を参照）
- 調査記録の保存ログ（親の 3 つの ACE がすべて `FA`）では、`legacy` の既定 DACL が 3 → 6 になった。今回の親（`FA`、`FA`、`FR`）では 3 → 3（継承フラグの付与）だった。結果は親の ACE の内容にも依存する
- `icacls` で作った DACL（`SE_DACL_AUTO_INHERITED` あり）だけはどの親でも保たれた
- 拒否 ACE は先頭に残り、ACE の順序が入れ替わる例はなかった
- Hidden、System、圧縮、代替データストリームは保たれた。読み取り専用は error 5、共有 `READ|WRITE` で開かれていると error 32 で失敗し、置換先は変化しなかった。共有 `READ|WRITE|DELETE` で開かれていても成功した。シンボリックリンクの名前に対しては error 1464 で失敗した
- 同じ置換を 3 回繰り返しても ACE は増え続けなかった（既定 DACL で 3 → 3、読み取りと削除のみで 1 → 1 の保護）
- 一時ファイルは親の継承 DACL で作られる。置換先を自分だけに制限していても、公開までの間は親が許す他の主体も一時ファイルを読める（`%TEMP%` の子では認証済みユーザーなど）

### M1（`SetSecurityInfo` で複製）（実測）

非保護の DACL ではどの親でも継承 ACE が加わり、読み取りと削除のみのファイルは 4 種類の親すべてで書き込み可能になりました。保護された DACL は `0x9004` → `0x9404` です。高水準 API は継承を再計算するので、元の DACL を保つ目的には使えません。

### M2・M2P（実測）

- 一時ファイルは作成直後から `0x9004/1`（所有者のみ・保護）。公開までの間に他の主体へ権限が広がらない
- メタデータの設定後と公開後で、元の DACL の記述子と全バイトが一致した。対象は 4 種類の親 × 7 種類の DACL と、`legacy` で 3 回続けた置換（既定、読み取りと削除のみ）
- `SetKernelObjectSecurity` に元の記述子を渡すと `SE_DACL_PROTECTED` は保たれた。一方、`SE_DACL_AUTO_INHERITED` は落ちた（`0x8404` → `0x8004`）。記述子に `SE_DACL_AUTO_INHERIT_REQ` を加えて再設定すると、`0x8404` のまま全バイトが一致した
- Hidden、System、`NOT_CONTENT_INDEXED`、代替データストリームは、`FileBasicInfo` と明示的なストリームの複製で保たれた。最初の試作では Hidden、System、Archive だけを複製し、`NOT_CONTENT_INDEXED` を失った。複製の範囲を設定可能な属性全体に広げて解消した
- 拒否 ACE の順序、明示許可・拒否、保護・非保護、自動継承ビットをそのまま保った。所有者とグループは全ケースで基準と一致した
- 公開後の書き込み可否と実効権限は全ケースで置換前と同じだった

安全に停止したケース（置換先は内容・ID・DACL とも不変で、一時ファイルも残らない。実測）:

| 条件 | M2 | M2P |
| --- | --- | --- |
| 読み取り専用 | 公開前に停止（現行の契約どおり失敗） | 同左 |
| NTFS 圧縮 | 公開前の照合で属性の不一致を検出して停止 | 同左 |
| 共有 `READ\|WRITE` で開かれている | rename が `STATUS_ACCESS_DENIED` | rename が `STATUS_SHARING_VIOLATION`（error 32） |
| 共有 `READ\|WRITE\|DELETE` で開かれている | rename が `STATUS_ACCESS_DENIED`（**現行より後退**） | 公開に成功（現行と同じ） |
| 公開直前の内容・DACL の変更 | 再照合で停止 | 同左 |
| シンボリックリンク | 基準の属性が reparse point なので公開前に停止 | 同左 |

再照合を外して API の素の挙動だけを見ると、rename はリンクの名前そのものを置き換え、リンク先は変更しませんでした。両ストアはリンクを事前に拒否するので、この挙動には依存しません。

一時ファイルの代替データストリームを開くには `FILE_SHARE_DELETE` が必要でした（主ハンドルが `DELETE` を持つため）。試作の最初の版では共有違反になっています。

## 5. メタデータ保全の保証範囲（推奨方式）

| 項目 | M2P での扱い | 根拠 |
| --- | --- | --- |
| DACL・ACE・順序・保護/継承ビット・明示の許可/拒否 | 記述子をそのまま設定し、公開前と公開後に全バイトを照合する | 実測 |
| 実効アクセス権 | DACL の全バイトが一致するので同じになる。公開後の書き込み可否と `GetEffectiveRightsFromAcl` で確認した | 実測 |
| 一時ファイルの作成から公開まで | 所有者だけに許可した保護 DACL で作成し、最後に元の DACL を設定する。元の DACL より広くならない | 実測 |
| 所有者 | 設定しない。一時ファイルの所有者（トークンの既定の所有者）と基準が違えば公開前に停止する | 方針。所有者が異なる条件は未計測 |
| グループ | 基準と比較する。違えば設定を試み、照合が通らなければ停止する | 方針。違う条件は未計測 |
| Hidden・System・Archive・`NOT_CONTENT_INDEXED`・Temporary・Offline | `FileBasicInfo` で複製し照合する | Hidden・System・`NOT_CONTENT_INDEXED` は実測 |
| Read-only | 現行どおり失敗させる（公開前に停止） | 実測 |
| 圧縮・暗号化・スパース・整合性ストリームなど設定できない属性 | 不一致なら公開前に停止する。現行の `ReplaceFileW` は圧縮を保つので、圧縮ファイルの保存は失敗に変わる | 圧縮は実測。暗号化は未計測 |
| 代替データストリーム | 件数と大きさの上限内で複製し照合する。上限を超えたら停止する | 実測（1 本） |
| 作成日時 | `FileBasicInfo` で複製できる。契約には含めない | 未計測 |
| 短い名前・オブジェクト ID・ハードリンク | 保たない。`ReplaceFileW` は前 2 つを保つと記載。現行の契約外 | 公式・コード |
| SACL・整合性ラベル・security resource attributes | 読み取りで存在を確認し、あれば停止する案。SACL の読み取りには特権が要る | 未計測 |
| 原子的な置換 | 同じディレクトリ内の rename による名前の置換。`ReplaceFileW` と同様に、公式文書は原子性を明記しない | 公式は記載なし |
| ファイル実体 | 一時ファイルのハンドルを公開まで保持し、そのハンドルで rename する。現行の属性のみのガード（`stage_identity_guard`）は不要になる | 実測 |

## 6. 必要な権限と失敗条件

- 管理者権限は不要。今回の実測はすべて管理者でない Medium のトークン
- 一時ファイルのハンドル: `GENERIC_READ | GENERIC_WRITE | DELETE | READ_CONTROL | WRITE_DAC | FILE_WRITE_ATTRIBUTES | SYNCHRONIZE`。作成時の DACL で作成者に許可されるので、常に取得できる。グループを設定する場合は `WRITE_OWNER` も要る
- 親ディレクトリ: 作成に `FILE_ADD_FILE`。rename の `RootDirectory` は `GENERIC_READ | SYNCHRONIZE` のハンドルで成功した
- 置換先: rename に `DELETE`（または親の `FILE_DELETE_CHILD`）。`ReplaceFileW` も `DELETE` で開くので条件は同じ。基準の読み取りに `READ_CONTROL`
- `FileRenameInformationEx` と POSIX セマンティクスに対応しないファイルシステムでは失敗し得る（推測、未計測）。その場合は `FileRenameInformation`（置換あり）に切り替えてよい。DACL は同じく保たれ、共有モードの扱いだけが変わる。権限を広げる代替手段はない

公開前の失敗では置換先を変更せず、一時ファイルを保持したハンドルの削除指定で取り除きます（実測）。各ストアの既存の分類にそのまま当てはまります（Registry は `BeforePublish`、rename の失敗は読み直しで `BaselinePresent`。Settings は `BeforeCommit`）。

## 7. 推奨する修正方式

M2P を採用し、次の順に処理します。

1. 基準を読むときに、ハンドルから DACL の記述子（制御ビットを含む）、所有者、グループ、全属性、名前付きストリームを記録する
2. 親ディレクトリのハンドルを基準に、所有者だけに許可した保護 DACL で一時ファイルを新規作成する（作成と公開は同じディレクトリのハンドル相対）
3. 内容、ストリーム、設定可能な属性を書き、同期する
4. 元の DACL を `SetKernelObjectSecurity` で設定する。基準に `SE_DACL_AUTO_INHERITED` があれば `SE_DACL_AUTO_INHERIT_REQ` も付ける
5. 一時ファイルのメタデータを基準と照合する。所有者の不一致、設定できない属性の不一致、照合の不一致では、既存ファイルを変更せずに停止する
6. 置換先を再照合する（既存の処理。Settings は DACL も比較対象に加える）
7. 保持したハンドルで、`FileRenameInformationEx` に `REPLACE_IF_EXISTS | POSIX_SEMANTICS` を指定して置換する
8. 公開後に読み直して照合する（Registry は既存の処理。Settings は DACL も比較する）

禁止事項との対応: DACL の比較は削除せず強める。継承ビットは無視せず全バイトを比較する。公開後に ACL を修繕しない。権限を広げる手段への切り替えはない。管理者権限は不要。削除してから作り直すことはしない。

## 8. 共通コード化の範囲

- 共通化するのは、Windows で既存ファイルを同じディレクトリ内で置換する処理と、そのメタデータの記録・照合（例: `safe_file` 配下の Windows 専用モジュール）。Registry の `FileMetadata`（Windows）と `read_dacl`、Settings の `MetadataContract`（Windows）はこの記録を使う
- 共通化しないもの: 再照合・競合の判定・公開後の状態の分類（`CandidatePresent` など）は各ストアに残す。macOS の `macos_metadata` は変更しない。Cookie と User Input は契約が違うので対象外
- `safe_file::replace_file` は Windows では使われなくなる。Unix の実装と呼び出しの形は変えない

## 9. 変更予定ファイル

| ファイル | 変更 |
| --- | --- |
| [src/safe_file.rs](../../src/safe_file.rs) と新しい Windows 専用サブモジュール | メタデータの記録・照合、一時ファイルの作成、DACL の設定、ハンドル相対の置換 |
| [src/workspace_registry/store/files.rs](../../src/workspace_registry/store/files.rs) | `FileMetadata` を共通の記録に置換。`stage`・`publish`・`preserve_metadata` の Windows 分岐 |
| [src/workspace_registry/store.rs](../../src/workspace_registry/store.rs) | Windows の `stage_identity_guard` を外し、一時ファイルのハンドルを公開まで保持する |
| [src/settings_store.rs](../../src/settings_store.rs) | Windows の `MetadataContract` に DACL 等を追加し、`save_existing_with` の Windows 分岐を新方式に置換 |
| テスト（Registry・Settings、テスト専用の ACL ヘルパー） | 下記の回帰テスト |
| [INVARIANTS.md](INVARIANTS.md) の契約 6・9・10、[ARCHITECTURE.md](ARCHITECTURE.md) の該当箇所 | Windows の置換方式と保証範囲の更新 |

`Cargo.toml` の変更は不要です。必要な関数と定数は、有効化済みの `windows-sys` の機能（`Win32_Security`、`Wdk_Storage_FileSystem`、`Win32_Storage_FileSystem`）にあります（コードで確認）。

## 10. 回帰テストの計画

ホストの `%TEMP%` の DACL に依存させないため、テスト用の一時ディレクトリにだけ DACL を設定するヘルパーを用意します。`InitializeAcl` と `AddAccessAllowedAceEx` などで ACL を組み、`SetFileSecurityW` で継承を再計算せずに設定します。ユーザーの SID はプロセスのトークンから取得します。`%TEMP%` 自体やユーザー設定の ACL は変更しません。

- **既存の失敗 8 件をホスト非依存にする**: Registry の `Fixture::new` と launcher テストのルートに、Windows では `legacy` の DACL（`D:(A;OICI;FA;;;<自分>)(A;OICI;FA;;;SY)(A;OICI;FR;;;BU)`）を設定する。修正前はどのホストでもこの 8 件が失敗する（実測で再現した条件）。修正後は既存の期待どおり成功する
- **権限が広がらないことの直接確認**（Registry と Settings の両方）: 親を自動継承の ACL にし、置換先を `D:(A;;0x130089;;;<自分>)` にする。保存後に、DACL の全バイトが一致することと、`FILE_WRITE_DATA` で開けないことを確かめる。修正前の Settings はこの条件で書き込み可能になって失敗し、Registry は公開後の照合エラーで失敗する（M0 の実測）
- **ACL の形の保全**: 保護（低水準で設定した `0x9004`）、非保護の明示許可、拒否 ACE を先頭に置いた非保護の DACL、`icacls /deny` の DACL のそれぞれで全バイトが一致すること。修正前は前 3 つが失敗する（M0 の実測）
- **公開前の権限**: Registry の `WriteStep` と Settings のテスト用フックで、公開直前の一時ファイルの DACL が基準と同じで、作成直後は所有者だけであることを確かめる
- **属性とストリーム**: Hidden、System、`Zone.Identifier` を保つこと
- **安全な停止**: 読み取り専用（既存の挙動）、NTFS 圧縮、公開直前の DACL の外部変更（Settings では新たに競合として検出）で、置換先の内容・ID・DACL が変わらず、一時ファイルが残らないこと
- **共有モード**: 既存の `sharing_violation_preserves_baseline_and_reports_readback`（共有 `READ|WRITE`）はそのまま残す。共有 `READ|WRITE|DELETE` で開かれていても保存できることを追加する（現行と同じ挙動の維持）
- **所有者の不一致**: 管理者権限なしでは作れないので、照合関数の単体テストで扱う

既存テストの期待は弱めません。`windows_custom_dacl_survives_replacement` と `windows_replacement_preserves_hidden_and_explicit_dacl` は、`icacls /inheritance:d` で作った `0x9404` の DACL を使うので現行でも成功し、問題を検出しません。新しいテストがその代わりに検出します。

## 11. 未検証事項

- 製品コードへの実装と、修正後の CI の 8 件・全回帰の結果（今回は方式の試作のみ）
- 試作は Python の ctypes から同じ Win32・NT API を呼んだ。一時ファイルとストリームの作成はパス指定の `CreateFileW` で、本番に想定するハンドル相対の作成（`NtCreateFile` の `RootDirectory`）は試していない
- 所有者やグループが一時ファイルと異なる既存ファイル（管理者として作成した Registry・設定など）。所有者が違うと新方式は保存を止める。管理者で一度実行した利用者で保存が失敗に変わる可能性があり、扱いの判断が必要
- `ReplaceFileW` が所有者・整合性ラベル・security resource attributes をどう扱うか
- EFS 暗号化（Home エディションのため試せない）、FAT・exFAT・ReFS・ネットワークドライブでの `FileRenameInformationEx` と POSIX セマンティクスの対応
- SACL、整合性ラベル、ハードリンクを持つファイル
- `ReplaceFileW` の結果が親の ACE の内容で分かれる理由。通常の `%TEMP%` の子と `auto-inherited` の差
- CI ランナーの一時ディレクトリの DACL（調査記録から引き続き未確認）
- 停電・強制終了時の耐久性と、置換の途中状態の観測
- 実際の利用者環境で、Settings や Registry が権限の広がる条件になる頻度
- 調査記録の追加の失敗 B・C（Contest 配置の `PermissionDenied`）と `legacy` の DACL の関係
