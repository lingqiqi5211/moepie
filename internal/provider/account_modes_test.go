package provider

import (
	"encoding/json"
	"path/filepath"
	"testing"
)

func TestAntigravityAccountModesAndSwitchOnly(t *testing.T) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(home, ".config"))
	t.Setenv("XDG_CACHE_HOME", filepath.Join(home, ".cache"))

	authA, _ := json.Marshal(googleAuth{RefreshToken: "rt-a"})
	authB, _ := json.Marshal(googleAuth{RefreshToken: "rt-b"})
	if err := writeLogins([]savedLogin{
		{Agent: "antigravity", User: "main@example.com", Auth: authA, First: true, On: true},
		{Agent: "antigravity", User: "pool@example.com", Auth: authB, On: true},
	}); err != nil {
		t.Fatal(err)
	}

	// Default: channel is proxy -> both accounts serve proxy, KeptToAgent is false.
	p, err := Find("antigravity")
	if err != nil {
		t.Fatal(err)
	}
	if p.KeptToAgent() || !p.AccountServesProxy("main@example.com") || !p.AccountServesProxy("pool@example.com") {
		t.Fatalf("default: kept=%v main=%v pool=%v", p.KeptToAgent(), p.AccountServesProxy("main@example.com"), p.AccountServesProxy("pool@example.com"))
	}

	// Set main account to direct while channel stays proxy: pool still serves proxy, main does not.
	if err := SetAccountMode("antigravity", "main@example.com", AccountModeDirect); err != nil {
		t.Fatal(err)
	}
	p, _ = Find("antigravity")
	if p.KeptToAgent() || p.AccountServesProxy("main@example.com") || !p.AccountServesProxy("pool@example.com") {
		t.Fatalf("mixed (channel proxy, main direct): kept=%v main=%v pool=%v", p.KeptToAgent(), p.AccountServesProxy("main@example.com"), p.AccountServesProxy("pool@example.com"))
	}

	// Switch whole channel to SwitchOnly (direct default), clear main override -> both direct -> KeptToAgent is true.
	if err := SetAccountMode("antigravity", "main@example.com", ""); err != nil {
		t.Fatal(err)
	}
	if err := SetSwitchOnly("antigravity", true); err != nil {
		t.Fatal(err)
	}
	p, _ = Find("antigravity")
	if !p.SwitchOnly || !p.KeptToAgent() || p.AccountServesProxy("main@example.com") || p.AccountServesProxy("pool@example.com") {
		t.Fatalf("channel switchOnly: switchOnly=%v kept=%v main=%v pool=%v", p.SwitchOnly, p.KeptToAgent(), p.AccountServesProxy("main@example.com"), p.AccountServesProxy("pool@example.com"))
	}

	// Override pool account to proxy while channel stays SwitchOnly -> gateway serves pool only.
	if err := SetAccountMode("antigravity", "pool@example.com", AccountModeProxy); err != nil {
		t.Fatal(err)
	}
	p, _ = Find("antigravity")
	if p.KeptToAgent() || p.AccountServesProxy("main@example.com") || !p.AccountServesProxy("pool@example.com") {
		t.Fatalf("channel switchOnly + pool proxy: kept=%v main=%v pool=%v", p.KeptToAgent(), p.AccountServesProxy("main@example.com"), p.AccountServesProxy("pool@example.com"))
	}
}
