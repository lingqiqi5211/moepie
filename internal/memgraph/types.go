// Package memgraph implements Moepie's native Markdown-backed memory store,
// directed knowledge graph, derived FTS5 SQLite index, conflict review inbox,
// session distillation, bucketed nightly tidying (Dreaming), and read-only
// external importers.
//
// Canonical truth always lives in standard Markdown files with YAML
// frontmatter under appdir.Config()/memory (or a user-configured memoryDir).
// The SQLite index under appdir.Cache()/contextops/index.sqlite is purely
// derived and can be deleted and rebuilt at any time.
package memgraph

import (
	"crypto/sha256"
	"encoding/hex"
	"math"
	"path/filepath"
	"slices"
	"strings"
	"time"
	"unicode"

	"github.com/yetone/magpie/internal/appdir"
	"github.com/yetone/magpie/internal/contextops"
	"github.com/yetone/magpie/internal/lazyre"
)

// DirOverride lets tests redirect the memory directory without touching user config.
var DirOverride func() string

// CacheDirOverride lets tests redirect the derived SQLite index directory.
var CacheDirOverride func() string

// MemoryDir returns the canonical Markdown memory root directory.
func MemoryDir() string {
	if DirOverride != nil {
		return DirOverride()
	}
	if cfg, err := contextops.LoadConfig(); err == nil && strings.TrimSpace(cfg.MemoryDir) != "" {
		return strings.TrimSpace(cfg.MemoryDir)
	}
	return appdir.Join(appdir.Config(), "memory")
}

// ArchiveDir returns the archived memories folder under MemoryDir.
func ArchiveDir() string { return filepath.Join(MemoryDir(), "_archive") }

// IndexPath returns the derived SQLite FTS5 + graph index path.
func IndexPath() string {
	if CacheDirOverride != nil {
		return filepath.Join(CacheDirOverride(), "index.sqlite")
	}
	return filepath.Join(contextops.CacheDir(), "index.sqlite")
}

const (
	KindProfile    = "profile"
	KindPreference = "preference"
	KindRule       = "rule"
	KindReference  = "reference"
	KindFact       = "fact"
	KindProcedure  = "procedure"
	KindEpisode    = "episode"
)

var ValidKinds = []string{KindProfile, KindPreference, KindRule, KindReference, KindFact, KindProcedure, KindEpisode}

const (
	RelEvolves    = "evolves"
	RelSupersedes = "supersedes"
	RelRelates    = "relates"
	RelCauses     = "causes"
	RelFixes      = "fixes"
	RelDepends    = "depends"
)

var ValidRels = []string{RelEvolves, RelSupersedes, RelRelates, RelCauses, RelFixes, RelDepends}

const (
	StatusActive     = "active"
	StatusSuperseded = "superseded"
	StatusArchived   = "archived"
)

var ValidStatuses = []string{StatusActive, StatusSuperseded, StatusArchived}

const (
	OriginUser      = "user"
	OriginAgent     = "agent"
	OriginDistilled = "distilled"
	OriginImported  = "imported"
)

const GlobalSpace = "global"

// Link is a directed typed relationship edge stored in frontmatter.
type Link struct {
	Target string `yaml:"target" json:"target"`
	Rel    string `yaml:"rel" json:"rel"`
	Note   string `yaml:"note,omitempty" json:"note,omitempty"`
}

