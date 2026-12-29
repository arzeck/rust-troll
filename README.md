# rust-troll (Phase 0 Spike)

Parental control system for Windows PCs. See [docs/SPEC.md](docs/SPEC.md) for the full specification.

Phase 0 covers only the LAN-only vertical slice:
- `server/` — Bun + Elysia WebSocket & HTTP server (`GET /v1/agent/ws`, `POST /lock`)
- `agent/` — Rust console agent (`--dry-run` or `LockWorkStation`)
- `docs/SPEC.md` — specification

Database, pairing, login, Windows service, UI, and Docker are out of scope for Phase 0.

## Prerequisites

- [Bun](https://bun.sh/) (tested with `1.4.2`)
- Rust stable toolchain (tested with `1.100.0`)
- Windows 10/11 (for real `LockWorkStation`; `--dry-run` works anywhere)

## Configuration

Copy `.env.example` to `.env` and set a strong random `DEV_TOKEN`:

```powershell
Copy-Item .env.example .env
# Generate a random hex token:
[Convert]::ToHexString((1..32 | ForEach-Object { Get-Random -Maximum 256 }))
```

`.env` is git-ignored. Never commit real tokens.

Default values keep the server on loopback (`127.0.0.1:3000`). To test from another device on your LAN, set `HOST` to your PC's LAN IP (do not expose the server to the public internet) and update `SERVER_URL` to match.

## Run the Server

```powershell
cd server
bun install
bun run start
```

The server refuses to start if `DEV_TOKEN` is unset or empty. Both `GET /v1/agent/ws` and `POST /lock` require `Authorization: Bearer <DEV_TOKEN>`.

## Run the Agent

The agent reads `SERVER_URL` and `DEV_TOKEN` from environment variables, falling back to `.env` or `../.env` if unset.

**Dry run (recommended first — logs instead of locking):**

```powershell
cd agent
cargo run -- --dry-run
```

**Real lock test (locks your Windows session when `POST /lock` is called):**

```powershell
cd agent
cargo run
```

## Trigger a Lock (`curl`)

With both server and agent running:

```powershell
curl.exe -i -X POST "http://127.0.0.1:3000/lock" `
  -H "Authorization: Bearer your-token-from-.env"
```

Or on bash/macOS/Linux:

```bash
curl -i -X POST "http://127.0.0.1:3000/lock" \
  -H "Authorization: Bearer $DEV_TOKEN"
```

Expected responses:
- `200 OK` — `{"ok":true,"id":"<uuid>","status":"ok"}` after the agent acknowledges the lock
- `401 Unauthorized` — missing or invalid bearer token
- `502 Bad Gateway` — agent returned an error/ignored ack or disconnected before acking
- `503 Service Unavailable` — no agent is currently connected
- `504 Gateway Timeout` — agent did not acknowledge within 5 seconds

## Checks & Tests

```powershell
# Server
cd server
bun test
bun run typecheck

# Agent
cd ..\agent
cargo fmt --check
cargo clippy -- -D warnings
cargo test
```
