"""Loopback-only chat completions for one recording."""

from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import threading
import time


class Scenario:
    def __init__(self, steps):
        self.steps = steps
        self.index = 0
        self.error = None

    def respond(self, request):
        if self.index >= len(self.steps):
            raise ValueError("unexpected extra request")
        step = self.steps[self.index]
        model = "demo/" + step.get("model", "default")
        if request["model"] != model:
            raise ValueError(f"expected model {model}, got {request['model']}")

        # Never satisfy a tool check with text from a previous turn or the tool schema.
        messages = request["messages"]
        previous = self.steps[self.index - 1] if self.index else {}
        if "tool" in previous:
            follow_up = step.get("follow_up", False)
            last = messages[-2] if follow_up else messages[-1]
            if last["role"] != "tool" or last["tool_call_id"] != f"call_{self.index}":
                raise ValueError("missing result for the previous tool call")
            text = last["content"]
            if follow_up:
                if json.loads(text)["status"] != "running" or messages[-1]["role"] != "user":
                    raise ValueError("expected a question while the tool was running")
                text = messages[-1]["content"]
        else:
            text = "\n".join(m["content"] for m in messages if m["role"] == "user")
        for expected in step.get("expect", []):
            if expected not in text:
                raise ValueError(f"missing {expected!r} in {text[-600:]!r}")

        message = {"role": "assistant", "content": step.get("content")}
        if "tool" in step:
            message["tool_calls"] = [{
                "id": f"call_{self.index + 1}",
                "type": "function",
                "function": {"name": step["tool"], "arguments": json.dumps(step["arguments"])},
            }]
        elif not message["content"]:
            raise ValueError("step needs a tool or content")
        time.sleep(step.get("delay", 0.45))
        self.index += 1
        finish = "tool_calls" if "tool" in step else "stop"
        return {"choices": [{"message": message, "finish_reason": finish}]}

    def verify(self):
        if self.error:
            raise ValueError(f"step {self.index + 1}: {self.error}")
        if self.index != len(self.steps):
            raise ValueError(f"only received {self.index} of {len(self.steps)} requests")


@contextmanager
def serve(steps):
    scenario = Scenario(steps)

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            try:
                request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                response = scenario.respond(request)
            except Exception as exc:
                scenario.error = scenario.error or exc
                self.send_error(400, "Demo request mismatch")
                return
            body = json.dumps(response).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with HTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}/chat/completions"
        finally:
            server.shutdown()
            thread.join()
            if scenario.error:
                scenario.verify()
        scenario.verify()
