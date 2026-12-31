# Fixes to port from main

`next` left `main` at `53919f2f828bb29d7b38ab32612d90db43cdb12f`. Every fix that
lands on `main` after it gets a row here (R-OPS-05). No row may be `pending`
when a beta or the release goes out.

| Commit on main | Fixes | State: ported / not needed (why) / pending |
| --- | --- | --- |
| `75456ba9fe` (#54) | Codex device sign-in and independent workspace proxies | Pending T2-2. The [management contract](contracts/management.md#signing-in-to-a-provider) defines method selection, proxy choice, callback and cancellation. |
| `c47fe4c50c` (#55) | 0.1.x refuses a data folder that a newer version has upgraded | Nothing to port: it is the 0.1.x side of the upgrade. T1-7 writes `moepie-upgraded.json` as its last step, and a rollback restores the 0.1.x files before removing it. The format is in `docs/data-directory.md` on `main`. |
| `d75ee2f0c3` (#56) | An account switch and a quota read could wait on each other's locks and stop the gateway | Ported with T2-5 F1-a. The quota store releases its lock before writing, and vendor reads run outside the store. The loopback regression replaces a seat with a warm cache during a paused vendor reply and checks that the old card stays hidden. |
| `0e01fa3de9` (#57) | China's 2027 public holidays in DeepSeek's peak hours | Ported with T1-6: `china_holidays` in `crates/moepie-core/src/pricing.rs` has the same dates and regression cases. |
| `1934164ea1` (#33) | A brief vendor glitch could look like two resets in quota history | Ported with T2-5 F1-a. History discards a short excursion when the readings return to the same fixed window. |
| `033d72c31a` (`quota_stale.go`) | Google quota replicas could report an old window after a reset | Ported with T2-5 F1-a. For Gemini and Antigravity, an older replica cannot displace a newer active window read in the previous two hours. The guard uses the last card or history and updates model families that share the pool's bucket. |
| `033d72c31a` (`quota_pin.go`) | A quota card's account name could be ambiguous | Ported with T2-5 F1-a. A local card gets the same `pin` as `/v1/magpie/accounts` when exactly one account or key matches. Quota reads check each matching account by ID, including accounts that share a name. |
| `b50fe316f4` (`remote_quotas.go`, `cards_kept.go`) | Cached quota cards include local routing readings | Ported with T2-5 F1-a. `/quotas/cards` merges authorized local routing readings before filtering the response, without vendor requests. A failed read stays visible until a fresh observation succeeds. Legacy plan and balance cards require a current key digest and account name. Legacy service-plan tags stay in `quotas.json` and are excluded from the generic key-card inventory. |
| `b50fe316f4` (`planquota.go`, `key_allowance.go`, `balance.go`, `balance_history.go`, `remote_quotas.go`, `account_seats.go`) | T2-17 F1-b key plans, wallet readings, remote cards and duplicate seats | Authorized local quota reads handle vendor plans, sub2api and wallet history. Routing uses kept windows and refreshes them in the background, with a separate refresh after a quota refusal. Trusted local control can refresh peer cards and read peer quota history. Kept cards and the public history and refresh routes stay local. |
