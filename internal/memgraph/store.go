package memgraph

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"sort"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/yetone/magpie/internal/contextops"
	"github.com/yetone/magpie/internal/edit"
	"github.com/yetone/magpie/internal/filelock"
	"gopkg.in/yaml.v3"
)

var ErrNotFound = errors.New("memory not found")

var storeMu = filelock.Mutex{
	Path: func() string { return filepath.Join(MemoryDir(), ".memory.lock") },
}

type useMeta struct {
	RecallUsage
	Uses       int       `json:"uses,omitempty"`
	LastUsed   time.Time `json:"lastUsed,omitempty"`
	Reinforced []string  `json:"reinforced,omitempty"`
}

type storeMeta struct {
	FileHashes  map[string]string           `json:"fileHashes,omitempty"` // id -> sha256 written by moepie
	Uses        map[string]*useMeta         `json:"uses,omitempty"`       // id -> reinforcement & search hits
	Dismissed   map[string]int64            `json:"dismissed,omitempty"`  // textSig -> unix timestamp
	Removed     map[string]int64            `json:"removed,omitempty"`    // id -> deletion tombstone unix timestamp
	Daily       map[string]*DayStat         `json:"daily,omitempty"`      // YYYY-MM-DD -> counts
	Recall      map[string]RecallUsage      `json:"recall,omitempty"`     // connection id -> counts
	Corrections map[string]RecallCorrection `json:"corrections,omitempty"`
}

type journalOp struct {
	Path    string `json:"path"`
	Content string `json:"content,omitempty"`
	Delete  bool   `json:"delete,omitempty"`
}

type journalFile struct {
	Ops []journalOp `json:"ops"`
}

func metaPath() string    { return filepath.Join(MemoryDir(), "meta.json") }
func journalPath() string { return filepath.Join(MemoryDir(), "journal.json") }

func loadMetaUnlocked() (*storeMeta, error) {
	if _, err := replayJournalUnlocked(); err != nil {
		return nil, err
	}
	return readMetaFileUnlocked()
}

func readMetaFileUnlocked() (*storeMeta, error) {
	m := &storeMeta{
		FileHashes: map[string]string{},
		Uses:       map[string]*useMeta{},
		Dismissed:  map[string]int64{},
		Removed:    map[string]int64{},
		Daily:      map[string]*DayStat{},
	}
	b, err := os.ReadFile(metaPath())
	if errors.Is(err, fs.ErrNotExist) {
		return m, nil
	}
	if err != nil {
		return nil, fmt.Errorf("read memory meta.json: %w", err)
	}
	if err := json.Unmarshal(b, m); err != nil {
		return nil, fmt.Errorf("parse memory meta.json: %w", err)
	}
	if m.FileHashes == nil {
		m.FileHashes = map[string]string{}
	}
	if m.Uses == nil {
		m.Uses = map[string]*useMeta{}
	}
	if m.Dismissed == nil {
		m.Dismissed = map[string]int64{}
	}
	if m.Removed == nil {
		m.Removed = map[string]int64{}
	}
	if m.Daily == nil {
		m.Daily = map[string]*DayStat{}
	}
	return m, nil
}

func encodeMeta(m *storeMeta) ([]byte, error) {
	// Trim daily stats older than 400 days and tombstones older than 180 days.
	cutDay := time.Now().AddDate(0, 0, -400).Format("2006-01-02")
	for d := range m.Daily {
		if d < cutDay {
			delete(m.Daily, d)
		}
	}
	cutTomb := time.Now().AddDate(0, 0, -180).Unix()
	for id, ts := range m.Removed {
		if ts < cutTomb {
			delete(m.Removed, id)
		}
	}
	b, err := json.MarshalIndent(m, "", "  ")
	if err != nil {
		return nil, err
	}
	return append(b, '\n'), nil
}

func saveMetaUnlocked(m *storeMeta) error {
	if err := os.MkdirAll(MemoryDir(), 0o700); err != nil {
		return err
	}
	b, err := encodeMeta(m)
	if err != nil {
		return err
	}
	return edit.WriteAtomic(metaPath(), b)
}

func dayStatOf(m *storeMeta, now time.Time) *DayStat {
	day := now.In(time.Local).Format("2006-01-02")
	st, ok := m.Daily[day]
	if !ok {
		st = &DayStat{Day: day}
		m.Daily[day] = st
	}
	return st
}

func addReinforceDay(days []string, day string) []string {
	if day == "" {
		return days
	}
	if !slices.Contains(days, day) {
		days = append(days, day)
		sort.Strings(days)
		if len(days) > 60 {
			days = days[len(days)-60:]
		}
	}
	return days
}

func removeWithRetry(path string) error {
	var err error
	for i := 0; i < 10; i++ {
		err = os.Remove(path)
		if err == nil || errors.Is(err, fs.ErrNotExist) {
			return nil
		}
		if runtime.GOOS != "windows" {
			return err
		}
		time.Sleep(10 * time.Millisecond)
	}
	return err
}

// replayJournalUnlocked finishes any interrupted multi-file write before reads/writes.
func replayJournalUnlocked() (bool, error) {
	b, err := os.ReadFile(journalPath())
	if errors.Is(err, fs.ErrNotExist) {
		return false, nil
	}
	if err != nil {
		return false, fmt.Errorf("read memory journal: %w", err)
	}
	var jf journalFile
	if err := json.Unmarshal(b, &jf); err != nil {
		return false, fmt.Errorf("parse memory journal: %w", err)
	}
	for _, op := range jf.Ops {
		if op.Delete {
			if err := removeWithRetry(op.Path); err != nil {
				return false, fmt.Errorf("replay delete %s: %w", op.Path, err)
			}
			continue
		}
		if err := os.MkdirAll(filepath.Dir(op.Path), 0o700); err != nil {
			return false, err
		}
		if err := edit.WriteAtomic(op.Path, []byte(op.Content)); err != nil {
			return false, err
		}
	}
	if err := removeWithRetry(journalPath()); err != nil {
		return true, fmt.Errorf("remove memory journal: %w", err)
	}
	return true, nil
}