// Memory is one durable knowledge unit stored as a Markdown file.
type Memory struct {
	ID           string                 `yaml:"id" json:"id"`
	Title        string                 `yaml:"title" json:"title"`
	Body         string                 `yaml:"-" json:"body"`
	Space        string                 `yaml:"space" json:"space"`
	Kind         string                 `yaml:"kind" json:"kind"`
	Tags         []string               `yaml:"tags,omitempty" json:"tags,omitempty"`
	Importance   float64                `yaml:"importance" json:"importance"`
	Status       string                 `yaml:"status" json:"status"`
	Origin       string                 `yaml:"origin" json:"origin"`
	Fixed        bool                   `yaml:"fixed,omitempty" json:"fixed,omitempty"`
	Sensitivity  contextops.Sensitivity `yaml:"sensitivity,omitempty" json:"sensitivity,omitempty"`
	SourceThread string                 `yaml:"source_thread,omitempty" json:"sourceThread,omitempty"`
	SourceQuote  string                 `yaml:"source_quote,omitempty" json:"sourceQuote,omitempty"`
	Evidence     *RecallEvidence        `yaml:"evidence,omitempty" json:"evidence,omitempty"`
	Version      int                    `yaml:"version,omitempty" json:"version"`
	Shared       bool                   `yaml:"shared,omitempty" json:"shared,omitempty"`
	Usage        RecallUsage            `yaml:"-" json:"recallUsage,omitempty"`
	Created      time.Time              `yaml:"created" json:"created"`
	Updated      time.Time              `yaml:"updated" json:"updated"`
	Links        []Link                 `yaml:"links,omitempty" json:"links,omitempty"`
	Skill        string                 `yaml:"skill,omitempty" json:"skill,omitempty"`

	// Runtime/derived metadata from meta.json & index (not rewritten to .md on search).
	FilePath   string    `yaml:"-" json:"filePath,omitempty"`
	Uses       int       `yaml:"-" json:"uses,omitempty"`
	LastUsed   time.Time `yaml:"-" json:"lastUsed,omitempty"`
	Reinforced []string  `yaml:"-" json:"reinforced,omitempty"`
	Strength   float64   `yaml:"-" json:"strength,omitempty"`
}

// Edge is one directed link between two memories in the derived graph.
type Edge struct {
	SrcID    string `json:"srcId"`
	DstID    string `json:"dstId"`
	Rel      string `json:"rel"`
	Note     string `json:"note,omitempty"`
	DstTitle string `json:"dstTitle,omitempty"`
	SrcTitle string `json:"srcTitle,omitempty"`
}

// SearchQuery defines filtered and paginated search parameters.
type SearchQuery struct {
	Text      string   `json:"text"`
	Space     string   `json:"space"`
	Kind      string   `json:"kind"`
	Status    string   `json:"status"` // "" defaults to active; "all" includes all
	Tags      []string `json:"tags"`
	Offset    int      `json:"offset"`
	Limit     int      `json:"limit"`
	WithLinks bool     `json:"withLinks"`
	TrackUse  bool     `json:"-"` // legacy trusted callers; only records returns
	scope     *RecallScope
}

// SearchHit pairs a matched Memory with its composite score and direct links.
type SearchHit struct {
	Memory      Memory  `json:"memory"`
	Score       float64 `json:"score"`
	DirectLinks []Edge  `json:"directLinks,omitempty"`
}

// SearchResult returns paginated hits plus total count for progressive loading.
type SearchResult struct {
	Hits         []SearchHit `json:"hits"`
	Total        int         `json:"total"`
	Offset       int         `json:"offset"`
	Limit        int         `json:"limit"`
	HasMore      bool        `json:"hasMore"`
	PendingInbox int         `json:"pendingInbox"`
}

// GraphNode is a lightweight node payload for visual graph rendering.
type GraphNode struct {
	ID           string  `json:"id"`
	Title        string  `json:"title"`
	Space        string  `json:"space"`
	Kind         string  `json:"kind"`
	Status       string  `json:"status"`
	Importance   float64 `json:"importance"`
	Fixed        bool    `json:"fixed,omitempty"`
	SourceThread string  `json:"sourceThread,omitempty"`
	Degree       int     `json:"degree"`
}

// GraphResult returns a subgraph for visualization or CLI traversal.
type GraphResult struct {
	RootID string      `json:"rootId,omitempty"`
	Space  string      `json:"space,omitempty"`
	Depth  int         `json:"depth"`
	Nodes  []GraphNode `json:"nodes"`
	Edges  []Edge      `json:"edges"`
}

// SpaceCount summarizes memory counts for one space.
type SpaceCount struct {
	Space      string `json:"space"`
	Active     int    `json:"active"`
	Superseded int    `json:"superseded"`
	Archived   int    `json:"archived"`
}

