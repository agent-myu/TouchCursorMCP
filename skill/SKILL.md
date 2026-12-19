# Operate the user's Windows PC via TouchCursorMCP

Use this when the user asks you to look at or operate their Windows PC
through TouchCursorMCP
(https://github.com/agent-myu/TouchCursorMCP). For the
general operating notes, see `docs/FOR-AI.md` in that repo.

This skill is maintained in the repo's `skill/` directory. When you
start using it, check that directory on GitHub and update your local
copy of `SKILL.md` and `scripts/mcp_call.py` if they differ. If your
local copy carries owner-made adjustments, do not overwrite them;
tell the owner about the difference instead.

## Preconditions

- TouchCursorMCP.exe is running on the PC, with the operator's public
  key in its auth ledger (`TouchCursorMCP.json`) (the operator keeps the matching Ed25519
  seed in a local file outside this repo; the client reads it from
  there).
  If the key is not registered yet, run the client's `pair` command:
  TouchCursorMCP shows a 6-digit code on the PC, the user compares it with
  the code the client prints and clicks 許可 — no ini editing needed.
- TouchCursorMCP is reachable from the operator's machine, by whichever
  route that environment allows:
  - **localhost** — the client runs on the PC itself, or an SSH tunnel
    forwards the standard port (8377) to the operator's machine; the
    default `TCMCP_URL` then works unchanged.
  - **Direct** — set `TCMCP_URL` to the PC's Tailscale/LAN address.
  - **Via proxy** — the client honours `http_proxy` / `https_proxy`,
    for environments that can only reach tailnet (100.x) addresses
    through a tunnel proxy.
  Check `health` first and say plainly when TouchCursorMCP is unreachable
  instead of guessing. The client signs the health request when it has
  a key, and the response then also carries `name`, `version`, and
  `mode` (`standalone` / `companion`); unauthenticated health returns
  only `{"ok":true}`, so version details are not exposed on the LAN.
- While connected, TouchCursor shows "MCP中" and the user can take back
  control at any moment from its tray ("MCPを終了"). The local user
  always wins; never treat that as an error to retry around.

## Public port (for standard MCP clients)

Besides the standard port (8377, Ed25519 signature — the default
for operators who can hold a key), TouchCursorMCP can listen on a
public port (default `127.0.0.1:8378`) for standard MCP clients
that cannot sign. It is disabled by default; the owner enables it
in the picker's "公開" tab, and the change takes effect after a
restart. The port binds loopback only, so reaching it from
elsewhere is the owner's setup — typically `tailscale serve`
(tailnet-only); `tailscale funnel` (internet) only when a client
outside the tailnet needs it. When the public port is not in use,
turn that forwarding off too: if TouchCursorMCP is stopped while the
forwarding stays on, another local service that grabs the same
port could be exposed unintentionally.

- Bearer: every request on the public port — including
  `/health` — must send `Authorization: Bearer <token>`.
  Accepted tokens are only the named tokens in the ledger
  (`tokens[]`): issued by name from the picker's 公開 tab, or
  by the OAuth 2.1 flow below under the client name. The
  token's name becomes the log prefix and the callout label;
  there is no nameless route in. Tokens have no expiry and no
  refresh; revoke by deleting from the picker's list. The
  plaintext is never shown or stored — only its SHA-256 hash
  goes into the ledger (`TouchCursorMCP.json`) — and it can be
  copied to the clipboard from the picker after issue (tab
  switch or minimizing the window clears it). Issuing and
  deleting apply immediately. `mcp_call.py` does not connect
  to the public port at all; it is for the signed standard
  port only.
- OAuth 2.1 (public port only): discovery at
  `/.well-known/oauth-protected-resource` and
  `/.well-known/oauth-authorization-server`, dynamic client
  registration at `POST /oauth/register`, authorization at
  `GET /oauth/authorize` (PKCE S256 required; the owner approves
  in a dialog on the PC), token exchange at `POST /oauth/token`.
  The issued access token is stored hashed in the ledger under
  the client name, like a named token.
- Pairing is never accepted on the public port (`pair_request` /
  `pair_status` return JSON-RPC error -32000). Register keys via
  the tailnet (standard) port only.
- Command execution (`exec` / `exec_result` / `exec_cancel`) exists
  only on the public port, and only for a named token the owner
  has bound to an execution target (`local` direct execution, or a
  remote SSH target `user@host:port`); remote commands run as that
  account (whose ACL is the ceiling) and local commands inherit
  the app process's user privileges. The signed standard port
  (8377) cannot run commands, so this skill's client never sees
  the exec tools. If you are connected through the public port
  with a bound token, `exec` takes only `command` — you cannot
  choose the target — and returns either the finished result or
  `running` + `job_id` to poll with `exec_result`.

## Pairing when command output is delayed: read the code from a log file

In some agent environments, a command's output reaches you only when
the process exits — so running `pair` in the foreground hides the 6-digit
code until the pairing is already over. The PC dialog expires after
120 s, and an expiry (or a denial) starts a 60 s cooldown before the
next `pair_request` is accepted. One pairing was lost to exactly this
on 2026-12-05.

Procedure: start `pair` in the background with unbuffered output
redirected to a log file, read the code from the log within seconds,
and show it to the user immediately so they can compare it with the
PC dialog and click 許可 in time:

```text
python3 -u .../mcp_call.py pair '{"name":"<your agent name>"}' > /tmp/pair.log 2>&1   # background
sleep 4; cat /tmp/pair.log   # → "pairing code: NNNNNN"
```

## Client

Run with plain `python3` — the client is standard-library only
(Ed25519 signing is a pure-Python RFC 8032 implementation, so no
PyNaCl / venv is needed):

```text
python3 scripts/mcp_call.py [--url URL] [--key-file PATH] <tool> [json-args]
```

The key defaults to the dedicated seed file `~/.ssh/mcp_ed25519_seed`
(raw 32 bytes or its base64); `--key-file` also accepts an unencrypted
OpenSSH `ssh-ed25519` private key. `http_proxy` / `https_proxy`
environment variables are honoured, which is how tailnet (100.x)
addresses are reached from proxy-only environments.

Tools: `health` (no auth), `pair` (first-time key registration),
`list_windows`, `screenshot`,
`screenshot_window {"title_contains": "..."}` or `{"hwnd": N}`
(both captures accept an optional sub-rectangle — see below),
`batch {"ops": [{"tool": "click", "args": {...}}, ...]}` (see below),
`click {"x":..,"y":..,"button":"left|right|middle","double":false}`,
`mouse_move`, `scroll {"x":..,"y":..,"notches":-3}`,
`mouse_down {"x":..,"y":..,"button":"left|right|middle"}` /
`mouse_up {"x":..,"y":..,"button":"left|right|middle"}` (press/release
split for custom drags),
`drag {"from_x":..,"from_y":..,"to_x":..,"to_y":..,"button":"left"}`
(window moves, text selection, drag & drop; both ends must be inside
the sharing scope),
`activate_window {"title_contains": "..."}` or `{"hwnd": N}` (bring a
window to the front, restoring it first if minimized; scope rules
match screenshot_window),
`type_text {"text":"..."}` (add `"secure": true` for secrets — see
the note in the Working loop section), `key {"keys":"ctrl+l"}`,
`wait_for {"title_contains": "...", "state": "present|gone",
"timeout_ms": 5000}` (waits server-side for a window to appear or
disappear within the sharing scope — prefer this over sleep +
repeated screenshots; timeout capped at 15000 ms),
`clipboard_read` / `clipboard_write {"text": "..."}` (only when the
owner has enabled them in the Sharing tab; write + `key ctrl+v`
is the fast path for long text — see the type_text lag note;
add `"secure": true` for secrets),
`ime_status` (read the foreground window's IME state — open/closed
and the conversion mode; read-only, never changes the state — see
the IME notes below),
`ui_list`, `ui_detail {"title_contains": "...", "name_contains": "..."}`,
`callout {"x": 100, "y": 100, "w": 80, "h": 40, "text": "..."}`
(show a pointing speech bubble / 吹き出し on the owner's screen;
no input injection; duration_ms defaults to 0 = stays until the
owner closes it with the × button (the bubble is draggable, the
highlight frame is click-through and stays put), a positive
duration_ms auto-expires it after 500–30000 ms;
one per caller, several callers can show at once, labeled with
the caller's key/token name; excluded from screenshots unless
enabled in settings. Instead of x/y, `element_name` (with
optional `control_type` / `title_contains` / `hwnd`) frames the
exactly-one matching UIA element — only when UIA read is enabled.
With hwnd/title_contains and no element_name, x/y are relative to
that window's top-left like click. The callout follows its anchor
window (element/window target, or the shared window in window
scope) when it moves, hides while minimized, and vanishes when
the window closes; a bubble the owner dragged stays put)
`get_pins {}` (fetch pins the owner placed on their screen —
reverse callout. While sharing, the owner pins a point (click)
or rectangle (drag) inside the scope via Shift+F2 / tray menu /
the sharing or operation tab; each pin keeps a cropped PNG from placement time.
Returns {"pins": [{id, x, y, w, h, age_sec, crop_rect}]} text
(w/h 0 = point pin, absolute screen coordinates) followed by
one PNG per pin in the same order; "include_images": false
skips images, "id" fetches one pin, "clear": true removes all
pins after fetching. Read-only, no operation permission needed.
In window scope pins also carry
hwnd/rel_x/rel_y (relative to the shared window's top-left,
ready for click {hwnd, x: rel_x, y: rel_y}) and follow the
window when it moves. Pins vanish when sharing stops, or when
the owner clicks the pin badge (they remain across live scope
changes while sharing continues);
dragging the badge moves the pin and re-captures it),
`ask {"question": "...", "timeout_ms": 1800000}` and
`ask_result {"job_id": "...", "wait_ms": 120000}` (asynchronous owner text input —
`ask` is exposed in tools/list and callable only while sharing, while
`ask_result` stays exposed and callable even after sharing stops so
you can observe `"cancelled"` / `"answered"` outcomes. `ask` registers
the prompt and returns immediately with
`{"job_id", "status": "pending", "timeout_ms", "expires_at"}`
(`expires_at` in ISO 8601 with local TZ offset). `question` is
optional, max 1000 chars; omit or leave empty to simply wait for
owner-initiated text. `timeout_ms` defaults to 1800000 (30 min), min
1000 (1s), max 14400000 (4 hours). Call `ask_result {job_id}` to wait
for the outcome: while `"pending"`, it long-polls up to `wait_ms`
milliseconds (default `120000` = 120s, clamped to `0..=120000`; pass
`wait_ms: 0` for an immediate non-blocking check) and returns
immediately on any terminal state. If `"pending"` is returned after
waiting, call `ask_result` again in a loop; if the connection drops,
the job remains on the server and you can simply call `ask_result`
again. If your environment supports background tasks or subagents,
run the `ask_result` wait there so the main conversation is not
blocked while the owner thinks. Returns
`{"job_id", "status": "pending" | "answered" | "declined" | "expired" | "cancelled", "text", "acted_at", "waited_ms"}`
(`text` is present only on `"answered"`, null otherwise; `acted_at` is
ISO 8601 with local TZ offset on all terminal states, null while
pending). Completed results are retained for 30 minutes (up to 64
jobs) and are scoped to the caller that created them. One pending ask
per caller; calling `ask` again replaces the previous pending ask
(marking the old job `"cancelled"`). Closing the dialog with × leaves all pending asks intact (reopenable
from the callout or toast; unsent draft text is discarded). Esc or
the Decline button declines only the selected ask and enforces a
60-second cooldown for the same caller; stopping sharing cancels
pending asks immediately. Arrival shows a bottom-right callout and a Windows toast
notification; clicking either opens the reply dialog (or shows an
expired/finished notice if no longer pending). The dialog is excluded
from screenshots by default (configurable via the Sharing tab
checkbox / `ask_in_capture`) and always blocked by the self-window
guard even with F15 on. The action log records only character counts,
job_id, elapsed time, and `acted_at`, never content),
`ui_text {"name": "..."}` (read one element's text via Text/Value
pattern; password fields refused; read permission only)
and `ui_invoke {"name": "...", "action": "invoke"}` (UI Automation —
see the dedicated section below; the client passes these through
like any other tool).

Every tool response carries structuredContent
{sharing, scope_kind, scope_epoch}: scope_epoch increments on
every sharing start, stop, and live scope change by the owner
(the owner can switch window/monitor/screen/region while sharing
continues, without clearing existing callouts/pins or interrupting
pending `ask` calls). A changed `scope_epoch` means the sharing
scope boundary was switched since your last call — re-orient
(list_windows / screenshot) before acting on old coordinates.
The client prints it as a JSON line after the content.

Screenshots are saved under `~/workspace/touchcursor-mcp-shots/` by
default and the script prints the path — read that file to actually
see the screen.

Partial captures: `screenshot` and `screenshot_window` accept optional
`{"x": .., "y": .., "w": .., "h": ..}` (each element optional; omitted
parts default to the full area). For `screenshot_window` the origin is
the target window's top-left; for `screenshot` it is the top-left of
the captured area (the sharing scope). The rectangle is clipped to
what can actually be captured (the window, intersected with the
sharing scope) and an error is returned if it does not overlap at all.
This is the cheap way to re-read a small area (a dialog, a board, a
counter) instead of re-shipping the whole window — worthwhile on slow
links. Reading the response metadata: `left` / `top` are the absolute
screen coordinates of the captured rectangle's top-left, `width` /
`height` are the returned image's size (after any `max_width`
scaling), and `screen_width` / `screen_height` (screenshot) or
`window_width` / `window_height` (screenshot_window) are the captured
size before scaling. To turn a point (px, py) in the returned image
back into screen coordinates for a click:
`x = left + px * screen_width / width`, `y = top + py * screen_height / height`
(use window_width / window_height for screenshot_window).

