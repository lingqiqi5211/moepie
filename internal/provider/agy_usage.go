package provider

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"time"
)

// agyUsageQuota reads the same windows as the signed-in CLI. AI Code's
// fetchQuotaStatus can report a separate, unused allowance for this token.
func (g googleAccount) agyUsageQuota(ctx context.Context) ([]QuotaWindow, error) {
	a := g.currentAuth()
	// Preserve agy's own fields on renewal, just as a gateway request does.
	renew := !a.live()
	var raw string
	var err error
	if renew {
		raw, err = g.unifiedForRenewal()
	} else {
		raw, err = agyUnifiedPayload(g.user, "", a)
	}
	if err != nil {
		return nil, err
	}
	result, err := agyUsage(ctx, raw, renew)
	if err != nil {
		return nil, err
	}
	if renew {
		if _, err := g.keepUnifiedToken(result.signIn); err != nil {
			return nil, err
		}
	}
	groups, err := agyUsageGroups(result.output)
	if err != nil {
		return nil, err
	}
	return g.poolsFromGroups(groups, nil), nil
}

// agy usage --json wraps the shared buckets in command.data. Like the
// API, it can omit a zero remaining fraction or an inactive reset time.
func agyUsageGroups(data []byte) ([]quotaSummaryGroup, error) {
	var reply struct {
		Status  string `json:"status"`
		Command struct {
			Name string `json:"name"`
			Data struct {
				Groups []struct {
					Name        string `json:"name"`
					Description string `json:"description"`
					Buckets     []struct {
						ID        string   `json:"id"`
						Window    string   `json:"window"`
						Remaining *float64 `json:"remaining_fraction"`
						ResetTime string   `json:"reset_time"`
						Disabled  bool     `json:"disabled"`
					} `json:"buckets"`
				} `json:"groups"`
			} `json:"data"`
		} `json:"command"`
	}
	if json.Unmarshal(data, &reply) != nil || reply.Status != "SUCCESS" || reply.Command.Name != "usage" {
		return nil, errors.New("agy usage --json didn't return a usage report")
	}
	var groups []quotaSummaryGroup
	for _, src := range reply.Command.Data.Groups {
		if poolName(src.Name) == "" {
			continue
		}
		group := quotaSummaryGroup{DisplayName: src.Name, Description: src.Description}
		for _, b := range src.Buckets {
			if b.Disabled || (b.Window != "5h" && b.Window != "weekly") {
				continue
			}
			if b.Remaining != nil && (*b.Remaining < 0 || *b.Remaining > 1) {
				return nil, errors.New("agy returned an invalid quota fraction")
			}
			if b.ResetTime != "" {
				if _, err := time.Parse(time.RFC3339, b.ResetTime); err != nil {
					return nil, errors.New("agy returned an invalid quota reset time")
				}
			}
			group.Buckets = append(group.Buckets, quotaSummaryBucket{
				BucketID: b.ID, Window: b.Window, RemainingFraction: b.Remaining, ResetTime: b.ResetTime,
			})
		}
		if len(group.Buckets) > 0 {
			groups = append(groups, group)
		}
	}
	if len(groups) == 0 {
		return nil, errors.New("agy returned no quota windows for this account")
	}
	return groups, nil
}

// The CLI lists shared pools. Routing needs a reading per model. Prefer a
// model's own named pool and use its week if the 5-hour window is absent
// or the week has run out, as fetchAvailableModels does.
func agyModelWindows(infos []googleModelInfo, pools []QuotaWindow) []QuotaWindow {
	// Pick one routing window per pool independently of bucket order.
	byPool := make(map[string]QuotaWindow)
	for _, p := range pools {
		prev, found := byPool[p.Pool]
		if !found || (p.Span == modelSpan && prev.Used < 100) || (p.Span > modelSpan && p.Used >= 100) {
			byPool[p.Pool] = p
		}
	}
	var windows []QuotaWindow
	for _, mi := range infos {
		model := QuotaWindow{Model: mi.ID, Name: mi.Name, Family: antigravityVendor(mi.Model)}
		if model.Name == "" {
			model.Name = model.Model
		}
		family := strings.ToLower(strings.TrimSuffix(model.Family, "-OSS"))
		var match QuotaWindow
		for _, p := range pools {
			if poolNames(p.Pool, model) {
				match = byPool[p.Pool]
				break
			}
			if match.Pool == "" && family != "" && !versioned(p.Pool) && strings.Contains(strings.ToLower(p.Pool), family) {
				match = byPool[p.Pool]
			}
		}
		if match.Pool != "" {
			match.Model, match.Name, match.Family, match.Aside = model.Model, model.Name, model.Family, false
			windows = append(windows, match)
		}
	}
	return windows
}
