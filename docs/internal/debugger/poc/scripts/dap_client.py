"""Minimal DAP client used only for the DBG0 investigation (not product code)."""
import json
import queue
import subprocess
import threading
import time


class DapClient:
    def __init__(self, cmd, cwd=None, log_path=None, creationflags=0):
        self.log = open(log_path, "w", encoding="utf-8") if log_path else None
        self.p = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            cwd=cwd,
            creationflags=creationflags,
        )
        self.seq = 1
        self.lock = threading.Lock()
        self.cv = threading.Condition()
        self.responses = {}
        self.events = []
        self.reverse_requests = []
        self.stderr_lines = []
        self.closed = False
        threading.Thread(target=self._reader, daemon=True).start()
        threading.Thread(target=self._stderr, daemon=True).start()

    def _write_log(self, direction, obj):
        if self.log:
            self.log.write("%.3f %s %s\n" % (time.monotonic(), direction, json.dumps(obj, ensure_ascii=False)))
            self.log.flush()

    def _stderr(self):
        for line in self.p.stderr:
            self.stderr_lines.append(line.decode("utf-8", "replace"))

    def _reader(self):
        stream = self.p.stdout
        try:
            while True:
                length = None
                while True:
                    line = stream.readline()
                    if not line:
                        raise EOFError
                    line = line.strip()
                    if not line:
                        break
                    if line.startswith(b"Content-Length:"):
                        length = int(line[15:].strip())
                body = b""
                while len(body) < length:
                    chunk = stream.read(length - len(body))
                    if not chunk:
                        raise EOFError
                    body += chunk
                msg = json.loads(body)
                self._write_log("<-", msg)
                with self.cv:
                    if msg["type"] == "response":
                        self.responses[msg["request_seq"]] = msg
                    elif msg["type"] == "event":
                        self.events.append(msg)
                    elif msg["type"] == "request":
                        self.reverse_requests.append(msg)
                    self.cv.notify_all()
        except (EOFError, ValueError, OSError):
            with self.cv:
                self.closed = True
                self.cv.notify_all()

    def send(self, command, arguments=None):
        with self.lock:
            seq = self.seq
            self.seq += 1
            msg = {"seq": seq, "type": "request", "command": command}
            if arguments is not None:
                msg["arguments"] = arguments
            data = json.dumps(msg).encode("utf-8")
            self._write_log("->", msg)
            self.p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(data) + data)
            self.p.stdin.flush()
        return seq

    def respond(self, request, success, body=None, message=None):
        with self.lock:
            seq = self.seq
            self.seq += 1
            msg = {
                "seq": seq,
                "type": "response",
                "request_seq": request["seq"],
                "command": request["command"],
                "success": success,
            }
            if body is not None:
                msg["body"] = body
            if message is not None:
                msg["message"] = message
            data = json.dumps(msg).encode("utf-8")
            self._write_log("->", msg)
            self.p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(data) + data)
            self.p.stdin.flush()

    def wait_response(self, seq, timeout=20):
        deadline = time.monotonic() + timeout
        with self.cv:
            while seq not in self.responses:
                remaining = deadline - time.monotonic()
                if remaining <= 0 or self.closed:
                    raise TimeoutError("no response for seq %d" % seq)
                self.cv.wait(remaining)
            return self.responses[seq]

    def request(self, command, arguments=None, timeout=20):
        return self.wait_response(self.send(command, arguments), timeout)

    def wait_event(self, name, timeout=20, after=0, pred=None):
        """Return (index, event) of the first event `name` at index >= after."""
        deadline = time.monotonic() + timeout
        with self.cv:
            while True:
                for i in range(after, len(self.events)):
                    ev = self.events[i]
                    if ev["event"] == name and (pred is None or pred(ev)):
                        return i, ev
                remaining = deadline - time.monotonic()
                if remaining <= 0 or self.closed:
                    raise TimeoutError("no event %s" % name)
                self.cv.wait(remaining)

    def outputs(self, category=None):
        return [
            e["body"]
            for e in list(self.events)
            if e["event"] == "output" and (category is None or e["body"].get("category") == category)
        ]

    def close(self, timeout=10):
        try:
            self.p.stdin.close()
        except OSError:
            pass
        try:
            return self.p.wait(timeout)
        except subprocess.TimeoutExpired:
            self.p.kill()
            return self.p.wait()


def processes(image):
    out = subprocess.run(
        ["tasklist", "/FI", "IMAGENAME eq %s" % image, "/FO", "CSV", "/NH"],
        capture_output=True,
        text=True,
    ).stdout
    rows = []
    for line in out.splitlines():
        if line.startswith('"'):
            parts = [p.strip('"') for p in line.split('","')]
            rows.append((parts[0], int(parts[1])))
    return rows
