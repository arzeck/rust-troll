# Antigravity kickoff prompt

Create an empty `rust-troll` folder, put the spec at `docs/SPEC.md`, open the folder in Antigravity and paste the prompt below.

---

You are building `rust-troll`, a parental control system for Windows PCs. `docs/SPEC.md` is the source of truth. Read all of it before writing code.

**Your task now: Phase 0 only.**

1. Create the repo layout from section 3, but only the folders Phase 0 needs: `agent/` (Cargo workspace), `server/` and `docs/`.
2. `server/`: Bun + Elysia + TypeScript with
   - `GET /v1/agent/ws` for the agent
   - `POST /lock`, which sends `command.lock` using the message envelope in section 8 and returns success only after the agent acks, or an error after 5 seconds or if no agent is connected
   - both routes require `Authorization: Bearer $DEV_TOKEN`; refuse to start if it is unset
3. `agent/`: a Rust console app using `tokio`, `tokio-tungstenite`, `serde` and `windows`
   - connects to the URL in an env var and reconnects with backoff
   - on `command.lock`, calls `LockWorkStation`, then acks success or failure
   - ignores expired and already seen command ids
   - `--dry-run` logs the lock instead of doing it
4. Tests: `bun test` for the route (no agent, wrong token, ack) and `cargo test` for message parsing and expiry.
5. A README with exact commands to run both and a `curl` example.

**Out of scope:** database, pairing, login, Windows service, UI, Docker.

**Rules**
- LAN only. Do not deploy or expose the server.
- Use the latest stable versions and check current docs for crate and library APIs instead of guessing.
- Run `cargo fmt`, `cargo clippy -- -D warnings`, `cargo test` and `bun test`; fix every failure.
- Never run the agent without `--dry-run`. I will test real locking myself.
- Keep secrets in `.env`, which is git-ignored. Commit `.env.example`.
- If the spec is wrong or unclear, stop and ask. Do not silently change the design.

First reply with a short plan and the file list, and wait for my approval. When Phase 0 is done, report what you built, what you verified, and what I need to test by hand. Do not start Phase 1.

---

## For later phases

> Read `docs/SPEC.md` and the current code. Implement Phase N from section 15 only. Plan first and wait for approval. Meet the acceptance test, add the tests from section 14, then report what you verified and what I must check by hand.