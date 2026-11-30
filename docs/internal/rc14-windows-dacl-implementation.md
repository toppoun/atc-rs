# rc14 Windows の DACL 保全の実装記録

開発者向け。2026-11-30 時点の実装と検証の記録です。方式の比較と試作は[設計・検証記録](rc14-windows-dacl-replacement-design.md)、CI 失敗の再現条件は[調査記録](rc14-ci-failure-investigation.md)を参照してください。現行の契約は [INVARIANTS](INVARIANTS.md) の契約 6・9・10 が正本です。

- 対象: `974b9dc` に対する作業ツリーの変更（この記録の時点では未コミット）
- 環境: Windows 11 Home（build 26200）x86_64、C: と D: はともに NTFS、管理者でない Medium のトークン、rustc 1.97.1
- 検証ログとスクリプトは `target/rc14-implementation/` の一時ファイルです。判断に必要な値はこの文書に転記しています
- 根拠の区別は設計記録と同じです（**実測**、**コード**、**推測**）

## 要点

- 設計記録の M2P を実装した。Windows の Workspace Registry と Global Settings の既存ファイル置換は `ReplaceFileW` を使わなくなった（コード）
- CI で失敗した 8 件は、通常の `%TEMP%`、`legacy`、`auto-inherited` のどの条件でも成功する（実測）
- 新しい回帰テスト 25 件は、ホストの ACL に依存しない。修正前の実装では、Registry 7 件中 5 件、Settings 7 件中 4 件、CI の 8 件が失敗する（実測）
- 修正前の Settings は、読み取りと削除だけを許可したファイルを書き込み可能にしたうえで `Saved` を返していた（実測）。修正後は DACL が全バイト一致し、書き込み可否も変わらない
- 保持できないメタデータを持つファイルは、置換先を変更する前に拒否する。管理者権限は要求しない

## 採用した実装

共通処理は [safe_file/windows_replace.rs](../../src/safe_file/windows_replace.rs) です。両ストアは次の順に使います。ロック、再照合、公開後の状態の分類は各ストアの既存の処理のままです。

1. 基準を読むときに `WindowsMetadata::read` で契約を 2 回読み、差があれば読み直し扱いにする。契約は DACL の記述子（制御ビットを含む全バイト）、所有者、グループ、整合性ラベルと resource attributes、Archive を除く全属性、作成日時、名前付きストリームの名前・大きさ・SHA-256
2. `create_staged` で、親ディレクトリのハンドルを基準に `NtCreateFile` で候補を新規作成する。作成時の記述子は、現在のユーザーだけに全権を許可した保護 DACL。共有モードは読み取りと削除だけ
3. 内容を書く
4. `preserve` で、拒否条件を先に検査し、所有者を照合し、ストリーム（ファイルハンドル相対で開く）、属性と作成日時（`FileBasicInfo`）、グループ、DACL の順に複製する。DACL は `SetKernelObjectSecurity` で記述子をそのまま設定し、`SE_DACL_AUTO_INHERITED` があれば `SE_DACL_AUTO_INHERIT_REQ` を付ける。最後に候補の契約を読み、基準と完全に一致しなければ失敗する
5. 同期し、各ストアが置換先を再照合する（既存の処理。Settings は DACL も比較対象になった）
6. `publish` で、置換先をディレクトリハンドル相対で開き直して実体を照合し、保持した候補のハンドルから `FileRenameInformationEx`（`REPLACE_IF_EXISTS | POSIX_SEMANTICS`、`RootDirectory` はディレクトリハンドル）で置換する。rename 後、開いておいた置換先のハンドルでリンク数が 0（または削除保留）になったことを確かめる。ハンドルはこの関数を出るときに閉じる
7. 各ストアが公開後に読み直し、内容・実体・契約を照合する（既存の処理）

`windows-sys` に `Wdk_Foundation` の機能を追加しました（`NtCreateFile` と `OBJECT_ATTRIBUTES` に必要）。依存の版と `Cargo.lock` は変わりません。

## 変更したファイルと責務