func commitOpsUnlocked(ops []journalOp) error {
	if len(ops) == 0 {
		return nil
	}
	if err := os.MkdirAll(MemoryDir(), 0o700); err != nil {
		return err
	}
	if len(ops) > 1 {
		b, err := json.Marshal(journalFile{Ops: ops})
		if err != nil {
			return err
		}
		if err := edit.WriteAtomic(journalPath(), b); err != nil {
			return err
		}
	}
	for _, op := range ops {
		if op.Delete {
			if err := removeWithRetry(op.Path); err != nil {
				return fmt.Errorf("delete %s: %w", op.Path, err)
			}
			continue
		}
		if err := os.MkdirAll(filepath.Dir(op.Path), 0o700); err != nil {
			return err
		}
		if err := edit.WriteAtomic(op.Path, []byte(op.Content)); err != nil {
			return err
		}
	}
	if len(ops) > 1 {
		if err := removeWithRetry(journalPath()); err != nil {
			return fmt.Errorf("remove memory journal: %w", err)
		}
	}
	return nil
}

func commitOpsWithMetaUnlocked(ops []journalOp, meta *storeMeta) error {
	if len(ops) == 0 {
		return nil
	}
	metaBytes, err := encodeMeta(meta)
	if err != nil {
		return err
	}
	fullOps := append(slices.Clone(ops), journalOp{
		Path:    metaPath(),
		Content: string(metaBytes),
	})
	return commitOpsUnlocked(fullOps)
}

type frontMatter struct {
	ID           string                 `yaml:"id"`
	Title        string                 `yaml:"title"`
	Space        string                 `yaml:"space"`
	Kind         string                 `yaml:"kind"`
	Tags         []string               `yaml:"tags,omitempty"`
	Importance   float64                `yaml:"importance"`
	Status       string                 `yaml:"status"`
	Origin       string                 `yaml:"origin"`
	Fixed        bool                   `yaml:"fixed,omitempty"`
	Sensitivity  contextops.Sensitivity `yaml:"sensitivity,omitempty"`
	SourceThread string                 `yaml:"source_thread,omitempty"`
	SourceQuote  string                 `yaml:"source_quote,omitempty"`
	Evidence     *RecallEvidence        `yaml:"evidence,omitempty"`
	Version      int                    `yaml:"version,omitempty"`
	Shared       bool                   `yaml:"shared,omitempty"`
	Skill        string                 `yaml:"skill,omitempty"`
	Created      string                 `yaml:"created"`
	Updated      string                 `yaml:"updated"`
	Links        []Link                 `yaml:"links,omitempty"`
}

// EncodeMarkdown serializes a Memory to canonical YAML frontmatter + Markdown body.
func EncodeMarkdown(m *Memory) ([]byte, error) {
	if strings.TrimSpace(m.ID) == "" {
		return nil, errors.New("memory id is required")
	}
	fm := frontMatter{
		ID:           m.ID,
		Title:        strings.TrimSpace(m.Title),
		Space:        NormalizeSpace(m.Space),
		Kind:         NormalizeKind(m.Kind),
		Tags:         CleanTags(m.Tags),
		Importance:   m.Importance,
		Status:       m.Status,
		Origin:       m.Origin,
		Fixed:        m.Fixed,
		Sensitivity:  m.Sensitivity,
		SourceThread: m.SourceThread,
		SourceQuote:  m.SourceQuote,
		Evidence:     m.Evidence,
		Version:      m.Version,
		Shared:       m.Shared,
		Skill:        m.Skill,
		Created:      m.Created.Format(time.RFC3339),
		Updated:      m.Updated.Format(time.RFC3339),
		Links:        m.Links,
	}
	if fm.Importance <= 0 {
		fm.Importance = 0.5
	}
	if fm.Status == "" {
		fm.Status = StatusActive
	}
	if fm.Origin == "" {
		fm.Origin = OriginUser
	}
	if fm.Sensitivity == "" {
		fm.Sensitivity = contextops.SensitivityNormal
	}
	yb, err := yaml.Marshal(&fm)
	if err != nil {
		return nil, err
	}
	var buf bytes.Buffer
	buf.WriteString("---\n")
	buf.Write(yb)
	buf.WriteString("---\n")
	body := strings.TrimSpace(m.Body)
	if body != "" {
		buf.WriteString(body)
		buf.WriteByte('\n')
	}
	return buf.Bytes(), nil
}

func isFrontmatterFence(line string) bool {
	return strings.TrimRight(line, " \t") == "---"
}

func deriveFileID(defaultSpace, path string) string {
	key := filepath.ToSlash(filepath.Clean(path))
	if root := MemoryDir(); root != "" {
		if rel, err := filepath.Rel(root, path); err == nil && rel != "" && rel != ".." && !strings.HasPrefix(rel, ".."+string(filepath.Separator)) && !filepath.IsAbs(rel) {
			key = filepath.ToSlash(rel)
		}
	}
	if key == "" || key == "." || !strings.Contains(key, "/") {
		key = NormalizeSpace(defaultSpace) + "/" + filepath.Base(path)
	}
	return "file-" + sha256Hex([]byte(key))[:8]
}

