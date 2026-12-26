import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import { chmodSync, mkdtempSync, mkdirSync, rmSync, writeFileSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";

export const repoRoot = resolve(dirname(new URL(import.meta.url).pathname), "../../..");
export const accordcodeBin = process.env.ACCORDCODE_BIN || join(repoRoot, "target/debug/accordcode");

export interface TestEnv {
  baseUrl: string;
  token: string;
  storage: string;
  work: string;
  temp: string;
  secretRef: string;
  mockPort: number;
  stop: () => Promise<void>;
}

function waitForLine(child: ChildProcess, stream: NodeJS.ReadableStream, pattern: RegExp, timeoutMs = 10_000): Promise<string> {
  return new Promise((resolveLine, reject) => {
    let buffer = "";
    const timer = setTimeout(() => {
      cleanup();
      reject(new Error(`Timed out waiting for ${pattern}`));
    }, timeoutMs);
    const onData = (chunk: Buffer) => {
      buffer += chunk.toString();
      let index;
      while ((index = buffer.indexOf("\n")) !== -1) {
        const line = buffer.slice(0, index).trim();
        buffer = buffer.slice(index + 1);
        if (pattern.test(line)) {
          cleanup();
          resolveLine(line);
          return;
        }
      }
    };
    const onErr = (chunk: Buffer) => { buffer += chunk.toString(); };
    const cleanup = () => {
      clearTimeout(timer);
      stream.off("data", onData);
      stream.off("error", onErr);
    };
    stream.on("data", onData);
    stream.on("error", onErr);
  });
}

export async function setupEnv(): Promise<TestEnv> {
  const temp = mkdtempSync(join(tmpdir(), "accordcode-sdk-"));
  const storage = join(temp, "storage");
  const work = join(temp, "work");
  mkdirSync(storage, { mode: 0o700 });
  mkdirSync(work, { mode: 0o700 });
  chmodSync(temp, 0o700);
  chmodSync(storage, 0o700);
  chmodSync(work, 0o700);
  const secretRef = `sdk-test-${process.pid}-${Date.now()}-${Math.random().toString(16).slice(2)}`;

  const provider = spawn("python3", [join(repoRoot, "tests/platform/mock_provider.py")], {
    stdio: ["ignore", "pipe", "pipe"],
  });
  const portLine = await waitForLine(provider, provider.stdout!, /^PORT=\d+$/);
  const mockPort = Number(portLine.split("=")[1]);

  const stored = spawnSync("secret-tool", [
    "store", "--label=AccordCode SDK test", "application", "accordcode", "reference", secretRef,
  ], { input: "dummy-sdk-key" });
  if (stored.status !== 0) {
    provider.kill();
    throw new Error(`secret-tool store failed: ${stored.stderr?.toString()}`);
  }
  const connections = {
    version: 1,
    connections: [{
      id: "mock",
      name: "Mock",
      base_url: `http://127.0.0.1:${mockPort}/v1`,
      protocol: "open_ai_chat_completions",
      auth: { type: "api_key", data: secretRef },
      model_ids: ["mock-model"],
    }],
    pending_cleanup: [],
    selected_connection: "mock",
  };
  const connectionsPath = join(storage, "connections.json");
  writeFileSync(connectionsPath, JSON.stringify(connections, null, 2), { mode: 0o600 });
  chmodSync(connectionsPath, 0o600);

  const token = `test-token-${Math.random().toString(16).slice(2)}${Date.now()}`;
  const server = spawn(accordcodeBin, [
    "serve", "--storage", storage, "--cwd", work, "--port", "0", "--token", token,
  ], { stdio: ["ignore", "pipe", "pipe"] });
  let serverErr = "";
  server.stderr!.on("data", (chunk) => { serverErr += chunk.toString(); });
  const urlLine = await waitForLine(server, server.stdout!, /^ACCORDCODE_SERVER_URL=/);
  const baseUrl = urlLine.replace(/^ACCORDCODE_SERVER_URL=/, "");

  return {
    baseUrl,
    token,
    storage,
    work,
    temp,
    secretRef,
    mockPort,
    stop: async () => {
      server.kill("SIGTERM");
      provider.kill("SIGTERM");
      await new Promise((r) => setTimeout(r, 150));
      spawnSync("secret-tool", ["clear", "application", "accordcode", "reference", secretRef]);
      rmSync(temp, { recursive: true, force: true });
    },
  };
}

export function readText(path: string): string {
  return readFileSync(path, "utf8");
}