| ファイル | 責務 |
| --- | --- |
| [Cargo.toml](../../Cargo.toml) | `windows-sys` の `Wdk_Foundation` 機能 |
| [src/safe_file.rs](../../src/safe_file.rs) | 新しいモジュールの宣言。`replace_file` を Unix 専用にし、Windows の `ReplaceFileW` 実装を削除 |
| [src/safe_file/windows_replace.rs](../../src/safe_file/windows_replace.rs)（新規） | 契約の読み取り、候補の作成、メタデータの複製と照合、置換、候補の削除指定、`StagedReplacement` |
| [src/workspace_registry/store/files.rs](../../src/workspace_registry/store/files.rs) | Windows の `FileMetadata` を共通の契約に置換。置換用の候補を共通処理で作成し、`StageHandle` で公開まで保持。`read_dacl` を削除 |
| [src/workspace_registry/store.rs](../../src/workspace_registry/store.rs) | 候補のハンドルを公開処理へ渡す |
| [src/settings_store.rs](../../src/settings_store.rs) | Windows の `MetadataContract` に完全な契約を追加。`stage_windows` でディレクトリハンドルを読込時のファイルに結び付けて候補を準備。置換の段階を `Publication` で表し、テストの差し込み点を全 OS で共通にした |
| [src/safe_file/windows_acl_test_support.rs](../../src/safe_file/windows_acl_test_support.rs)（新規、テスト専用） | テストのディレクトリとファイルにだけ正確な DACL・グループ・属性・作成日時を設定する |
| [src/safe_file/windows_replace/tests.rs](../../src/safe_file/windows_replace/tests.rs)、[src/workspace_registry/store/tests/windows_acl.rs](../../src/workspace_registry/store/tests/windows_acl.rs)、[src/settings_store/tests/windows_tests.rs](../../src/settings_store/tests/windows_tests.rs)（新規） | 回帰テスト |
| [src/workspace_registry/store/tests.rs](../../src/workspace_registry/store/tests.rs)、[launcher_tests.rs](../../src/commands/watch_tui/tests/launcher_tests.rs) | Windows ではテストのルートに `legacy` の DACL を設定する（CI の 8 件をホストに依存せず実行） |
| [src/tui/settings_screen.rs](../../src/tui/settings_screen.rs)、[macos_tests.rs](../../src/settings_store/tests/macos_tests.rs) | 差し込み点の型の変更に合わせたテストの書き換え（期待値は同じ） |

## メタデータ保全の保証範囲

| 項目 | 扱い | 確認したテスト |
| --- | --- | --- |
| DACL、ACE の内容・順序・フラグ、保護・自動継承の状態 | 記述子をそのまま設定し、公開前と公開後に全バイトを照合 | 6 形 × 2 種類の親 × 3 回（3 経路） |
| 実効アクセス権 | 全バイトの一致で保たれる。書き込みで開けるかを実際のアクセス検査で確認 | 同上 |
| 所有者 | 設定しない。候補の所有者と違えば拒否 | 照合関数のテスト（実ファイルは未計測） |
| グループ | 違えば設定し、照合 | `attributes_creation_time_group_and_streams_are_preserved` |
| Hidden・System・Temporary・Offline・`NOT_CONTENT_INDEXED` | 複製し照合 | Hidden・System・`NOT_CONTENT_INDEXED` |
| Archive | 置換自体が設定する変更の印なので比較しない | — |
| Read-only | 拒否（従来も置換に失敗していた） | 3 経路 |
| 作成日時 | 複製し照合 | 3 経路 |
| 名前付きストリーム | 16 本・各 1 MiB まで 64 KiB 単位で複製し、SHA-256 で照合。超えれば拒否 | 複製は 3 経路、上限超過はモジュール |
| NTFS 圧縮・EFS 暗号化・スパースなど設定できない属性 | 拒否 | 圧縮は 3 経路。暗号化は未計測 |
| 整合性ラベル・resource attributes | SACL にエントリがあれば拒否 | Low ラベル（3 経路） |
| 短い名前（8.3）・オブジェクト ID・ハードリンク | 保持しない（`ReplaceFileW` は前 2 つを保持すると記載） | — |
| SACL の監査エントリ | 読むには特権が要るため対象外 | — |

## ステージファイルの安全性

- 作成から最終 DACL の設定まで、候補の DACL は保護された「現在のユーザーのみ」。作成時に記述子を与えるので、継承した DACL で一瞬でも開かれることはない（`candidate_is_owner_only_until_the_baseline_dacl_is_applied`）
- 内容、ストリーム、属性は所有者だけが開ける状態で書く。最終 DACL は最後に設定する
- 最終 DACL の設定から公開までの間、候補は置換先と同じ DACL を持つ。第三者ができることは置換先に対してできることを超えない。候補のハンドルは書き込み共有を許可しないので、第三者は候補を書き込みで開けない（読み取りと削除は置換先と同じ権限の範囲で可能）。公開直前の候補の DACL が基準と全バイト一致し、読み取りと削除だけのファイルなら書き込みで開けないことを、両ストアのテストで確認した
- 公開前の失敗では、Settings は候補のハンドルで削除を指定する。Registry は既存どおり名前を照合してから削除する（結果不明時は復旧用に保全）。最終 DACL が読み取りと削除だけでも候補は残らない（`windows_failure_before_publication_removes_a_candidate_with_the_final_dacl`）
- 公開後に候補・置換先のハンドルは残らない（排他オープンで確認）

