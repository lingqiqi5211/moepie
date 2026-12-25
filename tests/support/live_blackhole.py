"""Drop incoming packets on one accepted test socket after reading a request.

Requires Linux or mirrored WSL. No firewall, interface or host settings change.
The parent keeps stdin open until the client's measurement is complete.
"""
import socket
import struct
import sys


with socket.create_server(("127.0.0.1", 0)) as listener:
    listener.settimeout(15)
    port = listener.getsockname()[1]
    assert port not in (3425, 3430)
    print(port, flush=True)
    conn, peer = listener.accept()
    with conn:
        assert peer[0] == "127.0.0.1", peer
        conn.settimeout(10)
        request = b""
        while b"\r\n\r\n" not in request:
            chunk = conn.recv(4096)
            assert chunk and len(request) < 16384
            request += chunk
        assert request.startswith(b"GET / HTTP/1.1\r\n")
        # Linux TCP_MD5SIG on the established peer requires signed segments
        # from now on. The client sends ordinary TCP, so the kernel silently
        # discards subsequent probes. Only this socket changes.
        option = struct.pack("H2x4s120xBBHi80s", socket.AF_INET, socket.inet_aton(peer[0]),
                             0, 0, 4, 0, b"test")
        conn.setsockopt(socket.IPPROTO_TCP, 14, option)
        print("dropping", flush=True)
        sys.stdin.buffer.read(1)
