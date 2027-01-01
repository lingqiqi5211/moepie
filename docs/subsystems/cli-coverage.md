# CLI compatibility and test index

This index covers startup and service commands from 0.1.17. Legacy names below
omit `Test`. Rust names refer to `tests/unit-rust/tests/`. The gateway tests
use a child of the test executable, a cleared environment, a temporary home,
a fake migration host, synthetic data and a loopback port assigned by the OS.
The conformance test `support::cli::directory_cli_entry` copies the compiled
CLI to a temporary home and checks version, license, redaction, startup and PID.
Unix also checks SIGTERM and lease release. Windows ends the private test job.
`cli_tools.rs` exercises trusted service tool lookup. `cli_erase.rs` checks
masked units and private startup diagnostics. The service tests exercise
stable links, special characters, TLS reinstall, denied and degraded replies,
unloaded launch agents and Windows cache aliases. `cli/handover.rs` fails or
interrupts each installer step on both service managers and retries installation.
`cli/approval.rs` substitutes an in-memory Windows registry. `cli/discovery.rs`
checks malformed settings and exact interface ownership without opening sockets.
`cli_erase.rs` also verifies the final path checks and case variants of Library.
They pass a local metadata source and replace WSL discovery. Production service
commands and user startup records are never exercised on the host. `cli_erase.rs`
calls the filesystem adapter only inside a temporary home.

## Windows library loading

On the Windows MSVC target, the linker restricts the `moepie` binary's static
imports to System32 before `main` runs. `support::cli::directory_cli_entry`
reads `DependentLoadFlags` from the copied executable and requires `0x800`.
In a local Windows x64 check, an unchanged copy of the Microsoft runtime sat
beside each CLI. The previous build loaded that copy. The updated build loaded
`VCRUNTIME140.dll` from System32.

At the start of `main`, the CLI sets the default search path for subsequent
name lookups to System32 and explicitly registered user directories. Setup
failure ends the command. The order relative to argument parsing and helper
dispatch was checked in source. An isolated Windows check called the same
function and compared plain text file lookups with a missing name for each
API. After setup, `LoadLibraryW` and `LoadLibraryExW` in data-file mode both
excluded the program folder, working directory and PATH. The system library
remained available. Both [ConPTY tests](../../tests/unit-rust/tests/proc/terminal.rs)
ran with the same policy in the helper. Desktop toolkit startup still needs
its own check when that entry point is implemented.

## Windows file permissions

On local volumes with persistent access control lists, startup checks the
selected data and cache directories. It removes inherited grants to general
groups, keeps explicit directory grants and passes the tightened permissions
to children, including SQLite's WAL and shared memory. A directory that
already inherits private permissions keeps inheriting. On the way to a
portable installation, the check can narrow inherited rights to move the
parent directories. It leaves siblings and the home directory alone. An
administrator-owned parent may remain movable when the caller cannot change
its permissions. A failure to secure the selected root is reported.

`fs_store` opens a new private file exclusively and sets its permissions
before writing data. Private files lose general grants even when a caller
writes the same bytes. Named grants and denials survive. A shared replacement
keeps the old explicit permissions. A NULL DACL permits everyone, so a private
write replaces it and a shared write uses the parent defaults. Network drives
and volumes without persistent ACLs rely on storage-level protection.

`cli/windows_acl.rs` exercises installed and portable startup, cache links,
existing descendants, sibling permissions and a second launch in temporary
directories. `../src/private/windows_acl.rs` checks file replacement, locks,
logs, backups, damaged copies and live SQLite files with independent Windows
permission queries. `../src/private/windows_descriptor.rs` checks how the
adapter handles missing, empty and truncated descriptors.

## Entry point and storage