## 従来方式からの仕様変更

- 次のファイルは保存を拒否し、元のファイルを変更しない。Settings は `Save Failed`（`BeforeCommit`）、Registry は `BeforePublish`
  - NTFS 圧縮、EFS 暗号化など設定できない属性があるファイル（従来は `ReplaceFileW` が圧縮を保って置換していた）
  - 所有者が現在のユーザーと異なるファイル
  - 整合性ラベルなどの SACL エントリがあるファイル
  - 名前付きストリームが上限を超えるファイル
  - 必要な API に対応しないファイルシステム上のファイル
- 読み取り専用のファイルは従来も失敗していた。Registry の分類は `AfterPublish { Replace, BaselinePresent }` から `BeforePublish` になった
- Settings は DACL・所有者・グループ・作成日時・ストリームの外部変更も `Conflict` として検出する
- 共有モードの扱いは従来と同じ。削除共有を許可したハンドルがあっても保存でき、許可しないハンドルがあれば共有違反で失敗する
- Settings のテスト用差し込み点は `FnOnce(&Path, &Path)` から `FnOnce(Publication)` になった（全 OS）

## 検証結果

### 修正前の実装での新しいテスト（実測）

HEAD のツリーに、テスト用ヘルパーと新しいテストだけを加えて実行しました（差し込み点の型が違う 2 件は旧型に書き換え）。

| 対象 | 失敗 | 成功（既存の正しい動作を固定するテスト） |
| --- | --- | --- |
| CI の 8 件（`legacy` の固定 DACL） | 8 / 8 | — |
| Registry の新規 7 件 | 5（DACL・アクセス権、属性・ストリーム、拒否、公開前の DACL、削除共有） | 2（公開前の DACL 変更の検出、障害注入後の候補の削除） |
| Settings の新規 7 件 | 4（DACL・アクセス権、DACL 変更の検出、拒否、公開前の DACL） | 3（属性・ストリーム、障害注入後の候補の削除、共有） |

同じ HEAD での DACL の形ごとの結果です（`legacy` と `auto-inherited` の親）。

| ファイルの DACL | Settings（修正前） | Registry（修正前） |
| --- | --- | --- |
| 読み取りと削除のみ（非保護・自動継承ビットの有無とも） | `Saved`、書き込み不可 → **可** | エラー、書き込み不可 → **可** |
| 既定（`auto-inherited` の親） | `Saved`、変化なし | 成功、変化なし |
| その他 | `Saved`、DACL が変化 | エラー、DACL が変化 |

### 全回帰（実測、利用者の端末で実行）

`cargo fmt --all -- --check`、`cargo check --locked --all-features`、`cargo clippy --locked --all-targets --all-features`、`cargo build --locked --release`、`git diff --check` は終了コード 0 でした。

| `TEMP` | 親の制御ビット | 単体（成功 / 失敗 / 除外） | 統合テスト | CI の 8 件 | 新規 25 件 |
| --- | --- | --- | --- | --- | --- |
| 通常の `%TEMP%` | `0x9404` | 2252 / 0 / 15 | 成功 | 成功 | 成功 |
| C: の `legacy`（長いパス） | `0x8004` | 2251 / 1 / 15 | 成功 | 成功 | 成功 |
| C: の `auto-inherited` | `0x8404` | 2252 / 0 / 15 | 成功 | 成功 | 成功 |
| D: の `legacy`（長いパス） | `0x8004` | 2251 / 1 / 15 | 成功 | 成功 | 成功 |
| D: の `legacy`（短いパス） | `0x8004` | 2252 / 0 / 15 | 成功 | 成功 | 成功 |

