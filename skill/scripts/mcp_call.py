#!/usr/bin/env python3
"""TouchCursorMCP をエージェント側から呼ぶクライアント。

使い方:
  mcp_call.py health
  mcp_call.py pair [{"name":"<your agent name>"}]
  mcp_call.py list_windows
  mcp_call.py screenshot
  mcp_call.py screenshot_window '{"title_contains":"メモ帳"}'
  mcp_call.py click '{"x":100,"y":200}'
  mcp_call.py type_text '{"text":"..."}'
  mcp_call.py key '{"keys":"ctrl+l"}'

接続先は --url か環境変数 TCMCP_URL (既定 http://127.0.0.1:8377/mcp)。
http_proxy / https_proxy 環境変数があればそれを尊重する
(tailnet の 100.x 宛てはトンネルプロキシ経由でないと届かない環境向け)。
鍵は --key-file で指定でき、既定は ~/.ssh/mcp_ed25519_seed。
読める形式は、生 32 バイト、その base64、OpenSSH 秘密鍵
(ssh-ed25519、無暗号) のいずれか。
依存は標準ライブラリのみ: Ed25519 は純 Python 実装 (RFC 8032、
nyans の tc_mcp.py 由来) なので PyNaCl は不要。
pair は初回の鍵登録: TouchCursorMCPに要求を送り、コードを表示するので、
PC の画面のコードと一致を確認して「許可」を押してもらう。
screenshot 系は画像を ~/workspace/touchcursor-mcp-shots/ に保存し、
そのパスを表示する (エージェントはそれを読んで画面を見る)。
保存した画像がたまったら (100 件以上または 50MB 以上)、保存のたびに
蓄積を知らせる notice を出すので、ユーザーに古いものを消してよいか
尋ねること。自動では消さない。断られたらしばらく再通知しない
(目安は .pileup_notice に記録する)。
"""
import base64
import hashlib
import json
import os
import struct
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

SEED_PATH = os.path.expanduser("~/.ssh/mcp_ed25519_seed")
SHOTS_DIR = os.path.expanduser("~/workspace/touchcursor-mcp-shots")

# 公開口 (標準MCPクライアント用。serve/funnel の転送先) へ接続するときのゲートトークン。
# 正規の渡し方は環境変数 TCMCP_GATE_TOKEN (コマンドライン引数は
# プロセス一覧やシェル履歴に平文で残るため、--gate-token は
# 非推奨)。標準口では使わない (付けてもサーバは無視する)
GATE_TOKEN = os.environ.get("TCMCP_GATE_TOKEN", "")


def _add_gate(req: urllib.request.Request) -> None:
    if GATE_TOKEN:
        req.add_header("X-Gate-Token", GATE_TOKEN)


def _check_gate_url(url: str) -> None:
    """ゲートトークンを平文で遠くへ送らないための安全弁。

    トークンが設定されているとき、接続先が https か
    loopback の http でなければ、送信前にエラーで止める
    """
    if not GATE_TOKEN:
        return
    p = urllib.parse.urlparse(url)
    if p.scheme == "https":
        return
    if p.scheme == "http" and p.hostname in ("127.0.0.1", "localhost", "::1"):
        return
    sys.exit(
        "refusing to send the gate token to a non-https, non-loopback URL: "
        f"{url} (use https, or a loopback URL such as the public port behind serve/funnel)"
    )

# ---------------- 純 Python Ed25519 (RFC 8032、tc_mcp.py 由来) ----------------
_b = 256
_q = 2**255 - 19
_l = 2**252 + 27742317777372353535851937790883648493


def _H(m):
    return hashlib.sha512(m).digest()


def _inv(x):
    return pow(x, _q - 2, _q)


