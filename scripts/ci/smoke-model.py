"""A stand-in OpenAI-compatible model for smoke-server.sh: every request is answered "OK".

smoke-model.py <address> <port>
"""

import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

USAGE = {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}


class Model(BaseHTTPRequestHandler):
    def reply(self, kind, body):
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        models = {"object": "list", "data": [{"id": "smoke", "object": "model"}]}
        self.reply("application/json", json.dumps(models).encode())

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        request = json.loads(self.rfile.read(length) or b"{}")
        base = {"id": "smoke", "created": 0, "model": "smoke"}
        if not request.get("stream"):
            message = {"role": "assistant", "content": "OK"}
            choice = {"index": 0, "message": message, "finish_reason": "stop"}
            answer = {**base, "object": "chat.completion", "choices": [choice], "usage": USAGE}
            self.reply("application/json", json.dumps(answer).encode())
            return
        chunk = {**base, "object": "chat.completion.chunk"}
        first = {"index": 0, "delta": {"role": "assistant", "content": "OK"}, "finish_reason": None}
        last = {"index": 0, "delta": {}, "finish_reason": "stop"}
        events = [
            {**chunk, "choices": [first]},
            {**chunk, "choices": [last]},
            {**chunk, "choices": [], "usage": USAGE},
        ]
        body = "".join(f"data: {json.dumps(event)}\n\n" for event in events) + "data: [DONE]\n\n"
        self.reply("text/event-stream", body.encode())


ThreadingHTTPServer((sys.argv[1], int(sys.argv[2])), Model).serve_forever()