- 長いパスの 2 回の失敗は、どちらも `tui::view::tests::open_source_modal_renders_fixed_languages_current_missing_destination_and_actions`（調査記録の A）。既定の ACL・同じ長さのパスでも失敗し、`legacy` の ACL・短いパスでは成功した（実測）。モーダルが一時ディレクトリの長いパスを末尾で切り、`A.py` が表示されなくなる。ACL とは無関係で、テストのパス長への依存（既存）
- 調査記録の B・C（Contest 配置の `PermissionDenied`）は、短いパスの `legacy` でも再現しなかった
- 新しい clippy の警告はない。HEAD と同じ 13 件（本体）と 13 件（テスト、重複 10 件）で、すべて変更していないファイル
- Claude Code の Bash ツールから実行した全回帰では、別に 8 件が失敗した（コンソールの Ctrl+C を使う 4 件と、C++ の debug ビルド 4 件。後者は `0xC0000139`）。同じ 8 件は同じ環境の HEAD でも失敗し、利用者の端末での実行では成功した。実行環境（コンソールの有無と PATH）による

### `ReplaceFileW` のボリューム依存（実測、設計記録の補足）

同じ ACE・同じ構成の親で、C: では読み取りと削除だけのファイルが書き込み可能になり、D: では DACL が保護に変わった。両方とも NTFS。設計記録の M0 の表で、`%TEMP%` の子（C:）と `target/` 配下の条件（D:）の結果が分かれたのは、ACL ではなくボリュームの違いによる。理由は未特定。新方式はどちらのボリュームでも全バイト一致した。

## 残存する競合可能性

- 置換先の実体の照合と rename の間に、ロックに協調しない書き手が置換先を差し替えた場合、rename は差し替え後のファイルを置き換える。rename 後に、照合したファイルが最後のリンクを失っていないことで検出してエラーを返すが、置換は取り消さない。Registry は読み直しで候補が見える状態として、Settings は公開後のエラーとして報告する
- 同じ間に置換先の内容だけを書き換えられた場合（実体は同じ）は検出できず、その書き込みは失われる。従来の `ReplaceFileW` と同じ範囲
- 最終 DACL の設定から rename までの間に、置換先と同じ権限を持つ第三者が候補の DACL などを変更した場合は、公開前の照合（候補の作成直後と各ストアの再照合の後の rename 前）の後なら検出しない。その第三者は置換先にも同じ変更ができる
- 外部から Registry と候補をすべて削除した場合など、既存の契約が保証範囲外とする競合は変わらない

## 別の安全性調査課題として記録するもの

今回は変更していません。

- 認証 Cookie（[auth.rs](../../src/auth.rs) の `replace_cookie_file_with_hook`）と既存 User Input の保存（[user_input.rs](../../src/user_input.rs) の `StagedFile::replace_with_hook`）は、親から継承した DACL で一時ファイルを作り、cap-std の `rename` で置き換える。保存のたびに、元のファイルに付けた個別の制限は親の既定に戻る。一時ファイルは作成から置換まで親の継承 DACL で読める。Cookie は認証情報なので、状態ディレクトリの DACL が広い環境での露出範囲を確認する必要がある（未調査）

## 未検証事項

- 所有者が現在のユーザーと異なる実ファイル（管理者権限で作成したもの）。拒否するのは照合関数のテストと実装で確認済み
- EFS 暗号化（Home エディションのため作れない）。設定できない属性として拒否する実装
- FAT・exFAT・ReFS・ネットワークドライブでの `FileRenameInformationEx` と POSIX セマンティクス。対応しない場合は拒否する実装だが、実際の状態コードは未確認
- macOS での回帰（下記）
- CI ランナーでの実行（今回は CI 構成を変更していない）
- 停電・強制終了時の耐久性

## macOS で追加の回帰確認が必要な範囲

macOS の置換方式は変えていませんが、次の共通コードと macOS のテストを変更しました。この環境では `aws-lc-sys` の C ビルドのため macOS 向けの型検査もできませんでした。

- [settings_store.rs](../../src/settings_store.rs) の `save_existing_with` の構成と `Publication`（macOS では `safe_file::replace_file` を呼ぶ）、`metadata_contract` の引数
- [settings_store/tests/macos_tests.rs](../../src/settings_store/tests/macos_tests.rs) の差し込み点の書き換え 6 か所
- [workspace_registry/store/files.rs](../../src/workspace_registry/store/files.rs) の `publish` と `StageHandle`（Unix では公開の後に候補のハンドルを閉じる。従来は反復の最後まで保持していた）

macOS で `cargo fmt --all -- --check`、`cargo clippy --locked --all-targets --all-features`、`cargo test --locked --all-features --no-fail-fast`（特に `settings_store`、`workspace_registry`、`tui::settings_screen`）を実行して確認してください。
