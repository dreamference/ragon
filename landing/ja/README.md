<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# Anthropic や OpenAI に並ぶ AI を、自分のハードウェアで。

Ragon は、ターミナルでも専用ウィンドウを持つアプリでも使える、コーディングエージェント兼チャットアシスタントです。プロジェクトを読み込み、編集し、テストを実行します。モデルは「ノード」と呼ばれる、自分がコントロールできるコンピュータ上で動作します。ノード本体で作業することも、ネットワーク上の別のコンピュータから接続することもできます。

これは、DGX Spark、AMD Ryzen AI Max+ 395 搭載 PC、Apple silicon 搭載コンピュータを所有している、または使う予定があり、自分のコードをクラウドに送信したくない開発者のためのものです。

[**インストール**](#install) | [**GitHub で Ragon にスターを付ける**](https://github.com/dreamference/ragon)

## Ragon を選ぶ理由

- **クラウドアカウントは不要です。** サインインする先は、自分のノードです。トークン単位の料金も、利用状況のテレメトリもありません。詳しくは[プライバシーの詳細](https://ragon.dreamference.ai/docs/reference/privacy/)をご覧ください。
- **Web 検索は任意です。** 自分自身かエージェントが検索を要求すると、クエリが検索エンジンへ送られます。このクエリには、プロジェクトのテキストが含まれることがあります。
- **エージェントが実行するコマンドのネットワークを遮断できます。** Linux では `/airgapped on` と入力します。macOS では、ターミナルで `ragon airgapped default on` を実行してから、Ragon を再起動します。
- **接続先を確認できます。** `strace` がインストールされた Linux ノードでは、`ragon-admin audit egress` によって、テストセッションがどのネットワーク接続先にアクセスしたかを確認できます。
- **オープンソースで、モデルの重みも無料です。** Ragon は AGPL v3 でライセンスされています。デフォルトのモデルは Qwen3.8-27B で、重みは無料でダウンロードできます。

<a name="install"></a>
## インストール

モデルを実行するには、以下からノードを選んでください。すでにノードをお持ちの場合は、クライアントのコマンドへ進んでください。ノードでは 44 GB の空きディスク容量を見込んでおいてください。Linux または macOS のノードは、モデルの重みを約 20 GB ダウンロードします。

ノードのセットアップには管理者権限が必要です。先に [Linux と macOS のインストーラ](https://github.com/dreamference/ragon/releases/latest/download/install.sh)を読んでおくこともできます。

### ノード：DGX Spark または互換性のある 128 GB システム

DGX Spark では、DGX OS 7、または Docker と NVIDIA Container Toolkit を組み合わせたサポート対象の Ubuntu 24.04 を使用してください。Ubuntu 24.04 を実行する 128 GB の AMD Ryzen AI Max+ 395 搭載 PC では、同じコマンドを実行する前に、[AMD セットアップガイド](https://ragon.dreamference.ai/docs/nodes/amd-linux/)に従ってグラフィックスメモリを確保し、カーネルと Docker Engine を確認してください。

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

インストーラがサーバの起動を報告したら、プロジェクトのディレクトリでターミナルを開いて `ragon` を実行します。

```bash
cd your-project && ragon
```

マシンがノードの要件を満たさない場合、インストーラはクライアントのみをインストールできます。そのため、インストーラのサマリーを確認してください。

### ノード：M5 以降を搭載した Apple silicon コンピュータ

macOS 27.2 以降と、Apple Command Line Tools（`xcode-select --install`）が必要です。手順をプレビューするには、`--dry-run` を `--role node` の後に追加してください。

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### ノード：AMD Ryzen AI Max+ 395 搭載の Windows 11（64 GB 以上）

未署名のプレビュー版です。Smart App Control をオフにしておく必要があります。管理者として開いた PowerShell で実行してください。新規の Windows ノードは、Linux の Ragon ノードからモデルの重みを取得します（[Windows ノードガイド](https://ragon.dreamference.ai/docs/nodes/windows/)）。

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### クライアント：Linux または macOS

対応環境は Linux（x86-64 または Arm64）、または macOS 12 以降です。

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### クライアント：Windows 11

未署名のプレビュー版です。Smart App Control をオフにしておく必要があります。

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

詳しくは、[マシンの要件](https://ragon.dreamference.ai/docs/get-started/system-requirements/)と[インストールガイド](https://ragon.dreamference.ai/docs/get-started/installation/)をご覧ください。

## 実測速度

| マシン | 生成速度 | 読み込み速度（32K トークンのプロンプト） | 測定日 | 手法 |
|---|---|---|---|---|
| NVIDIA DGX Spark（128 GB） | 68.2 tok/s | 約 2190 tok/s | 2026-11-21 | [手法](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max（128 GB） | 80.6 tok/s | 934 tok/s | 2026-11-30 | [手法](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro（64 GB） | 45.6 tok/s | 434 tok/s | 2026-11-23 | [手法](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| AMD Ryzen AI Max+ 395 搭載マシン上の Windows 11（128 GB） | 38 tok/s | 508 tok/s | 2026-11-30 | [手法](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| AMD Ryzen AI Max+ 395 搭載マシン上の Linux（128 GB） | 38.1 tok/s | 450 tok/s | 2026-12-04 | [手法](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

生成速度は、毎秒生成されるトークン数です。読み込み速度は、モデルがプロンプトをどれだけ速く処理できるかを示します。各手法のリンク先には、そのマシンで実行したワークロードの内容が記載されています。

## できること

- **ターミナルエージェント。** サンドボックスと承認の設定に従って、ファイルを編集し、コマンドとテストを実行します。モデルは最大 262144 トークンのコンテキストに対応しています。セッションで実際に使える量は、ノードの設定によって異なります。
- **Night Shift。** Linux ノードで有効にしてから、`/night add` でタスクをキューに入れます。ローカルの各タスクは、レビューしてマージするためのブランチを残します。
- **チャットと画像。** 128 GB の DGX Spark は、[2026-11-30 のテスト](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md)で 10 件の会話を同時に処理しました。モデルへの画像入力は DGX Spark で動作します。AMD と Apple silicon のノードで扱えるのは、テキストとコードです。
- **自分のスキル。** Ragon は、Claude Code、Gemini CLI、OpenClaw、Hermes の `SKILL.md` の指示のうち、対象となるものを読み込みます。`ragon skill list` で、どれが利用できるかを確認できます。

## GitHub で Ragon にスターを付ける

ハードウェアの準備ができたときに Ragon をすぐに見つけられるよう、今のうちに [dreamference/ragon](https://github.com/dreamference/ragon) を開いて **Star** を選択してください。

[Ragon は何も送信しません](https://ragon.dreamference.ai/ja/privacy/)

---

NVIDIA、DGX、DGX Spark は NVIDIA Corporation の商標です。AMD と Ryzen は Advanced Micro Devices, Inc. の商標です。Apple、Mac、macOS は Apple Inc. の商標です。Windows は Microsoft Corporation の商標です。Ragon はこれらのいずれの企業とも提携しておらず、いずれの企業からも推奨を受けていません。