// DecodeMarkdown parses a Markdown memory file, gracefully supporting hand-added
// plain Markdown files without frontmatter while rejecting malformed YAML.
func DecodeMarkdown(defaultSpace string, archived bool, path string, data []byte, mod time.Time) (*Memory, error) {
	data = edit.TrimBOM(data)
	text := strings.ReplaceAll(string(data), "\r\n", "\n")
	base := strings.TrimSpace(strings.TrimSuffix(filepath.Base(path), filepath.Ext(path)))

	m := &Memory{
		ID:          deriveFileID(defaultSpace, path),
		Space:       NormalizeSpace(defaultSpace),
		Kind:        KindFact,
		Importance:  0.5,
		Status:      StatusActive,
		Origin:      OriginUser,
		Sensitivity: contextops.SensitivityNormal,
		Created:     mod,
		Updated:     mod,
		FilePath:    path,
	}
	if archived {
		m.Status = StatusArchived
	}

	firstNL := strings.IndexByte(text, '\n')
	if firstNL >= 0 && isFrontmatterFence(text[:firstNL]) {
		rest := text[firstNL+1:]
		pos := 0
		foundClose := false
		var fmRaw, bodyRaw string
		for pos <= len(rest) {
			nl := strings.IndexByte(rest[pos:], '\n')
			var line string
			var nextPos int
			if nl < 0 {
				line = rest[pos:]
				nextPos = len(rest)
			} else {
				line = rest[pos : pos+nl]
				nextPos = pos + nl + 1
			}
			if isFrontmatterFence(line) {
				fmRaw = rest[:pos]
				bodyRaw = rest[nextPos:]
				foundClose = true
				break
			}
			if nl < 0 {
				break
			}
			pos = nextPos
		}
		if !foundClose {
			return nil, fmt.Errorf("%s: unterminated YAML frontmatter", path)
		}
		var fm frontMatter
		if err := yaml.Unmarshal([]byte(fmRaw), &fm); err != nil {
			return nil, fmt.Errorf("%s: invalid YAML frontmatter: %w", path, err)
		}
		if id := strings.TrimSpace(fm.ID); id != "" && IsValidID(id) {
			m.ID = id
		}
		m.Title = strings.TrimSpace(fm.Title)
		if strings.TrimSpace(fm.Space) != "" {
			m.Space = NormalizeSpace(fm.Space)
		}
		m.Kind = NormalizeKind(fm.Kind)
		m.Tags = CleanTags(fm.Tags)
		if fm.Importance > 0 {
			m.Importance = fm.Importance
		}
		if slices.Contains(ValidStatuses, fm.Status) {
			m.Status = fm.Status
		}
		if archived {
			m.Status = StatusArchived
		}
		if fm.Origin != "" {
			m.Origin = fm.Origin
		}
		m.Fixed = fm.Fixed
		if fm.Sensitivity != "" {
			m.Sensitivity = fm.Sensitivity
		}
		m.SourceThread = fm.SourceThread
		m.SourceQuote = fm.SourceQuote
		m.Evidence = fm.Evidence
		m.Version = max(1, fm.Version)
		m.Shared = fm.Shared
		m.Skill = fm.Skill
		if t, err := time.Parse(time.RFC3339, fm.Created); err == nil {
			m.Created = t
		}
		if t, err := time.Parse(time.RFC3339, fm.Updated); err == nil {
			m.Updated = t
		}
		for _, lk := range fm.Links {
			if strings.TrimSpace(lk.Target) == "" {
				continue
			}
			m.Links = append(m.Links, Link{
				Target: strings.TrimSpace(lk.Target),
				Rel:    NormalizeRel(lk.Rel),
				Note:   strings.TrimSpace(lk.Note),
			})
		}
		m.Body = strings.TrimSpace(bodyRaw)
	} else {
		// Hand-added plain Markdown file: mark as user-owned & fixed so machine tidy never overwrites it.
		m.Fixed = true
		m.Origin = OriginUser
		m.Body = strings.TrimSpace(text)
	}

	if m.Title == "" {
		// Derive title from first heading or first line of body.
		for _, line := range strings.Split(m.Body, "\n") {
			line = strings.TrimSpace(strings.TrimLeft(line, "# "))
			if line != "" {
				runes := []rune(line)
				if len(runes) > 80 {
					line = string(runes[:80])
				}
				m.Title = line
				break
			}
		}
		if m.Title == "" {
			if base != "" {
				m.Title = base
			} else {
				m.Title = m.ID
			}
		}
	}
	return m, nil
}

func targetPathFor(m *Memory) string {
	space := NormalizeSpace(m.Space)
	dir := filepath.Join(MemoryDir(), space)
	if m.Status == StatusArchived {
		dir = filepath.Join(ArchiveDir(), space)
	}
	id := strings.TrimSpace(m.ID)
	if !IsValidID(id) {
		id = slugify(id, 12)
	}
	short := id
	if len(short) > 12 {
		short = short[:12]
	}
	name := fmt.Sprintf("%s-%s.md", short, slugify(m.Title, 32))
	full := filepath.Join(dir, name)
	if rel, err := filepath.Rel(MemoryDir(), full); err != nil || strings.HasPrefix(rel, "..") {
		return filepath.Join(MemoryDir(), GlobalSpace, newID()+"-note.md")
	}
	return full
}

// resolveMemoryLocked resolves an exact memory ID or unique non-empty prefix.
func resolveMemoryLocked(scanned []scannedFile, idOrPrefix string) (*scannedFile, error) {
	q := strings.TrimSpace(idOrPrefix)
	if q == "" {
		return nil, errors.New("memory id is required")
	}
	var match *scannedFile
	for i := range scanned {
		id := scanned[i].mem.ID
		if id == q {
			return &scanned[i], nil
		}
		if strings.HasPrefix(id, q) {
			if match != nil {
				return nil, fmt.Errorf("ambiguous memory id prefix %q", q)
			}
			match = &scanned[i]
		}
	}
	if match == nil {
		return nil, ErrNotFound
	}
	return match, nil
}

