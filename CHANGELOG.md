# Changelog

TouchCursorMCP の主な変更履歴です。新しいバージョンから順に記録しています。

## [Unreleased] (`v0.25.1-rc.1`)

### 変更
- `src/` を `core/`（lib クレート：純粋ロジック）・`app/`（bin クレート：Windows 本体）・`bin/`（CLI）へ分離し、役割別のディレクトリ構成へ整理。
- `Cargo.toml` および `src/app/main.rs` の説明文を汎用表現へ更新。
- ドキュメント画像（構成図・マニュアル画面例）を WebP 化し、配布 zip を軽量化（ログタブ画面例のみ PNG 維持）。

## [v0.25.0]

### 変更（リファクタリング）
- `src/win32.rs` の `static mut`（`MONITORS` / `WINDOWS`）を `LPARAM` 経由のローカル `Vec` 渡しへ置換し、プロジェクト内の `static mut` を解消。
- `src/server.rs` を `server/`（`mod.rs`, `oauth.rs`, `mcp.rs`）へ分割。
- `src/tools.rs` をカテゴリ別モジュール `tools/`（`capture`, `pointer`, `keyboard`, `uia_tools`, `overlay_tools`, `misc`）へ分割。
- `src/win32.rs` をドメイン別モジュール `win32/`（`input`, `window`, `capture`, `process`）へ分割。

## [v0.24.1]

### 追加
- **自窓ガード（F14）を全 scope 共通化**: 画面全体共有でも TouchCursorMCP 自身の設定窓・承認ダイアログへのクリックやキー入力を拒否（`EnumWindows` 失敗時はフェイルクローズ、他プロセス窓は `DWMWA_EXTENDED_FRAME_BOUNDS` の可視枠で判定）。
- 持ち主向け HTML マニュアル（`docs/manual.html`）と画面例 12 枚を追加し、配布 zip にマニュアルとスキル一式を同梱。
- `GET /health` で認証済み（公開口の Bearer または標準口の登録鍵署名）のときのみ `name` / `version` / `mode` を返す仕様を追加。`mcp_call.py` / `mcp-call.exe` の `health` も鍵があれば自動署名。

## [v0.24.0]

### 変更・セキュリティ強化
- 無名ゲートトークンを廃止し、名前付きトークン（`tokens[]`）へ一本化。
- OAuth 2.1 のセキュリティを強化：DCR 登録上限 10 枠（拒否時削除・枠枯渇ログ）、拒否後 60 秒クールダウン、承認ダイアログへの `redirect_uri` 全文・自己申告注記・接続元 IP 表示、`Host` ヘッダ検証、`/oauth/*` と `/.well-known/*` の CORS 対応、`/mcp` の `Origin` 拒否維持。
- 公開口の未認証経路における `X-Signature` による本文上限バイパス対策、`valid_redirect` 厳格化、`set_write_timeout` 設定、`AUTHORIZE_BUSY` の `Drop` ガード化。

## [v0.23.0]

### 追加・変更
- ホットキータブを「操作」タブ（操作盤）へ刷新し先頭・既定タブに配置。各操作行のツリー表示、トレイメニューへの項目写し、× ボタンでのトレイ常駐を追加。
- ホットキーを共有状態にかかわらず常時登録へ変更し、入力待ちバナーと `crash.log` を追加。
- プレビュー用のドット枠を全タブで常時表示（非表示・最小化時は隠蔽）。

### 修正
- ホットキー登録状態管理（`HOTKEY_REGISTERED`）を `BTreeSet` 化し、配列境界外 panic を解消。

## [v0.22.0]

### 追加・変更
- ホットキー設定用のタブを追加。
- 共有タブのレイアウトを再配置し、共有中でも「範囲選択」を選び直せるように変更。
- 吹き出し・ピン・強調枠の色と太さをプレビュー付きで変更できる「色の設定」ウィンドウを追加。

## [v0.21.0] - [v0.21.1]

### 追加
- **逆コールアウト（ピン留め）と `get_pins` ツール**: 持ち主が共有範囲上に点／矩形ピンを置き（最大 8 件）、ドラッグ移動・再撮影に対応。
- 全ツール応答の `structuredContent` へ `scope_epoch`（範囲世代番号）を付与。
- 吹き出し（`callout`）を無期限デフォルト化し、× ボタンとドラッグ移動に対応。

### 修正
- `scope_rect` の自己デッドロック修正、`callout_in_capture` 切替の即時反映。

## [v0.20.0] - [v0.20.1]

### 追加
- **OAuth 2.1 対応**（Discovery / DCR / PKCE / 承認ダイアログ）。
- 公開タブに名前付きトークンの発行・一覧・クリップボードコピー・削除 UI を追加（平文は画面非表示）。

### 修正
- トークンコピー猶予のカウントダウン満了時デッドロックを修正。

## [v0.19.0] - [v0.19.4]

### 追加・変更
- 公開口での Bearer 単体認証を整理し、名前付き Bearer トークンと吹き出しの呼び出し元ラベル表示（1 人 1 個制御）を追加。
- 認証タブから待ち受け IP・ポートを編集可能に。
- `callout` で UIA 要素名による位置指定に対応。
- UIA タブのチェックボックスを階層表示へ整理。

## [v0.18.0]

### 追加
- **`callout` ツール（F9）**: 入力注入を行わず画面上に強調枠と吹き出しを表示。色・地色・文字色設定とキャプチャ含める切替を追加。
- MCP Streamable HTTP 仕上げ（`protocolVersion` ネゴシエーション、`GET`/`DELETE /mcp` の 405 応答、`Origin` 検証）。
- `--stdio` モード（stdio プロキシ）を追加。

