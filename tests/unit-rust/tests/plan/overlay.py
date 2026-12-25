"""Build a Go -overlay for a disposable 53919f2f82 checkout. No source writes."""
import json
from pathlib import Path
import sys

here = Path(__file__).resolve().parent
root = Path.cwd() / 'internal'
out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)
replace = {}


def inject(name, edits, extra=''):
    source = root / name
    body = source.read_text()
    for old, new in edits:
        if body.count(old) != 1:
            raise ValueError((name, old, body.count(old)))
        body = body.replace(old, new)
    target = out / source.name
    target.write_text(body + '\n' + extra)
    replace[str(source)] = str(target)


# Supply the already loaded provider snapshot and the observations 5d-5 owns.
inject('provider/provider.go', [('func sharedAll() []Provider {', '''func sharedAll() []Provider {
    if PlanProviders != nil { return PlanProviders }''')], '''
var PlanProviders []Provider
var PlanGroups []Group
var PlanDisabled []string
func PlanWake(ps []Provider, now time.Time) { wakeKeysDue(ps, now) }
var PlanCredits bool
var PlanLogins []Login
func PlanCaps(percent int) map[string]int { return normalAccountCaps(map[string]int{"owner":percent}) }
''')
inject('provider/logins.go', [('func Logins(agent string) []Login {', '''func Logins(agent string) []Login {
    if PlanProviders != nil && agent == "codex" { return PlanLogins }''')])
inject('provider/group.go', [('groupsBuilt.Add(1)\n\tf := heldOf("file", load)', '''groupsBuilt.Add(1)
    f := heldOf("file", load)
    if PlanProviders != nil { f.Groups = PlanGroups }''')])
inject('provider/disabled.go', [('func disabledList() (list []string, unknown bool) {', '''func disabledList() (list []string, unknown bool) {
    if PlanProviders != nil { return PlanDisabled, false }''')])
inject('provider/codex_credits.go', [('user != "" && !CodexCredits(user)', 'user != "" && PlanCredits')])
inject('provider/models.go', [('func (p Provider) Efforts(model string) []string {', '''func (p Provider) Efforts(model string) []string {
    if PlanProviders != nil { return []string{"low", "high"} }''')])
inject('gateway/cap_careful.go', [('func readCareful(ctx context.Context, ps []provider.Provider, models []string) {', '''func readCareful(ctx context.Context, ps []provider.Provider, models []string) {
    if provider.PlanProviders != nil { return }''')])
inject('gateway/provider_budget.go', [('reads := budgetReads(p, now)\n\tbudgetFlight.Lock()\n\tdefer budgetFlight.Unlock()\n\treturn budgetHoldOf(p, reads, now)', '''return budgetHoldOf(p, planReads, now)''')], 'var planReads []budgetRead\n')
inject('gateway/fallback.go', [
    ('capHeld(p, c.p, model, time.Now())', 'capHeld(p, c.p, model, planNow)'),
    ('budgetHeld(p, time.Now())', 'budgetHeld(p, planNow)'),
], 'var planNow = time.Unix(0, 0).UTC()\n')
# Observe the original serve path, including error precedence and nested rules.
# Stop before transport. Capture the exact error before protocol encoding.
inject('gateway/gateway.go', [
    ('msg, back = cappedError(call.Model, held, time.Now())', 'msg, back = cappedError(call.Model, held, planNow)'),
    ('if d := time.Until(back); d > 0 {\n\t\t\tw.Header().Set("Retry-After", strconv.Itoa(int(d.Seconds())+1))', 'if d := back.Sub(planNow); d > 0 {\n\t\t\tw.Header().Set("Retry-After", strconv.Itoa(int(d.Seconds())+1))'),
    ('var resetFirst *AutoReset', '''if len(cands) == 0 { planLeft(pl.left) }
    var resetFirst *AutoReset'''),
    ('cands = probeOne(cands)\n\tvar cacheReport', '''cands = probeOne(cands)
    planLeft(pl.left)
    planObserve(cands, askedEffort, hit, nested, ms)
    if planObserve != nil { return }
    var cacheReport'''),
    ('func writeError(w http.ResponseWriter, proto provider.Protocol, status int, msg string) int {', '''func writeError(w http.ResponseWriter, proto provider.Protocol, status int, msg string) int {
    planError(status, msg)'''),
], '''
var planLeft func([]Weighed)
var planObserve func([]candidate, string, *RuleHit, []NestedRule, []provider.Member)
var planError func(int, string)
''')
for name in ['reference', 'matrix']:
    replace[str(root / 'gateway' / ('plan_' + name + '_test.go'))] = str(here / (name + '_test.go.txt'))
(out / 'overlay.json').write_text(json.dumps({'Replace': replace}))
