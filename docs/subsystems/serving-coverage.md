# Listener lifetime coverage (T1 7-4)

This maps 0.1.17 (`53919f2f82`) to `moepie-server`. `serve(addr, config,
shutdown)` runs on these modules today, on loopback and without TLS, WSL
listeners or a handover. The rest is staged: tested on real loopback sockets
and not yet started by the CLI or the desktop. Test names of 0.1.17 omit the Go
`Test` prefix. The Rust tests are the modules of `--test serving`.

## Ownership

| 0.1.17 | Rust or later owner |
| --- | --- |
| `listenAddr`, `pinnedHost`, `Port`, `URL`, `OnNetwork`, `remoteKeyed` | `listen::Place`. `serves_others` is `remoteKeyed`. |
| `Listen`, `listen_reuseport.go`, `sameAddr` | `listen::{bind, same}`, `Options::beside` |
| `publicURL`, `PublicHost`, `LANURLs`, `LANHosts`, `PublicIP`, `inContainer` | `listen::advertise` |
| `hostIPs`, `ownAddrs` (the reading), `wslNets` (the reading) | `listen::interfaces::read` |
| `ListenAndServe`, `Relisten`, `Addr`, `ListenerFile`, `HandOff`, `stopAccepting`, `drainFor`, `closesWhenHandedOff`, `unreadConns` | `serve::{Server, Handle}`, `serve/connection.rs` |
| `Inherit`, `takeInherited`, `takeAck` | `handover::Inherited`, `Options::inherited` |
| `tls.go` | `tls::{Files, Tls}`. `TLSSummary`, the banner of `serve`, belongs to the CLI (batch 9). |
| `serveWSL`, `WSLNets`, `WSLVia`, `viaListener`, `viaPeer`, `onLoopback` | `wsl.rs`, `serve/accept.rs` |
| `OnWSLNet`, `SetWSLVia` | WSL Agent wiring, which writes `wsl-via` and then calls `Handle::look_for_wsl` |
| `WSLKey`, `fromWSL` | `guard/allow.rs` (7-2) |
| `RestartPath`, `SetRestarter`, `restartRefused` | `handover::Restart`. The updater that registers itself is T5-4. |
| `internal/handoff`: `Open`, `Take`, `Give`, `Ack` | T5-4. It sends `Handle::share_listener` and builds an `Inherited`. |
| `ServeCallbacks`, `ForwardCallbacks`, `awaitPredecessorSessions` | T2-4 |
| Port check, saving and rollback of the setting (`gui/port.go`) | Management API. Call `Handle::relisten` and restore the setting on an error. |
| `migrateLANKey` | 8b |

## Tests

| 0.1.17 test | Rust test or owner |
| --- | --- |
| HandedOverGatewayFinishesItsStream | `handing::a_stream_finishes_on_the_old_gateway_while_the_new_one_answers` |
| HandedOffGatewayTakesNoNewConnection | `handing::a_connection_made_after_the_handover_waits_for_the_new_gateway` |
| HandedOffGatewayAnswersAConnectionItTook, HandedOffGatewayAnswersAKeptAliveConnection | `handing::connections_taken_before_the_handover_are_answered_after_it`, and `two_gateways_beside_each_other_share_the_port` for `make dev` |
| HandedOffGatewayAnswersAConnectionStillAnswering | `handing::a_stream_finishes_on_the_old_gateway_while_the_new_one_answers`, whose connection turns idle after the end began |
| HandedOffGatewayAnswersAConnectionNotedLate | Not possible here. The accept loop registers a connection before it takes the next, and the end waits for the loop. |
| InheritedForAnotherAddressIsLetGo | `handing::a_socket_for_another_address_is_not_served` |
| SameAddr | `address::a_socket_is_compared_by_place`. The name `localhost` is resolved before the comparison. |
| ToolCallOfTheMagpieBeforeGoesToIt, CallbacksSocketServesOnlyToolCalls, BridgeTurnsCount | T2-4 |
| HandOverListener, NoAckKeepsTheSocket, TakeOnlyAFreshOfferForThisProgram, CloseRemovesOnlyItsPointer, OpenWithALongTemporaryFolder, GiveKeepsTheListenerNonblocking | T5-4 |
| TLSOtherComputersOnlyOverHTTPS | `tls::other_computers_get_https_alone` |
| TLSThisComputerTakesBoth | `tls::this_computer_may_speak_both` |
| TLSSilentLocalClientHoldsNoOther | `tls::quiet_and_stalled_clients_have_a_deadline` |
| TLSServesRenewedCertificate | `tls::a_renewed_certificate_is_served_without_a_restart` |
| CheckTLS | `tls::only_a_usable_pair_is_taken` |
| TLSAddressesForOtherComputers | `address::{a_named_address_is_the_only_one_offered, the_public_url_comes_first}` |
| TLSRelistenKeepsTLS | `tls::moving_keeps_tls` |
| ServeWSLListensBesideLoopback | `wsl::{listeners_come_and_go_with_the_networks, only_a_gateway_on_loopback_needs_more_listeners}` |
| WSLViaListenerLetsInWindowsAndWSLOnly | `wsl::{a_via_lets_in_windows_and_wsl_only, a_via_closes_connections_from_the_local_network}` |
| ServeWSLListensAtVia | `wsl::a_via_closes_connections_from_the_local_network`, `wsl::the_via_file_has_one_address_a_line` |
| WSLCallerServedWithSharingOff, WSLViaCallerServed | `guard`, `wsl_boundary` (7-2) |
| RestartAskedOnlyFromThisComputer | `restart::*`. Its cases of keys and other machines are the guard's. |
| SharedKeepsPinnedAddr | `address::{sharing_never_widens_a_named_address, a_named_address_is_the_only_one_offered}`. The keys are the guard's. |
| URLOfWildcard | `address::agents_here_use_loopback` |
| PublicURLShared, InContainer | `address::{the_public_url_comes_first, containers_are_known_by_their_marks}` |
| LANHostsKeepAPublicAddress, LANHostsLeaveOutAProxysTUN | `address::home_addresses_come_before_public_ones` |

