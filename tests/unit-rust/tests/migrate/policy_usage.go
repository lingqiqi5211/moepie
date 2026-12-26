// Copy to internal/usage/t18_probe.go only in the disposable 0.1.17 tree.
package usage

import "time"

// ProbeT18 asks the same visibility predicate as the legacy usage pages.
func ProbeT18() []bool {
	set := readCleared()
	var visible []bool
	for _, model := range []string{"a", "b", "c"} {
		row := Record{Time: time.Date(2026, 1, 1, 0, 0, 0, 0, time.UTC), Provider: "east", Model: model}
		visible = append(visible, !set.hides(&row))
	}
	return visible
}
