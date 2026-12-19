package memgraph

import (
	"crypto/rand"
	"crypto/subtle"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"

	"github.com/yetone/magpie/internal/contextops"
	"github.com/yetone/magpie/internal/edit"
	"github.com/yetone/magpie/internal/filelock"
	"github.com/yetone/magpie/internal/lazyre"
	"github.com/yetone/magpie/internal/settings"
)

const (
	RecallTokenEnv      = "MOEPIE_MEMORY_TOKEN"
	RecallAdminTokenEnv = "MOEPIE_MEMORY_ADMIN_TOKEN"
)

var ErrRecallDenied = errors.New("memory access is not authorized")

// RecallProject is a registered Library project and its memory space.
type RecallProject struct {
	Dir   string `json:"dir"`
	Name  string `json:"name"`
	Space string `json:"space"`
	root  string
}

const maxRecallConfig = 16 << 20

func readRecallConfig(path string, out any) error {
	f, err := os.Open(path)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	defer f.Close()
	data, err := io.ReadAll(io.LimitReader(f, maxRecallConfig+1))
	if err != nil {
		return err
	}
	if len(data) > maxRecallConfig {
		return errors.New("memory access configuration exceeds the size limit")
	}
	if err := json.Unmarshal(data, out); err != nil {
		return fmt.Errorf("read %s: %w", filepath.Base(path), err)
	}
	return nil
}

func recallDir(dir string) string {
	if strings.TrimSpace(dir) == "" {
		return ""
	}
	abs, err := filepath.Abs(dir)
	if err != nil {
		return ""
	}
	abs, err = filepath.EvalSymlinks(abs)
	if err != nil {
		return ""
	}
	info, err := os.Stat(abs)
	if err != nil || !info.IsDir() {
		return ""
	}
	if runtime.GOOS == "windows" {
		abs = strings.ToLower(abs)
	}
	return filepath.Clean(abs)
}

// RecallProjects reads the authoritative project registration without invoking
// Library's UI read, which probes and may update installed agent resources.
func RecallProjects() ([]RecallProject, error) {
	var registered struct {
		Projects []struct{ Dir string } `json:"projects"`
	}
	if err := readRecallConfig(filepath.Join(settings.Dir(), "library.json"), &registered); err != nil {
		return nil, err
	}
	projects := []RecallProject{}
	seen := map[string]bool{}
	for _, p := range registered.Projects {
		if !filepath.IsAbs(p.Dir) {
			continue
		}
		root := recallDir(p.Dir)
		if root == "" || seen[root] {
			continue
		}
		seen[root] = true
		projects = append(projects, RecallProject{
			Dir: p.Dir, Name: filepath.Base(filepath.Clean(p.Dir)), root: root,
			Space: "project-" + sha256Hex([]byte(root))[:40],
		})
	}
	return projects, nil
}

func ProjectAt(projects []RecallProject, cwd string) RecallProject {
	if !filepath.IsAbs(cwd) {
		return RecallProject{}
	}
	dir := recallDir(cwd)
	var best RecallProject
	for _, p := range projects {
		rel, err := filepath.Rel(p.root, dir)
		if err == nil && rel != ".." && !strings.HasPrefix(rel, ".."+string(filepath.Separator)) && len(p.root) > len(best.root) {
			best = p
		}
	}
	return best
}

func ResolveRecallProject(cwd string) (RecallProject, error) {
	projects, err := RecallProjects()
	if err != nil {
		return RecallProject{}, err
	}
	return ProjectAt(projects, cwd), nil
}

// RecallGrant belongs to one Harness and one Library project. IncludeGlobal
// also allows entries the user has explicitly shared from the global space.
type RecallGrant struct {
	ID            string `json:"id"`
	Harness       string `json:"harness"`
	ProjectSpace  string `json:"projectSpace,omitempty"`
	IncludeGlobal bool   `json:"includeGlobal"`
	Management    bool   `json:"management,omitempty"`
}

type storedRecallGrant struct {
	RecallGrant
	TokenHash string `json:"tokenHash"`
}

func recallAccessPath() string { return filepath.Join(contextops.ConfigDir(), "memory-access.json") }

func lockRecallAccess() (func(), error) {
	path := filepath.Join(contextops.ConfigDir(), "memory-access.lock")
	unlock, held := filelock.Lock(path, filelock.Wait)
	if !held {
		return nil, errors.New("could not lock memory connections")
	}
	return unlock, nil
}

func readRecallGrants() ([]storedRecallGrant, error) {
	var grants []storedRecallGrant
	err := readRecallConfig(recallAccessPath(), &grants)
	return grants, err
}

func RecallGrants() ([]RecallGrant, error) {
	stored, err := readRecallGrants()
	grants := make([]RecallGrant, 0, len(stored))
	for _, item := range stored {
		grants = append(grants, item.RecallGrant)
	}
	return grants, err
}

var recallHarnessRE = lazyre.New(`^[A-Za-z0-9][A-Za-z0-9_.:@-]{0,95}$`)

// GrantRecall creates or rotates a connection. An empty directory grants
// shared global memories only. The token is returned once and stored hashed.
func GrantRecall(harness, dir string, includeGlobal bool) (RecallGrant, string, error) {
	harness = strings.TrimSpace(harness)
	if !recallHarnessRE.MatchString(harness) {
		return RecallGrant{}, "", errors.New("a valid Harness name is required")
	}
	var space string
	if dir != "" {
		project, err := ResolveRecallProject(dir)
		if err != nil {
			return RecallGrant{}, "", err
		}
		if project.Space == "" || project.root != recallDir(dir) {
			return RecallGrant{}, "", errors.New("select a registered project root")
		}
		space = project.Space
	} else if !includeGlobal {
		return RecallGrant{}, "", errors.New("select a project or allow shared global memories")
	}

	return saveRecallGrant(RecallGrant{Harness: harness, ProjectSpace: space, IncludeGlobal: includeGlobal})
}

