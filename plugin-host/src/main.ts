// The Bun process that runs provider plugins, tool plugins and asynchronous
// hooks, speaking NDJSON-RPC over stdio. Synchronous middleware does not run
// here: the gateway runs it in its own process.
export {};