// DayStat records daily activity counts matching upstream's 4-metric tiles.
type DayStat struct {
	Day      string `json:"day"`
	Created  int    `json:"created"`
	Searches int    `json:"searches"`
	Found    int    `json:"found"`
	Recalled int    `json:"recalled"`
	Updated  int    `json:"updated"`
	Cleaned  int    `json:"cleaned"`
}

// StatsView returns overall counts, space breakdown, and daily activity.
type StatsView struct {
	Days            int          `json:"days"`
	TotalActive     int          `json:"totalActive"`
	TotalSuperseded int          `json:"totalSuperseded"`
	TotalArchived   int          `json:"totalArchived"`
	TotalEdges      int          `json:"totalEdges"`
	PendingInbox    int          `json:"pendingInbox"`
	Spaces          []SpaceCount `json:"spaces"`
	Daily           []DayStat    `json:"daily"`
}

var windowsReservedSpaceNames = map[string]bool{
	"con": true, "prn": true, "aux": true, "nul": true,
	"com1": true, "com2": true, "com3": true, "com4": true, "com5": true,
	"com6": true, "com7": true, "com8": true, "com9": true,
	"lpt1": true, "lpt2": true, "lpt3": true, "lpt4": true, "lpt5": true,
	"lpt6": true, "lpt7": true, "lpt8": true, "lpt9": true,
}

// NormalizeSpace cleans a space identifier into a safe directory segment.
func NormalizeSpace(raw string) string {
	s := strings.TrimSpace(strings.ToLower(raw))
	if s == "" || s == "default" {
		return GlobalSpace
	}
	var b strings.Builder
	for _, r := range s {
		switch {
		case unicode.IsLetter(r) || unicode.IsDigit(r) || r == '-' || r == '_':
			b.WriteRune(r)
		case r == '/' || r == '\\' || r == ':' || r == ' ' || r == '.':
			b.WriteByte('-')
		}
	}
	out := strings.Trim(b.String(), "-_")
	runes := []rune(out)
	if len(runes) > 48 {
		out = strings.TrimRight(string(runes[:48]), "-_")
	}
	if out == "" {
		return GlobalSpace
	}
	if windowsReservedSpaceNames[out] {
		out += "-space"
	}
	return out
}

// NormalizeKind maps unknown kinds to fact.
func NormalizeKind(raw string) string {
	k := strings.TrimSpace(strings.ToLower(raw))
	if k == "decision" || k == "learning" || k == "plan" || k == "note" {
		switch k {
		case "decision":
			return KindEpisode
		case "learning":
			return KindFact
		default:
			return KindReference
		}
	}
	if slices.Contains(ValidKinds, k) {
		return k
	}
	return KindFact
}

// NormalizeRel validates and normalizes a directed edge relation.
func NormalizeRel(raw string) string {
	r := strings.TrimSpace(strings.ToLower(raw))
	if slices.Contains(ValidRels, r) {
		return r
	}
	return RelRelates
}

// CleanTags deduplicates, lowercases, and trims tags.
func CleanTags(tags []string) []string {
	if len(tags) == 0 {
		return nil
	}
	seen := map[string]bool{}
	out := make([]string, 0, len(tags))
	for _, t := range tags {
		t = strings.TrimSpace(strings.ToLower(t))
		if t == "" || seen[t] {
			continue
		}
		seen[t] = true
		out = append(out, t)
	}
	slices.Sort(out)
	return out
}

// ComputeStrength calculates a 30-day half-life reinforcement score (similar to
// upstream reinforce.go) blended with importance and freshness.
func ComputeStrength(m *Memory, now time.Time) float64 {
	if m == nil {
		return 0
	}
	if now.IsZero() {
		now = time.Now()
	}
	const halfLife = 30.0
	score := 0.0
	for _, day := range m.Reinforced {
		t, err := time.ParseInLocation("2006-01-02", day, time.Local)
		if err != nil {
			continue
		}
		ageDays := now.Sub(t).Hours() / 24.0
		if ageDays < 0 {
			ageDays = 0
		}
		score += math.Pow(0.5, ageDays/halfLife)
	}
	// Freshness boost for recently created/updated items.
	ref := m.Updated
	if ref.IsZero() {
		ref = m.Created
	}
	if !ref.IsZero() {
		ageDays := now.Sub(ref).Hours() / 24.0
		if ageDays < 0 {
			ageDays = 0
		}
		score += 0.6 * math.Pow(0.5, ageDays/halfLife)
	}
	imp := m.Importance
	if imp <= 0 {
		imp = 0.5
	}
	score += imp * 1.5
	if m.Fixed {
		score *= 1.25
	}
	return math.Round(score*1000) / 1000
}

