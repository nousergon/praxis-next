"""Stands in for a model behind a router: it writes one file when asked for a change, and passes every review.
Prints its port."""

import http.server
import json


class Model(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        asked = self.rfile.read(int(self.headers["Content-Length"])).decode()
        if self.headers["Authorization"] != "Bearer made-up":
            return self.send_error(401)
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
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.wfile.write("".join(f"data: {json.dumps(part)}\n\n" for part in parts).encode() + b"data: [DONE]\n\n")

    def log_message(self, *args):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model)
print(server.server_port, flush=True)
server.serve_forever()
