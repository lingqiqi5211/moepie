package provider

import (
	"cmp"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"log"
	"net/http"
	"net/url"
	"slices"
	"sort"
	"strings"
	"time"

	"github.com/yetone/magpie/internal/catalog"
)

// aicodeBase is Google's AI Code API, which agy 1.5.30+'s unified sign-ins
// (agy_cli_signin.go) speak for model config, quota status and
// GenerateContent; cloudcode-pa / daily-cloudcode-pa refuse unified tokens
// on streamGenerateContent with 403 PERMISSION_DENIED and return per-model
// buckets under "All Models" on retrieveUserQuotaSummary. A var for tests.
var aicodeBase = "https://aicode.googleapis.com"

// aicodeGet fetches a JSON endpoint on aicodeBase with the account's token.
func (g googleAccount) aicodeGet(ctx context.Context, path string, out any) error {
	tok, err := g.token(ctx)
	if err != nil {
		return err
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, g.app.base+path, nil)
	if err != nil {
		return err
	}
	req.Header.Set("Authorization", "Bearer "+tok)
	req.Header.Set("User-Agent", g.app.userAgent(""))
	res, err := http.DefaultClient.Do(req)
	if err != nil {
		return err
	}
	defer res.Body.Close()
	rb, _ := io.ReadAll(io.LimitReader(res.Body, 4<<20))
	if res.StatusCode != http.StatusOK {
		return &codeAssistError{status: res.StatusCode, msg: fmt.Sprintf("%s: %s", g.app.name, APIError(rb, res.Status))}
	}
	if out == nil {
		return nil
	}
	return json.Unmarshal(rb, out)
}

type aicodeConfigReply struct {
	AvailableExperiences []struct {
		Name  string `json:"name"`
		Model struct {
			ModelID           string   `json:"modelId"`
			DisplayName       string   `json:"displayName"`
			InputTokenLimit   int      `json:"inputTokenLimit"`
			OutputTokenLimit  int      `json:"outputTokenLimit"`
			SupportedFeatures []string `json:"supportedFeatures"`
		} `json:"model"`
		SurfaceConfig *struct {
			ClientModelEnumName string `json:"clientModelEnumName"`
			Disabled            bool   `json:"disabled"`
		} `json:"surfaceConfig"`
	} `json:"availableExperiences"`
	AgySurfaceConfig *struct {
		AgentExperiences           *aicodeExpGroup `json:"agentExperiences"`
		TieredProExperiences       *aicodeExpGroup `json:"tieredProExperiences"`
		TieredFlashExperiences     *aicodeExpGroup `json:"tieredFlashExperiences"`
		TieredFlashLiteExperiences *aicodeExpGroup `json:"tieredFlashLiteExperiences"`
		ImageGenerationExperiences *aicodeExpGroup `json:"imageGenerationExperiences"`
	} `json:"agySurfaceConfig"`
}

type aicodeExpGroup struct {
	ExperienceNames []string `json:"experienceNames"`
}

type aicodeQuotaReply struct {
	Buckets []struct {
		RemainingFraction *float64 `json:"remainingFraction"`
		ResetTime         string   `json:"resetTime"`
		Model             struct {
			ModelID     string `json:"modelId"`
			DisplayName string `json:"displayName"`
		} `json:"model"`
	} `json:"buckets"`
	QuotaSummary *struct {
		Groups []quotaSummaryGroup `json:"groups"`
	} `json:"quotaSummary"`
}

// quotaSummaryBucket is one bucket in a quotaSummaryGroup.
type quotaSummaryBucket struct {
	BucketID           string   `json:"bucketId"`
	Window             string   `json:"window"`
	RefreshWindowLabel string   `json:"refreshWindowLabel"`
	RemainingFraction  *float64 `json:"remainingFraction"`
	ResetTime          string   `json:"resetTime"`
	DisplayName        string   `json:"displayName"`
	Disabled           bool     `json:"disabled"`
}

// quotaSummaryGroup is one group of shared quota windows, in the shape
// returned by both Code Assist's retrieveUserQuotaSummary ("window") and
// AI Code's fetchQuotaStatus ("refreshWindowLabel").
type quotaSummaryGroup struct {
	DisplayName string               `json:"displayName"`
	Description string               `json:"description"`
	Buckets     []quotaSummaryBucket `json:"buckets"`
}

