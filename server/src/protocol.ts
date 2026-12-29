export const PROTOCOL_VERSION = 1 as const;
export const LOCK_EXPIRY_MS = 60_000;

export interface Envelope<TPayload = Record<string, unknown>> {
  v: typeof PROTOCOL_VERSION;
  id: string;
  type: string;
  ts: string;
  payload: TPayload;
}

export type AckStatus = "ok" | "ignored" | "error";

export interface AckPayload {
  command_id: string;
  ok: boolean;
  status: AckStatus;
  reason?: string | undefined;
}

export function createCommandEnvelope<TPayload = Record<string, unknown>>(
  type: string,
  payload: TPayload,
  now: Date = new Date(),
  id: string = crypto.randomUUID(),
): Envelope<TPayload> {
  return {
    v: PROTOCOL_VERSION,
    id,
    type,
    ts: now.toISOString(),
    payload,
  };
}

export function parseAckEnvelope(raw: unknown): Envelope<AckPayload> | null {
  let value: unknown = raw;
  if (typeof raw === "string") {
    try {
      value = JSON.parse(raw);
    } catch {
      return null;
    }
  } else if (raw instanceof Uint8Array) {
    try {
      value = JSON.parse(new TextDecoder().decode(raw));
    } catch {
      return null;
    }
  }

  if (typeof value !== "object" || value === null) {
    return null;
  }

  const obj = value as Record<string, unknown>;
  if (
    obj.v !== PROTOCOL_VERSION ||
    typeof obj.id !== "string" ||
    obj.type !== "ack" ||
    typeof obj.ts !== "string" ||
    typeof obj.payload !== "object" ||
    obj.payload === null
  ) {
    return null;
  }

  const payload = obj.payload as Record<string, unknown>;
  const status = payload.status;
  if (
    typeof payload.command_id !== "string" ||
    typeof payload.ok !== "boolean" ||
    (status !== "ok" && status !== "ignored" && status !== "error")
  ) {
    return null;
  }

  if (payload.reason !== undefined && typeof payload.reason !== "string") {
    return null;
  }

  return {
    v: PROTOCOL_VERSION,
    id: obj.id,
    type: "ack",
    ts: obj.ts,
    payload: {
      command_id: payload.command_id,
      ok: payload.ok,
      status,
      ...(payload.reason !== undefined ? { reason: payload.reason } : {}),
    },
  };
}
