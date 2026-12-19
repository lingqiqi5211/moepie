package memgraph

import (
	"database/sql"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/yetone/magpie/internal/sessions"
)

// RecallEvidence identifies the specific evidence selected by the user.
type RecallEvidence struct {
	TaskID     string `json:"taskID,omitempty" yaml:"task_id,omitempty"`
	SessionKey string `json:"sessionKey,omitempty" yaml:"session_key,omitempty"`
	RequestID  string `json:"requestId,omitempty" yaml:"request_id,omitempty"`
	MessageID  string `json:"messageId,omitempty" yaml:"message_id,omitempty"`
	Quote      string `json:"quote,omitempty" yaml:"quote,omitempty"`
}

type RecallUsage struct {
	Queries   int `json:"queries,omitempty"`
	Returned  int `json:"returned,omitempty"`
	Details   int `json:"details,omitempty"`
	Adopted   int `json:"adopted,omitempty"`
	Corrected int `json:"corrected,omitempty"`
}

type RecallCorrection struct {
	ID       string    `json:"id"`
	MemoryID string    `json:"memoryId"`
	Version  int       `json:"version"`
	Harness  string    `json:"harness,omitempty"`
	Reason   string    `json:"reason"`
	Created  time.Time `json:"created"`
	Resolved bool      `json:"resolved,omitempty"`
}

var ErrRecallChanged = errors.New("the memory version or status has changed; reopen it and try again")

func (s RecallScope) Space() string { return s.space }

func (s RecallScope) available() bool { return s.space != "" || s.Global }

func (s RecallScope) Search(q SearchQuery) (SearchResult, error) {
	q.scope = &s
	if q.Limit <= 0 || q.Limit > 50 {
		q.Limit = 50
	}
	if !s.available() {
		return SearchResult{Hits: []SearchHit{}, Offset: q.Offset, Limit: q.Limit}, nil
	}
	res, err := Search(q)
	if err != nil {
		return res, err
	}
	checked := map[string]bool{}
	for i := range res.Hits {
		m := &res.Hits[i].Memory
		s.hidePrivateFields(m, false, checked)
		m.Body = recallExcerpt(m.Body, 320)
	}
	return res, nil
}

func recallExcerpt(text string, limit int) string {
	clean := []rune(strings.Join(strings.Fields(text), " "))
	if len(clean) <= limit {
		return string(clean)
	}
	return string(clean[:limit]) + "…"
}

func (s RecallScope) hidePrivateFields(m *Memory, detail bool, checked map[string]bool) {
	m.FilePath, m.Uses, m.LastUsed, m.Reinforced, m.Usage = "", 0, time.Time{}, nil, RecallUsage{}
	key := m.SourceThread
	visible, ok := checked[key]
	if key != "" && m.Space == s.space && !ok {
		agent, id, _ := strings.Cut(key, ":")
		if src, found := sessions.Find(agent, id); found && sessions.Reads(agent) && src.Cwd != "" {
			project, err := ResolveRecallProject(src.Cwd)
			visible = err == nil && project.Space == s.space
		}
		checked[key] = visible
	}
	if key == "" || m.Space != s.space || !visible {
		m.SourceThread, m.SourceQuote, m.Evidence = "", "", nil
		return
	}
	if !detail {
		m.SourceQuote = ""
		if m.Evidence != nil {
			ref := *m.Evidence
			ref.Quote = ""
			m.Evidence = &ref
		}
	}
}

// scopedMemoryLocked applies scope before ID and prefix matching, so hidden
// memories cannot change a visible prefix into an ambiguous one.
func (s RecallScope) scopedMemoryLocked(meta *storeMeta, id string) (*Memory, error) {
	scanned, _, err := scanAllUnlocked(meta)
	if err != nil {
		return nil, err
	}
	visible := scanned[:0]
	for _, sc := range scanned {
		if s.allows(sc.mem) {
			visible = append(visible, sc)
		}
	}
	sc, err := resolveMemoryLocked(visible, id)
	if err != nil {
		return nil, err
	}
	links := sc.mem.Links[:0]
	ids := make(map[string]bool, len(visible))
	for _, item := range visible {
		ids[item.mem.ID] = true
	}
	for _, l := range sc.mem.Links {
		if ids[l.Target] {
			links = append(links, l)
		}
	}
	sc.mem.Links = links
	return sc.mem, nil
}

func (s RecallScope) Show(id string) (*Memory, error) {
	if !s.available() {
		return nil, ErrNotFound
	}
	m, err := s.readMemory(id)
	if err == nil {
		s.hidePrivateFields(m, true, map[string]bool{})
	}
	return m, err
}

