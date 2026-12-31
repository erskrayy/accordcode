import { AccordCodeClient } from "../src/index.ts";

const client = new AccordCodeClient({
  baseUrl: process.env.ACCORDCODE_URL ?? "http://127.0.0.1:8787",
  token: process.env.ACCORDCODE_TOKEN ?? "replace-with-local-token",
});

const created = await client.createSession({ name: "SDK example" });
console.log("session", created.id);

for await (const event of client.prompt(created.id, "Explain the repository layout", { mode: "plan" })) {
  if (event.data.type === "text_delta") process.stdout.write(event.data.text ?? "");
  if (event.data.type === "finished") console.log("\nfinished");
}

const detail = await client.getSession(created.id);
console.log("cost", detail.cost.total_usd, "context", detail.context);
