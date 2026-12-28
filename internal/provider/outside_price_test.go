package provider

import (
	"math"
	"testing"

	"github.com/yetone/magpie/internal/plugin"
	"github.com/yetone/magpie/internal/settings"
)

// A plugin's listed price no vendor could charge is treated as none.
func TestListedPriceThatIsNoPrice(t *testing.T) {
	for in, want := range map[float64]bool{2: true, 1e307: false, math.Inf(1): false} {
		if pr, ok := pluginPrice(plugin.Model{Cost: &plugin.Cost{Input: in, Output: 1}}); ok != want {
			t.Errorf("a plugin's %v: %+v %v, want one: %v", in, pr, ok, want)
		}
	}
}

// Whatever a price came from, one a call can't be counted at is unknown;
// the user's own, in any currency they like, stands.
func TestPriceStaysCountable(t *testing.T) {
	priceHome(t)
	priceCatalog(t)
	for v, want := range map[float64]bool{7: true, 5e7: true, 1e307: false} {
		if err := settings.Save(settings.Settings{ModelPrices: map[string]settings.ModelPrice{"relay/m": statePrice(v)}}); err != nil {
			t.Fatal(err)
		}
		pr, ok := EffectivePrice("relay", "m")
		if ok != want || ok && pr.Input != v {
			t.Errorf("a price of %v: %+v %v, want counted: %v", v, pr, ok, want)
		}
	}
}
