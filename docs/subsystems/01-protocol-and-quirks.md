# Protocols and quirks

`moepie-protocol` implements Chat, Responses and Messages HTTP codecs without IO.
The [intermediate representation](protocol-ir.md) carries requests and reply
events when the provider and client protocols differ. See the [0.1.17 test
map](protocol-coverage.md) for the covered cases and remaining work.

On a native path the request parser validates the model and stream flag, then
replaces the model with its upstream name. It changes literal Chat `developer`
roles to `system`. It edits slices of the original request so opaque fields,
nested model names, number spelling and whitespace survive a routing edit.
History and tool repairs can reserialize affected arrays. Examples include
joining split tool turns, supplying interrupted results, converting standalone
outputs to user input, removing empty assistant turns and flattening unmarked
plain text arrays for Chat. A clean array keeps its original bytes.

For a native Chat JSON reply, the gateway restores the first top-level string `model`
wherever it occurs. The scanner skips quoted content, tracks nesting across
chunks and saves at most 32 bytes of a key. Once it finds the model it passes
the rest through unchanged. Chat tool and usage repairs inspect complete JSON
replies up to 64 KiB. Larger replies use just the incremental model scanner.
Native Chat [event streams](../contracts/sse-events.md) use a 64 KiB prefix
per line. See the [split-point tests](../../tests/unit-rust/tests/chat.rs).
Native Responses keeps its event types and patches the response model and
missing message phases. The gateway owns sockets, timeouts and cancellation.

Native Messages edits the model, normalizes `ultra`, repairs incomplete tool
exchanges and supplies a missing thinking signature in replies. A non-Claude
model without an explicit thinking setting gets `thinking.type=disabled` on a
native request. See [Messages coverage](messages-coverage.md) for the exact
scope of these edits and the reference tests.

Gemini and per-vendor rules are pending. Accounts and provider
selection belong to `moepie-core`.