var (
	slugBadRe = lazyre.New(`[^\p{L}\p{N}-]+`)
	validIDRe = lazyre.New(`^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$`)
)

// IsValidID reports whether id is a safe memory identifier free of path separators or traversal.
func IsValidID(id string) bool {
	return validIDRe.MatchString(id)
}

func slugify(s string, maxRunes int) string {
	s = strings.TrimSpace(strings.ToLower(s))
	s = strings.ReplaceAll(s, " ", "-")
	s = slugBadRe.ReplaceAllString(s, "-")
	s = strings.Trim(s, "-")
	runes := []rune(s)
	if len(runes) > maxRunes {
		runes = runes[:maxRunes]
	}
	out := strings.Trim(string(runes), "-")
	if out == "" {
		return "note"
	}
	return out
}

func sha256Hex(b []byte) string {
	sum := sha256.Sum256(b)
	return hex.EncodeToString(sum[:])
}

func textSignature(title, body string) string {
	norm := strings.Join(strings.Fields(strings.ToLower(strings.TrimSpace(title+" "+body))), " ")
	return sha256Hex([]byte(norm))
}

// CJKGrams extracts overlapping CJK bigrams and standalone ASCII words for FTS5.
func CJKGrams(text string) string {
	var out []string
	var cjkRun []rune
	flushCJK := func() {
		if len(cjkRun) == 1 {
			out = append(out, string(cjkRun))
		} else if len(cjkRun) > 1 {
			for i := 0; i < len(cjkRun)-1; i++ {
				out = append(out, string(cjkRun[i:i+2]))
			}
		}
		cjkRun = cjkRun[:0]
	}
	for _, r := range text {
		if isCJK(r) {
			cjkRun = append(cjkRun, r)
		} else {
			flushCJK()
		}
	}
	flushCJK()
	return strings.Join(out, " ")
}

func isCJK(r rune) bool {
	return unicode.Is(unicode.Han, r) || unicode.Is(unicode.Hiragana, r) || unicode.Is(unicode.Katakana, r) || unicode.Is(unicode.Hangul, r)
}

// WordSet produces a normalized token/bigram set for fast Jaccard similarity.
func WordSet(text string) map[string]struct{} {
	set := map[string]struct{}{}
	var word []rune
	var cjk []rune
	flushWord := func() {
		if len(word) >= 2 {
			set[strings.ToLower(string(word))] = struct{}{}
		}
		word = word[:0]
	}
	flushCJK := func() {
		if len(cjk) == 1 {
			set[string(cjk)] = struct{}{}
		} else if len(cjk) > 1 {
			for i := 0; i < len(cjk)-1; i++ {
				set[string(cjk[i:i+2])] = struct{}{}
			}
		}
		cjk = cjk[:0]
	}
	for _, r := range text {
		switch {
		case isCJK(r):
			flushWord()
			cjk = append(cjk, r)
		case unicode.IsLetter(r) || unicode.IsDigit(r):
			flushCJK()
			word = append(word, r)
		default:
			flushWord()
			flushCJK()
		}
	}
	flushWord()
	flushCJK()
	return set
}

// Jaccard computes |A ∩ B| / |A ∪ B| for two token sets.
func Jaccard(a, b map[string]struct{}) float64 {
	if len(a) == 0 || len(b) == 0 {
		return 0
	}
	inter := 0
	for k := range a {
		if _, ok := b[k]; ok {
			inter++
		}
	}
	union := len(a) + len(b) - inter
	if union == 0 {
		return 0
	}
	return float64(inter) / float64(union)
}