type scannedFile struct {
	mem      *Memory
	hash     string
	handEdit bool
	size     int64
	mod      time.Time
}

// scanAllUnlocked walks MemoryDir() and ArchiveDir(), parsing every readable
// .md file while skipping (never overwriting) corrupted files.
func scanAllUnlocked(meta *storeMeta) ([]scannedFile, []string, error) {
	replayed, err := replayJournalUnlocked()
	if err != nil {
		return nil, nil, err
	}
	if replayed && meta != nil {
		fresh, err := readMetaFileUnlocked()
		if err != nil {
			return nil, nil, err
		}
		*meta = *fresh
	}
	root := MemoryDir()
	if _, err := os.Stat(root); errors.Is(err, fs.ErrNotExist) {
		return nil, nil, nil
	}
	var out []scannedFile
	var broken []string

	walkDir := func(base string, archived bool) error {
		if _, err := os.Stat(base); errors.Is(err, fs.ErrNotExist) {
			return nil
		}
		return filepath.WalkDir(base, func(p string, d fs.DirEntry, err error) error {
			if err != nil {
				return nil
			}
			if d.IsDir() {
				name := d.Name()
				if strings.HasPrefix(name, ".") {
					return filepath.SkipDir
				}
				if !archived && filepath.Clean(p) == filepath.Clean(ArchiveDir()) {
					return filepath.SkipDir
				}
				return nil
			}
			if !strings.HasSuffix(strings.ToLower(d.Name()), ".md") {
				return nil
			}
			info, err := d.Info()
			if err != nil {
				return nil
			}
			raw, err := os.ReadFile(p)
			if err != nil {
				broken = append(broken, p)
				return nil
			}
			rel, _ := filepath.Rel(base, p)
			parts := strings.Split(filepath.ToSlash(rel), "/")
			defSpace := GlobalSpace
			if len(parts) >= 2 && parts[0] != "" {
				defSpace = parts[0]
			}
			m, err := DecodeMarkdown(defSpace, archived, p, raw, info.ModTime())
			if err != nil {
				broken = append(broken, p)
				return nil
			}
			h := sha256Hex(raw)
			handEdit := false
			if prevHash, known := meta.FileHashes[m.ID]; !known || prevHash != h {
				// File was created or modified outside Moepie: mark as user-fixed.
				handEdit = true
				m.Fixed = true
				m.Origin = OriginUser
			}
			m.Version = max(1, m.Version)
			if u, ok := meta.Uses[m.ID]; ok && u != nil {
				m.Usage = u.RecallUsage
				m.Uses = u.Uses
				m.LastUsed = u.LastUsed
				m.Reinforced = slices.Clone(u.Reinforced)
			}
			m.Strength = ComputeStrength(m, time.Now())
			out = append(out, scannedFile{
				mem:      m,
				hash:     h,
				handEdit: handEdit,
				size:     info.Size(),
				mod:      info.ModTime(),
			})
			return nil
		})
	}
	if err := walkDir(root, false); err != nil {
		return nil, broken, err
	}
	if err := walkDir(ArchiveDir(), true); err != nil {
		return nil, broken, err
	}
	return out, broken, nil
}

// SaveInput defines fields for creating or editing a memory.
type SaveInput struct {
	ID              string                 `json:"id,omitempty"`
	Title           string                 `json:"title"`
	Body            string                 `json:"body"`
	Space           string                 `json:"space,omitempty"`
	Kind            string                 `json:"kind,omitempty"`
	Tags            []string               `json:"tags,omitempty"`
	Importance      float64                `json:"importance,omitempty"`
	Status          string                 `json:"status,omitempty"`
	Origin          string                 `json:"origin,omitempty"`
	Fixed           *bool                  `json:"fixed,omitempty"`
	Sensitivity     contextops.Sensitivity `json:"sensitivity,omitempty"`
	SourceThread    string                 `json:"sourceThread,omitempty"`
	SourceQuote     string                 `json:"sourceQuote,omitempty"`
	Evidence        *RecallEvidence        `json:"evidence,omitempty"`
	Shared          *bool                  `json:"shared,omitempty"`
	ExpectedVersion int                    `json:"expectedVersion,omitempty"`
	Links           []Link                 `json:"links,omitempty"`
	Skill           string                 `json:"skill,omitempty"`
	ByUser          bool                   `json:"-"`
}

func newID() string { return strings.ReplaceAll(uuid.NewString(), "-", "")[:12] }

func deriveTitle(title, body string) string {
	title = strings.TrimSpace(title)
	if title != "" {
		return title
	}
	body = strings.TrimSpace(body)
	if body == "" {
		return ""
	}
	runes := []rune(strings.Split(body, "\n")[0])
	if len(runes) > 72 {
		runes = runes[:72]
	}
	return strings.TrimSpace(string(runes))
}