// aicodeModelsAndQuota lists a unified Antigravity account's available
// experiences from aicode's fetchConfig and attaches quota from
// fetchQuotaStatus (when quota is requested or available).
func (g googleAccount) aicodeModelsAndQuota(ctx context.Context, withQuota bool) ([]googleModelInfo, []quotaSummaryGroup, error) {
	var cfg aicodeConfigReply
	if err := g.aicodeGet(ctx, "/v1alpha:fetchConfig", &cfg); err != nil {
		return nil, nil, err
	}
	type bucketInfo struct {
		remaining float64
		resets    time.Time
	}
	byModel := map[string]bucketInfo{}
	var groups []quotaSummaryGroup
	if withQuota {
		var qr aicodeQuotaReply
		if err := g.aicodeGet(ctx, "/v1alpha:fetchQuotaStatus", &qr); err == nil {
			for _, b := range qr.Buckets {
				if b.Model.ModelID == "" {
					continue
				}
				bi := bucketInfo{remaining: 0}
				if b.RemainingFraction != nil {
					bi.remaining = *b.RemainingFraction
				}
				bi.resets, _ = time.Parse(time.RFC3339, b.ResetTime)
				byModel[b.Model.ModelID] = bi
			}
			if qr.QuotaSummary != nil {
				groups = qr.QuotaSummary.Groups
			}
		} else {
			if isAccountFatalError(err) {
				return nil, nil, err
			}
			log.Printf("antigravity %s: fetchQuotaStatus at %s: %v", g.user, g.app.base, err)
		}
	}

	rank := map[string]int{}
	if sc := cfg.AgySurfaceConfig; sc != nil {
		for _, gr := range []*aicodeExpGroup{
			sc.AgentExperiences, sc.TieredProExperiences,
			sc.TieredFlashExperiences, sc.TieredFlashLiteExperiences,
			sc.ImageGenerationExperiences,
		} {
			if gr == nil {
				continue
			}
			for _, name := range gr.ExperienceNames {
				if _, ok := rank[name]; !ok {
					rank[name] = len(rank) + 1
				}
			}
		}
	}

	var out []googleModelInfo
	enums := map[string]string{}
	for _, e := range cfg.AvailableExperiences {
		id := e.Name
		if id == "" || antigravityHidden[id] || strings.HasPrefix(id, "chat_") || strings.HasPrefix(id, "tab_") {
			continue
		}
		if e.SurfaceConfig != nil && e.SurfaceConfig.Disabled {
			continue
		}
		if e.SurfaceConfig != nil && e.SurfaceConfig.ClientModelEnumName != "" {
			enums[id] = e.SurfaceConfig.ClientModelEnumName
		}
		img := slices.Contains(e.Model.SupportedFeatures, "IMAGE_INPUT")
		name := e.Model.DisplayName
		if name == "" {
			name = cmp.Or(catalog.NameOf(id), catalog.NameOf(e.Model.ModelID))
		}
		mi := googleModelInfo{
			Model: catalog.Model{
				ID: id, Name: name,
				Context: e.Model.InputTokenLimit, Output: e.Model.OutputTokenLimit,
				ImageInput: &img,
			},
			remaining: -1,
			picker:    rank[id],
		}
		for _, k := range []string{e.Model.ModelID, id, EffortFamily(id)} {
			if bi, ok := byModel[k]; ok {
				mi.remaining, mi.resets = bi.remaining, bi.resets
				break
			}
		}
		out = append(out, mi)
	}
	spelled := map[string]bool{}
	for _, mi := range out {
		if antigravityNameSpells(mi.Name, mi.ID) {
			spelled[mi.Name] = true
		}
	}
	for i, mi := range out {
		if mi.Name == "" || antigravityNameSpells(mi.Name, mi.ID) {
			continue
		}
		if spelled[mi.Name] || antigravityEnumNames(enums[mi.ID], mi.ID) {
			out[i].Name = catalog.NameOf(mi.ID)
		}
	}
	sort.Slice(out, func(i, j int) bool { return out[i].ID < out[j].ID })
	log.Printf("antigravity %s: fetchConfig at %s: %d experiences, %d kept",
		g.user, g.app.base, len(cfg.AvailableExperiences), len(out))
	return out, groups, nil
}

// aicodeSign rewrites a gateway Code Assist request ({model, request}) into
// aicode.googleapis.com's direct Gemini request with aicode.experience, and
// points req.URL at /v1beta:streamGenerateContent?alt=sse.
func (g googleAccount) aicodeSign(req *http.Request, body []byte, tok string) error {
	var env map[string]any
	if err := json.Unmarshal(body, &env); err != nil {
		return err
	}
	model, _ := env["model"].(string)
	inner, ok := env["request"].(map[string]any)
	if !ok {
		inner = map[string]any{}
	}
	inner["aicode"] = map[string]any{"experience": model}
	out, err := json.Marshal(inner)
	if err != nil {
		return err
	}
	u, err := url.Parse(g.app.base + "/v1beta:streamGenerateContent?alt=sse")
	if err != nil {
		return err
	}
	req.URL = u
	req.Host = u.Host
	SetBody(req, out)
	req.Header.Set("Authorization", "Bearer "+tok)
	req.Header.Set("User-Agent", g.app.userAgent(model))
	req.Header.Del("Accept")
	return nil
}