## [v0.17.0]

### 追加・変更
- 認証台帳を `TouchCursorMCP.json` へ分離し、OpenSSH 公開鍵の手動登録 UI を追加。
- 「公開」タブを新設し、現在状態の表示と再起動ボタンを追加。
- **`ui_text` ツール（F5）**: UI Automation の `TextPattern` / `ValuePattern` から本文を取得（パスワード欄は拒否、本文はログ非記録）。
- `ComCtl32 v6` マニフェスト適用と各種 UI レイアウト・テーマ調整。

## [v0.16.0]

### 追加
- **`wait_for` ツール（F3）**: 指定タイトルの窓の出現・消滅をサーバー側で待機。
- **クリップボード読み書き（F4）**: オプトイン許可制の `clipboard_read` / `clipboard_write`。
- **共有枠フラッシュ（F1）**: 撮影時のフェード表示と拒否時の 2 回点滅。
- **物理キルスイッチ（F2）**: 非常停止ホットキー（既定 `Shift+F1`）とキー設定 UI。
- アップデート確認で RC 版を対象に含める設定（Atom フィード利用）を追加。

## [v0.15.0] - [v0.15.2]

### 追加・変更
- **Funnel 用公開口（`127.0.0.1:8378`）** を導入。
- Win32 FFI を `windows` クレートへ段階移行し、`subtle`（定数時間比較）と `httparse`（厳格な HTTP パース）を導入。
- 状態連動のトレイアイコン動的合成と exe アイコン埋め込み（`build.rs` + `winresource`）を実装。
- Windows サブシステム化＋`AllocConsole` / `FreeConsole` により起動時コンソール表示問題を根治（`v0.15.1`）。
- ビルド設定に LTO / `strip` を追加し、`picker.rs` をモジュール分割（`v0.15.2`）。

### セキュリティ・堅牢化
- Slowloris 対策のリクエスト全体絶対締切、ログの非同期キュー化＋拒否ログのレート制限、`type_text` / `key` の scope 強制と OS 脱出ショートカット禁止、共有停止時の押下中ボタン自動解放と範囲外 `mouse_up` 移動禁止、`ui_invoke` のタイムアウト後キャンセル、設定ファイルの一時ファイル経由＋排他ロック書き戻しを実装。

## [v0.13.0] - [v0.14.1]

### 追加・変更
- UI Automation を `region`（範囲選択）scope でも利用可能に（要素の中心が共有矩形内のものだけを対象とする中心ルールを導入）。
- 最小化窓モデルを導入し、`ui_invoke` に `move` / `restore` アクションと「最小化中の窓を前面に移動可能にする」オプトイン許可を追加。

## [v0.12.0]

### 追加
- **単独常駐モード（Standalone）**: TouchCursor を経由せず単体起動・トレイ常駐に対応（お供モードも維持）。
- GitHub Releases からの自動アップデート確認・更新機能を追加。

## [v0.9.0] - [v0.11.7]

### 追加・変更
- ピッカーに「ログ」タブ（`v0.10.0`）と「UIA」タブ（`v0.11.0`）、コンソール表示切替・最小化ボタン・テーマ統一（`v0.9.0`）を追加。
- `type_text` のログ文字数省略と `secure` パラメータを追加（`v0.11.5`）。
- `main.rs` の初回モジュール分割を実施（`v0.11.6`）。

## [v0.8.0]

### 追加
- **UI Automation（UIA）対応**: `ui_list`、`ui_detail`、`ui_invoke`（`invoke` / `toggle` / `expand` / `collapse` / `select` / `set_value`）を、読取・操作の二段階オプトイン制で追加。

## [v0.6.0] - [v0.7.0]

### 追加
- 部分キャプチャ（`screenshot` / `screenshot_window` の `{x, y, w, h}`）と連続入力ツール `batch`（`v0.6.0`）。
- ポインタ操作ツールの窓内相対座標指定（`hwnd` / `title_contains`）と、前回共有範囲の記憶・オプトイン自動開始（`v0.7.0`）。

## [v0.4.0] - [v0.5.1]

### 追加・変更
- 1MB 本文上限・10 秒タイムアウト・署名リプレイキャッシュ（300 秒）・拒否後 60 秒ペアリングクールダウン・鍵一覧／削除 UI を実装。
- `drag`、`mouse_down`、`mouse_up`、`activate_window`、押下中ボタン解放例外経路、プレビュー用ドット枠を追加。
- ピッカーのタブ化（共有／ペアリング・鍵）、`ime_status`・IME 切替キー、`type_text` の文字単位ペーシングと `SendInput` 検証を追加。
- 共有枠の色・太さのカスタマイズと `SetWindowRgn` によるドット枠描画を実装（`v0.5.0`〜`v0.5.1`）。

## [v0.1.0] - [v0.3.0]

### 追加
- **v0.1.0**: 初期リリース。Ed25519 署名付き HTTP JSON-RPC による基本 8 ツール（`screenshot` / `list_windows` / `screenshot_window` / `click` / `mouse_move` / `scroll` / `type_text` / `key`）、`mcp-call` クライアント、OpenSSH 鍵対応、ピッカー窓による共有開始、TouchCursor 親プロセスお供連携。
- **v0.2.0〜v0.2.1**: Bluetooth 風 6 桁コードペアリング、Per-Monitor V2 DPI 対応、赤い共有枠オーバーレイ、時刻つきログ。
- **v0.3.0**: 共有範囲に「範囲選択（矩形）」と「モニタ」を追加し、4 種の scope を確立。