func (s RecallScope) readMemory(id string) (*Memory, error) {
	storeMu.Lock()
	defer storeMu.Unlock()
	meta, err := loadMetaUnlocked()
	if err != nil {
		return nil, err
	}
	return s.scopedMemoryLocked(meta, id)
}

func (s RecallScope) Graph(root string, depth int) (GraphResult, error) {
	if depth <= 0 {
		depth = 2
	}
	depth = min(depth, 4)
	res := GraphResult{Space: s.space, Depth: depth, Nodes: []GraphNode{}, Edges: []Edge{}}
	root = strings.TrimSpace(root)
	if !s.available() {
		if root != "" {
			return res, ErrNotFound
		}
		return res, nil
	}
	if _, err := SyncIndex(false); err != nil {
		return res, err
	}
	db, err := openIndexDB()
	if err != nil {
		return res, err
	}
	defer db.Close()
	tx, err := db.Begin()
	if err != nil {
		return res, err
	}
	defer tx.Rollback()
	policy, args := (&s).sql("m")
	visible := `WITH RECURSIVE visible AS (SELECT m.* FROM memories m WHERE ` + policy + `),
		allowed_edges AS (SELECT e.* FROM edges e JOIN visible src ON e.src_id = src.id JOIN visible dst ON e.dst_id = dst.id)`
	var query, next string
	if root == "" {
		next = `, selected AS (SELECT id FROM visible v WHERE status = 'active'
			ORDER BY fixed DESC, strength DESC, id LIMIT 60)`
	} else {
		// Exact match wins even when other visible IDs share the prefix.
		rows, err := tx.Query(visible+` SELECT id FROM visible WHERE substr(id,1,length(?)) = ? ORDER BY (id = ?) DESC, id LIMIT 2`, append(args, root, root, root)...)
		if err != nil {
			return res, err
		}
		var matches []string
		for rows.Next() {
			var id string
			if err := rows.Scan(&id); err != nil {
				rows.Close()
				return res, err
			}
			matches = append(matches, id)
		}
		rows.Close()
		if err := rows.Err(); err != nil {
			return res, err
		}
		if len(matches) == 0 {
			return res, ErrNotFound
		}
		if len(matches) > 1 && matches[0] != root {
			return res, fmt.Errorf("ambiguous memory id prefix %q", root)
		}
		res.RootID = matches[0]
		next = `, walk(id, d) AS (
			SELECT ?, 0 UNION
			SELECT CASE WHEN e.src_id = w.id THEN e.dst_id ELSE e.src_id END, w.d + 1
			FROM walk w JOIN allowed_edges e ON e.src_id = w.id OR e.dst_id = w.id
			WHERE w.d < ? LIMIT 3000
		), selected AS (SELECT id FROM walk GROUP BY id ORDER BY MIN(d), id LIMIT 80)`
		args = append(args, res.RootID, depth)
	}
	query = visible + next + ` SELECT v.id, v.title, v.space, v.kind, v.status, v.importance, v.fixed
		FROM selected s JOIN visible v ON v.id = s.id ORDER BY (v.id = ?) DESC, v.id`
	rows, err := tx.Query(query, append(args, res.RootID)...)
	if err != nil {
		return res, err
	}
	positions := map[string]int{}
	for rows.Next() {
		var n GraphNode
		if err := rows.Scan(&n.ID, &n.Title, &n.Space, &n.Kind, &n.Status, &n.Importance, &n.Fixed); err != nil {
			rows.Close()
			return res, err
		}
		positions[n.ID] = len(res.Nodes)
		res.Nodes = append(res.Nodes, n)
	}
	rows.Close()
	if err := rows.Err(); err != nil {
		return res, err
	}
	rows, err = scopedGraphEdges(tx, res.Nodes)
	if err != nil {
		return res, err
	}
	defer rows.Close()
	for rows.Next() {
		var e Edge
		if err := rows.Scan(&e.SrcID, &e.DstID, &e.Rel, &e.Note); err != nil {
			return res, err
		}
		res.Nodes[positions[e.SrcID]].Degree++
		res.Nodes[positions[e.DstID]].Degree++
		res.Edges = append(res.Edges, e)
	}
	return res, rows.Err()
}

func scopedGraphEdges(tx *sql.Tx, nodes []GraphNode) (*sql.Rows, error) {
	args := make([]any, 0, 2*len(nodes))
	placeholders := make([]string, 0, len(nodes))
	for _, n := range nodes {
		args = append(args, n.ID)
		placeholders = append(placeholders, "?")
	}
	ids := strings.Join(placeholders, ",")
	return tx.Query(`SELECT src_id, dst_id, rel, note FROM edges
		WHERE src_id IN (`+ids+`) AND dst_id IN (`+ids+`) ORDER BY src_id, dst_id, rel LIMIT 1000`, append(args, args...)...)
}

