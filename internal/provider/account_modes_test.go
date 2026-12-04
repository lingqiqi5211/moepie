package provider

import (
	"encoding/json"
	"errors"
	"path/filepath"
	"testing"

	"github.com/yetone/magpie/internal/plugin"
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

func TestAntigravityACPModeRequiresPluginAndResolvesThreeWay(t *testing.T) {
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

	// Without agy-cli plugin installed, selecting ACP at channel or account level must be rejected.
	t.Cleanup(AgyCLIForTest(nil, nil, nil))
	if err := SetDefaultMode("antigravity", AccountModeACP); !errors.Is(err, ErrAgyCLIRequired) {
		t.Fatalf("SetDefaultMode(acp) without plugin = %v, want ErrAgyCLIRequired", err)
	}
	if err := SetAccountMode("antigravity", "main@example.com", AccountModeACP); !errors.Is(err, ErrAgyCLIRequired) {
		t.Fatalf("SetAccountMode(acp) without plugin = %v, want ErrAgyCLIRequired", err)
	}

	// Install agy-cli plugin -> ACP mode is accepted for both channel default and per-account override.
	pp := plugin.Provider{
		ID:         AgyCLIID,
		Name:       "Antigravity (agy CLI)",
		Importable: true,
		Models:     []plugin.Model{{ID: "gemini-3.8-flash", NPM: "@ai-sdk/anthropic"}},
	}
	t.Cleanup(AgyCLIForTest(&pp, nil, map[string]string{"main@example.com": "agy-cli"}))

	if err := SetDefaultMode("antigravity", AccountModeACP); err != nil {
		t.Fatalf("SetDefaultMode(acp) with plugin: %v", err)
	}
	p, _ := Find("antigravity")
	if p.ChannelAccountMode() != AccountModeACP || p.SwitchOnly || p.KeptToAgent() {
		t.Fatalf("channel acp: defaultMode=%q switchOnly=%v kept=%v", p.ChannelAccountMode(), p.SwitchOnly, p.KeptToAgent())
	}
	if !p.AccountServesProxy("main@example.com") || !p.AccountUsesACP("main@example.com") || !p.AccountUsesACP("pool@example.com") {
		t.Fatalf("channel acp effective: main(serves=%v acp=%v) pool(acp=%v)", p.AccountServesProxy("main@example.com"), p.AccountUsesACP("main@example.com"), p.AccountUsesACP("pool@example.com"))
	}

	// Override pool to switch and main to proxy -> 3-way mix.
	if err := SetAccountMode("antigravity", "pool@example.com", AccountModeSwitch); err != nil {
		t.Fatal(err)
	}
	if err := SetAccountMode("antigravity", "main@example.com", AccountModeProxy); err != nil {
		t.Fatal(err)
	}
	p, _ = Find("antigravity")
	if p.AccountUsesACP("main@example.com") || !p.AccountServesProxy("main@example.com") {
		t.Fatalf("main overridden to proxy: serves=%v acp=%v", p.AccountServesProxy("main@example.com"), p.AccountUsesACP("main@example.com"))
	}
	if p.AccountServesProxy("pool@example.com") || p.AccountUsesACP("pool@example.com") {
		t.Fatalf("pool overridden to switch: serves=%v acp=%v", p.AccountServesProxy("pool@example.com"), p.AccountUsesACP("pool@example.com"))
	}

	// Switching channel default to switch syncs SwitchOnly=true; overriding main to acp keeps KeptToAgent=false.
	if err := SetDefaultMode("antigravity", AccountModeSwitch); err != nil {
		t.Fatal(err)
	}
	if err := SetAccountMode("antigravity", "main@example.com", AccountModeACP); err != nil {
		t.Fatal(err)
	}
	p, _ = Find("antigravity")
	if !p.SwitchOnly || p.ChannelAccountMode() != AccountModeSwitch || p.KeptToAgent() || !p.AccountUsesACP("main@example.com") || p.AccountServesProxy("pool@example.com") {
		t.Fatalf("channel switch + main acp: switchOnly=%v mode=%q kept=%v mainACP=%v poolServes=%v", p.SwitchOnly, p.ChannelAccountMode(), p.KeptToAgent(), p.AccountUsesACP("main@example.com"), p.AccountServesProxy("pool@example.com"))
	}
}