Saved screenshots accumulate in the client's shots directory and are
never deleted automatically. When a save prints a `notice: screenshots
accumulated: ...` line (100+ files or 50+ MB), relay it to the user and
ask whether to delete the old ones; delete only with their OK. If they
decline, the client stays quiet for a while (it re-asks after 7 days or
50 more files), so do not nag on your own either.

Batch: `batch {"ops": [{"tool": "click", "args": {"x": .., "y": ..}}, ...]}`
runs input tools in order as a single signed call — one round trip
instead of one per action. Only `click`, `mouse_move`, `scroll`,
`drag`, `mouse_down`, `mouse_up`, `key`, `type_text` and
`activate_window` may appear as ops; anything else makes that op an
error. Ops run through the normal dispatch (sharing gate, scope
checks, action log). The first failing op stops the batch: the result
is `{"results": [{"index", "tool", "status": "ok"|"error"|"skipped",
"detail"}], "completed": N, "stopped_at": I|null}`, unexecuted ops are
reported as `skipped`, and the call itself is an error if it stopped
early. Use it for bursts of actions that do not depend on fresh
screenshots (e.g. a planned sequence of clicks); keep verifying with a
capture after the batch, since a mid-batch failure leaves the rest
unexecuted.

Window-relative targeting: `click`, `mouse_move`, `scroll`,
`mouse_down`, `mouse_up` and `drag` all accept optional
`{"hwnd": N}` or `{"title_contains": "..."}`. The coordinates are
then relative to that window's top-left and are resolved against
the window's current position when the action executes — so the
window moving between your screenshot and your click no longer
makes the coordinates stale. Prefer this whenever you are driving
one specific window: read the point off a `screenshot_window`
image of that window and pass it back with the same window
target, with no offset arithmetic. Scope rules match
`screenshot_window` (in window-scope sharing only the shared
window can be targeted; in region/monitor scope the window must
intersect the shared rectangle; a minimized target window is an
error). For `drag`, both endpoints are relative to the same
window. One exception: a `mouse_up` for a button held by
`mouse_down` falls back to plain absolute coordinates if the
window can no longer be found, so a release is never blocked.

