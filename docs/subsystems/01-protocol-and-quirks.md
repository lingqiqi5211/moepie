# Protocols and quirks

`moepie-protocol` implements the Chat, Responses, Messages, Gemini and
Google Interactions HTTP codecs without I/O.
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
replies up to 64 KiB. When the client offers named tools, a possible written
call in that preview extends inspection up to the reply limit. Ordinary large
objects continue through the incremental model scanner. When a usage callback
is installed, it can inspect a copy up to 8 MiB at EOF while delivery continues.
See `large_chat_replies_report_usage_after_the_preview` and
`chat_usage_survives_adjacent_data_lines` in the gateway library.
Native Chat [event streams](../contracts/sse-events.md) use the same 64 KiB
prefix per line. Suspected calls and Gemini Chat lines requiring finish checks
are buffered up to the record limit. See the
[split-point tests](../../tests/unit-rust/tests/chat.rs) and
[written call tests](../../tests/unit-rust/tests/written_replies.rs).
Native Responses keeps its event types and patches the response model and
missing message phases. The gateway owns sockets, timeouts and cancellation.

Native Messages edits the model, normalizes `ultra`, repairs incomplete tool
exchanges and supplies a missing thinking signature in replies. A non-Claude
model without an explicit thinking setting gets `thinking.type=disabled` on a
native request. See [Messages coverage](messages-coverage.md) for the exact
scope of these edits and the reference tests.

[Gemini](gemini-coverage.md) accepts native requests and serves the
stateless [Interactions adapter](textcalls-coverage.md). All four provider
protocols can recognize calls written in model text. Vendor-specific rules
are tracked separately. Accounts and provider selection belong to `moepie-core`.