func prepareMemoryForSave(existing *Memory, in SaveInput, now time.Time) (*Memory, bool, string, error) {
	title := deriveTitle(in.Title, in.Body)
	body := strings.TrimSpace(in.Body)
	if title == "" && body == "" {
		return nil, false, "", errors.New("memory title or body is required")
	}

	if in.Shared != nil && !in.ByUser {
		return nil, false, "", errors.New("sharing requires user confirmation")
	}
	var m *Memory
	added := false
	var oldPath string
	if existing != nil {
		if existing.Fixed && !in.ByUser {
			return nil, false, "", fmt.Errorf("memory %s is user-fixed and cannot be overwritten automatically", existing.ID)
		}
		if in.ExpectedVersion > 0 && existing.Version != in.ExpectedVersion {
			return nil, false, "", ErrRecallChanged
		}
		cp := *existing
		m = &cp
		oldPath = existing.FilePath
		m.Title = title
		m.Body = body
		if in.Space != "" {
			m.Space = NormalizeSpace(in.Space)
		}
		if in.Kind != "" {
			m.Kind = NormalizeKind(in.Kind)
		}
		if in.Tags != nil {
			m.Tags = CleanTags(in.Tags)
		}
		if in.Importance > 0 {
			m.Importance = in.Importance
		}
		if slices.Contains(ValidStatuses, in.Status) {
			m.Status = in.Status
		}
		if in.Sensitivity != "" {
			m.Sensitivity = in.Sensitivity
		}
		if in.Links != nil {
			m.Links = in.Links
		}
		if in.Skill != "" {
			m.Skill = in.Skill
		}
		if in.ByUser {
			m.Fixed = true
			m.Origin = OriginUser
		}
		if in.Fixed != nil {
			m.Fixed = *in.Fixed
		}
		m.Updated = now
		if m.Title != existing.Title || m.Body != existing.Body || m.Space != existing.Space ||
			m.Sensitivity != existing.Sensitivity || in.Evidence != nil {
			m.Version++
		}
	} else {
		added = true
		id := strings.TrimSpace(in.ID)
		if id == "" {
			id = newID()
		}
		imp := in.Importance
		if imp <= 0 {
			imp = 0.6
		}
		st := in.Status
		if !slices.Contains(ValidStatuses, st) {
			st = StatusActive
		}
		origin := in.Origin
		if origin == "" {
			if in.ByUser {
				origin = OriginUser
			} else {
				origin = OriginAgent
			}
		}
		fixed := in.ByUser
		if in.Fixed != nil {
			fixed = *in.Fixed
		}
		sens := in.Sensitivity
		if sens == "" {
			sens = contextops.SensitivityNormal
		}
		m = &Memory{
			ID:          id,
			Title:       title,
			Body:        body,
			Space:       NormalizeSpace(in.Space),
			Kind:        NormalizeKind(in.Kind),
			Tags:        CleanTags(in.Tags),
			Importance:  imp,
			Status:      st,
			Origin:      origin,
			Fixed:       fixed,
			Sensitivity: sens,
			Version:     1,
			Skill:       in.Skill,
			Created:     now,
			Updated:     now,
			Links:       in.Links,
		}
	}
	if in.Evidence != nil {
		m.Evidence = in.Evidence
		m.SourceThread = in.Evidence.SessionKey
		m.SourceQuote = in.Evidence.Quote
	} else if added {
		m.SourceThread = in.SourceThread
		m.SourceQuote = in.SourceQuote
	}
	if in.Shared != nil && m.Shared != *in.Shared {
		m.Shared = *in.Shared
		if !added && m.Version == existing.Version {
			m.Version++
		}
	}
	if m.Space != GlobalSpace {
		m.Shared = false
	}
	return m, added, oldPath, nil
}

// One turn may justify several decisions. Replaying the same decision must
// neither create duplicates nor resurrect a superseded or archived version.
func sameReviewDecision(m *Memory, in SaveInput) bool {
	e := in.Evidence
	return e != nil && e.SessionKey != "" && e.MessageID != "" && m.Evidence != nil &&
		m.Evidence.SessionKey == e.SessionKey && m.Evidence.MessageID == e.MessageID &&
		m.Space == NormalizeSpace(in.Space) && m.Title == deriveTitle(in.Title, in.Body) &&
		strings.TrimSpace(m.Body) == strings.TrimSpace(in.Body)
}

// Save creates a new memory or updates an existing one atomically.
// Machine saves (ByUser == false) never overwrite a user-fixed memory.
func Save(in SaveInput) (*Memory, bool, error) {
	storeMu.Lock()
	defer storeMu.Unlock()

	meta, err := loadMetaUnlocked()
	if err != nil {
		return nil, false, err
	}
	scanned, _, err := scanAllUnlocked(meta)
	if err != nil {
		return nil, false, err
	}

	now := time.Now()
	var existing *Memory
	if reqID := strings.TrimSpace(in.ID); reqID != "" {
		if !IsValidID(reqID) {
			return nil, false, fmt.Errorf("invalid memory id %q", reqID)
		}
		for i := range scanned {
			if scanned[i].mem.ID == reqID {
				existing = scanned[i].mem
				break
			}
		}
	}

	if strings.TrimSpace(in.ID) == "" && in.Evidence != nil {
		for _, sc := range scanned {
			if sameReviewDecision(sc.mem, in) {
				if sc.mem.Status != StatusActive {
					return nil, false, ErrRecallChanged
				}
				return sc.mem, false, nil
			}
		}
	}
	m, added, oldPath, err := prepareMemoryForSave(existing, in, now)
	if err != nil {
		return nil, false, err
	}

	raw, err := EncodeMarkdown(m)
	if err != nil {
		return nil, false, err
	}
	dst := targetPathFor(m)
	if oldPath != "" && filepath.Clean(oldPath) == filepath.Clean(dst) {
		oldPath = ""
	}
	ops := []journalOp{{Path: dst, Content: string(raw)}}
	if oldPath != "" {
		ops = append(ops, journalOp{Path: oldPath, Delete: true})
	}

	m.FilePath = dst
	meta.FileHashes[m.ID] = sha256Hex(raw)
	delete(meta.Removed, m.ID)
	ds := dayStatOf(meta, now)
	if added {
		ds.Created++
	} else {
		ds.Updated++
	}
	u := meta.Uses[m.ID]
	if u == nil {
		u = &useMeta{}
		meta.Uses[m.ID] = u
	}
	u.Reinforced = addReinforceDay(u.Reinforced, now.In(time.Local).Format("2006-01-02"))
	if err := commitOpsWithMetaUnlocked(ops, meta); err != nil {
		return nil, false, err
	}
	_ = syncIndexAfterWrite()
	return m, added, nil
}

