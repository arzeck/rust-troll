# Parental Control for PC: Development Specification

Project name: `rust-troll`.

## 1. Goal

A parent monitors and controls a child's Windows PC from a phone, from anywhere. Rules can also be changed by automations.

### In v1
- Screen time: daily limit, bedtime, remote lock, bonus time, time requests
- Apps: usage totals, blocklist
- Web: adult-content filtering and a custom domain blocklist
- Alerts on the parent's phone
- Automation API and signed webhooks

### Not in v1
- Keylogging, message reading, screenshots, webcam or microphone access
- Hidden operation
- macOS, Linux, or a child-side mobile app
- Multi-family billing, app stores, AI classification

### Principles
1. **Visible.** A tray icon is always shown, with a "What is monitored" window.
2. **Works offline.** The last policy stays enforced without a network.
3. **Server is the source of truth.** The agent only caches.
4. **Admins are exempt.** Rules apply only to selected child Windows accounts.
5. **Outbound only.** The PC opens no listening network ports.

## 2. Architecture

```
 Parent phone (PWA)          Automations (n8n, cron, Home Assistant)
        |  HTTPS + session           |  HTTPS + API token
        v                            v
 +---------------- Server: Bun + Elysia ----------------+
 |  REST API · WebSocket hub · webhooks · Web Push      |
 |                  Neon Postgres                       |
 +------------------------^-----------------------------+
                          |  WSS (opened by the PC)
 +---------------- Child PC (Windows 10/11) ------------+
 |  rust-troll-service (SYSTEM)  <-- named pipe -->     |
 |                         rust-troll-session (child)   |
 +------------------------------------------------------+
```

## 3. Repository layout

```
rust-troll/
├── agent/                  Cargo workspace
│   ├── core/               policy types and rules (no Windows code)
│   ├── ipc/                pipe messages
│   ├── service/            SYSTEM service
│   └── session/            per-user helper and tray
├── server/                 Bun + Elysia + Drizzle
├── web/                    SvelteKit PWA
├── protocol/               JSON fixtures shared by Rust and TypeScript tests
└── docs/SPEC.md            this file
```

## 4. Stack

| Layer | Choice |
|---|---|
| Agent | Rust (stable): `tokio`, `windows`, `windows-service`, `tokio-tungstenite` (rustls), `rusqlite`, `serde`, `serde_json`, `chrono`, `chrono-tz`, `sysinfo`, `tray-icon` |
| Server | Bun, Elysia, TypeScript |
| Database | Neon Postgres, Drizzle ORM |
| Parent auth | better-auth with email, password and TOTP |
| Phone app | SvelteKit, Tailwind, service worker, Web Push (VAPID) |
| Hosting | Any host that runs a long-lived process (VPS, Fly.io, Railway). WebSockets rule out short-lived serverless functions. |
| Installer | MSI through `cargo-wix` |

## 5. Data model

| Table | Columns |
|---|---|
| `parents` | id, email, created_at (auth tables come from better-auth) |
| `devices` | id, parent_id, name, token_hash, agent_version, last_seen_at, revoked_at |
| `child_accounts` | id, device_id, windows_sid, display_name |
| `policies` | child_account_id, version, document (jsonb), updated_by, updated_at |
| `overrides` | id, child_account_id, type, minutes, expires_at, created_by, idempotency_key |
| `commands` | id, device_id, type, payload, status, created_at, expires_at, acked_at |
| `usage_daily` | child_account_id, day, app_id, seconds |
| `events` | id, device_id, child_account_id, type, payload, occurred_at |
| `time_requests` | id, child_account_id, minutes, reason, status, decided_at |
| `pairing_codes` | code_hash, parent_id, expires_at, used_at |
| `api_tokens` | id, parent_id, name, token_hash, scopes, last_used_at, revoked_at |
| `webhooks` | id, parent_id, url, secret, event_types, enabled |
| `audit_log` | id, parent_id, actor_type, actor_id, action, before, after, created_at |
| `push_subscriptions` | id, parent_id, endpoint, keys |

Every query is scoped by `parent_id`. Keep usage and events for 30 days, then purge.

## 6. Policy

One document per child account.

```json
{
  "schema": 1,
  "version": 12,
  "timezone": "Asia/Kolkata",
  "screen_time": {
    "daily_minutes": { "mon": 120, "tue": 120, "wed": 120, "thu": 120, "fri": 150, "sat": 240, "sun": 240 },
    "bedtime": { "from": "22:00", "to": "07:00" }
  },
  "apps": {
    "blocked": [
      { "match": "signer", "value": "Example Games Ltd", "label": "Example Game" },
      { "match": "sha256", "value": "<hex>", "label": "portable.exe" }
    ]
  },
  "web": { "family_dns": true, "blocked_domains": ["example.com"] }
}
```

