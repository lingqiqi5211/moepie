# Usage and ledger

`moepie_core::usage` stores completed calls, measures reply speed and queries committed metadata. **`usage.sqlite3` is authoritative for new calls.** `usage.jsonl` is the [public compatibility export](../contracts/public-compat.md#usage-records). A file reader needs only the newline-delimited JSON. See the [0.1.17 test crosswalk](usage-coverage.md) for the assertions behind these rules.

## Recording a call

1. Open `SqliteLedger::open(directory)` on a blocking worker. Share the handle across requests. Supply the data directory explicitly. A handle owns one writer thread and a bounded channel.
2. Call `Record::start` with the request clock's timestamp and local zone. Collect first-content, first-text and first-reasoning markers relative to the same monotonic start. Leave missing markers at zero. Populate provider, caller, app and session attribution from the actual call. `model` is the attempted model, `req` the original request, `served` the answer reported by the upstream. `tries` may exist without a list of attempts.
3. At the last reply byte, call `finish(elapsed)` **before** saving route state or queuing work. It returns a `CompletedCall` with immutable elapsed and decode values. `recorded()` is for metadata with a final duration and a valid start already supplied. A missing start or non-finite credit or cost is an error.
4. Call `try_append` once per record. It never waits for disk. A successful return means the queue accepted the call. Only a successful SQLite commit makes the call durable. Treat `Full` (4,096 pending messages), `Stopped` and database errors as accounting failures. Report them outside the response path. Do not hold up or replace a reply to wait for space.
5. Use `health()` for writer diagnostics and `flush()` on a blocking worker before a required read-after-write. A successful flush covers earlier messages on this handle and the export. On orderly shutdown, stop producers and call `SqliteLedger::close(self)` on the last handle. `CloseError.unwritten` counts accepted calls that did not commit, including the pending batch and queued calls. A failed export alone leaves this count at zero. `Drop` uses the same drain but cannot return the result. A process killed before commit can lose queued calls and the unfinished transaction.

Only metadata belongs here. Use stable account and key IDs, never secrets. The caller must sanitize error messages, endpoint strings and labels. Do not pass raw prompts, bodies, tokens used for authentication or request headers. The ledger has no body capture facility. An archive reference can point to separately authorized storage.

## Durable storage and recovery

The bundled SQLite engine runs in WAL mode with `synchronous=FULL`. `fs_store` creates parent directories, prepares private files, serializes initialization with `usage.init.lock` and appends to the export. SQLite manages the database, WAL and shared memory. Use local storage with working cross-process locks. Lock acquisition and SQLite contention have a ten-second wait limit. A lockless volume is rejected.

Each batch contains at most 512 calls. An immediate transaction assigns increasing IDs, inserts indexed counters and dimensions into `calls`, and stores each serialized record, optional attempt detail and cumulative end offset in `details`. A row's offset includes its newline. The two tables commit or roll back together. Identical requests and repeated vendor request IDs are valid independent calls. The database ID orders commits and breaks timestamp ties. The time, provider, caller key, session and account ID indexes support bounded reads. `usage/database.rs` defines all persisted flags in one place.

Opening a ledger always checks the application ID `0x4d4f4555` and schema version. The last writer to close without a WAL saves the size and precise modification time in `usage.clean`. Opening consumes this one-use hint under the initialization lock. A missing or mismatched hint, an existing WAL or a schema change requires a SQLite quick check and paired row checks. Filesystems with only whole-second timestamps always take that path. A change that preserves both metadata values can escape detection. Version 1 contains the original call and export layout. Version 2 adds app and stable account ID, version 3 adds attempt detail, and version 4 updates the rejection and model-list flags. Upgrades run inside one transaction and keep row IDs and export offsets. Empty existing files, invalid headers, unknown versions and failed checks return errors. Preserve the database and its sidecars for diagnosis. Never replace an unreadable ledger with an empty one. A permanent write failure such as a violated constraint stops that handle's writer and surfaces through health, flush and later submissions. On temporary contention, full storage or an IO error, the writer retains the entire uncommitted batch and retries with 20–500 ms backoff. `health()` reports `Retry` during recovery. Flush can return this error after ten seconds while recovery continues. Closing starts one five-second retry budget shared by all batches. The writer returns as soon as it drains. `close_with_timeout` sets a different retry budget. It cannot interrupt a filesystem operation already in progress.

### Reconciling the export

Each process takes `usage.export.lock` **after** committing. Version 5 adds `usage_export`, which maps a cumulative database offset to a position in the log and remembers the last synced offset. Each pass checks the final complete row and any partial next line against a fixed target, writes missing bytes in commit order and syncs the file. A new writer can commit during this work. Reopening a legacy database preserves its existing offsets.

| Interruption or fault | What happens on retry or reopen |
| --- | --- |
| Before SQL commit | SQLite discards the transaction. There is no export for it. |
| After commit, before append | The missing lines come from `details`. |
| Partway through a line, even inside UTF-8 | Matching bytes remain. Only the suffix is appended. |
| After the newline, before a successful sync | The complete line is verified and sync is retried without writing a duplicate. |
| Export unavailable or out of space | Open and SQLite writes remain available. `health()` and `flush()` report `Error::Export`. Export retries on a later batch, flush, open or one second of idle time. Never resubmit a committed call. |
| Extra bytes, a conflicting tail or a newer log beside a restored database | Preserve the file, complete an unterminated line with a newline and anchor pending writes at the end. Previously synced calls stay out of the pending set. |
| Deleted file | Recreate the log from the database. Only rows stored in SQLite can be rebuilt. |

On first access an existing log becomes an opaque prefix, including any incomplete final line. Batch 8 owns import from the migration snapshot. Use a single writer protocol for JSONL. Tail verification addresses interrupted appends and does not audit earlier bytes for external edits. Read only complete lines while an append is in progress.

### File compatibility

`Record` serializes the 70 fields in the [file contract](../contracts/public-compat.md#usage-records). It always writes `t`, `agent`, `provider`, `model`, `in`, `out`, `cache_read`, `cache_write`, `ms` and `status`. Omitted `compaction`, `cost`, `credits` and `up_parts` differ from explicit `false`, zero and an empty object. `app`, `account_id`, attempt detail and database IDs stay in SQLite. The original timestamp retains its offset and subsecond digits. Counters, signed savings, byte counts and durations retain their full signed 64-bit values. This deliberately avoids the old packed cache's narrowing and component quantization.

A local comparison with `usage.Append` and `Record.Decode` at `53919f2f82` sent 1,505 identical synthetic records through both writers on each of Windows and Linux. The cases included all fields, omitted fields, explicit defaults, Unicode and three randomized sets of 500. All field names, presence, JSON values and decode windows matched. Two lines differed in spelling. Go encoded numeric zero as `0` where Rust wrote `0.0`, and Go escaped HTML-sensitive characters and Unicode line separators where Rust emitted UTF-8. Both spellings decode to the same values.

## Queries and counting

Import the `Ledger` trait for queries. Each read uses its own read-only connection. Reads see committed data and can run concurrently with the writer. The library exposes inputs for [management G3](../contracts/management-coverage.md) and legacy `rows[]`. The service supplies authorization and constructs the HTTP objects.

| Operation | Behavior |
| --- | --- |
| `requests` | Newest first by start seconds, nanoseconds and ID. Includes all record metadata and the frozen decode window, without attempt detail. The default limit is 50. Core accepts 1–1,000, including the legacy 500. The service enforces the management limit of 200. |
| `request` | Retrieve one ID with its attempts, if recorded. Caller authorization must also cover detail. |
| `totals` | Aggregate the entire selection without a page limit. |
| `groups` | Return all-selection totals plus a page sorted by the dimension value and its owner. Empty attribution becomes a null value. |
| `series` | Fill empty hours or days between two required bounds in one read transaction. Clip the first and last buckets and reject more than 100,000 points. |

`Filter` combines exact fields with AND and uses `[from, to)` on instants. Omitted bounds are open. A first page captures the maximum committed ID. Reuse its opaque cursor with the same filter and dimension. A concurrent append, even with an older timestamp, cannot move into an existing traversal. Restart without a cursor to see it. Always apply access restrictions independently of cursor contents.

For repeated reads, each handle retains up to eight complete summaries with at most 128 groups each and one timeline with up to 744 points. The filter and immutable view must match. A refresh merges at most 8,192 newly committed IDs, including calls backdated by other processes. Partial pages, model summaries with router picks, larger deltas and changed prices use fresh queries. This cache depends on the ledger's append-only contract.

The management dimensions are provider, stable account ID, model, app, agent and caller key. Historical provider account labels, provider keys and provider-specific models keep their provider as owner. A missing account label can fall back to the final ` as ` suffix in a historical host. This never supplies an account ID. Sessions keep their agent as owner. `ModelSummary` separates historical destinations and concrete router picks. `Served` groups the reported answer directly. The raw request retains all three model identities.

`viewer_zone` accepts IANA names and falls back to the local zone for an empty, `Local` or unknown name. `Filter::days` accepts either date order and includes both dates. `calendar` counts today as the last day. Day boundaries use local midnight. Hour buckets advance by elapsed hours, so spring and autumn transitions can yield 23 or 25 distinct points.

- A status of 400 or higher or a nonempty error marks a failure. A rejection includes older error records without a provider. Keep rejections, probes, MCP and search activity outside model totals. The request list hides successful auxiliary model lists and keeps failed ones.
- A handed-on attempt contributes usage and traffic. The last attempt counts the request, a final error or reply loop, and a successful retry when `tries > 1`.
- Hourly cache writes are part of cache writes. The hit-rate denominator is input plus cache reads and writes minus unknown prompt tokens. Count unknown calls separately. Historical Kiro and Kiro-plugin calls with neither read nor write count retain their unknown status on read. No known prompt means no hit rate.
- TTFT covers positive markers on successful calls. Decode speed divides summed measured tokens by summed measured seconds. Use the answer after first text when reasoning tokens are known, or paced visible reasoning when no text arrives. Hidden reasoning alone never supplies a sample. Omit intervals under 100 ms, rates over 10,000 tokens/s, content flowing for less than a quarter of the interval and answers over 20 times the reasoning pace. A burst can still contribute TTFT.
- An explicit zero cost or credit is known. Totals sum supplied amounts and count missing prices on calls with input or output. Batch 6b owns price estimation, limits, reporting, CSV and clearing. Batch 7 owns gateway integration. Native session files, quota history and external telemetry are outside this writer.