// GrantRecallManagement is issued only by the trusted management UI.
func GrantRecallManagement() (RecallGrant, string, error) {
	return saveRecallGrant(RecallGrant{Harness: "Terminal", Management: true})
}

func saveRecallGrant(grant RecallGrant) (RecallGrant, string, error) {
	unlock, err := lockRecallAccess()
	if err != nil {
		return RecallGrant{}, "", err
	}
	defer unlock()
	grants, err := readRecallGrants()
	if err != nil {
		return RecallGrant{}, "", err
	}
	var raw [32]byte
	if _, err := rand.Read(raw[:]); err != nil {
		return RecallGrant{}, "", err
	}
	token := hex.EncodeToString(raw[:])
	hash := sha256Hex([]byte(token))
	grant.ID = hash[:20]
	grants = slices.DeleteFunc(grants, func(g storedRecallGrant) bool {
		match := g.Management == grant.Management && g.Harness == grant.Harness && g.ProjectSpace == grant.ProjectSpace
		if match {
			grant.ID = g.ID
		}
		return match
	})
	if len(grants) >= 256 {
		return RecallGrant{}, "", errors.New("memory connection limit reached")
	}
	grants = append(grants, storedRecallGrant{RecallGrant: grant, TokenHash: hash})
	if err := writeRecallGrants(grants); err != nil {
		return RecallGrant{}, "", err
	}
	return grant, token, nil
}

func RevokeRecall(id string) error {
	unlock, err := lockRecallAccess()
	if err != nil {
		return err
	}
	defer unlock()
	grants, err := readRecallGrants()
	if err != nil {
		return err
	}
	return writeRecallGrants(slices.DeleteFunc(grants, func(g storedRecallGrant) bool { return g.ID == id }))
}

func writeRecallGrants(grants []storedRecallGrant) error {
	data, err := json.MarshalIndent(grants, "", "  ")
	if err != nil {
		return err
	}
	return edit.WriteAtomic(recallAccessPath(), append(data, '\n'))
}

// RecallScope is created by an authenticated connection or a trusted user
// preview. Its project can only be selected through Library registration.
type RecallScope struct {
	Project RecallProject `json:"project"`
	Harness string        `json:"harness,omitempty"`
	Global  bool          `json:"global"`
	grantID string
	space   string
}

func scopeForGrant(p RecallProject, g RecallGrant) RecallScope {
	scope := RecallScope{Harness: g.Harness, Global: g.IncludeGlobal, grantID: g.ID}
	if p.Space != "" && g.ProjectSpace == p.Space {
		scope.Project = p
		scope.space = p.Space
	}
	return scope
}

func AuthorizeRecall(cwd, token string) (RecallScope, error) {
	if token == "" {
		return RecallScope{}, nil
	}
	grant, err := authenticateRecall(token, false)
	if err != nil {
		return RecallScope{}, err
	}
	project, err := ResolveRecallProject(cwd)
	if err != nil {
		return RecallScope{}, err
	}
	return scopeForGrant(project, grant), nil
}

func AuthorizeRecallManagement(token string) error {
	_, err := authenticateRecall(token, true)
	return err
}

func authenticateRecall(token string, management bool) (RecallGrant, error) {
	if len(token) != 64 {
		return RecallGrant{}, ErrRecallDenied
	}
	grants, err := readRecallGrants()
	if err != nil {
		return RecallGrant{}, err
	}
	hash := sha256Hex([]byte(token))
	for _, item := range grants {
		if item.Management == management && subtle.ConstantTimeCompare([]byte(hash), []byte(item.TokenHash)) == 1 {
			return item.RecallGrant, nil
		}
	}
	return RecallGrant{}, ErrRecallDenied
}

// PreviewRecall uses saved connection permissions without reading a token or
// contributing to usage records. A missing connection has an empty scope.
func PreviewRecall(cwd, harness string) (RecallScope, error) {
	project, err := ResolveRecallProject(cwd)
	if err != nil {
		return RecallScope{}, err
	}
	grants, err := RecallGrants()
	if err != nil {
		return RecallScope{}, err
	}
	var global RecallGrant
	for _, g := range grants {
		if g.Management || g.Harness != harness {
			continue
		}
		if g.ProjectSpace == project.Space {
			return scopeForGrant(project, g), nil
		}
		if g.ProjectSpace == "" {
			global = g
		}
	}
	if global.ID != "" {
		return scopeForGrant(project, global), nil
	}
	return RecallScope{Project: project, Harness: harness}, nil
}

// Filter narrows already granted recall. "all" preserves the authorized scope.
func (s RecallScope) Filter(space string) RecallScope {
	if space == "" || space == "all" {
		return s
	}
	space = NormalizeSpace(space)
	s.Global = s.Global && space == GlobalSpace
	if space != s.space {
		s.space = ""
	}
	return s
}

func (s RecallScope) allows(m *Memory) bool {
	return m.Sensitivity == contextops.SensitivityNormal &&
		((s.space != "" && s.space == m.Space) || (s.Global && m.Space == GlobalSpace && m.Shared))
}

// sql applies the same policy before ranking, name resolution or graph walks.
func (s *RecallScope) sql(alias string) (string, []any) {
	if s == nil {
		return "1", nil
	}
	return "(" + alias + ".sensitivity = 'normal' AND ((? <> '' AND " + alias + ".space = ?) OR (? AND " + alias +
			".space = 'global' AND EXISTS (SELECT 1 FROM memory_recall_meta rm WHERE rm.id = " + alias + ".id AND rm.shared = 1))))",
		[]any{s.space, s.space, s.Global}
}
