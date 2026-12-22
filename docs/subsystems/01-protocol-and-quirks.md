# Protocols and quirks

`moepie-protocol::chat` handles native Chat requests and responses without IO.
The request parser validates the model and stream flag, then replaces the model
with its upstream name. It also changes literal `developer` message roles to
`system`. It edits slices of the original request so opaque tool arguments,
nested model fields, number spelling and whitespace survive the trip.

For a JSON reply, the gateway restores the first top-level string `model`
wherever it occurs. The scanner skips quoted content, tracks nesting across
chunks and saves at most 32 bytes of a key. Once it finds the model it passes
the rest through unchanged. [Event streams](../contracts/sse-events.md) still
use a 64 KiB prefix per line. See the [split-point tests](../../tests/unit-rust/tests/chat.rs).

Cross-protocol translation, Responses, Messages, Gemini and per-vendor rules
are pending. Accounts and provider selection belong to `moepie-core`.