type batchSaveResult struct {
	Added   int
	Skipped int
	Errors  []string
}

// saveBatch saves multiple memories under one lock, one disk scan, chunked
// journal commits, and a single trailing index sync to avoid O(N^2) rescans.
func saveBatch(inputs []SaveInput) (batchSaveResult, error) {
	var res batchSaveResult
	if len(inputs) == 0 {
		return res, nil
	}

	storeMu.Lock()
	defer storeMu.Unlock()

	meta, err := loadMetaUnlocked()
	if err != nil {
		return res, err
	}
	scanned, _, err := scanAllUnlocked(meta)
	if err != nil {
		return res, err
	}
	byID := make(map[string]*Memory, len(scanned)+len(inputs))
	for i := range scanned {
		byID[scanned[i].mem.ID] = scanned[i].mem
	}

	const chunkLimit = 64
	now := time.Now()
	day := now.In(time.Local).Format("2006-01-02")
	var ops []journalOp
	anyCommitted := false

	flush := func() error {
		if len(ops) == 0 {
			return nil
		}
		if err := commitOpsWithMetaUnlocked(ops, meta); err != nil {
			return err
		}
		ops = ops[:0]
		anyCommitted = true
		return nil
	}

	for _, in := range inputs {
		var existing *Memory
		if reqID := strings.TrimSpace(in.ID); reqID != "" {
			if !IsValidID(reqID) {
				res.Errors = append(res.Errors, fmt.Sprintf("invalid memory id %q", reqID))
				continue
			}
			existing = byID[reqID]
		}
		m, added, oldPath, err := prepareMemoryForSave(existing, in, now)
		if err != nil {
			res.Errors = append(res.Errors, err.Error())
			continue
		}
		raw, err := EncodeMarkdown(m)
		if err != nil {
			res.Errors = append(res.Errors, err.Error())
			continue
		}
		dst := targetPathFor(m)
		if oldPath != "" && filepath.Clean(oldPath) == filepath.Clean(dst) {
			oldPath = ""
		}
		ops = append(ops, journalOp{Path: dst, Content: string(raw)})
		if oldPath != "" {
			ops = append(ops, journalOp{Path: oldPath, Delete: true})
		}

		m.FilePath = dst
		byID[m.ID] = m
		meta.FileHashes[m.ID] = sha256Hex(raw)
		delete(meta.Removed, m.ID)
		ds := dayStatOf(meta, now)
		if added {
			ds.Created++
			res.Added++
		} else {
			ds.Updated++
			res.Skipped++
		}
		u := meta.Uses[m.ID]
		if u == nil {
			u = &useMeta{}
			meta.Uses[m.ID] = u
		}
		u.Reinforced = addReinforceDay(u.Reinforced, day)

		if len(ops) >= chunkLimit {
			if err := flush(); err != nil {
				return res, err
			}
		}
	}
	if err := flush(); err != nil {
		return res, err
	}
	if anyCommitted {
		_ = syncIndexAfterWrite()
	}
	return res, nil
}

// Get fetches a single memory by exact ID or unique prefix.
func Get(idPrefix string) (*Memory, error) {
	storeMu.Lock()
	defer storeMu.Unlock()
	meta, err := loadMetaUnlocked()
	if err != nil {
		return nil, err
	}
	scanned, _, err := scanAllUnlocked(meta)
	if err != nil {
		return nil, err
	}
	sc, err := resolveMemoryLocked(scanned, idPrefix)
	if err != nil {
		return nil, err
	}
	return sc.mem, nil
}

// All returns every readable memory across active, superseded, and archived states.
func All() ([]*Memory, error) {
	storeMu.Lock()
	defer storeMu.Unlock()
	meta, err := loadMetaUnlocked()
	if err != nil {
		return nil, err
	}
	scanned, _, err := scanAllUnlocked(meta)
	if err != nil {
		return nil, err
	}
	out := make([]*Memory, 0, len(scanned))
	for _, sc := range scanned {
		out = append(out, sc.mem)
	}
	sort.Slice(out, func(i, j int) bool {
		return out[i].Updated.After(out[j].Updated)
	})
	return out, nil
}

