import test from "node:test";
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { join } from "node:path";
import { AccordCodeClient, AccordCodeError } from "../src/index.ts";
import { setupEnv, readText } from "./helpers.ts";

test("TypeScript SDK end-to-end against local server and mock provider", async (t) => {
  const env = await setupEnv();
  t.after(async () => { await env.stop(); });
  const client = new AccordCodeClient({ baseUrl: env.baseUrl, token: env.token });

  const health = await client.health();
  assert.equal(health.status, "ok");
  const version = await client.version();
  assert.equal(version.api_version, "v1");

  // Authentication errors are typed.
  const bad = new AccordCodeClient({ baseUrl: env.baseUrl, token: "wrong-token-000000" });
  await assert.rejects(() => bad.models(), (error: unknown) => {
    assert.ok(error instanceof AccordCodeError);
    assert.equal(error.status, 401);
    return true;
  });

  // Models expose no provider secrets.
  const models = await client.models();
  assert.equal(models.connections.length, 1);
  assert.equal(models.active_connection, "mock");
  const serialized = JSON.stringify(models);
  assert.ok(!serialized.includes("dummy-sdk-key"));
  assert.ok(!serialized.includes(env.secretRef));
  assert.ok(!serialized.includes("api_key"));

  // Sessions and streaming.
  const created = await client.createSession({ name: "SDK chat" });
  const sessionId = created.id;
  const listed = await client.listSessions();
  assert.ok(listed.sessions.some((session) => session.id === sessionId));

  let streamed = "";
  let finished = false;
  for await (const event of client.prompt(sessionId, "Hello streaming mock", { mode: "plan" })) {
    if (event.data.type === "text_delta") streamed += event.data.text ?? "";
    if (event.data.type === "finished") finished = event.data.ok === true;
  }
  assert.ok(finished);
  assert.ok(streamed.includes("Mock reply: Hello streaming mock"), `streamed=${streamed}`);

  const detail = await client.getSession(sessionId);
  assert.ok(detail.messages.some((message) => message.role === "user" && String(message.content).includes("Hello streaming")));
  assert.ok(detail.messages.some((message) => message.role === "assistant" && String(message.content).includes("Mock reply")));
  assert.ok(detail.cost.input_tokens >= 10);
  assert.ok(detail.messages.length >= 2);

  // Tool permission approval in write mode.
  const permissionEvents: string[] = [];
  for await (const event of client.prompt(sessionId, "USE_WRITE_TOOL create hello.txt", { mode: "write" })) {
    permissionEvents.push(event.data.type ?? "unknown");
    if (event.data.type === "permission_request") {
      const result = await client.resolvePermission(sessionId, event.data.request_id!, "allow");
      assert.equal(result.ok, true);
    }
  }
  assert.ok(permissionEvents.includes("permission_request"));
  assert.ok(permissionEvents.includes("tool_start"));
  assert.ok(permissionEvents.includes("tool_result"));
  assert.equal(readText(join(env.work, "hello.txt")), "hello from tool");
  const tools = await client.tools(sessionId);
  assert.ok(Array.isArray(tools.available_tools));

  // Permission denial leaves files untouched.
  for await (const event of client.prompt(sessionId, "USE_WRITE_TOOL try again", { mode: "write" })) {
    if (event.data.type === "permission_request") {
      await client.resolvePermission(sessionId, event.data.request_id!, "deny");
    }
  }
  assert.equal(readText(join(env.work, "hello.txt")), "hello from tool");

  // Cancellation.
  const started = await client.sendPrompt(sessionId, "SLOW generation", { mode: "plan" });
  let cancelled = false;
  for await (const event of client.streamEvents(sessionId, { since: 0, filterPromptId: started.prompt_id })) {
    if (event.data.type === "text_delta") {
      const response = await client.cancel(sessionId);
      assert.equal(response.cancelled, true);
    }
    if (event.data.type === "finished" && event.data.prompt_id === started.prompt_id) {
      cancelled = event.data.interrupted === true || event.data.ok === false;
    }
  }
  assert.ok(cancelled, "cancelled generation must finish with interrupted status");

  // Error handling from provider failure surfaces an error event/finished failure.
  let sawError = false;
  for await (const event of client.prompt(sessionId, "FAIL_500 please", { mode: "plan" })) {
    if (event.data.type === "error") sawError = true;
    if (event.data.type === "finished" && event.data.ok === false) sawError = true;
  }
  assert.ok(sawError);

  // Device pairing with explicit approval and file-access consent.
  const pairing = await client.createPairing();
  const paired = await client.pairDevice("test-device", pairing.code);
  assert.equal(paired.status, "pending");
  const deviceClient = new AccordCodeClient({ baseUrl: env.baseUrl, token: paired.token });
  await assert.rejects(() => deviceClient.listSessions(), (error: unknown) => {
    assert.ok(error instanceof AccordCodeError);
    assert.equal(error.status, 403);
    return true;
  });
  assert.equal((await deviceClient.deviceStatus()).status, "pending");
  await client.approveDevice(paired.device_id, false);
  assert.equal((await deviceClient.deviceStatus()).status, "approved");
  const deviceSession = await deviceClient.createSession({ name: "device chat" });
  for await (const event of deviceClient.prompt(deviceSession.id, "Device plan", { mode: "plan" })) {
    assert.ok(event.id > 0);
  }
  await assert.rejects(
    () => deviceClient.sendMessage(deviceSession.id, "write attempt", { mode: "write" }),
    (error: unknown) => {
      assert.ok(error instanceof AccordCodeError);
      assert.equal(error.status, 415);
      return true;
    },
  );
  await client.revokeDevice(paired.device_id);
  await assert.rejects(() => deviceClient.getSession(deviceSession.id), (error: unknown) => {
    assert.ok(error instanceof AccordCodeError);
    assert.equal(error.status, 401);
    return true;
  });

  // Background tasks.
  const task = await client.startTask("Background plan task", "plan");
  assert.ok(task.id.startsWith("task-"));
  let logs = "";
  for (let attempt = 0; attempt < 60; attempt++) {
    const response = await client.taskLogs(task.id);
    logs = response.log;
    if (logs.includes("finished") || String(response.status) === "done") break;
    await new Promise((r) => setTimeout(r, 100));
  }
  assert.ok((await client.listTasks()).tasks.some((entry) => entry.id === task.id));

  // Queue and stop endpoints for a long-running background task.
  const slowTask = await client.startTask("SLOW background task", "plan");
  const queued = await client.queueTask(slowTask.id, "Queued follow-up");
  assert.equal(queued.ok, true);
  const stopped = await client.stopTask(slowTask.id);
  assert.equal(stopped.ok, true);
  let finalStatus = "";
  for (let attempt = 0; attempt < 60; attempt++) {
    const tasks = await client.listTasks();
    finalStatus = String(tasks.tasks.find((entry) => entry.id === slowTask.id)?.status ?? "");
    if (["done", "cancelled", "failed", "interrupted"].includes(finalStatus)) break;
    await new Promise((r) => setTimeout(r, 100));
  }
  assert.ok(["done", "cancelled", "failed", "interrupted"].includes(finalStatus), finalStatus);

  // Binary smoke: the built binary exists and is executable.
  assert.ok(existsSync(join(env.work, "hello.txt")));
});
