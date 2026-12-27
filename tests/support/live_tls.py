"""One loopback TLS fixture for live_outbound, using only stdlib and OpenSSL.

The peer accepts h2 requests on separate connections and one HTTP/1.1
request. It never needs to decode header names or perform DNS lookups.
"""
import socket
import ssl
import subprocess
import sys
from pathlib import Path


def read_exact(stream, size):
    result = bytearray()
    while len(result) < size:
        incoming = stream.recv(size - len(result))
        if not incoming:
            raise EOFError("unexpected end of test stream")
        result.extend(incoming)
    return bytes(result)


def frame(stream, kind, flags, channel, data=b""):
    stream.sendall(len(data).to_bytes(3, "big") + bytes([kind, flags])
                   + channel.to_bytes(4, "big") + data)


def reply(stream, channel):
    # HPACK static table entry 8, :status 200, END_HEADERS | END_STREAM.
    frame(stream, 1, 5, channel, b"\x88")


def serve_h2(stream, action):
    assert read_exact(stream, 24) == b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"
    frame(stream, 4, 0, 0)
    total = 0
    quiet_stream = None
    pings = 0
    while True:
        header = read_exact(stream, 9)
        kind, flags = header[3:5]
        channel = int.from_bytes(header[5:], "big")
        data = read_exact(stream, int.from_bytes(header[:3], "big"))
        if kind == 4 and not flags & 1:
            frame(stream, 4, 1, 0)
        if action == "quiet":
            if kind == 1:
                quiet_stream = channel
                frame(stream, 1, 4, channel, b"\x88")
            if kind == 0 and data:
                assert channel == quiet_stream and data == b"!"
                assert pings == 1
                print("marker", flush=True)
                frame(stream, 0, 1, quiet_stream, b"still here")
                return
            if kind == 6 and flags & 1 and data == b"barrier!":
                print("ack processed", flush=True)
            if kind == 6 and not flags & 1:
                pings += 1
                print(f"health {pings}", flush=True)
                frame(stream, 6, 1, 0, data)
                assert pings == 1, "second PING before the five-minute interval"
                # The client must read our ACK before answering this PING.
                frame(stream, 6, 0, 0, b"barrier!")
            continue
        if kind == 6 and not flags & 1:
            assert action == "silent", "unexpected health ping during upload"
            print("ping", flush=True)
            # Keep TCP open and deliberately withhold the ACK.
            try:
                while stream.recv(4096):
                    pass
            except (ConnectionResetError, BrokenPipeError):
                # An aborted TLS socket can end with RST instead of FIN, or
                # fail the write that a TLS read makes.
                pass
            return
        if kind == 1:
            print("headers", flush=True)
        if kind == 0 and data:
            total += len(data)
            print(f"data {total}", flush=True)
        if kind in (0, 1) and flags & 1 and action != "silent":
            reply(stream, channel)
            print(f"done {total}", flush=True)
            return


CONFIG = """[req]
distinguished_name = name
x509_extensions = extensions
prompt = no
[name]
CN = localhost
[extensions]
subjectAltName = IP:127.0.0.1
basicConstraints = critical, CA:FALSE
"""


def server_context(directory):
    """Offer h2 first with a new certificate for 127.0.0.1.

    The configuration is complete, so the computer's own adds nothing to the
    certificate, and LibreSSL names the curve only when told to.
    """
    config, key, cert = (directory / name for name in ("openssl.cnf", "key.pem", "cert.pem"))
    config.write_text(CONFIG, encoding="ascii")
    subprocess.run(["openssl", "req", "-x509", "-config", str(config), "-newkey", "ec",
                    "-pkeyopt", "ec_paramgen_curve:prime256v1",
                    "-pkeyopt", "ec_param_enc:named_curve", "-nodes", "-days", "1",
                    "-keyout", str(key), "-out", str(cert)], check=True, timeout=15)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(cert, key)
    ctx.set_alpn_protocols(["h2", "http/1.1"])
    return ctx


def main(directory):
    ctx = server_context(directory)
    with socket.create_server(("127.0.0.1", 0)) as listener:
        listener.settimeout(30)
        port = listener.getsockname()[1]
        assert port not in (3425, 3430)
        print(port, flush=True)
        for action in ["chatgpt", "silent", "recovered", "quiet", "upload"]:
            raw, _ = listener.accept()
            raw.settimeout(20)
            with raw, ctx.wrap_socket(raw, server_side=True) as stream:
                if action == "chatgpt":
                    assert stream.selected_alpn_protocol() in (None, "http/1.1")
                    assert read_exact(stream, 16) == b"GET / HTTP/1.1\r\n"
                    stream.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                else:
                    assert stream.selected_alpn_protocol() == "h2"
                    serve_h2(stream, action)
                # Closing with unread SETTINGS or DATA can reset the socket on
                # Windows. Wait until the client has consumed this response.
                if action != "silent":
                    assert sys.stdin.buffer.read(1) == b"!"


if __name__ == "__main__":
    main(Path(sys.argv[1]))