// Evolve creates a new evolved memory replacing oldID, links them with
// evolves/supersedes edges, and marks the old memory superseded under one atomic journal.
func Evolve(oldID string, next SaveInput, note string) (*Memory, *Memory, error) {
	storeMu.Lock()
	defer storeMu.Unlock()

	meta, err := loadMetaUnlocked()
	if err != nil {
		return nil, nil, err
	}
	scanned, _, err := scanAllUnlocked(meta)
	if err != nil {
		return nil, nil, err
	}
	oldSc, err := resolveMemoryLocked(scanned, oldID)
	if err != nil {
		return nil, nil, err
	}
	if oldSc.mem.Fixed && !next.ByUser {
		return nil, nil, fmt.Errorf("memory %s is fixed; conflict must go to inbox", oldSc.mem.ID)
	}
	if oldSc.mem.Status != StatusActive || (next.ExpectedVersion > 0 && oldSc.mem.Version != next.ExpectedVersion) {
		return nil, nil, ErrRecallChanged
	}
	if (next.Space != "" && NormalizeSpace(next.Space) != oldSc.mem.Space) || (next.Shared != nil && !next.ByUser) {
		return nil, nil, errors.New("a replacement must stay in the same memory space and sharing requires user confirmation")
	}

	now := time.Now()
	oldMem := *oldSc.mem
	if sameReviewDecision(&oldMem, next) {
		return nil, nil, errors.New("this decision already cites that turn")
	}
	oldMem.Status = StatusSuperseded
	oldMem.Updated = now

	newIDVal := strings.TrimSpace(next.ID)
	if newIDVal == "" {
		newIDVal = newID()
	} else if !IsValidID(newIDVal) {
		return nil, nil, fmt.Errorf("invalid memory id %q", newIDVal)
	}
	for i := range scanned {
		if scanned[i].mem.ID == newIDVal {
			return nil, nil, fmt.Errorf("memory id %q already exists", newIDVal)
		}
	}
	space := next.Space
	if space == "" {
		space = oldMem.Space
	}
	kind := next.Kind
	if kind == "" {
		kind = oldMem.Kind
	}
	imp := next.Importance
	if imp <= 0 {
		imp = oldMem.Importance
	}
	origin := next.Origin
	if origin == "" {
		if next.ByUser {
			origin = OriginUser
		} else {
			origin = OriginDistilled
		}
	}
	fixed := next.ByUser
	if next.Fixed != nil {
		fixed = *next.Fixed
	}
	sens := next.Sensitivity
	if sens == "" {
		sens = oldMem.Sensitivity
	}
	links := append(slices.Clone(next.Links),
		Link{Target: oldMem.ID, Rel: RelEvolves, Note: note},
		Link{Target: oldMem.ID, Rel: RelSupersedes, Note: note},
	)
	newMem := &Memory{
		ID:           newIDVal,
		Title:        strings.TrimSpace(next.Title),
		Body:         strings.TrimSpace(next.Body),
		Space:        NormalizeSpace(space),
		Kind:         NormalizeKind(kind),
		Tags:         CleanTags(append(slices.Clone(oldMem.Tags), next.Tags...)),
		Importance:   imp,
		Status:       StatusActive,
		Origin:       origin,
		Fixed:        fixed,
		Sensitivity:  sens,
		SourceThread: next.SourceThread,
		SourceQuote:  next.SourceQuote,
		Evidence:     next.Evidence,
		Version:      oldMem.Version + 1,
		Shared:       oldMem.Shared && next.ByUser,
		Created:      now,
		Updated:      now,
		Links:        links,
	}
	if newMem.Evidence != nil {
		newMem.SourceThread = newMem.Evidence.SessionKey
		newMem.SourceQuote = newMem.Evidence.Quote
	}
	if next.Shared != nil {
		newMem.Shared = *next.Shared && newMem.Space == GlobalSpace
	}
	if newMem.Title == "" {
		newMem.Title = oldMem.Title
	}

	oldRaw, err := EncodeMarkdown(&oldMem)
	if err != nil {
		return nil, nil, err
	}
	newRaw, err := EncodeMarkdown(newMem)
	if err != nil {
		return nil, nil, err
	}
	oldPath := oldSc.mem.FilePath
	newPath := targetPathFor(newMem)
	ops := []journalOp{
		{Path: oldPath, Content: string(oldRaw)},
		{Path: newPath, Content: string(newRaw)},
	}
	oldMem.FilePath = oldPath
	newMem.FilePath = newPath
	meta.FileHashes[oldMem.ID] = sha256Hex(oldRaw)
	meta.FileHashes[newMem.ID] = sha256Hex(newRaw)
	delete(meta.Removed, newMem.ID)
	ds := dayStatOf(meta, now)
	ds.Updated++
	u := meta.Uses[newMem.ID]
	if u == nil {
		u = &useMeta{}
		meta.Uses[newMem.ID] = u
	}
	u.Reinforced = addReinforceDay(u.Reinforced, now.In(time.Local).Format("2006-01-02"))
	if err := commitOpsWithMetaUnlocked(ops, meta); err != nil {
		return nil, nil, err
	}
	_ = syncIndexAfterWrite()
	return newMem, &oldMem, nil
}

// AddLink appends a typed directed edge from srcID to dstID.
func AddLink(srcID, dstID, rel, note string) (*Memory, error) {
	m, _, err := addLink(srcID, dstID, rel, note, true)
	return m, err
}

func addLink(srcID, dstID, rel, note string, byUser bool) (*Memory, bool, error) {
	storeMu.Lock()
	defer storeMu.Unlock()

	meta, err := loadMetaUnlocked()
	if err != nil {
		return nil, false, err
	}
	scanned, _, err := scanAllUnlocked(meta)
	if err != nil {
		return nil, false, err
	}
	srcSc, err := resolveMemoryLocked(scanned, srcID)
	if err != nil {
		return nil, false, err
	}
	dstSc, err := resolveMemoryLocked(scanned, dstID)
	if err != nil {
		return nil, false, err
	}
	if srcSc.mem.ID == dstSc.mem.ID {
		return nil, false, errors.New("cannot link a memory to itself")
	}
	if srcSc.mem.Fixed && !byUser {
		return nil, false, fmt.Errorf("memory %s is user-fixed and cannot be linked automatically", srcSc.mem.ID)
	}

	m := *srcSc.mem
	relNorm := NormalizeRel(rel)
	for _, lk := range m.Links {
		if lk.Target == dstSc.mem.ID && NormalizeRel(lk.Rel) == relNorm {
			return &m, false, nil
		}
	}
	m.Links = append(m.Links, Link{Target: dstSc.mem.ID, Rel: relNorm, Note: strings.TrimSpace(note)})
	m.Updated = time.Now()

	raw, err := EncodeMarkdown(&m)
	if err != nil {
		return nil, false, err
	}
	meta.FileHashes[m.ID] = sha256Hex(raw)
	dayStatOf(meta, m.Updated).Updated++
	if err := commitOpsWithMetaUnlocked([]journalOp{{Path: srcSc.mem.FilePath, Content: string(raw)}}, meta); err != nil {
		return nil, false, err
	}
	_ = syncIndexAfterWrite()
	return &m, true, nil
}

