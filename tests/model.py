"""Stands in for a model behind a router, and for Codex's own: it writes one file when asked for a change. Pi's review
always passes, and Codex's only if its commands could read that file. Prints its port."""

import http.server
import json


class Model(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        asked = self.rfile.read(int(self.headers["Content-Length"])).decode()
        if self.path.endswith("/responses"):
            return self.codex(json.loads(asked)["input"])
        if self.headers["Authorization"] != "Bearer made-up":
            return self.send_error(401)
        if json.loads(asked)["model"] == "unpaid":
            return self.send_error(402)
        if '"role":"tool"' not in asked and '\\"verdict\\"' not in asked:
            call = {"name": "write", "arguments": json.dumps({"path": "hello.txt", "content": "hello\n"})}
            delta, why = {"tool_calls": [{"index": 0, "id": "1", "type": "function", "function": call}]}, "tool_calls"
        else:
            delta, why = {"content": 'Done.\n{"verdict":"pass"}'}, "stop"
        usage = {"prompt_tokens": 1000, "completion_tokens": 10, "total_tokens": 1010}
        chunk = {"id": "1", "object": "chat.completion.chunk", "created": 0, "model": "stand-in"}
        parts = [
            {**chunk, "choices": [{"index": 0, "delta": {"role": "assistant", **delta}, "finish_reason": None}]},
            {**chunk, "choices": [{"index": 0, "delta": {}, "finish_reason": why}], "usage": usage},
        ]
        self.stream("".join(f"data: {json.dumps(part)}\n\n" for part in parts) + "data: [DONE]\n\n")

    def codex(self, talk):
        said = [json.dumps(item["output"]) for item in talk if item["type"] == "custom_tool_call_output"]
        if not said:
            command = "cat hello.txt" if '\\"verdict\\"' in json.dumps(talk[-1]) else "echo hello > hello.txt"
            script = f"text(await tools.exec_command({json.dumps({'cmd': command})}))"
            item = {"type": "custom_tool_call", "id": "1", "call_id": "1", "name": "exec", "input": script}
        else:
            verdict = "pass" if "hello" in said[-1] else "none"
            content = [{"type": "output_text", "text": json.dumps({"verdict": verdict})}]
            item = {"type": "message", "id": "1", "role": "assistant", "content": content}
        usage = {"input_tokens": 1000, "output_tokens": 10, "total_tokens": 1010}
        parts = [
            {"type": "response.created", "response": {"id": "1"}},
            {"type": "response.output_item.done", "output_index": 0, "item": item},
            {"type": "response.completed", "response": {"id": "1", "usage": usage}},
        ]
        self.stream("".join(f"event: {part['type']}\ndata: {json.dumps(part)}\n\n" for part in parts))

    def stream(self, text):
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.wfile.write(text.encode())

    def log_message(self, *args):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model)
print(server.server_port, flush=True)
server.serve_forever()