// RecordReturns and RecordDetail are called only after the CLI writes output.
// Preview callers use the same reads without invoking either method.
func (s RecallScope) RecordReturns(hits []SearchHit) error {
	if s.grantID != "" && !s.available() {
		return nil
	}
	storeMu.Lock()
	defer storeMu.Unlock()
	meta, err := loadMetaUnlocked()
	if err != nil {
		return err
	}
	d := dayStatOf(meta, time.Now())
	d.Searches++
	if len(hits) > 0 {
		d.Found++
		d.Recalled += len(hits)
	}
	for _, h := range hits {
		usageOf(meta, h.Memory.ID).Returned++
	}
	return s.saveUsage(meta, RecallUsage{Queries: 1, Returned: len(hits)})
}

func (s RecallScope) RecordDetail(id string) error {
	storeMu.Lock()
	defer storeMu.Unlock()
	meta, err := loadMetaUnlocked()
	if err != nil {
		return err
	}
	usageOf(meta, id).Details++
	return s.saveUsage(meta, RecallUsage{Details: 1})
}

func usageOf(meta *storeMeta, id string) *useMeta {
	u := meta.Uses[id]
	if u == nil {
		u = &useMeta{}
		meta.Uses[id] = u
	}
	return u
}

func (s RecallScope) saveUsage(meta *storeMeta, delta RecallUsage) error {
	if s.grantID != "" {
		if meta.Recall == nil {
			meta.Recall = map[string]RecallUsage{}
		}
		u := meta.Recall[s.grantID]
		u.Queries += delta.Queries
		u.Returned += delta.Returned
		u.Details += delta.Details
		u.Adopted += delta.Adopted
		u.Corrected += delta.Corrected
		meta.Recall[s.grantID] = u
	}
	return saveMetaUnlocked(meta)
}

func (s RecallScope) Feedback(id string, version int, reason string) error {
	if !s.available() || s.grantID == "" {
		return ErrRecallDenied
	}
	if version < 1 {
		return errors.New("the memory version is required")
	}
	reason = strings.TrimSpace(reason)
	if len(reason) > 2000 {
		return errors.New("correction exceeds 2000 bytes")
	}
	storeMu.Lock()
	defer storeMu.Unlock()
	meta, err := loadMetaUnlocked()
	if err != nil {
		return err
	}
	m, err := s.scopedMemoryLocked(meta, id)
	if err != nil {
		return err
	}
	if m.Version != version || (reason == "" && m.Status != StatusActive) {
		return ErrRecallChanged
	}
	u := usageOf(meta, m.ID)
	now := time.Now()
	if reason == "" {
		u.Adopted++
		u.Uses++
		u.LastUsed = now
		u.Reinforced = addReinforceDay(u.Reinforced, now.In(time.Local).Format("2006-01-02"))
		return s.saveUsage(meta, RecallUsage{Adopted: 1})
	}
	key := sha256Hex(fmt.Appendf(nil, "%s\n%s\n%d\n%s", s.grantID, m.ID, version, reason))[:24]
	if _, exists := meta.Corrections[key]; exists {
		return nil
	}
	if len(meta.Corrections) >= 10000 {
		return errors.New("memory correction history is full")
	}
	if meta.Corrections == nil {
		meta.Corrections = map[string]RecallCorrection{}
	}
	meta.Corrections[key] = RecallCorrection{ID: key, MemoryID: m.ID, Version: version, Harness: s.Harness, Reason: reason, Created: now}
	u.Corrected++
	return s.saveUsage(meta, RecallUsage{Corrected: 1})
}

func RecallActivity() (map[string]RecallUsage, []RecallCorrection, error) {
	storeMu.Lock()
	defer storeMu.Unlock()
	meta, err := loadMetaUnlocked()
	if err != nil {
		return nil, nil, err
	}
	corrections := make([]RecallCorrection, 0, len(meta.Corrections))
	for _, c := range meta.Corrections {
		if !c.Resolved {
			corrections = append(corrections, c)
		}
	}
	return meta.Recall, corrections, nil
}

func ResolveRecallCorrection(id string) error {
	storeMu.Lock()
	defer storeMu.Unlock()
	meta, err := loadMetaUnlocked()
	if err != nil {
		return err
	}
	c, ok := meta.Corrections[id]
	if !ok {
		return ErrNotFound
	}
	c.Resolved = true
	meta.Corrections[id] = c
	return saveMetaUnlocked(meta)
}
