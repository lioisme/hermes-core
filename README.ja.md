# Hermes Core

AI / トークンゲートウェイ向けの再利用可能な Rust 基盤。ルーティングアルゴリズム、
ドライバー契約、プロトコル変換、モデルメタデータ解析、整数価格演算、汎用統計を提供します。
統合はコンパイル時に行われ、本ライブラリはゲートウェイサービスを実行せず、特定アプリの
データベース・認証・商業ポリシーも要求しません。

ワークスペースは **14 crate** —— 13 の機能 crate と `hermes-core-kit` ファサードで構成されます。
[ドメイン一覧](docs/DOMAIN_INVENTORY.md) は各公開モジュールの機能、
[アーキテクチャ](docs/ARCHITECTURE.md) は所有権と受け入れ基準、
[統合](docs/INTEGRATION.md) は対応するインポートパスと互換境界を説明します。

## パッケージ

| パッケージ | 責務 |
|---|---|
| `hermes-core-primitives` | 時間、金額換算、暗号、ネットワーク識別、レート制限、VLESS プロキシリンク解析/コーデックとプロキシヘルパー |
| `hermes-core-ai-lexicon` | 共有 AI 用語とモデルファミリー語彙 |
| `hermes-core-data` | 呼び出し側 SQL のための方言中立クエリ原語（フィルタ、バインド、ページング）、epoch と結果スカラー型 |
| `hermes-core-pricing` | トークン計量、整数コスト、丸め、汎用レート換算 |
| `hermes-core-routing` | 候補順序、試行計画、容量、ヘルス、再試行、再マッチ判断 |
| `hermes-core-usage` | 標準ライブラリのみのトークン/結果/時間サマリー |
| `hermes-core-modelcatalog` | 型付き外部モデル事実とソースパーサー |
| `hermes-core-drivers` | ドライバー/認可契約、正規 wire 型、伝送ポリシー、SSE 解析 |
| `hermes-core-protocol-openai-completions` | OpenAI Chat Completions アダプター |
| `hermes-core-protocol-openai-responses` | OpenAI Responses アダプターと入口変換 |
| `hermes-core-protocol-anthropic-messages` | Anthropic Messages アダプターと入口変換 |
| `hermes-core-protocol-gemini` | Gemini 公開 `generateContent` 変換 |
| `hermes-core-driver-support` | 再利用可能なベンダー足場、上流認可、上流残高照会 |
| `hermes-core-kit` | 機能 crate の再エクスポートファサード。追加の編成なし |

## コンパイル時統合

ローカルチェックアウトでは、消費プロジェクトのマニフェストでファサードを宣言します：

```toml
[dependencies]
hermes-core-kit = { path = "../hermes-core/rust/kit" }
```

`hermes_core_kit::{routing, usage}` を使うか、個別の機能 crate に直接依存します。
ファサードの[ソース例](rust/kit/src/lib.rs)は候補順序と統計を示し、Cargo doctest で
検証されます。

path 依存は指定位置のソースチェックアウトを要求し、registry 公開を意味しません。
候補データ、HTTP クライアント、メモリ内資格情報、永続化、認可、アプリケーションポリシーは
消費側が提供します。

## 開発と検証

Rust **1.96.0** を `rust-toolchain.toml` で固定。Node.js は境界ツールのみに必要です。
隣接アプリのチェックアウトやフロントエンドビルドは不要です。

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -j 2 -- -D warnings
cargo test --workspace -j 2
node tools/boundary/check.mjs .
node --test tools/boundary/check.test.mjs
```

## ドキュメント

- [アーキテクチャ](docs/ARCHITECTURE.md)
- [ドメイン一覧](docs/DOMAIN_INVENTORY.md)
- [統合](docs/INTEGRATION.md)

## ライセンス

**AGPL-3.0-only**。[LICENSE](LICENSE) を参照してください。ネットワーク利用者はプロジェクトリポジトリで対応ソースを取得できます。この変更前の版は MIT OR Apache-2.0 で提供されます。
