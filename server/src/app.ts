import { createHash, timingSafeEqual } from "node:crypto";
import { Elysia } from "elysia";
import {
  type AckPayload,
  createCommandEnvelope,
  parseAckEnvelope,
} from "./protocol.ts";

export interface AppOptions {
  devToken: string;
  ackTimeoutMs?: number;
}

interface PendingCommand {
  resolve: (result: AckOutcome) => void;
  timer: ReturnType<typeof setTimeout>;
}

type AckOutcome =
  | { kind: "ack"; ack: AckPayload }
  | { kind: "timeout" }
  | { kind: "disconnected" };

interface AgentSocket {
  send: (data: string) => unknown;
  close: (code?: number, reason?: string) => unknown;
}

const DEFAULT_ACK_TIMEOUT_MS = 5_000;

function digestToken(value: string): Buffer {
  return createHash("sha256").update(value, "utf8").digest();
}

function isAuthorized(
  authHeader: string | null | undefined,
  expectedDigest: Buffer,
): boolean {
  if (!authHeader) return false;
  const match = /^Bearer (.+)$/i.exec(authHeader.trim());
  if (!match?.[1]) return false;
  return timingSafeEqual(digestToken(match[1]), expectedDigest);
}

export function createApp(options: AppOptions) {
  const token = options.devToken.trim();
  if (!token) {
    throw new Error("DEV_TOKEN must be set and non-empty");
  }

  const expectedDigest = digestToken(token);
  const ackTimeoutMs = options.ackTimeoutMs ?? DEFAULT_ACK_TIMEOUT_MS;

  let activeAgent: AgentSocket | null = null;
  let activeAgentId: string | null = null;
  const pending = new Map<string, PendingCommand>();

  function clearPending(kind: "disconnected") {
    for (const [id, entry] of pending.entries()) {
      clearTimeout(entry.timer);
      entry.resolve({ kind });
      pending.delete(id);
    }
  }

  return new Elysia()
    .ws("/v1/agent/ws", {
      beforeHandle({ headers, status }) {
        if (!isAuthorized(headers.authorization, expectedDigest)) {
          return status(401, { error: "unauthorized" });
        }
      },
      open(ws) {
        if (activeAgent && activeAgentId !== ws.id) {
          console.log("[ws] replacing existing agent connection");
          clearPending("disconnected");
          try {
            activeAgent.close(1000, "replaced");
          } catch {
            // ignore close errors on replaced socket
          }
        }
        activeAgent = ws;
        activeAgentId = ws.id;
        console.log(`[ws] agent connected (${ws.id})`);
      },
      message(_ws, raw) {
        const ackEnv = parseAckEnvelope(raw);
        if (!ackEnv) {
          console.warn("[ws] ignoring unrecognized or invalid message");
          return;
        }
        const entry = pending.get(ackEnv.payload.command_id);
        if (!entry) {
          console.warn(
            `[ws] received ack for unknown/expired command ${ackEnv.payload.command_id}`,
          );
          return;
        }
        clearTimeout(entry.timer);
        pending.delete(ackEnv.payload.command_id);
        entry.resolve({ kind: "ack", ack: ackEnv.payload });
      },
      close(ws, code, reason) {
        if (activeAgentId === ws.id) {
          console.log(
            `[ws] agent disconnected (${ws.id}, code=${code}, reason=${reason})`,
          );
          activeAgent = null;
          activeAgentId = null;
          clearPending("disconnected");
        }
      },
    })
    .post("/lock", async ({ headers, status }) => {
      if (!isAuthorized(headers.authorization, expectedDigest)) {
        return status(401, { error: "unauthorized" });
      }

      if (!activeAgent) {
        return status(503, { error: "no_agent_connected" });
      }

      const envelope = createCommandEnvelope("command.lock", {});

      const outcome = await new Promise<AckOutcome>((resolve) => {
        const timer = setTimeout(() => {
          pending.delete(envelope.id);
          resolve({ kind: "timeout" });
        }, ackTimeoutMs);

        pending.set(envelope.id, { resolve, timer });

        try {
          activeAgent?.send(JSON.stringify(envelope));
        } catch {
          clearTimeout(timer);
          pending.delete(envelope.id);
          resolve({ kind: "disconnected" });
        }
      });

      if (outcome.kind === "timeout") {
        return status(504, {
          ok: false,
          id: envelope.id,
          error: "ack_timeout",
        });
      }

      if (outcome.kind === "disconnected") {
        return status(502, {
          ok: false,
          id: envelope.id,
          error: "agent_disconnected",
        });
      }

      if (outcome.ack.ok && outcome.ack.status === "ok") {
        return status(200, {
          ok: true,
          id: envelope.id,
          status: outcome.ack.status,
        });
      }

      return status(502, {
        ok: false,
        id: envelope.id,
        status: outcome.ack.status,
        ...(outcome.ack.reason !== undefined
          ? { reason: outcome.ack.reason }
          : {}),
      });
    });
}
