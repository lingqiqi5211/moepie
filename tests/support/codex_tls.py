"""Offer h2 first on a custom HTTPS port and serve one WebSocket turn."""
import base64
import hashlib
import json
import socket
import ssl
import subprocess
import sys
from pathlib import Path

from live_tls import read_exact


def upgrade(stream):
    request = bytearray()
    while not request.endswith(b"\r\n\r\n"):
        assert len(request) < 16384
        request.extend(read_exact(stream, 1))
    assert request.startswith(b"GET /responses HTTP/1.1\r\n")
    headers = {k.lower(): v.strip() for k, v in
               (line.split(b":", 1) for line in bytes(request).splitlines()[1:] if line)}
    assert headers[b"upgrade"].lower() == b"websocket"
    key = headers[b"sec-websocket-key"] + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
    accept = base64.b64encode(hashlib.sha1(key).digest())
    stream.sendall(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
                   b"Connection: Upgrade\r\nSec-WebSocket-Accept: " + accept + b"\r\n\r\n")
    opcode, size = read_exact(stream, 2)
    assert opcode == 0x81 and 128 <= size < 254
    mask = read_exact(stream, 4)
    data = read_exact(stream, size - 128)
    assert json.loads(bytes(b ^ mask[i % 4] for i, b in enumerate(data)))["type"] == "response.create"
    done = b'{"type":"response.completed","response":{"id":"r1"}}'
    stream.sendall(bytes([0x81, len(done)]) + done)
    try:
        stream.recv(1)
    except ConnectionResetError:
        pass


def main(directory):
    key, cert = directory / "key.pem", directory / "cert.pem"
    subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt",
                    "ec_paramgen_curve:prime256v1", "-pkeyopt", "ec_param_enc:named_curve",
                    "-nodes", "-days", "1",
                    "-subj", "/CN=localhost", "-addext", "subjectAltName=IP:127.0.0.1",
                    "-addext", "basicConstraints=critical,CA:FALSE", "-keyout", str(key),
                    "-out", str(cert)], check=True, timeout=15)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(cert, key)
    ctx.set_alpn_protocols(["h2", "http/1.1"])
    with socket.create_server(("127.0.0.1", 0)) as listener:
        listener.settimeout(12)
        port = listener.getsockname()[1]
        assert port not in (3425, 3430)
        print(port, flush=True)
        raw, _ = listener.accept()
        raw.settimeout(10)
        with raw, ctx.wrap_socket(raw, server_side=True) as stream:
            protocol = stream.selected_alpn_protocol() or "http/1.1"
            print(protocol, flush=True)
            if protocol == "http/1.1":
                upgrade(stream)


if __name__ == "__main__":
    main(Path(sys.argv[1]))
