# Management coverage against 0.1.17

These IDs follow the 0.2.0 feature inventory (04). Operation names refer to
[the management contract](management.md). They describe planned requests,
not running handlers. Task IDs identify where the behavior or remaining API
will land. The initial estimate was 35–45 operations. The 51 include six
separate writes for individual credentials, accounts and key rotation, plus
three operations to check, complete or cancel one sign-in. These let a remote
client finish a login and edit credentials without reading back stored secrets.
Agent wiring remains undecided under Q12.

## Providers and subscriptions

| ID | Contract and remaining work |
| --- | --- |
| F1 | `addAccount`, `changeAccount`, `deleteAccount` and `getProvider` cover accounts and enterprise host input. `loginAccount`, `accountLoginStatus`, `submitAccountCallback` and `cancelAccountLogin` cover [browser and device sign-in](management.md#signing-in-to-a-provider), including proxy selection. T2-2 implements Codex device and browser flows (#54), T2-3 Google and T2-4 Claude and Copilot. |
| F1a | `loginAccount`, `changeAccount`, `listAllowances` and `refreshAllowance` cover unified accounts. T2-3 decides legacy login and desktop follow behavior. T2-1 handles plugin deadlines and T3-3 handles filters and view state. |
| F2 | `listProviders`, `getProvider`, `createProvider`, `replaceProvider`, `deleteProvider`, `providerOptions`, `addCredential`, `deleteCredential`. T1-3 supplies the preset catalog and vendor fields. |
| F3 | `providerOptions` and `replaceProvider` select Vertex. T1-3 supplies the credential flow and request signing. |
| F4 | `createProvider`, `replaceProvider` and `probeProvider` cover explicit endpoints. T1-3 adds local discovery. |
| F5 | `createProvider`, `probeProvider`, `listGroups` and `listAllowances`. T1-3 implements remote providers and T2-5 adds remote quota cards. |
| F6 | T1-7 migrates retired subscription accounts once. T2-1 supplies the community plugin adapter. |
| F7 | `getProvider`, `replaceProvider`, `gatewaySettings`, `editGatewaySettings`. T1-3 adds model catalog sources, pricing, capability and display overrides. |
| F8 | T2-2, T2-4 and T4-5 add warmups, reset and credit policies and check-in actions. |
| F9 | `listAllowances`, `refreshAllowance`, `gatewayEvents`. T2-5 and T3-5 add balance, usage, reset and turn notifications. |

File import is separate from interactive sign-in (F1). T2-4 owns the shared
import request and per-file results, including duplicate handling and explicit
confirmation before refreshing credentials. T2-2 covers Codex files, T2-3
Antigravity, T2-4 Claude and T2-1 the Factory plugin. T2-5 covers the account
CLI. T1-7 migrates the existing data directory separately.

## Routing, ledger and sharing

| ID | Contract and remaining work |
| --- | --- |
| G1 | `listGroups`, `getGroup`, `createGroup`, `replaceGroup`, `deleteGroup`. T1-4 implements strategy, rules, affinity, sink, first-token and patience controls. |
| G2 | `listAttempts`, `getAttempt`, `gatewaySettings`, `editGatewaySettings`. T1-4 implements fallback, limits, retry bounds, loop prevention and prompt affinity. |
| G3 | `usageTotals`, `listRequests`, `getRequest` cover attribution, filters, cache counts, TTFT and attempts. T1-5 adds CSV and upstream breakdowns. T3-3 renders traffic and trends. |
| G4 | `listAllowances`, `refreshAllowance`. T2-5 adds 45-day and balance histories. T3-3 renders windows, tables and summaries. |
| G5 | `getRequest` gates recorded bodies. T4-5 adds local and cloud archive controls and recording. |
| G6 | T4-5 adds vision, generation and search delegation settings. |
| G7 | T4-5 adds tuning from actual ledger data. |
| H1 | `listKeys`, `createKey`, `replaceKeyPolicy`, `rotateKey`, `deleteKey` cover scope, limits, expiry and read-only access. T1-6 enforces sharing and T3-2 adds controls. |
| H2 | T1-6 adds the CI OIDC exchange on the public listener. |
| H3 | T1-6 provides the separate `/me` self-service surface. |
| H4 | `gatewaySettings`, `editGatewaySettings` and `restartGateway`. T1-6 implements IP, CORS, TLS and reverse proxy handling. |
| H5 | `gatewayStatus`, `localSettings` and `editLocalSettings`. T3-5 implements remote gateway selection and connection. |

## Extensions and local resources

| ID | Contract and remaining work |
| --- | --- |
| J1 | `gatewayModules`, `setGatewayModules`, `localModules`, `setLocalModules`. T4-3 mounts enabled modules. |
| J2 | T2-1 adds provider plugin installation, package sources and the Bun host. |
| J3 | T4-3 adds synchronous QuickJS hooks, rejection and time limits. |
| J4 | T4-3 verifies the six existing middleware packages. |
| J5 | T4-3 adds asynchronous request hooks. |
| J6 | T4-3 adds tool plugins, CLI commands and the MCP tools route. |
| J7 | T4-3 inventories and implements page, panel and menu extensions. |
| J8 | T4-3 adds marketplace sources and mirrors. |
| J9 | `listLibrary` and `getLibraryEntry` cover discovery. T4-4 adds editing, distribution and link repair. |
| J10 | T4-4 adds the MCP hub, remote OAuth and sandbox. |
| J11 | T4-5 adds search MCP and delegated search providers. |
| J12 | T4-5 adds media generation and vision MCP. |
| J13 | T4-7 adds the browser extension bridge and recording. |
| J14 | T4-5 adds OTLP export configuration. |
| J15 | `listSessions`, `listMessages` and `localEvents` cover local reads. T4-6 adds search, permission controls, resume and migration. |

## Data lifecycle

| ID | Contract and remaining work |
| --- | --- |
| L1 | T5-3 adds transactional data moves and portable mode. |
| L2 | T1-7 handles startup migration from the legacy directory. |
| L3 | T1-7 and T1-9 handle the snapshot, core migration, login rollback and old-version guard. T2-1, T4-1, T4-2 and T4-4 migrate plugin, local, profile and library state. |
| L4 | T5-2 adds encrypted backup, exclusions and 0.1.x restore. |
| L5 | T5-2 adds multi-device sync, local exclusions and safe mixed-version handling. |
| L6 | T4-2 adds profile snapshots and switching. |
| L7 | T1-8 and T4-1 handle uninstall and restoration. |
