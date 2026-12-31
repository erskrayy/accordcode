import { AccordCodeClient, AccordCodeError } from "../src/index.ts";

const client = new AccordCodeClient({
  baseUrl: process.env.ACCORDCODE_URL ?? "http://127.0.0.1:8787",
  token: process.env.ACCORDCODE_TOKEN ?? "replace-with-local-token",
});

try {
  const { sessions } = await client.listSessions();
  if (!sessions.length) throw new Error("Create a session first");
  const session = sessions[0];
  const controller = new AbortController();
  setTimeout(() => controller.abort(), 10_000);
  for await (const event of client.streamEvents(session.id, { signal: controller.signal })) {
    console.log(event.id, event.data.type);
  }
} catch (error) {
  if (error instanceof AccordCodeError) {
    console.error(`API error ${error.status} (${error.kind}): ${error.message}`);
  } else {
    throw error;
  }
}