| 0.1.17 cases | Rust coverage or remaining work |
| --- | --- |
| `cli/Main`, `StaysOffTheNetwork`, `HelpOnEveryCommandDoesNothing`, `NeedsData` | `cli_args.rs` has one early-exit test per command and daemon verb, `unknown_flags_and_values_are_refused`, `help_and_version_stop_before_anything_runs` and `early_diagnostics_never_reflect_arguments`. Parsing precedes directory lookup and dispatch. Management help and aliases belong to the management CLI. |
| `MoepieVersionAliases`, `MakeDirs` | `conflicting_actions_and_malformed_values_never_dispatch`, `help_and_version_stop_before_anything_runs`. Version and help deliberately leave the home untouched. The first writer creates its own folders. |
| `appdir/Resolve`, `ResolveSymlinkedExe`, `ResolveAppImage`, `ResolveSharedFolder`, `ResolveDownloads`, `SharedFolders`, `SharedFolderIsApplications`, `BlockedNamesTheFolderInTheWay`, `ModeFileComesFirst`, `ModeFileBroken`, `FoldersJoinedOnce` | `migrate.rs` and `migrate_legacy.rs` cover the resolver. See `select_only_one_tree_and_honor_pointer`, `portable_data_yields_only_where_0_1_x_did`, `program_and_configuration_folders_follow_0_1_x`, `marker_directory_is_not_a_portable_request` and `shared_selection_requires_legacy_files_on_both_sides`. The CLI resolves the program before selecting the data folder. |
| `HomeRefusesEmptyOrRelative`, `ConfigNeverRelative`, `RelativeFolderVariablesIgnoredNotUnset`, `TildeFolderVariables`, `RootedOnWindows` | `cli_paths.rs` checks all seven injected paths in `no_missing_input_may_select_a_host_directory`. `current_drive_config_locates_installed_and_portable_data` covers rooted XDG paths. Windows requires explicit profile, roaming and local application folders. Agent-specific variables and registry following belong to agent integration. |
| `DataStartupDoesNotBlockLegacyConfigMigrate`, `DarwinDataStartupThenMigrateEndToEnd`, `LeaseFree` | `cli_startup.rs` covers `first_start_second_writer_signal_and_reopen`, `auto_upgrade_then_serve_with_registered_steps`, `interruption_is_recovered_before_admission`, `preview_leaves_legacy_bytes_untouched`, `missing_registry_never_converts_an_old_tree`, `runtime_rechecks_migration_state_and_refuses_damaged_stores`, `current_and_offline_admission_are_serialized`. `cli/resume.rs` retries each interrupted first launch and checks that existing settings, keys and usage survive. The CLI and the upgrade test use the same standard migration steps. `cli_erase.rs` checks that offline removal follows the confirmed directory list both before and after upgrade. The 0.1.x data mover and desktop prompt are outside the CLI. |
| `SignalEndsMagpie`, `SignalWaitsForGatewayShutdown`, `HangupDrainsTheGatewayFirst`, `InterruptWhileEndingProbes` | The child receives SIGTERM on Unix and an injected interrupt on Windows. Both startup cycles check the released lease, exit status and reopened SQLite ledger. `second_signal_bypasses_stalled_save` holds the shutdown future pending. On Unix `cli/signals.rs` verifies inherited SIGHUP suppression and signal termination of the gateway and log follower after SIGINT. Native Windows console events still need platform testing. |
| `OwnSignalsHandsThemBack`, `OwnSignalsKeepsHangUp`, `TUIKeepsSignalsWhileLoading`, `SignalSavesTheSessionIndex`, `WindowEntry` | Interactive shell, desktop and session-index owners will cover their own signal handling. The gateway owns its signal receiver for its whole lifetime. |
| `Healthcheck`, `KeyNote`, `AdvertisedURL`, `ShareLines`, `TLSFlags`, `CommandsRefuseHalfAPair` | `environment_and_loopback_discovery`, `physical_and_cgroup_limits`, both startup cycles, `serving/address.rs` and `serving/tls.rs`. `healthcheck` reads the public port without opening a writable store. Service probes use `MAGPIE_ADDR`, then `v2/gateway.json`, consulting `settings.json` only when the private file is absent. `cli/discovery.rs` checks damaged files and explicit overrides. Service status and removal also check the service manager's PID. |

## User services and login startup

`cli_services.rs` records each action and its order in memory. It tests the
contents of files and argument vectors. It cannot confirm that a real OS
accepts a unit, plist or Run value, or how a login session displays a window.

| 0.1.17 cases | Rust coverage or remaining work |
| --- | --- |
| `daemon/Main`, `SystemdInstallAndUninstall`, `NotInstalled`, `SystemdStatus`, `LaunchdInstall`, `Pick`, `Environ`, `InstallCarriesTLS`, `UninstallRecordsTheUsersNo`, `cli/DaemonCmd`, `ParseDaemon`, `ServeArgs`, `DaemonReinstallKeepsTLS` | `units_use_private_files_and_keep_tls_without_copying_secrets`, `status_stop_and_remove_also_see_old_names`, `service_reinstall_checks_env_and_does_not_drop_an_existing_page`, `conflicting_actions_and_malformed_values_never_dispatch`. The installer writes `moepie.service` or `com.yetone.moepie.serve`. Status, stop and uninstall also handle the `magpie` names. `cli/replace.rs` covers TLS inheritance, web protection, owner checks and failed handover. |
| `SystemdUnreachable`, `RefusedBesideAutostart`, `Unsupported` | `unsupported_host_and_service_manager_failures_do_not_install`. |
| `InstallFindsNvmNode`, `GatewayStartsGetUserPath` | Carry the installing shell's PATH. Login-shell probing, Node discovery and agent path overrides need the plugin and agent runtimes. |
| `InstallWithWeb`, `WebNotInstalled`, `WebOptions`, `DaemonStatusPrintsPage`, `WebProxyLink`, `WebSamePort`, `TermuxOpenInBrowser` | The CLI parses the options and rejects page requests until the web interface ships. The service reinstall test protects an existing page unless explicitly removed. |
| `autostart/Main`, `Set`, `BootScript`, `LaunchAgentLetsTheRelaunchLive`, `LaunchAgentNamesItsApp`, both `SetThenTruncatedRecordReadsAsOff` | `startup_records_on_four_platforms`, `startup_rejects_incomplete_records_and_preserves_the_mac_bundle`. T1 uses `serve` until the tray is available. |
| `RefreshOlderLaunchAgent`, `EnabledFollowsTheSystemsSwitch`, `LegacyStatusAsksTheSystem` | Explicit `on` rewrites the record. Automatic refresh after desktop updates and native ServiceManagement approval queries need the macOS shell. |
| `DisableReportsAKeyItCannotReach`, `EnabledUnreadableKeyIsNotOff`, `ClearApprovedMarkerReportsOneItCannotReach`, `SwitchedOffUnreadableOrAbsentMarkerIsNotOff`, `EnabledWithNoMarkerIsOn` | `replace_legacy_after_success_only_and_report_remove_failures` covers ordering and errors. Windows tests use an in-memory Run key and approval markers. Native ACLs and the no-window launcher need a disposable Windows login. |

