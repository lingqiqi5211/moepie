# Protocols and quirks

`moepie-protocol::chat` handles native Chat requests and responses without IO.
The request parser validates the model and stream flag, then replaces the model
with its upstream name. It also changes literal `developer` message roles to
`system`. It edits slices of the original request so opaque tool arguments,
nested model fields, number spelling and whitespace survive the trip.

For a JSON reply, only a top-level string `model` entirely within the first
64 KiB can be restored to the requested name. Larger replies continue without
buffering the rest. [Event streams](../contracts/sse-events.md) apply the
same bound per line. See the [split-point tests](../../tests/unit-rust/tests/chat.rs).

Cross-protocol translation, Responses, Messages, Gemini and per-vendor rules
are pending. Accounts and provider selection belong to `moepie-core`.
