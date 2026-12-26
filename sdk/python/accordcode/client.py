"""Zero-dependency client for the AccordCode local HTTP API."""

from __future__ import annotations

import json
import time
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass
from typing import Any, Callable, Iterator, Literal

RunMode = Literal["plan", "write", "auto"]
PermissionDecision = Literal["allow", "deny", "allow_always", "deny_always"]


class AccordCodeError(Exception):
    def __init__(self, message: str, status: int = 0, kind: str = "error", body: Any = None):
        super().__init__(message)
        self.status = status
        self.kind = kind
        self.body = body


@dataclass
class StreamEvent:
    id: int
    event: str
    data: dict[str, Any]


class AccordCodeClient:
    def __init__(self, base_url: str = "http://127.0.0.1:8787", token: str = "", timeout: float = 30.0):
        if not token or not token.strip():
            raise ValueError("token is required")
        self.base_url = base_url.rstrip("/")
        self.token = token
        self.timeout = timeout

    def _url(self, path: str) -> str:
        return f"{self.base_url}/api/v1{path}"

    def _request(
        self,
        method: str,
        path: str,
        body: Any = None,
        timeout: float | None = None,
    ) -> Any:
        data = None if body is None else json.dumps(body).encode("utf-8")
        request = urllib.request.Request(
            self._url(path),
            data=data,
            method=method,
            headers={
                "Authorization": f"Bearer {self.token}",
                "Content-Type": "application/json",
                "Accept": "application/json",
            },
        )
        try:
            with urllib.request.urlopen(request, timeout=timeout or self.timeout) as response:
                raw = response.read()
                return json.loads(raw) if raw else None
        except urllib.error.HTTPError as error:
            raw = error.read()
            try:
                payload = json.loads(raw) if raw else {}
            except ValueError:
                payload = {"raw": raw.decode("utf-8", "replace")}
            message = (payload.get("error") or {}).get("message") or f"HTTP {error.code}"
            kind = (payload.get("error") or {}).get("kind") or "http_error"
            raise AccordCodeError(message, error.code, kind, payload) from None
        except urllib.error.URLError as error:
            if isinstance(error.reason, TimeoutError):
                raise AccordCodeError("Request timed out", 0, "timeout") from None
            raise AccordCodeError(f"Request failed: {error.reason}", 0, "network_error") from None

    # Basic endpoints
    def health(self) -> dict[str, Any]:
        return self._request("GET", "/health")

    def version(self) -> dict[str, Any]:
        return self._request("GET", "/version")

    def models(self) -> dict[str, Any]:
        return self._request("GET", "/models")

    def list_sessions(self, archived: bool = False) -> dict[str, Any]:
        suffix = "?archived=true" if archived else ""
        return self._request("GET", f"/sessions{suffix}")

    def create_session(
        self,
        name: str | None = None,
        model: str | None = None,
        connection_id: str | None = None,
    ) -> dict[str, Any]:
        body: dict[str, Any] = {}
        if name is not None:
            body["name"] = name
        if model is not None:
            body["model"] = model
        if connection_id is not None:
            body["connection_id"] = connection_id
        return self._request("POST", "/sessions", body)

    def get_session(self, session_id: str) -> dict[str, Any]:
        return self._request("GET", f"/sessions/{urllib.parse.quote(session_id, safe='')}")

    def messages(self, session_id: str) -> dict[str, Any]:
        return self._request("GET", f"/sessions/{urllib.parse.quote(session_id, safe='')}/messages")

    def set_model(self, session_id: str, model: str, connection_id: str | None = None) -> dict[str, Any]:
        body: dict[str, Any] = {"model": model}
        if connection_id is not None:
            body["connection_id"] = connection_id
        return self._request(
            "POST", f"/sessions/{urllib.parse.quote(session_id, safe='')}/model", body
        )

    def send_prompt(
        self,
        session_id: str,
        text: str,
        mode: RunMode = "write",
        model: str | None = None,
        connection_id: str | None = None,
    ) -> dict[str, Any]:
        body: dict[str, Any] = {"text": text, "mode": mode}
        if model is not None:
            body["model"] = model
        if connection_id is not None:
            body["connection_id"] = connection_id
        return self._request(
            "POST", f"/sessions/{urllib.parse.quote(session_id, safe='')}/messages", body
        )

    def send_message(self, session_id: str, text: str, **kwargs: Any) -> dict[str, Any]:
        return self.send_prompt(session_id, text, **kwargs)

    def cancel(self, session_id: str) -> dict[str, Any]:
        return self._request(
            "POST", f"/sessions/{urllib.parse.quote(session_id, safe='')}/cancel", {}
        )

    def tools(self, session_id: str) -> dict[str, Any]:
        return self._request("GET", f"/sessions/{urllib.parse.quote(session_id, safe='')}/tools")

    def resolve_permission(
        self, session_id: str, request_id: str, decision: PermissionDecision
    ) -> dict[str, Any]:
        return self._request(
            "POST",
            f"/sessions/{urllib.parse.quote(session_id, safe='')}/permissions/{urllib.parse.quote(request_id, safe='')}",
            {"decision": decision},
        )

    # Background tasks
    def list_tasks(self) -> dict[str, Any]:
        return self._request("GET", "/tasks")

    def start_task(self, prompt: str, mode: str = "auto") -> dict[str, Any]:
        return self._request("POST", "/tasks", {"prompt": prompt, "mode": mode})

    def task_logs(self, task_id: str) -> dict[str, Any]:
        return self._request("GET", f"/tasks/{urllib.parse.quote(task_id, safe='')}/logs")

    def stop_task(self, task_id: str) -> dict[str, Any]:
        return self._request("POST", f"/tasks/{urllib.parse.quote(task_id, safe='')}/stop", {})

    # Device authorization
    def create_pairing(self) -> dict[str, Any]:
        return self._request("POST", "/devices/pairing", {})

    def device_status(self) -> dict[str, Any]:
        return self._request("GET", "/devices/me")

    def list_devices(self) -> dict[str, Any]:
        return self._request("GET", "/devices")

    def approve_device(self, device_id: str, allow_files: bool = False) -> dict[str, Any]:
        return self._request(
            "POST",
            f"/devices/{urllib.parse.quote(device_id, safe='')}/approve",
            {"allow_files": allow_files},
        )

    def revoke_device(self, device_id: str) -> dict[str, Any]:
        return self._request("DELETE", f"/devices/{urllib.parse.quote(device_id, safe='')}")

    @staticmethod
    def pair_device(base_url: str, name: str, code: str, timeout: float = 30.0) -> dict[str, Any]:
        """Pairs a device using a one-time code and returns its pending token."""
        request = urllib.request.Request(
            f"{base_url.rstrip('/')}/api/v1/devices/pair",
            data=json.dumps({"name": name, "code": code}).encode("utf-8"),
            method="POST",
            headers={"Content-Type": "application/json"},
        )
        try:
            with urllib.request.urlopen(request, timeout=timeout) as response:
                return json.loads(response.read())
        except urllib.error.HTTPError as error:
            raw = error.read()
            payload = json.loads(raw) if raw else {}
            raise AccordCodeError(
                (payload.get("error") or {}).get("message") or f"HTTP {error.code}",
                error.code,
                (payload.get("error") or {}).get("kind") or "http_error",
                payload,
            ) from None

    def stream_events(
        self,
        session_id: str,
        since: int = 0,
        reconnect: bool = True,
        max_reconnect_attempts: int = 8,
        stop_on_finished: bool = True,
        filter_prompt_id: str | None = None,
        on_reconnect: Callable[[int], None] | None = None,
    ) -> Iterator[StreamEvent]:
        last_id = since
        attempts = 0
        while True:
            url = self._url(
                f"/sessions/{urllib.parse.quote(session_id, safe='')}/events?since={last_id}"
            )
            request = urllib.request.Request(
                url,
                headers={
                    "Authorization": f"Bearer {self.token}",
                    "Accept": "text/event-stream",
                    "Last-Event-ID": str(last_id),
                },
            )
            saw_finished = False
            try:
                with urllib.request.urlopen(request, timeout=None) as response:
                    if response.status != 200:
                        raise AccordCodeError(f"HTTP {response.status}", response.status, "http_error")
                    attempts = 0
                    event_id = last_id
                    event_name = ""
                    data_lines: list[str] = []
                    for raw_line in response:
                        line = raw_line.decode("utf-8", "replace").rstrip("\r\n")
                        if line == "":
                            if data_lines:
                                raw_data = "\n".join(data_lines)
                                data_lines = []
                                try:
                                    data = json.loads(raw_data)
                                except ValueError:
                                    data = {"type": event_name or "message", "raw": raw_data}
                                event = StreamEvent(event_id, event_name or data.get("type", "message"), data)
                                event_name = ""
                                if event.id > last_id:
                                    last_id = event.id
                                if filter_prompt_id and data.get("prompt_id") and data.get("prompt_id") != filter_prompt_id:
                                    continue
                                if data.get("type") == "finished":
                                    saw_finished = True
                                    yield event
                                    if stop_on_finished:
                                        return
                                    continue
                                yield event
                            continue
                        if line.startswith(":"):
                            continue
                        field, _, value = line.partition(":")
                        if value.startswith(" "):
                            value = value[1:]
                        if field == "id":
                            try:
                                event_id = int(value)
                            except ValueError:
                                pass
                        elif field == "event":
                            event_name = value
                        elif field == "data":
                            data_lines.append(value)
            except AccordCodeError as error:
                if 400 <= error.status < 500 and error.status not in (408, 429):
                    raise
                if not reconnect or saw_finished:
                    if saw_finished:
                        return
                    raise
                attempts += 1
                if attempts > max_reconnect_attempts:
                    raise
                if on_reconnect:
                    on_reconnect(last_id)
                time.sleep(0.15 * attempts)
                continue
            except (urllib.error.URLError, TimeoutError, ConnectionError, OSError) as error:
                if not reconnect or saw_finished:
                    if saw_finished:
                        return
                    raise AccordCodeError(f"SSE stream interrupted: {error}", 0, "network_error") from None
                attempts += 1
                if attempts > max_reconnect_attempts:
                    raise AccordCodeError(f"SSE stream interrupted: {error}", 0, "network_error") from None
                if on_reconnect:
                    on_reconnect(last_id)
                time.sleep(0.15 * attempts)
                continue
            if saw_finished or not reconnect:
                return
            attempts += 1
            if attempts > max_reconnect_attempts:
                raise AccordCodeError("SSE stream closed before finished event", 0, "stream_closed")
            if on_reconnect:
                on_reconnect(last_id)
            time.sleep(0.15 * attempts)

    def prompt(
        self,
        session_id: str,
        text: str,
        mode: RunMode = "write",
        model: str | None = None,
        connection_id: str | None = None,
        **stream_options: Any,
    ) -> Iterator[StreamEvent]:
        started = self.send_prompt(session_id, text, mode=mode, model=model, connection_id=connection_id)
        yield from self.stream_events(
            session_id,
            since=0,
            filter_prompt_id=started["prompt_id"],
            **stream_options,
        )
