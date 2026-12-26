# Gateway, web and phone access

`moepie-server` loads the [catalog](03-providers-and-accounts.md), binds a
loopback socket and passes the peer address to `moepie-gateway`. The
[model listener](../integrating.md) serves discovery, Chat and Responses.
It selects a native endpoint when available. For the other protocol it
uses the [request and reply codecs](protocol-ir.md).

One outer guard covers all paths, including unknown paths and wrong methods.
It requires a loopback peer and one local `Host`. An `Origin`, if present,
must be a single local HTTP or HTTPS origin. Opaque origins, `*.localhost`,
foreign hosts and known proxy forwarding headers are refused with 403. The
gateway does not grant cross-origin browser access. It has no gateway key or
remote access mode yet. Never expose this listener through a forwarding proxy.

The [listener's lifetime](serving-coverage.md) covers its deadlines and the two
seconds a stop gives unfinished replies. Moving to another address, TLS, WSL
listeners, handing the socket to the next process and the restart request are
implemented there too, but nothing starts them yet.

Provider requests use a shared HTTP client with redirects and system proxy
lookup disabled and a 10-second connection timeout. The deadline for sending a
model request and receiving response headers is ten minutes. Once headers arrive,
quiet periods in a successful JSON reply or [event stream](../contracts/sse-events.md)
do not cut off generation. A client disconnect releases the upstream connection.

`moepie-server` also publishes the [management contract](../contracts/management.md)
for the gateway and local backends. The two [management event streams](../contracts/sse-events.md#management-events)
carry change notifications. The [legacy web sign-in and login operations](../contracts/public-compat.md#web-sign-in-and-paseo-moepie)
have separate compatibility checks against 0.1.17.

LAN sharing, gateway keys, `/me`, the management listener, the web UI and phone
pairing are pending. Page components belong in `web`.