`null` means no limit (`daily_minutes.mon`) or no bedtime (`bedtime`).

### Evaluation order
1. Account not listed as a child: **allow**.
2. Parent lock active: **lock**.
3. Active `unlock_until` override: **allow**.
4. Inside bedtime: **lock**.
5. Time used ≥ daily limit + today's bonus: **lock**.
6. Otherwise: **allow**.

Implement this as a pure function: `evaluate(policy, overrides, usage, now) -> Decision`.

`lock` sets a parent lock that survives reboots and going offline. `unlock` only lifts it: Windows cannot be unlocked remotely, so the child still signs in with their password.

### Time accounting
- Tick every 5 seconds. Add time only while the session is active and unlocked.
- Pause after 10 minutes with no input, unless a full-screen app is running (video).
- Measure ticks with a monotonic clock and cap each delta at 10 seconds, so sleep is not counted.
- The day resets at 00:00 in the policy's time zone, never in the PC's.
- Online, correct the current time using server time. Offline, never move back to an earlier day.

### Editing
- `PATCH` takes a JSON merge patch and an `If-Match: <version>` header.
- A stale version returns `409`, so a phone and an automation cannot silently overwrite each other.
- Temporary changes go in `overrides`, not in the policy.

## 7. API

Parents use a session cookie. Automations use `Authorization: Bearer <token>`.

| Method and path | Purpose | Token scope |
|---|---|---|
| `POST /v1/pairing-codes` | Create a pairing code | session only |
| `POST /v1/devices/pair` | Agent swaps a code for a device token | code |
| `GET /v1/devices` | List devices, accounts, online state | `read` |
| `DELETE /v1/devices/:id` | Revoke a device | session only |
| `GET /v1/children/:id/policy` | Read policy | `read` |
| `PATCH /v1/children/:id/policy` | Change policy | `policy:write` |
| `POST /v1/children/:id/overrides` | Bonus time or unlock-until | `actions:write` |
| `POST /v1/devices/:id/actions` | `lock`, `unlock`, `message` | `actions:write` |
| `GET /v1/children/:id/usage?from&to` | Usage totals | `read` |
| `POST /v1/time-requests/:id/decision` | Approve or deny | `actions:write` |
| `/v1/tokens`, `/v1/webhooks` | Manage automation access | session only |
| `GET /v1/audit` | Change history | session only |

`POST` requests that add time require an `Idempotency-Key` header, so a retried automation does not grant it twice.

## 8. Agent protocol

`GET /v1/agent/ws` with the device token in the `Authorization` header. Messages are JSON:

```json
{ "v": 1, "id": "uuid", "type": "command.lock", "ts": "2026-12-29T16:00:00Z", "payload": {} }
```

| Direction | Types |
|---|---|
| Server to agent | `welcome` (server time, policies), `policy.update`, `override.add`, `command.lock`, `command.unlock`, `command.message`, `time_request.result` |
| Agent to server | `hello` (versions, accounts, policy versions), `heartbeat` (30 s), `ack`, `usage.report` (60 s), `event`, `time_request.create` |

Rules:
- Commands are acked and ignored if already seen or expired. Lock and unlock expire after 60 seconds.
- Events are written to SQLite first and deleted only after the server acks them.
- Reconnect with exponential backoff and jitter, capped at 60 seconds.
- Mark a device offline after 90 seconds without a heartbeat.

## 9. Agent design

### Service (`LocalSystem`, automatic start)
- Holds the server connection, policy cache and rule engine.
- Launches one helper per active child session with `WTSQueryUserToken` and `CreateProcessAsUserW`.
- Restarts a killed helper. After 3 failures in a minute, it calls `WTSDisconnectSession` if the decision is **lock**.
- Kills blocked processes (scan every 2 seconds). Never touches processes running as SYSTEM or protected Windows binaries.
- Checks signatures with `WinVerifyTrust`. Caches results by path, size and modified time.
- Detects new installs by comparing the `Uninstall` registry keys, and sends `app.installed`.
- Sets service recovery to restart on failure.

### Session helper (runs as the child)
- Reports the foreground executable (`GetForegroundWindow`) and idle time (`GetLastInputInfo`). No window titles.
- Shows the tray icon, remaining time, "Ask for more time" and "What is monitored".
- Warns at 10, 5 and 1 minutes, then calls `LockWorkStation`.
- If the child unlocks while still over the limit, gives 60 seconds to send a request, then locks again.

### Pipe
- `\\.\pipe\rust-troll-<session_id>`, created with `first_pipe_instance(true)` and `reject_remote_clients(true)`.
- Security descriptor allows SYSTEM and that session's user only.
- Verify the client with `GetNamedPipeClientProcessId` against the helper the service launched.
- Helper input is **untrusted**. It can report activity and request time, never change policy.

