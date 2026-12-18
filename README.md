# TouchCursorMCP

An MCP server (Streamable HTTP) that lets an AI agent see and operate
a Windows PC — screenshots, per-window captures, input injection,
callouts and pins — but only inside a **sharing scope the owner
chooses** (whole screen, one window, a rectangle, or one monitor) and
only while sharing is on. The owner watches the same screen, can switch
the sharing scope live without stopping sharing (bumping `scope_epoch`
so the agent detects the boundary change), sees every action in the log,
and can stop sharing at any moment.

Two entrances lead to the same core (same sharing gate, same scope
checks, same 25 tools):

- **Standard port (8377)** — SSH-style Ed25519 public-key
  authentication for operators who hold a registered key. Pairing
  happens here. Binds `0.0.0.0` by default; typically reached over
  LAN/Tailscale.
- **Public port (8378)** — for standard MCP clients that cannot sign:
  Bearer tokens (named tokens) or OAuth 2.1
  (discovery, dynamic registration, PKCE S256, owner approval dialog
  on the PC). Binds `127.0.0.1` only; reaching it from elsewhere is
  the owner's setup, typically `tailscale serve` (tailnet-only), or
  `tailscale funnel` when a client outside the tailnet must connect.

![8377 (standard port) and 8378 (public port)](docs/ports-8377-8378-en.webp)

![Authentication and token overview](docs/auth-tokens-en.webp)

Optionally, the owner can bind a named token on the public port
to a **command execution** target — either **local** direct
execution (`powershell` / `pwsh` / `cmd`, inheriting the app's
own OS user privileges) or a **remote SSH** target
(`user@host:port` with per-target key, shell, and `known_hosts`
pinning). Only tokens with an assigned target expose
`exec` / `exec_result` / `exec_cancel`; there are no permission
profiles and the caller cannot choose the target. The standard
port (8377, signed keys) cannot run commands. Setup lives in the
Command Settings window (Local / Remote / Token / Log tabs);
every run is recorded in the Log tab and `shell_audit.log`.

Beyond the tools themselves, the owner and the agent can point at
things for each other: the agent shows a **callout** (speech bubble +
highlight frame) on the owner's screen, and the owner drops **pins**
(point or rectangle) that the agent fetches with `get_pins`. Both
follow their anchor window when it moves. The agent can also call **`ask`** / **`ask_result`**
(asynchronous job pair; `ask` is exposed only while sharing, while
`ask_result` remains available after sharing stops) to prompt the
owner for free-form text input: `ask` returns a `job_id` immediately
(default 30 min timeout, up to 4 hours) and `ask_result` long-polls
for the outcome (default 120 s, `wait_ms: 0` for immediate check) with
an ISO 8601 timestamp (`acted_at`). Arrival shows a bottom-right
callout and a Windows toast notification, and clicking either opens a
dedicated reply dialog that shows whether the caller is currently
waiting (excluded from screenshots by default, configurable in the
Sharing tab). UI Automation and
clipboard access sit behind separate owner checkboxes, off by
default.

## Relationship to TouchCursor

TouchCursorMCP is a companion to
[TouchCursor](https://github.com/agent-myu/TouchCursor), a small
network-free touch pad — but it also runs standalone, with its own
tray icon and settings window. When both run, TouchCursor yields its
pad while sharing is active and shows the state in its tray. Neither
starts or stops the other.

## Quick start

1. Run `TouchCursorMCP.exe` (standalone, or from TouchCursor's MCP
   tab). Pick a sharing scope in its window and start sharing;
   nothing is exposed before that.
2. For the standard port, register the operator's key by pairing:
   run `mcp-call pair` on the client side, compare the 6-digit code
   with the one shown on the PC, and click 許可 (approve).
3. For standard MCP clients, enable the public port in the 公開 tab,
   issue a named token (or let the client run the
   OAuth flow), and forward it with `tailscale serve` if needed.

Settings live in the app's own tabs (operation, sharing, auth,
public port, UIA, log, settings); the ini next to the exe is its own record and
normally never needs editing. The operation tab is the control panel:
each action can be run there, shown or hidden in the tray menu
(which mirrors the same rows), and bound to a hotkey that stays
registered whether or not sharing is active.

## Documentation

- [docs/FOR-AI.md](docs/FOR-AI.md) — operating notes for AI agents
  connecting to it. Read this first.
- [SPEC.md](SPEC.md) — the design (Japanese).
- `skill/` — the Muse skill (SKILL.md plus the signed client
  script) for operating a PC through the standard port. It is the
  master copy; installed copies are refreshed from here.