_d = -121665 * _inv(121666) % _q
_I = pow(2, (_q - 1) // 4, _q)


def _xrecover(y):
    xx = (y * y - 1) * _inv(_d * y * y + 1)
    x = pow(xx, (_q + 3) // 8, _q)
    if (x * x - xx) % _q != 0:
        x = (x * _I) % _q
    if x % 2 != 0:
        x = _q - x
    return x


_By = 4 * _inv(5) % _q
_Bx = _xrecover(_By)
_B = [_Bx % _q, _By % _q]


def _edwards(P, Q):
    x1, y1 = P
    x2, y2 = Q
    return [
        (x1 * y2 + x2 * y1) * _inv(1 + _d * x1 * x2 * y1 * y2) % _q,
        (y1 * y2 + x1 * x2) * _inv(1 - _d * x1 * x2 * y1 * y2) % _q,
    ]


def _scalarmult(P, e):
    if e == 0:
        return [0, 1]
    Q = _scalarmult(P, e // 2)
    Q = _edwards(Q, Q)
    if e & 1:
        Q = _edwards(Q, P)
    return Q


def _encodeint(y):
    bits = [(y >> i) & 1 for i in range(_b)]
    return bytes([sum([bits[i * 8 + j] << j for j in range(8)]) for i in range(_b // 8)])


def _encodepoint(P):
    x, y = P
    bits = [(y >> i) & 1 for i in range(_b - 1)] + [x & 1]
    return bytes([sum([bits[i * 8 + j] << j for j in range(8)]) for i in range(_b // 8)])


def _bit(h, i):
    return (h[i // 8] >> (i % 8)) & 1


def _publickey(seed32):
    h = _H(seed32)
    a = 2 ** (_b - 2) + sum(2**i * _bit(h, i) for i in range(3, _b - 2))
    A = _scalarmult(_B, a)
    return _encodepoint(A), a, h


def ed25519_public_key(seed32: bytes) -> bytes:
    return _publickey(seed32)[0]


def ed25519_sign(seed32: bytes, msg: bytes) -> bytes:
    pk, a, h = _publickey(seed32)
    r = int.from_bytes(_H(h[_b // 8 : _b // 4] + msg), "little") % _l
    R = _scalarmult(_B, r)
    S = (r + int.from_bytes(_H(_encodepoint(R) + pk + msg), "little") * a) % _l
    return _encodepoint(R) + _encodeint(S)


# ---------------- 鍵の読み込み (auth.rs の受理形式に合わせる) ----------------
def _ssh_reader(buf):
    def read_bytes(p):
        if p + 4 > len(buf):
            raise ValueError("truncated")
        ln = struct.unpack(">I", buf[p : p + 4])[0]
        p += 4
        if p + ln > len(buf):
            raise ValueError("truncated")
        return buf[p : p + ln], p + ln

    def read_u32(p):
        if p + 4 > len(buf):
            raise ValueError("truncated")
        return struct.unpack(">I", buf[p : p + 4])[0], p + 4

    return read_bytes, read_u32


def parse_openssh_private_key(text: str) -> bytes:
    begin = "-----BEGIN OPENSSH PRIVATE KEY-----"
    end = "-----END OPENSSH PRIVATE KEY-----"
    s = text.find(begin)
    e = text.find(end)
    if s < 0 or e < 0:
        raise ValueError("not an OpenSSH private key")
    b64 = "".join(text[s + len(begin) : e].split())
    raw = base64.b64decode(b64)
    magic = b"openssh-key-v1\x00"
    if not raw.startswith(magic):
        raise ValueError("not an OpenSSH private key")
    rb, ru = _ssh_reader(raw)
    pos = len(magic)
    cipher, pos = rb(pos)
    if cipher != b"none":
        raise ValueError("encrypted OpenSSH keys are not supported")
    _kdf, pos = rb(pos)
    _kdfopt, pos = rb(pos)
    nkeys, pos = ru(pos)
    if nkeys != 1:
        raise ValueError("expected exactly one key")
    _pubsec, pos = rb(pos)
    privsec, pos = rb(pos)
    pb, pu = _ssh_reader(privsec)
    p = 0
    c1, p = pu(p)
    c2, p = pu(p)
    if c1 != c2:
        raise ValueError("corrupt key file")
    typ, p = pb(p)
    if typ != b"ssh-ed25519":
        raise ValueError("only ssh-ed25519 keys are supported")
    _pub, p = pb(p)
    priv, p = pb(p)
    if len(priv) != 64:
        raise ValueError("unexpected ed25519 private key length")
    return priv[:32]


def load_seed(path: str) -> bytes:
    try:
        raw = open(path, "rb").read()
    except OSError as e:
        sys.exit(f"cannot read key file {path}: {e}")
    if len(raw) == 32:
        return raw
    text = raw.decode("utf-8", "replace").strip()
    try:
        if "-----BEGIN OPENSSH PRIVATE KEY-----" in text:
            return parse_openssh_private_key(text)
        dec = base64.b64decode(text)
    except ValueError as e:
        sys.exit(f"bad key in {path}: {e}")
    if len(dec) != 32:
        sys.exit(f"bad seed in {path}")
    return dec


# ---------------- HTTP / RPC ----------------
# http_proxy / https_proxy 環境変数を尊重する opener (no_proxy も urllib が見る)
_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler())


def _open(req, timeout):
    try:
        with _OPENER.open(req, timeout=timeout) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as e:
        sys.exit(f"HTTP {e.code}: {e.read().decode('utf-8', 'replace')}")
    except urllib.error.URLError as e:
        sys.exit(f"connection failed: {e.reason}")
    except Exception as e:  # noqa: BLE001 - health と同じく素通しで報告する
        sys.exit(f"connection failed: {e}")


def _rpc_body(method: str, params: dict) -> bytes:
    return json.dumps(
        {"jsonrpc": "2.0", "id": int(time.time()), "method": method, "params": params},
        separators=(",", ":"),
        ensure_ascii=False,
    ).encode("utf-8")


def signed_rpc(url: str, method: str, params: dict, seed: bytes) -> dict:
    body = _rpc_body(method, params)
    pub = ed25519_public_key(seed)
    ts = int(time.time())
    payload = f"{ts}\nPOST\n/mcp\n{hashlib.sha256(body).hexdigest()}".encode()
    sig = ed25519_sign(seed, payload)
    req = urllib.request.Request(url, data=body, method="POST")
    req.add_header("Content-Type", "application/json")
    req.add_header("X-Key-Id", base64.b64encode(pub).decode())
    req.add_header("X-Signature", base64.b64encode(sig).decode())
    req.add_header("X-Timestamp", str(ts))
    _add_gate(req)
    _status, data = _open(req, timeout=30)
    return json.loads(data.decode("utf-8"))


def unsigned_rpc(url: str, method: str, params: dict) -> dict:
    body = _rpc_body(method, params)
    req = urllib.request.Request(url, data=body, method="POST")
    req.add_header("Content-Type", "application/json")
    _add_gate(req)
    _status, data = _open(req, timeout=30)
    return json.loads(data.decode("utf-8"))


def call(url: str, tool: str, args: dict, seed: bytes) -> dict:
    return signed_rpc(url, "tools/call", {"name": tool, "arguments": args}, seed)


def pairing_code(pub: bytes, client_nonce: bytes, server_nonce: bytes) -> str:
    digest = hashlib.sha256(pub + client_nonce + server_nonce).digest()
    return f"{int.from_bytes(digest[:4], 'big') % 1_000_000:06d}"


def cmd_pair(url: str, name: str, seed: bytes) -> None:
    pub = ed25519_public_key(seed)
    nonce = os.urandom(16)
    res = unsigned_rpc(
        url,
        "pair_request",
        {
            "name": name,
            "public_key": base64.b64encode(pub).decode(),
            "nonce": base64.b64encode(nonce).decode(),
        },
    )
    if "error" in res:
        sys.exit(f"pair_request failed: {res['error']}")
    result = res["result"]
    server_nonce = base64.b64decode(result["server_nonce"])
    code = pairing_code(pub, nonce, server_nonce)
    if result.get("code") != code:
        print(f"warning: server code {result.get('code')} differs from locally computed {code}")
    print()
    print(f"  pairing code: {code}")
    print()
    print("PC の画面に同じコードが出ていることを確認して、「許可」を押してください。")
    deadline = time.time() + 130
    status = ""
    while time.time() < deadline:
        time.sleep(2)
        st = unsigned_rpc(url, "pair_status", {"pairing_id": result["pairing_id"]})
        if "error" in st:
            sys.exit(f"pair_status failed: {st['error']}")
        status = st.get("result", {}).get("status", "")
        if status != "pending":
            break
    if status == "approved":
        verify = signed_rpc(url, "tools/list", {}, seed)
        if "result" in verify:
            n = len(verify["result"].get("tools", []))
            print(f"paired: key registered and verified (tools/list returned {n} tools)")
            return
        sys.exit(f"paired, but verification call failed: {verify}")
    if status in ("denied", "expired"):
        sys.exit(f"pairing {status}")
    sys.exit("pairing timed out waiting for approval")


def note_shots_pileup() -> None:
    """スクショの蓄積が目安を超えたら、ユーザーへ削除可否を尋ねるよう
    呼び出し側エージェントへの通知を出す (自動では消さない)。
    前回の通知から 7 日以内かつ増加が 50 件未満なら再通知しない
    (断られた場合に繰り返し尋ねないため)。"""
    try:
        count = 0
        total = 0
        for e in os.scandir(SHOTS_DIR):
            if e.is_file() and e.name.startswith("shot-"):
                count += 1
                total += e.stat().st_size
        if count < 100 and total < 50 * 1024 * 1024:
            return
        marker = os.path.join(SHOTS_DIR, ".pileup_notice")
        now = time.time()
        try:
            with open(marker) as f:
                last_at, last_count = (float(x) for x in f.read().split())
            # 件数が前回通知時より減っていたら掃除済みとみなし、新しい
            # 蓄積サイクルとして通知してよい。
            if count >= last_count and now - last_at < 7 * 86400 and count - last_count < 50:
                return
        except Exception:
            pass
        with open(marker, "w") as f:
            f.write(f"{now} {count}")
        print(
            f"notice: screenshots accumulated: {count} files, "
            f"{total // (1024 * 1024)} MB in {SHOTS_DIR}. "
            "Ask the user whether to delete old screenshots "
            "(do not delete without asking)."
        )
    except Exception:
        pass


def main() -> None:
    argv = sys.argv[1:]
    url = os.environ.get("TCMCP_URL", "http://127.0.0.1:8377/mcp")
    key_file = SEED_PATH
    global GATE_TOKEN
    for flag in ("--url", "--key-file", "--gate-token"):
        if flag in argv:
            i = argv.index(flag)
            if flag == "--url":
                url = argv[i + 1]
            elif flag == "--key-file":
                key_file = argv[i + 1]
            else:
                GATE_TOKEN = argv[i + 1]
                print(
                    "warning: --gate-token is deprecated; pass the gate token "
                    "via the TCMCP_GATE_TOKEN environment variable instead",
                    file=sys.stderr,
                )
            argv = argv[:i] + argv[i + 2 :]
    _check_gate_url(url)
    if not argv:
        sys.exit(__doc__)
    tool = argv[0]

    if tool == "health":
        hurl = url.rsplit("/mcp", 1)[0] + "/health"
        hreq = urllib.request.Request(hurl, method="GET")
        _add_gate(hreq)
        try:
            with _OPENER.open(hreq, timeout=10) as resp:
                print(resp.status, resp.read().decode())
        except Exception as e:  # noqa: BLE001
            sys.exit(f"health failed: {e}")
        return

    args = json.loads(argv[1]) if len(argv) > 1 else {}
    seed = load_seed(key_file)

    if tool == "pair":
        cmd_pair(url, args.get("name", "agent"), seed)
        return

    result = call(url, tool, args, seed)
    if "error" in result:
        sys.exit(f"rpc error: {result['error']}")
    content = result.get("result", {}).get("content", [])
    for item in content:
        if item.get("type") == "image":
            ext = "png" if "png" in item.get("mimeType", "") else "jpg"
            name = os.path.join(SHOTS_DIR, f"shot-{tool}-{int(time.time())}.{ext}")
            os.makedirs(SHOTS_DIR, exist_ok=True)
            with open(name, "wb") as f:
                f.write(base64.b64decode(item["data"]))
            print(f"image saved: {name}")
            note_shots_pileup()
        elif item.get("type") == "text":
            print(item["text"])
    structured = result.get("result", {}).get("structuredContent")
    if structured is not None:
        print(json.dumps(structured, ensure_ascii=False))
    if result.get("result", {}).get("isError"):
        sys.exit(1)


if __name__ == "__main__":
    main()