// RemoveLink removes a specific directed edge from srcID to dstID with relation rel.
// When byUser is false, fixed memories are left untouched.
func RemoveLink(srcID, dstID, rel string, byUser bool) error {
	storeMu.Lock()
	defer storeMu.Unlock()

	meta, err := loadMetaUnlocked()
	if err != nil {
		return err
	}
	scanned, _, err := scanAllUnlocked(meta)
	if err != nil {
		return err
	}
	srcSc, err := resolveMemoryLocked(scanned, srcID)
	if err != nil {
		return err
	}
	if srcSc.mem.Fixed && !byUser {
		return nil
	}
	relNorm := NormalizeRel(rel)
	m := *srcSc.mem
	nextLinks := make([]Link, 0, len(m.Links))
	removed := false
	for _, lk := range m.Links {
		if lk.Target == dstID && NormalizeRel(lk.Rel) == relNorm {
			removed = true
			continue
		}
		nextLinks = append(nextLinks, lk)
	}
	if !removed {
		return nil
	}
	m.Links = nextLinks
	m.Updated = time.Now()
	raw, err := EncodeMarkdown(&m)
	if err != nil {
		return err
	}
	meta.FileHashes[m.ID] = sha256Hex(raw)
	if err := commitOpsWithMetaUnlocked([]journalOp{{Path: srcSc.mem.FilePath, Content: string(raw)}}, meta); err != nil {
		return err
	}
	_ = syncIndexAfterWrite()
	return nil
}

// SetStatus transitions one or more memories between active / superseded / archived.
// When byUser is false, fixed memories are skipped rather than modified.
func SetStatus(ids []string, status string, byUser bool) (int, error) {
	if !slices.Contains(ValidStatuses, status) {
		return 0, fmt.Errorf("invalid status %q", status)
	}
	storeMu.Lock()
	defer storeMu.Unlock()

	meta, err := loadMetaUnlocked()
	if err != nil {
		return 0, err
	}
	scanned, _, err := scanAllUnlocked(meta)
	if err != nil {
		return 0, err
	}
	now := time.Now()
	var ops []journalOp
	seen := map[string]bool{}
	changed := 0
	for _, reqID := range ids {
		sc, rerr := resolveMemoryLocked(scanned, reqID)
		if rerr != nil {
			if errors.Is(rerr, ErrNotFound) {
				continue
			}
			return 0, rerr
		}
		if seen[sc.mem.ID] {
			continue
		}
		seen[sc.mem.ID] = true
		if sc.mem.Fixed && !byUser {
			continue
		}
		if sc.mem.Status == status {
			continue
		}
		wasActive := sc.mem.Status == StatusActive
		m := *sc.mem
		m.Status = status
		m.Updated = now
		raw, err := EncodeMarkdown(&m)
		if err != nil {
			return 0, err
		}
		dst := targetPathFor(&m)
		ops = append(ops, journalOp{Path: dst, Content: string(raw)})
		if filepath.Clean(sc.mem.FilePath) != filepath.Clean(dst) {
			ops = append(ops, journalOp{Path: sc.mem.FilePath, Delete: true})
		}
		meta.FileHashes[m.ID] = sha256Hex(raw)
		if wasActive && (status == StatusArchived || status == StatusSuperseded) {
			dayStatOf(meta, now).Cleaned++
			if m.Origin == OriginDistilled && byUser {
				meta.Dismissed[textSignature(m.Title, m.Body)] = now.Unix()
			}
		}
		changed++
	}
	if len(ops) == 0 {
		return 0, nil
	}
	if err := commitOpsWithMetaUnlocked(ops, meta); err != nil {
		return 0, err
	}
	_ = syncIndexAfterWrite()
	return changed, nil
}

// Remove permanently deletes memories by ID, recording sync tombstones and
// dismissing distilled texts so they are not re-proposed.
func Remove(ids []string, byUser bool) (int, error) {
	storeMu.Lock()
	defer storeMu.Unlock()

	meta, err := loadMetaUnlocked()
	if err != nil {
		return 0, err
	}
	scanned, _, err := scanAllUnlocked(meta)
	if err != nil {
		return 0, err
	}
	now := time.Now()
	var ops []journalOp
	seen := map[string]bool{}
	removed := 0
	for _, reqID := range ids {
		sc, rerr := resolveMemoryLocked(scanned, reqID)
		if rerr != nil {
			if errors.Is(rerr, ErrNotFound) {
				continue
			}
			return 0, rerr
		}
		if seen[sc.mem.ID] {
			continue
		}
		seen[sc.mem.ID] = true
		if sc.mem.Fixed && !byUser {
			continue
		}
		ops = append(ops, journalOp{Path: sc.mem.FilePath, Delete: true})
		delete(meta.FileHashes, sc.mem.ID)
		meta.Removed[sc.mem.ID] = now.Unix()
		if sc.mem.Origin == OriginDistilled {
			meta.Dismissed[textSignature(sc.mem.Title, sc.mem.Body)] = now.Unix()
		}
		if sc.mem.Status == StatusActive {
			dayStatOf(meta, now).Cleaned++
		}
		removed++
	}
	if len(ops) == 0 {
		return 0, nil
	}
	if err := commitOpsWithMetaUnlocked(ops, meta); err != nil {
		return 0, err
	}
	_ = syncIndexAfterWrite()
	return removed, nil
}

// DistilledCountsBySession returns a map of source_thread -> active/superseded memory count.
func DistilledCountsBySession() map[string]int {
	all, err := All()
	if err != nil {
		return nil
	}
	out := map[string]int{}
	for _, m := range all {
		if m.SourceThread != "" && m.Status != StatusArchived {
			out[m.SourceThread]++
		}
	}
	return out
}
