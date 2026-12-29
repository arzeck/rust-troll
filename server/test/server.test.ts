import { afterEach, describe, expect, it } from "bun:test";
import { createApp } from "../src/app.ts";
import { createCommandEnvelope, type Envelope } from "../src/protocol.ts";

const TOKEN = "test-dev-token-12345";

interface StartedServer {
  baseUrl: string;
  wsUrl: string;
  stop: () => void;
}

const servers: StartedServer[] = [];

function startTestServer(ackTimeoutMs = 200): StartedServer {
  const app = createApp({ devToken: TOKEN, ackTimeoutMs }).listen({
    hostname: "127.0.0.1",
    port: 0,
  });
  const port = app.server?.port;
  if (!port) throw new Error("failed to bind ephemeral port");
  const entry: StartedServer = {
    baseUrl: `http://127.0.0.1:${port}`,
    wsUrl: `ws://127.0.0.1:${port}/v1/agent/ws`,
    stop: () => {
      app.stop(true);
    },
  };
  servers.push(entry);
  return entry;
}

function openAgent(wsUrl: string, token = TOKEN): Promise<WebSocket> {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(wsUrl, {
      headers: { Authorization: `Bearer ${token}` },
    });
    const onOpen = () => {
      ws.removeEventListener("error", onError);
      resolve(ws);
    };
    const onError = (err: Event) => {
      ws.removeEventListener("open", onOpen);
      reject(err);
    };
    ws.addEventListener("open", onOpen, { once: true });
    ws.addEventListener("error", onError, { once: true });
  });
}

afterEach(() => {
  while (servers.length > 0) {
    servers.pop()?.stop();
  }
});

describe("rust-troll Phase 0 server", () => {
  it("refuses to create app when DEV_TOKEN is empty", () => {
    expect(() => createApp({ devToken: "" })).toThrow();
    expect(() => createApp({ devToken: "   " })).toThrow();
  });

  it("refuses to start index.ts when DEV_TOKEN is unset", async () => {
    const proc = Bun.spawn(["bun", "src/index.ts"], {
      cwd: `${import.meta.dir}/..`,
      env: { ...process.env, DEV_TOKEN: "" },
      stderr: "pipe",
      stdout: "pipe",
    });
    const exitCode = await proc.exited;
    expect(exitCode).not.toBe(0);
  });

  it("rejects POST /lock with missing or wrong token", async () => {
    const srv = startTestServer();

    const missing = await fetch(`${srv.baseUrl}/lock`, { method: "POST" });
    expect(missing.status).toBe(401);

    const wrong = await fetch(`${srv.baseUrl}/lock`, {
      method: "POST",
      headers: { Authorization: "Bearer wrong-token" },
    });
    expect(wrong.status).toBe(401);
  });

  it("rejects GET /v1/agent/ws with wrong or missing token", async () => {
    const srv = startTestServer();

    const res = await fetch(`${srv.baseUrl}/v1/agent/ws`, {
      headers: {
        Authorization: "Bearer wrong-token",
        Upgrade: "websocket",
        Connection: "Upgrade",
      },
    });
    expect(res.status).toBe(401);

    await expect(openAgent(srv.wsUrl, "wrong-token")).rejects.toBeDefined();
  });

  it("returns 503 when no agent is connected", async () => {
    const srv = startTestServer();
    const res = await fetch(`${srv.baseUrl}/lock`, {
      method: "POST",
      headers: { Authorization: `Bearer ${TOKEN}` },
    });
    expect(res.status).toBe(503);
    const body = (await res.json()) as { error: string };
    expect(body.error).toBe("no_agent_connected");
  });

  it("sends command.lock envelope and returns 200 after agent ack", async () => {
    const srv = startTestServer(2_000);
    const ws = await openAgent(srv.wsUrl);
    const receivedEnvelopes: Envelope[] = [];

    ws.addEventListener("message", (event) => {
      const env = JSON.parse(String(event.data)) as Envelope;
      receivedEnvelopes.push(env);
      ws.send(
        JSON.stringify(
          createCommandEnvelope("ack", {
            command_id: env.id,
            ok: true,
            status: "ok",
          }),
        ),
      );
    });

    const res = await fetch(`${srv.baseUrl}/lock`, {
      method: "POST",
      headers: { Authorization: `Bearer ${TOKEN}` },
    });
    ws.close();

    expect(res.status).toBe(200);
    const body = (await res.json()) as {
      ok: boolean;
      id: string;
      status: string;
    };
    expect(body.ok).toBe(true);
    expect(body.status).toBe("ok");
    const received = receivedEnvelopes[0];
    expect(received).toBeDefined();
    expect(received?.v).toBe(1);
    expect(received?.type).toBe("command.lock");
    expect(received?.id).toBe(body.id);
    expect(typeof received?.ts).toBe("string");
  });

  it("returns 502 when agent acks failure", async () => {
    const srv = startTestServer(2_000);
    const ws = await openAgent(srv.wsUrl);

    ws.addEventListener("message", (event) => {
      const env = JSON.parse(String(event.data)) as Envelope;
      ws.send(
        JSON.stringify(
          createCommandEnvelope("ack", {
            command_id: env.id,
            ok: false,
            status: "error",
            reason: "lock_failed",
          }),
        ),
      );
    });

    const res = await fetch(`${srv.baseUrl}/lock`, {
      method: "POST",
      headers: { Authorization: `Bearer ${TOKEN}` },
    });
    ws.close();

    expect(res.status).toBe(502);
    const body = (await res.json()) as { ok: boolean; reason?: string };
    expect(body.ok).toBe(false);
    expect(body.reason).toBe("lock_failed");
  });

  it("returns 504 when agent does not ack before timeout", async () => {
    const srv = startTestServer(150);
    const ws = await openAgent(srv.wsUrl);

    const res = await fetch(`${srv.baseUrl}/lock`, {
      method: "POST",
      headers: { Authorization: `Bearer ${TOKEN}` },
    });
    ws.close();

    expect(res.status).toBe(504);
    const body = (await res.json()) as { ok: boolean; error: string };
    expect(body.ok).toBe(false);
    expect(body.error).toBe("ack_timeout");
  });
});
