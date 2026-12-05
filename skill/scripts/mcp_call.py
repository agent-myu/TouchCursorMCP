#!/usr/bin/env python3
"""TouchCursorMCP を myu 側から呼ぶクライアント。

使い方:
  mcp_call.py health
  mcp_call.py pair [{"name":"myu"}]
  mcp_call.py list_windows
  mcp_call.py screenshot [--full]
  mcp_call.py screenshot_window '{"title_contains":"メモ帳"}'
  mcp_call.py click '{"x":100,"y":200}'
  mcp_call.py type_text '{"text":"..."}'
  mcp_call.py key '{"keys":"ctrl+l"}'

接続先は --url か環境変数 TCMCP_URL (既定 http://127.0.0.1:8377/mcp)。
鍵は ~/.ssh/mcp_ed25519_seed (生 32 バイト、またはその base64)。
pair は初回の鍵登録: ブリッジに要求を送り、コードを表示するので、
PC の画面のコードと一致を確認して「許可」を押してもらう。
screenshot 系は画像を ~/workspace/touchcursor-mcp-shots/ に保存し、
そのパスを表示する (myu はそれを読んで画面を見る)。
"""
import base64
import hashlib
import json
import os
import sys
import time
import urllib.request

try:
    from nacl.signing import SigningKey
except ImportError:
    sys.exit("PyNaCl is required: run with ~/workspace/.venv-mcp/bin/python")

SEED_PATH = os.path.expanduser("~/.ssh/mcp_ed25519_seed")
SHOTS_DIR = os.path.expanduser("~/workspace/touchcursor-mcp-shots")


def load_signing_key() -> SigningKey:
    raw = open(SEED_PATH, "rb").read()
    if len(raw) != 32:
        raw = base64.b64decode(raw.strip())
    if len(raw) != 32:
        sys.exit(f"bad seed in {SEED_PATH}")
    return SigningKey(raw)


def signed_rpc(url: str, method: str, params: dict) -> dict:
    body = json.dumps(
        {"jsonrpc": "2.0", "id": int(time.time()), "method": method, "params": params},
        separators=(",", ":"), ensure_ascii=False,
    ).encode("utf-8")
    sk = load_signing_key()
    ts = int(time.time())
    payload = f"{ts}\nPOST\n/mcp\n{hashlib.sha256(body).hexdigest()}".encode()
    sig = sk.sign(payload).signature
    req = urllib.request.Request(url, data=body, method="POST")
    req.add_header("Content-Type", "application/json")
    req.add_header("X-Key-Id", base64.b64encode(bytes(sk.verify_key)).decode())
    req.add_header("X-Signature", base64.b64encode(sig).decode())
    req.add_header("X-Timestamp", str(ts))
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            return json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as e:
        sys.exit(f"HTTP {e.code}: {e.read().decode('utf-8', 'replace')}")
    except urllib.error.URLError as e:
        sys.exit(f"connection failed: {e.reason}")


def unsigned_rpc(url: str, method: str, params: dict) -> dict:
    body = json.dumps(
        {"jsonrpc": "2.0", "id": int(time.time()), "method": method, "params": params},
        separators=(",", ":"), ensure_ascii=False,
    ).encode("utf-8")
    req = urllib.request.Request(url, data=body, method="POST")
    req.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            return json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as e:
        sys.exit(f"HTTP {e.code}: {e.read().decode('utf-8', 'replace')}")
    except urllib.error.URLError as e:
        sys.exit(f"connection failed: {e.reason}")


def call(url: str, tool: str, args: dict) -> dict:
    return signed_rpc(url, "tools/call", {"name": tool, "arguments": args})


def pairing_code(pub: bytes, client_nonce: bytes, server_nonce: bytes) -> str:
    digest = hashlib.sha256(pub + client_nonce + server_nonce).digest()
    return f"{int.from_bytes(digest[:4], 'big') % 1_000_000:06d}"


def cmd_pair(url: str, name: str) -> None:
    sk = load_signing_key()
    pub = bytes(sk.verify_key)
    nonce = os.urandom(16)
    res = unsigned_rpc(url, "pair_request", {
        "name": name,
        "public_key": base64.b64encode(pub).decode(),
        "nonce": base64.b64encode(nonce).decode(),
    })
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
        verify = signed_rpc(url, "tools/list", {})
        if "result" in verify:
            n = len(verify["result"].get("tools", []))
            print(f"paired: key registered and verified (tools/list returned {n} tools)")
            return
        sys.exit(f"paired, but verification call failed: {verify}")
    if status in ("denied", "expired"):
        sys.exit(f"pairing {status}")
    sys.exit("pairing timed out waiting for approval")


def main() -> None:
    argv = sys.argv[1:]
    url = os.environ.get("TCMCP_URL", "http://127.0.0.1:8377/mcp")
    if "--url" in argv:
        i = argv.index("--url")
        url = argv[i + 1]
        argv = argv[:i] + argv[i + 2:]
    if not argv:
        sys.exit(__doc__)
    tool = argv[0]

    if tool == "health":
        hurl = url.rsplit("/mcp", 1)[0] + "/health"
        try:
            with urllib.request.urlopen(hurl, timeout=10) as resp:
                print(resp.status, resp.read().decode())
        except Exception as e:  # noqa: BLE001
            sys.exit(f"health failed: {e}")
        return

    args = json.loads(argv[1]) if len(argv) > 1 else {}

    if tool == "pair":
        cmd_pair(url, args.get("name", "myu"))
        return

    result = call(url, tool, args)
    if "error" in result:
        sys.exit(f"rpc error: {result['error']}")
    content = result.get("result", {}).get("content", [])
    for item in content:
        if item.get("type") == "image":
            ext = "png" if "png" in item.get("mimeType", "") else "jpg"
            name = os.path.join(SHOTS_DIR, f"shot-{tool}-{int(time.time())}.{ext}")
            with open(name, "wb") as f:
                f.write(base64.b64decode(item["data"]))
            print(f"image saved: {name}")
        elif item.get("type") == "text":
            print(item["text"])
    if result.get("result", {}).get("isError"):
        sys.exit(1)


if __name__ == "__main__":
    main()