### Files
- Binaries: `C:\Program Files\rust-troll\`
- Data: `C:\ProgramData\rust-troll\`, readable by SYSTEM and Administrators only
- Device token: encrypted with DPAPI

## 10. Web filtering

No browser extension in v1. Chrome and Edge only allow forced installs from outside their stores on managed (domain-joined) machines, and policies are simpler.

- **Adult and malware sites:** set adapter DNS to Cloudflare Family (`1.1.1.3`, `1.0.0.3`, plus IPv6).
- **Custom domains:** write the `URLBlocklist` policy for Chrome and Edge under `HKLM\SOFTWARE\Policies\`.
- **Close the bypasses:** `DnsOverHttpsMode = off`, disable Incognito and InPrivate, and add other browsers and VPN apps to the app blocklist.
- Cap custom domains at 1,000 (browser policy limit).
- DNS and browser policies are machine-wide, so admin accounts get them too. Say so in the parent app.
- Save the previous DNS and policy values and restore them on uninstall.

## 11. Parent app

Dark and minimal. Mobile first.

| Screen | Contents |
|---|---|
| Home | Device cards: online state, time used and left, **Lock**, **+15 min** |
| Activity | Today and 7-day usage by app, event list |
| Rules | Limits per weekday, bedtime, blocked apps and sites |
| Requests | Approve or deny |
| Automation | Tokens, webhooks, audit log |
| Settings | Pair a device, notifications, account |

- Show each command as **sending**, **delivered** or **failed**. Never claim the PC is locked before the ack.
- On iPhone, Web Push works only after the app is added to the Home Screen.

## 12. Automation

Webhook events: `limit.reached`, `time.requested`, `app.blocked`, `app.installed`, `device.online`, `device.offline`, `policy.changed`.

```
X-Rust-Troll-Timestamp: 1798560000
X-Rust-Troll-Signature: sha256=HMAC(secret, timestamp + "." + body)
```

- Retry 5 times with backoff. Receivers reject timestamps older than 5 minutes.
- Require HTTPS and block private and loopback targets.
- Rate limit each token to 60 requests a minute.

Example, grant 30 minutes when homework is marked done:

```bash
curl -X POST "$API/v1/children/$CHILD/overrides" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Idempotency-Key: homework-2026-12-29" \
  -H "Content-Type: application/json" \
  -d '{"type":"bonus","minutes":30}'
```

## 13. Security

| Threat | Response |
|---|---|
| Stolen parent password | TOTP required, login rate limit |
| Guessed pairing code | 8 characters, 10 minutes, single use, rate limited |
| Stolen device token | Stored hashed on server, revocable, limited to that device |
| Child stops the agent | Standard account cannot stop a SYSTEM service |
| Child changes the clock or time zone | Standard users cannot set the clock by default; policy supplies the time zone |
| Child unplugs the network | Cached policy still applies |
| Fake update | Verify a signature (`minisign-verify`) before installing |
| Uninstall | Needs Windows admin; sends an alert if online |

**Known limits:** a child with admin rights, or who can boot from USB, can bypass all of this. Recommend a standard account, BitLocker and a BIOS password.

Before releasing to other families, check your duties under children's data law (in India, the DPDP Act).

## 14. Testing

- `core`: table-driven tests for every evaluation branch, midnight, bedtime across midnight, stale clock.
- `protocol/`: both Rust and TypeScript parse the same JSON fixtures.
- `server`: `bun test` for auth scoping (parent A cannot touch parent B's device), version conflicts, idempotency.
- Windows: manual checklist in a VM with one admin and one standard account.
- Dev safety: the service accepts `--dry-run`, which logs lock, kill and DNS actions instead of doing them.

## 15. Roadmap

Estimates assume about 10 hours a week.

| Phase | Scope | Acceptance test | Time |
|---|---|---|---|
| 0. Spike | Console agent, `/ws`, `POST /lock` with a dev token, LAN only | `curl` locks the PC | 1 wk |
| 1. Service | Service, helper, pipe, reconnect | Lock works after reboot for a standard user | 2 wk |
| 2. Pairing | Database, parent auth, pairing, minimal PWA, HTTPS deploy | Phone on mobile data locks the PC | 2 wk |
| 3. Screen time | Policy, rule engine, tray, SQLite cache, bonus time | Limits hold with Wi-Fi off | 3 wk |
| 4. Apps | Usage reports, blocklist | Renamed blocked app still closes | 2 wk |
| 5. Parent app | All screens, push, time requests | Request approved from a notification | 2 wk |
| 6. Automation | Tokens, webhooks, audit | n8n grants bonus time once, even on retry | 1 wk |
| 7. Ship | Web filtering, MSI, signed updates, hardening | Clean install and uninstall on a fresh VM | 3 wk |