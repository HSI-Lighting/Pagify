#!/usr/bin/env python3
"""A printing system with one printer and no paper, to try Pagify's Linux printing against.

    fake_cups.py PORT OUT_DIR &
    CUPS_SERVER=localhost:PORT cargo test -p pagify_app a_job_reaches_the_printing_system -- --ignored

It answers what `print_linux.rs` asks through libcups, and leaves each job in OUT_DIR as the
PDF it was sent as, with a .txt of the options beside it. On this computer only.
"""
import http.server
import os
import struct
import sys

PORT, OUT = int(sys.argv[1]), sys.argv[2]
PPD = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "fake_cups.ppd"), "rb").read()
jobs = {}


def attr(tag, name, value):
    if isinstance(value, bool):
        value = b"\1" if value else b"\0"
    elif isinstance(value, int):
        value = struct.pack(">i", value)
    elif isinstance(value, str):
        value = value.encode()
    return struct.pack(">BH", tag, len(name)) + name.encode() + struct.pack(">H", len(value)) + value


def printer():
    uri = f"ipp://localhost:{PORT}/printers/Tester"
    return b"\4" + b"".join([
        attr(0x42, "printer-name", "Tester"),
        attr(0x45, "printer-uri-supported", uri),
        attr(0x45, "device-uri", "file:///dev/null"),
        attr(0x41, "printer-info", "Tester"),
        attr(0x41, "printer-make-and-model", "Tester"),
        attr(0x23, "printer-state", 3),
        attr(0x44, "printer-state-reasons", "none"),
        attr(0x22, "printer-is-accepting-jobs", True),
        attr(0x22, "printer-is-shared", False),
        attr(0x23, "printer-type", 0x1014),
        attr(0x44, "sides-default", "two-sided-long-edge"),
    ])


def read(body):
    """The operation, its request number, its attributes, and what follows them."""
    op, number = struct.unpack(">HI", body[2:8])
    at, said, last = 8, [], ""
    while body[at] != 3:
        tag = body[at]
        at += 1
        if tag < 0x10:
            continue
        n = struct.unpack(">H", body[at:at + 2])[0]
        name = body[at + 2:at + 2 + n].decode()
        at += 2 + n
        n = struct.unpack(">H", body[at:at + 2])[0]
        value = body[at + 2:at + 2 + n]
        at += 2 + n
        last = name or last
        said.append((last, struct.unpack(">i", value)[0] if tag in (0x21, 0x23) else value.decode(errors="replace")))
    return op, number, said, body[at + 1:]


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def answer(self, body, kind, code=200):
        self.send_response(code)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        ok = self.path == "/printers/Tester.ppd"
        self.answer(PPD if ok else b"", "application/vnd.cups-ppd", 200 if ok else 404)

    def do_POST(self):
        if self.headers.get("Expect"):
            self.send_response_only(100)
            self.end_headers()
        if self.headers.get("Transfer-Encoding") == "chunked":
            body = b""
            while size := int(self.rfile.readline(), 16):
                body += self.rfile.read(size)
                self.rfile.readline()
            self.rfile.readline()
        else:
            body = self.rfile.read(int(self.headers["Content-Length"]))
        op, number, said, data = read(body)
        out = b"\1" + attr(0x47, "attributes-charset", "utf-8") + attr(0x48, "attributes-natural-language", "en")
        if op in (0x4001, 0x4002, 0x000B):
            out += printer()
        elif op == 0x0005:
            jobs[len(jobs) + 1] = said
            out += b"\2" + attr(0x21, "job-id", len(jobs)) + attr(0x23, "job-state", 3)
        elif op == 0x0006:
            job = int(dict(said).get("job-id", 0)) or int(dict(said)["job-uri"].rsplit("/", 1)[1])
            with open(os.path.join(OUT, f"{job}.pdf"), "wb") as f:
                f.write(data)
            with open(os.path.join(OUT, f"{job}.txt"), "w") as f:
                f.writelines(f"{k}={v}\n" for k, v in jobs[job])
            out += b"\2" + attr(0x21, "job-id", job) + attr(0x23, "job-state", 5)
        else:
            print(f"asked for {op:#x}, which this does not know", file=sys.stderr)
            self.answer(b"\2\0" + struct.pack(">HI", 0x0501, number) + out + b"\3", "application/ipp")
            return
        self.answer(b"\2\0" + struct.pack(">HI", 0, number) + out + b"\3", "application/ipp")


os.makedirs(OUT, exist_ok=True)
http.server.ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
