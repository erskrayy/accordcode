import os
import sys

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
from accordcode import AccordCodeClient  # noqa: E402

client = AccordCodeClient(
    base_url=os.environ.get("ACCORDCODE_URL", "http://127.0.0.1:8787"),
    token=os.environ.get("ACCORDCODE_TOKEN", "replace-with-local-token"),
)
session = client.create_session(name="Python SDK example")
print("session", session["id"])
for event in client.prompt(session["id"], "Summarize the project", mode="plan"):
    if event.data.get("type") == "text_delta":
        print(event.data.get("text", ""), end="", flush=True)
    elif event.data.get("type") == "finished":
        print()
detail = client.get_session(session["id"])
print("cost", detail["cost"]["total_usd"], "context", detail["context"])
