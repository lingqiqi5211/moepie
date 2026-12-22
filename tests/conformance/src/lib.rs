//! The black-box runner: it starts a gateway through a target adapter (0.1.x or
//! 0.2.0), talks to it over real HTTP and WebSocket ports, and serves it a fake
//! upstream. It never links the crates it tests.