0.1.17 has no test of `Relisten` without TLS. `moving` covers another port, a
port in use, another address on the same port, putting the old address back,
losing both, and a caller that goes away halfway.
`draining`, `limits` and `tls` cover the limits below.

## Limits

| What | Limit | Then |
| --- | --- | --- |
| Headers of a request | 30 seconds | Close |
| Silence between two requests | 5 minutes | Close |
| First byte with TLS on, from this computer | 10 seconds | Close |
| Handshake, and the first byte from others | 30 seconds each | Close |
| Connections without a finished handshake | 256 from this computer, 256 from others | The oldest is closed |
| Ordinary stop | 2 seconds | Cut what is left, then save |
| Stop after a handover | 5 seconds for the next request of a connection, 15 minutes in all | The same |
| Look for WSL networks | Every 10 seconds, or when told | |

## Wiring

1. Read the settings and build `Place::new(MAGPIE_ADDR, settings)`. Give the
   guard `Place::serves_others()` as `Policy::shared`. `settings.lan` alone
   misses a MAGPIE_ADDR on the network.
2. Load TLS with `Files::given` and `Tls::load`, on a blocking thread.
3. Open the state (`Running::open`), build the routes, add
   `Restart::routes(|parts| caller.local)` and wrap everything in the guard.
   Each request carries `ConnectInfo<SocketAddr>` and `serve::Connection`. Put
   `Destination(connection.local.ip())` beside them before the guard runs.
4. `Server::open(app, options)` listens and serves at once. `ack` of an
   inherited socket runs then.
5. `Server::run(shutdown, finish)`. `finish` runs once no request is left:
   the upstream sockets (`codex::Transport::shutdown`), then the workers and
   the stores (`Running::shutdown`).
6. After a change of the port or of sharing, resolve a new `Place` and call
   `Handle::relisten`. On an error restore the setting. Publish the guard's
   new policy before opening to the network, and after closing.
7. To hand over: `share_listener`, wait for the other process's `ack`,
   `hand_over`, then signal the shutdown. Without an ack do nothing. This
   gateway goes on serving.

The listener stays on loopback in `serve(addr, …)` until the guard of 7-2 is
installed. `Place` and `bind` accept other addresses, so don't pass them before.

## Intentional differences

- `Relisten` in 0.1.17 closed and reopened a shared gateway on every call,
  because the system names all interfaces `[::]`. The same place is left alone.
- When neither the new nor the old address can be had, the server still
  finishes its requests and saves before it ends with the reason.
- A connection that ends its headers during an ordinary stop is answered.
  0.1.17 closed it.
- A failed read of the interfaces keeps the WSL listeners. 0.1.17 closed them.
- WSL listeners follow a changed port at once and close with a handover.
- The limits on connections without a handshake are new.
- A key exchange with post-quantum algorithms is not offered. Certificates with
  RSA keys under 2048 bits or a P-521 key can't be served.

## Not verified

No test listens on every interface, since that opens a firewall prompt. The
socket options of `[::]` and its fallback to IPv4 were not exercised. Nor were
a real WSL network, another computer, macOS, or two processes that pass a
socket. Windows can duplicate the socket within one process. Passing it to
another is not supported there, as in 0.1.17.

The test that reads real interfaces does nothing on WSL. Where the network lock
of the WSL kernel is stuck, `getifaddrs` waits for ever and its process can't
be killed. The reading for Unix has compiled there but has not run.
