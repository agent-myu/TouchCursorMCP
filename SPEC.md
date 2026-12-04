# TouchCursorMCP 仕様 (v0.2.0)

TouchCursor とは別プロジェクトの拡張。myu（AI）がこの PC を画面を見ながら
操作するための橋。設計の経緯は TouchCursor ゴール側の
「TouchCursor-MCP構想.md」が正。

## 役割分担
- このアプリ：目（キャプチャ）と手（入力注入）と口（HTTP の命令受け付け）
- 判断：myu 側
- TouchCursor 本体：タッチパッド専用のまま。ネットの口は持たない

## 起動と共有の開始
- 起動すると「共有の設定」窓が出る。持ち主が範囲（画面全体／
  ウィンドウのみ＋窓の選択）を選んで「共有を開始」を押すまで、
  ツールはすべて拒否される。窓の「共有を止める」か窓を閉じると終わる
- 範囲は共有の設定ウィンドウで毎回選ぶ（初期選択は画面全体。ini に scope は無い）

## 起動の流れ
- ini (TouchCursorMCP.ini) はブリッジ自身の記録で、無ければ既定を
  書いてそのまま起動する（初回でもメモ帳は開かず、終了もしない）。
  持ち主が ini を手で編集することは通常ない
- 鍵の登録はペアリングで行う（下記）。authorized_keys は承認時に
  ブリッジが ini へ書き戻す

## TouchCursor との関係
- 前提：TouchCursor から起動されること。親プロセスが TouchCursor.exe
  でなければ、案内を出して起動しない（単独では意味がないため）
- 親 (TouchCursor) が終わればブリッジも終わる。逆にブリッジが
  終われば、TC は子プロセスの終了を見て通常に戻る。連携にファイルは
  使わない（旧版の mcp-active ハートビートは廃止）
- MCP中 の表示と「MCPを終了」（= ブリッジの kill）は TC 側が持つ

## 命令口
- HTTP で JSON-RPC 2.0 (MCP の streamable HTTP の最小サブセット)
  - POST /mcp … initialize / ping / tools/list / tools/call（署名必須）
  - POST /mcp … pair_request / pair_status（ペアリング用、認証なし）
  - GET /health … 認証なしの生存確認のみ
- 待ち受けは ini の bind / port（既定 0.0.0.0:8377）。
  Tailscale 経由で使うときは bind を tailnet のアドレスにすると
  待ち受けを tailnet だけに絞れる

## 認証（SSH の公開鍵方式と同じ発想）
- ini の authorized_keys に許可する Ed25519 公開鍵を列挙。形式は
  生の base64 でも、OpenSSH の公開鍵行（ssh-ed25519 AAAA...）でもよい
- リクエストは X-Key-Id（公開鍵そのもの）と X-Signature ヘッダで署名：
  署名対象は「UNIX時刻 \n メソッド \n パス \n 本文のSHA-256」。
  時刻が ±120 秒を外れたら拒否（リプレイ対策）
- 鍵の登録はペアリング（下記）で行う。手で ini を編集して追加する
  こともできる
- クライアント (mcp-call) は OpenSSH 秘密鍵 (ssh-keygen の既存鍵、
  暗号化なし) をそのまま使える。パスフレーズ付き鍵やハードウェア鍵は
  鍵に触らない ssh-agent 経由が本筋で、将来対応

## ペアリング（初回の鍵登録、Bluetooth 式 TOFU）
- クライアントが `pair_request`（name / public_key / nonce=16 バイト）
  を送ると、ブリッジはサーバ nonce を引き、両側で同じ 6 桁コードを
  計算して、PC の画面にダイアログを出す：
  「<name> がペアリングを求めています。コード: NNNNNN」［許可］［拒否］
- コードは SHA-256(クライアント公開鍵 || クライアント nonce ||
  サーバ nonce) の先頭 4 バイト (BE) を 1,000,000 で割った余り。
  持ち主は接続側に表示されたコードと一致するか見比べてから許可する
  ので、途中で鍵がすり替わっていれば数字が合わずに気付ける
- 受け付け条件：authorized_keys が空のとき（初回）、または持ち主が
  共有の設定ウィンドウの「ペアリングを受け付ける」を押してから
  120 秒の間だけ。それ以外は pair_request をエラーで返す
- 保留中の要求は 1 件だけ（2 件目は busy エラー）。有効期限は
  120 秒で、期限切れ・拒否・ダイアログを閉じる操作はいずれも不成立
- 許可されると、ブリッジが公開鍵を authorized_keys に正規化して
  追加し、ini に書き戻す。以後は署名認証がそのまま使える。
  成功したら受付は自動で閉じる
- 状態確認は `pair_status`（pairing_id を渡す）：
  pending / approved / denied / expired

## ツール
- screenshot … 全画面。max_width で縮小、形式は jpeg/png
- list_windows … 見えているトップレベルウィンドウの題名と矩形
- screenshot_window … hwnd か題名の一部で指定した窓の切り抜き
  （画面 DC からの矩形キャプチャ。隠れている部分はそのまま映る）
- click / mouse_move / scroll … スクリーン座標で注入
- type_text … Unicode 文字列の入力
- key … "ctrl+l" "enter" "alt+tab" のようなキー指定

## 公開範囲（scope）
- screen … 画面全体を見せる/触れる
- window … 共有に選んだ窓だけ。screenshot はその窓を撮り、
  screenshot_window もその窓以外は拒否、範囲外の click も拒否する
- 共有中であることは、子プロセスの生存を見ている TouchCursor が「MCP中」として表示する

## 呼び出しクライアント (mcp-call.exe)
同じ zip に入っている小さなクライアント。ブリッジと同じフォルダに置く。
- `mcp-call pair` … 初回の鍵登録。鍵ファイルが無ければ作り、
  ペアリングを要求してコードを表示する。PC 側で許可されると、
  登録された鍵で tools/list を呼んで疎通まで確認する
- `mcp-call gen-key` … 鍵を新しく作り (mcp-call.key)、公開鍵を表示する
- `mcp-call health` / `mcp-call list_windows` / `mcp-call screenshot`
  など。screenshot 系の結果は画像ファイル (shot-*.jpg) にも保存する
- 署名はブリッジと同じ Ed25519 方式。鍵ファイルは 32 バイトの seed

## 転送画像
- 全体像は縮小＋JPEG（品質 80）が既定。読むための切り抜きは
  原寸寄り＋PNG も選べる（ツールの format 引数）