In window-scope sharing, `list_windows` returns only the shared window
(other windows' titles are not exposed to the operator),
`screenshot_window` on any other window is refused, and capturing a
minimized window returns an error instead of a black image.

UI Automation (`ui_list` / `ui_detail` / `ui_invoke`): these read the
OS element tree instead of pixels, so they can see elements that are
covered by other windows or scrolled off-screen. That is exactly why
they sit behind two owner checkboxes in the TouchCursorMCP window, both off
by default: "読取を有効にする" (read) gates `ui_list` / `ui_detail`,
and "操作を有効にする" (operate) additionally gates `ui_invoke`.
Operate is subordinate to read: turning read off also unchecks and
disables operate. If a call is refused with "UI Automation is disabled",
the owner has not enabled it — do not retry around it. Window scope
limits the tools to the shared window, monitor scope to windows on
the shared monitor (judged by the window's center). In monitor
and region scope, minimized windows always appear in `ui_list`
(showing that they exist is not gated), but they are not targets
for reading or operation while minimized. The one thing that can
be done with them is bringing them to the front with `ui_invoke`
action `"restore"`, and only when the owner has enabled
"最小化中の窓を前面に移動可能にする" (allow bringing minimized
windows to the front) in the TouchCursorMCP window. After a restore the
normal scope rules judge the window by its real rectangle.
Region scope works by a center rule: `ui_list` lists
only windows overlapping the shared region, and `ui_detail` /
`ui_invoke` only return or act on elements whose bounding-rect
center lies inside the region (the target window itself must
overlap the region).

- `ui_list` orients you: windows with process ids, rects, whether
  UIA answered, and rough element counts.
- `ui_detail {"hwnd": N}` or `{"title_contains": "..."}` (in window
  scope the shared window is the default and only target) returns
  compact element rows (name, control type, absolute bounding rect,
  is_enabled, is_offscreen, depth). Filter with `name_contains` /
  `control_type`; the walk is capped (`max_depth` default 6,
  `max_items` default 200, plus a time budget) and reports
  `"truncated": true` when cut. Treat the rows as a map: find the
  element you need, then act on its rect with the normal input
  tools — that keeps the pixel path's scope and occlusion rules.
  This is the cheap way to find a menu item or button without
  reading pixels off a screenshot.
- `ui_invoke {"name": "...", "action": "..."}` is different in
  kind: it actuates the element through its UIA pattern
  (invoke / toggle / expand / collapse / select / set_value with
  `"value"`, restore on a window element to un-minimize it, and
  move with `"x"` / `"y"` in absolute screen
  coordinates plus optional `"width"` / `"height"` — use move on
  a window element itself to move that window; in region /
  monitor scope the destination is refused unless the moved
  element's center stays inside the shared scope), **bypassing
  the pixel path — it reaches covered and off-screen elements
  directly**. That is what the second checkbox opts into. The element is re-resolved on every call by name
  (exact match by default; `"name_contains": true` for substring)
  plus optional `control_type`, within one window (same targeting
  as `ui_detail`). Zero or multiple matches are errors — narrow
  the query instead of guessing. An element that lacks the
  requested pattern is also a clear error. Verify the effect with
  a capture or a fresh `ui_detail` afterwards, as with any action.

## Working loop

Secrets and `type_text`: TouchCursorMCP keeps an audit log on the PC
(console and the TouchCursorMCP window's log tab) that normally includes
what `type_text` typed (first 100 characters, plus the total
length). When typing a password, a one-time code, or anything
else secret, pass `"secure": true` — the log then records only
`type_text: (secure, N chars)` and never the content. The flag
also works for `type_text` ops inside `batch`.

Note on `type_text`: injected Unicode text can be re-interpreted by
the receiving app's IME. Verified on 2026-12-05: in the new Windows
Notepad with MS-IME in hiragana mode, katakana sent via `type_text`
became an IME composition and landed as hiragana (the original
katakana stayed as conversion candidate #1); with the IME in direct
(英字) mode the same text landed unchanged, and in a console window
(PowerShell) it always lands unchanged. If typed text comes out
converted, check the target's IME mode first instead of resending.

Long `type_text` inserts lag behind the RPC return (verified
2026-12-12): 3,000 chars into the new Notepad showed 1,167 chars
right after the call returned and the full 3,000 only ~50 s later.
The input queue drains slowly on the receiving side; the text is
not lost. After a long `type_text`, wait before screenshotting or
sending the next input, or the still-arriving characters will
interleave with it.

The IME behaviour is app-dependent (all verified 2026-12-05):
- **Chrome**: the IMM layer is honoured. `ime_status` tracks the
  user's toggle (open flips, conversion mode follows), and the
  TouchCursorMCP's close-while-typing makes katakana land clean even with
  the IME on, restoring the IME afterwards.
- **New Notepad**: the IMM layer is ignored. `ime_status` does NOT
  track the real TSF-side state (it read open/hiragana while the app
  was in direct mode and typed katakana landed clean), and closing
  the IME via IMM does not stop conversion. The only reliable check
  there is behavioral: type one character and look at what landed.
- **Consoles (PowerShell)**: text always lands unchanged.

The reliable way to control the IME state is the toggle key itself:
`key: "kanji"` (TouchCursorMCP v0.4.4+) sends the hankaku/zenkaku key through
the real input path and flips the TSF-side state even in the new
Notepad — verified both ways (tray indicator A <-> あ, and typing
composing or not accordingly). Caveat: while an IME composition is
active, the toggle key is consumed by the IME and does not flip the
state — cancel (Escape) or commit the composition first.

Captures are screen-region captures: you receive exactly what is
visible inside the red frame on the PC, including any window that
overlaps the target. A window covered by another window is never
captured through the cover.

1. `list_windows` first; prefer `screenshot_window` over full screens.
2. Act in small steps (one click / one key / one type), then take a
   fresh screenshot to verify the result before continuing.
3. Coordinates are screen pixels of the original capture. If the image
   was scaled (check the metadata text), scale coordinates back up.

## Safety

- Operate the PC only when the user asks. No background use.
- Never type passwords, one-time codes, or payment details, and stop
  and report if a UAC prompt, payment screen, or anything unexpected
  appears (the secure desktop cannot be captured or driven anyway).
- TouchCursorMCP enforces the sharing scope from its ini (`scope=window`
  restricts captures and clicks to one shared window). Respect refusals;
  widening the scope is the user's change to make on the PC.
