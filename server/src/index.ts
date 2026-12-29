import { createApp } from "./app.ts";

const devToken = process.env.DEV_TOKEN?.trim();
if (!devToken) {
  console.error("ERROR: DEV_TOKEN environment variable must be set.");
  process.exit(1);
}

const hostname = process.env.HOST?.trim() || "127.0.0.1";
const rawPort = process.env.PORT?.trim() || "3000";
const port = Number.parseInt(rawPort, 10);
if (!Number.isInteger(port) || port < 1 || port > 65535) {
  console.error(`ERROR: invalid PORT value "${rawPort}".`);
  process.exit(1);
}

const app = createApp({ devToken }).listen({ hostname, port });

console.log(
  `rust-troll server listening on http://${app.server?.hostname}:${app.server?.port} (LAN only)`,
);