## Logs, diagnostics and removal

For the 0.1.20 comparison, `cli_manage/terminal.rs` checks printed reports,
exit status, tabular labels and round trips of key names through JSON. Ordinary
output and errors retain tabs and line feeds. They drop other control characters.
A single field is trimmed and folds whitespace only when it contained controls.
`cli_log.rs` also checks raw offsets and split UTF-8 sequences across reads,
truncation and file rotation.

Service diagnostics clean controls before applying the six `applog` masks.
They then clip at a UTF-8 boundary, counting the notice and newline within
256 KiB. This differs from clipping the raw text and adding the notice on
top in 0.1.20. It keeps a partial secret out of the clipped entry and covers
values that grow during masking. `cli_manage/diagnostics.rs` exercises the
writer directly and through the listener. `directory_cli_entry` runs the CLI
with a TLS configuration error and a closed stderr reader. Service errors keep
the original exit status. The WSL guest uses stderr for control frames and
bypasses this formatter. Desktop log rotation and crash reporting belong to T3-5.

| 0.1.17 cases | Rust coverage or remaining work |
| --- | --- |
| `Folders`, `WebView`, `LogsOnEachSystem`, `LogSaysWhere`, `LogLastLines`, `LogRefusesWhatItDoesntKnow`, `LogFollows` | `portable_and_platform_specific_locations`, `log_tail_wait_append_truncate_and_rotation`, `cli_args.rs` log cases. `cli_log.rs` checks concurrent appends, shorter, equal and longer rotated logs, path gaps and Windows sharing violations. `TheAppWritesItsLog` belongs to the desktop application. |
| `CPUArgs`, `CPUHelpAndBadArgsWriteNothing`, `HeapHelpAndBadArgsWriteNothing`, `GoroutinesHelpAndBadArgsWriteNothing` | `cli_args.rs` checks each command, filename validation and CPU duration bounds. |
| `CPUKeepsAFileThere`, `CPUWritesTheRunningGatewaysProfile`, `CPUWithNoGateway`, `HeapWritesTheRunningGatewaysProfile`, `HeapWithNoGateway`, `GoroutinesWritesTheRunningGatewaysDump`, `GoroutinesWithAnOlderOrNoGateway` | Go profile output is unavailable. Requests for files fail without creating them. `heap` without a filename reads resident bytes for the gateway PID. |
| `uninstall/Main`, `RunOrder`, `RunSaysWhatFailed`, `DataKeepsLibraryInUse`, `FoldersNeverHome`, `UnregisterScheme`, `cli/UninstallRefusesWhileMagpieRuns`, `UninstallAsksFirst`, `UninstallHelp` | `uninstall_refuses_foreground_and_preserves_foreign_handlers`, `owned_handler_and_service_errors_are_reported_before_erasure`, `portable_and_platform_specific_locations`, `current_and_offline_admission_are_serialized`, `cli_args.rs`. `cli/uninstall.rs` checks the stop, lock and erase sequence with simulated services. `cli_erase.rs` verifies locks, empty folders, Library preservation and directory links in a sandbox. |
| `RunCodexAppLeft`, `RunTakesClaudeMagpie`, `AgentHelpLeavesSnowWired` | Agent integration will restore client settings. This CLI warns before confirmation. |
| `AfterExit`, `UninstallDataAfterNeedsAProcess`, `InstalledAppsUninstallOpensTheWindow`, `WindowsIconIsResourceThree` | Desktop uninstall, package integration and resource tests await the desktop build. The CLI rejects private desktop arguments. |

Agent-specific `visible` and `model suffix AGENT` lookups and edits require the
T4 Agent registry for aliases and WSL instances. Until then these commands fail
without writing anything. `visible` still lists saved restrictions and global
`model suffix` settings remain editable.

Account and quota commands, provider and model administration, routing groups,
gateway keys, usage, plugins, agents, sessions, library, sync and updater tests
belong with their command families. They are outside this startup index.
