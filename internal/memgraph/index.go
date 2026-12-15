package memgraph

import (
	"database/sql"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"sort"
	"strings"
	"time"

	"github.com/yetone/magpie/internal/contextops"
	_ "modernc.org/sqlite"
)

const schemaSQL = `
CREATE TABLE IF NOT EXISTS memories (
	id TEXT PRIMARY KEY,
	title TEXT NOT NULL,
	body TEXT NOT NULL,
	space TEXT NOT NULL,
	kind TEXT NOT NULL,
	tags TEXT NOT NULL,
	importance REAL NOT NULL,
	status TEXT NOT NULL,
	origin TEXT NOT NULL,
	fixed INTEGER NOT NULL,
	sensitivity TEXT NOT NULL,
	source_thread TEXT NOT NULL,
	source_quote TEXT NOT NULL,
	skill TEXT NOT NULL,
	created TEXT NOT NULL,
	updated TEXT NOT NULL,
	file_path TEXT NOT NULL,
	strength REAL NOT NULL,
	uses INTEGER NOT NULL,
	mtime INTEGER NOT NULL,
	size INTEGER NOT NULL,
	content_hash TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_mem_space_status ON memories(space, status);
CREATE INDEX IF NOT EXISTS idx_mem_updated ON memories(updated DESC);
CREATE INDEX IF NOT EXISTS idx_mem_source ON memories(source_thread);

CREATE TABLE IF NOT EXISTS edges (
	src_id TEXT NOT NULL,
	dst_id TEXT NOT NULL,
	rel TEXT NOT NULL,
	note TEXT NOT NULL,
	PRIMARY KEY (src_id, dst_id, rel)
);
CREATE INDEX IF NOT EXISTS idx_edges_src ON edges(src_id);
CREATE INDEX IF NOT EXISTS idx_edges_dst ON edges(dst_id);

CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(
	mem_id UNINDEXED,
	title,
	body,
	tags,
	cjk_bigrams,
	tokenize = 'unicode61'
);
`

func openIndexDB() (*sql.DB, error) {
	p := IndexPath()
	if err := os.MkdirAll(filepath.Dir(p), 0o700); err != nil {
		return nil, err
	}
	db, err := sql.Open("sqlite", p+"?_pragma=journal_mode(WAL)&_pragma=busy_timeout(5000)")
	if err != nil {
		return nil, err
	}
	if _, err := db.Exec(schemaSQL); err != nil {
		db.Close()
		return nil, err
	}
	return db, nil
}

func syncIndexAfterWrite() error {
	_, err := syncIndexLocked(false)
	return err
}

// SyncStats reports what SyncIndex synchronized from Markdown files.
type SyncStats struct {
	Total   int      `json:"total"`
	Updated int      `json:"updated"`
	Removed int      `json:"removed"`
	Broken  []string `json:"broken,omitempty"`
}

// SyncIndex incrementally synchronizes index.sqlite from Markdown files.
// When force is true, the derived index is rebuilt from scratch.
func SyncIndex(force bool) (SyncStats, error) {
	storeMu.Lock()
	defer storeMu.Unlock()
	return syncIndexLocked(force)
}

func syncIndexLocked(force bool) (SyncStats, error) {
	meta, err := loadMetaUnlocked()
	if err != nil {
		return SyncStats{}, err
	}
	scanned, broken, err := scanAllUnlocked(meta)
	if err != nil {
		return SyncStats{}, err
	}
	if force {
		_ = os.Remove(IndexPath())
		_ = os.Remove(IndexPath() + "-wal")
		_ = os.Remove(IndexPath() + "-shm")
	}

	db, err := openIndexDB()
	if err != nil {
		return SyncStats{}, err
	}
	defer db.Close()

	// Load existing mtime/size/hash map to skip unchanged files.
	type prevInfo struct {
		path  string
		mtime int64
		size  int64
		hash  string
		uses  int
	}
	prev := map[string]prevInfo{}
	rows, err := db.Query(`SELECT id, file_path, mtime, size, content_hash, uses FROM memories`)
	if err == nil {
		for rows.Next() {
			var id string
			var pi prevInfo
			if rows.Scan(&id, &pi.path, &pi.mtime, &pi.size, &pi.hash, &pi.uses) == nil {
				prev[id] = pi
			}
		}
		rows.Close()
	}

	tx, err := db.Begin()
	if err != nil {
		return SyncStats{}, err
	}
	defer tx.Rollback()

	seen := map[string]bool{}
	stats := SyncStats{Total: len(scanned), Broken: broken}

	for _, sc := range scanned {
		m := sc.mem
		seen[m.ID] = true
		mtime := sc.mod.UnixNano()
		if pi, ok := prev[m.ID]; !force && ok && pi.path == m.FilePath && pi.mtime == mtime && pi.size == sc.size && pi.hash == sc.hash && pi.uses == m.Uses {
			continue
		}
		stats.Updated++
		tagsJSON, _ := json.Marshal(m.Tags)
		fixedInt := 0
		if m.Fixed {
			fixedInt = 1
		}
		_, err := tx.Exec(`
			INSERT INTO memories(id, title, body, space, kind, tags, importance, status, origin, fixed, sensitivity, source_thread, source_quote, skill, created, updated, file_path, strength, uses, mtime, size, content_hash)
			VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
			ON CONFLICT(id) DO UPDATE SET
				title=excluded.title, body=excluded.body, space=excluded.space, kind=excluded.kind,
				tags=excluded.tags, importance=excluded.importance, status=excluded.status, origin=excluded.origin,
				fixed=excluded.fixed, sensitivity=excluded.sensitivity, source_thread=excluded.source_thread,
				source_quote=excluded.source_quote, skill=excluded.skill, created=excluded.created,
				updated=excluded.updated, file_path=excluded.file_path, strength=excluded.strength,
				uses=excluded.uses, mtime=excluded.mtime, size=excluded.size, content_hash=excluded.content_hash`,
			m.ID, m.Title, m.Body, m.Space, m.Kind, string(tagsJSON), m.Importance, m.Status, m.Origin,
			fixedInt, string(m.Sensitivity), m.SourceThread, m.SourceQuote, m.Skill,
			m.Created.Format(time.RFC3339), m.Updated.Format(time.RFC3339), m.FilePath,
			m.Strength, m.Uses, mtime, sc.size, sc.hash,
		)
		if err != nil {
			return SyncStats{}, err
		}
		if _, err := tx.Exec(`DELETE FROM memories_fts WHERE mem_id = ?`, m.ID); err != nil {
			return SyncStats{}, err
		}
		if _, err := tx.Exec(`INSERT INTO memories_fts(mem_id, title, body, tags, cjk_bigrams) VALUES(?, ?, ?, ?, ?)`,
			m.ID, m.Title, m.Body, strings.Join(m.Tags, " "), CJKGrams(m.Title+" "+m.Body+" "+strings.Join(m.Tags, " ")),
		); err != nil {
			return SyncStats{}, err
		}
		if _, err := tx.Exec(`DELETE FROM edges WHERE src_id = ?`, m.ID); err != nil {
			return SyncStats{}, err
		}
		for _, lk := range m.Links {
			if _, err := tx.Exec(`INSERT OR REPLACE INTO edges(src_id, dst_id, rel, note) VALUES(?, ?, ?, ?)`,
				m.ID, lk.Target, NormalizeRel(lk.Rel), lk.Note); err != nil {
				return SyncStats{}, err
			}
		}
	}

	for id := range prev {
		if !seen[id] {
			stats.Removed++
			_, _ = tx.Exec(`DELETE FROM memories WHERE id = ?`, id)
			_, _ = tx.Exec(`DELETE FROM memories_fts WHERE mem_id = ?`, id)
			_, _ = tx.Exec(`DELETE FROM edges WHERE src_id = ? OR dst_id = ?`, id, id)
		}
	}

	if err := tx.Commit(); err != nil {
		return SyncStats{}, err
	}
	return stats, nil
}

// Reindex deletes and fully reconstructs index.sqlite from Markdown files.
func Reindex() (SyncStats, error) { return SyncIndex(true) }

func buildFTSQuery(raw string) string {
	var parts []string
	for _, tok := range strings.Fields(raw) {
		tok = strings.TrimFunc(tok, func(r rune) bool {
			return !((r >= 'a' && r <= 'z') || (r >= 'A' && r <= 'Z') || (r >= '0' && r <= '9') || isCJK(r) || r == '_' || r == '-')
		})
		if tok == "" {
			continue
		}
		escaped := strings.ReplaceAll(tok, `"`, `""`)
		parts = append(parts, `"`+escaped+`"`)
	}
	cjk := CJKGrams(raw)
	for _, g := range strings.Fields(cjk) {
		escaped := strings.ReplaceAll(g, `"`, `""`)
		parts = append(parts, `"`+escaped+`"`)
	}
	if len(parts) == 0 {
		return ""
	}
	// Deduplicate
	seen := map[string]bool{}
	uniq := make([]string, 0, len(parts))
	for _, p := range parts {
		if !seen[p] {
			seen[p] = true
			uniq = append(uniq, p)
		}
	}
	return strings.Join(uniq, " OR ")
}

func scanMemoryRow(rows *sql.Rows) (Memory, error) {
	var m Memory
	var tagsJSON, sens, created, updated string
	var fixedInt int
	err := rows.Scan(
		&m.ID, &m.Title, &m.Body, &m.Space, &m.Kind, &tagsJSON, &m.Importance,
		&m.Status, &m.Origin, &fixedInt, &sens, &m.SourceThread, &m.SourceQuote,
		&m.Skill, &created, &updated, &m.FilePath, &m.Strength, &m.Uses,
	)
	if err != nil {
		return m, err
	}
	m.Fixed = fixedInt != 0
	m.Sensitivity = contextops.Sensitivity(sens)
	_ = json.Unmarshal([]byte(tagsJSON), &m.Tags)
	if t, err := time.Parse(time.RFC3339, created); err == nil {
		m.Created = t
	}
	if t, err := time.Parse(time.RFC3339, updated); err == nil {
		m.Updated = t
	}
	return m, nil
}

// Search queries the derived FTS5 index with space/kind/status/tag filtering
// and progressive pagination (default 100 rows/page).
func Search(q SearchQuery) (SearchResult, error) {
	if _, err := SyncIndex(false); err != nil {
		return SearchResult{}, err
	}
	if q.Limit <= 0 {
		q.Limit = 100
	}
	if q.Limit > 500 {
		q.Limit = 500
	}
	if q.Offset < 0 {
		q.Offset = 0
	}
	if q.Status == "" {
		q.Status = StatusActive
	}

	db, err := openIndexDB()
	if err != nil {
		return SearchResult{}, err
	}
	defer db.Close()

	var where []string
	var args []any
	if q.Space != "" && q.Space != "all" {
		where = append(where, "m.space = ?")
		args = append(args, NormalizeSpace(q.Space))
	}
	if q.Kind != "" && q.Kind != "all" {
		where = append(where, "m.kind = ?")
		args = append(args, NormalizeKind(q.Kind))
	}
	if q.Status != "all" {
		where = append(where, "m.status = ?")
		args = append(args, q.Status)
	}
	for _, tg := range CleanTags(q.Tags) {
		where = append(where, "m.tags LIKE ?")
		args = append(args, `%"`+tg+`"%`)
	}

	fts := buildFTSQuery(strings.TrimSpace(q.Text))
	var hits []SearchHit
	var total int

	whereSQL := ""
	if len(where) > 0 {
		whereSQL = " WHERE " + strings.Join(where, " AND ")
	}

	if fts != "" {
		countSQL := `SELECT COUNT(*) FROM memories_fts f JOIN memories m ON m.id = f.mem_id` + whereSQL
		if len(where) > 0 {
			countSQL += " AND memories_fts MATCH ?"
		} else {
			countSQL += " WHERE memories_fts MATCH ?"
		}
		countArgs := append(slices.Clone(args), fts)
		_ = db.QueryRow(countSQL, countArgs...).Scan(&total)

		selSQL := `
			SELECT m.id, m.title, m.body, m.space, m.kind, m.tags, m.importance,
			       m.status, m.origin, m.fixed, m.sensitivity, m.source_thread, m.source_quote,
			       m.skill, m.created, m.updated, m.file_path, m.strength, m.uses,
			       (-bm25(memories_fts) + m.strength * 0.35 + m.importance * 0.5) AS score
			FROM memories_fts f
			JOIN memories m ON m.id = f.mem_id` + whereSQL
		if len(where) > 0 {
			selSQL += " AND memories_fts MATCH ?"
		} else {
			selSQL += " WHERE memories_fts MATCH ?"
		}
		selSQL += " ORDER BY score DESC, m.updated DESC LIMIT ? OFFSET ?"
		selArgs := append(slices.Clone(args), fts, q.Limit, q.Offset)
		rows, err := db.Query(selSQL, selArgs...)
		if err != nil {
			return SearchResult{}, err
		}
		defer rows.Close()
		for rows.Next() {
			var m Memory
			var tagsJSON, sens, created, updated string
			var fixedInt int
			var score float64
			if err := rows.Scan(
				&m.ID, &m.Title, &m.Body, &m.Space, &m.Kind, &tagsJSON, &m.Importance,
				&m.Status, &m.Origin, &fixedInt, &sens, &m.SourceThread, &m.SourceQuote,
				&m.Skill, &created, &updated, &m.FilePath, &m.Strength, &m.Uses, &score,
			); err != nil {
				return SearchResult{}, err
			}
			m.Fixed = fixedInt != 0
			m.Sensitivity = contextops.Sensitivity(sens)
			_ = json.Unmarshal([]byte(tagsJSON), &m.Tags)
			if t, err := time.Parse(time.RFC3339, created); err == nil {
				m.Created = t
			}
			if t, err := time.Parse(time.RFC3339, updated); err == nil {
				m.Updated = t
			}
			hits = append(hits, SearchHit{Memory: m, Score: score})
		}
	} else {
		_ = db.QueryRow(`SELECT COUNT(*) FROM memories m`+whereSQL, args...).Scan(&total)
		selSQL := `
			SELECT m.id, m.title, m.body, m.space, m.kind, m.tags, m.importance,
			       m.status, m.origin, m.fixed, m.sensitivity, m.source_thread, m.source_quote,
			       m.skill, m.created, m.updated, m.file_path, m.strength, m.uses
			FROM memories m` + whereSQL + ` ORDER BY m.fixed DESC, m.strength DESC, m.updated DESC LIMIT ? OFFSET ?`
		selArgs := append(slices.Clone(args), q.Limit, q.Offset)
		rows, err := db.Query(selSQL, selArgs...)
		if err != nil {
			return SearchResult{}, err
		}
		defer rows.Close()
		for rows.Next() {
			m, err := scanMemoryRow(rows)
			if err != nil {
				return SearchResult{}, err
			}
			hits = append(hits, SearchHit{Memory: m, Score: m.Strength})
		}
	}

	if q.WithLinks && len(hits) > 0 {
		for i := range hits {
			hits[i].DirectLinks = directLinksDB(db, hits[i].Memory.ID)
		}
	}
	if hits == nil {
		hits = []SearchHit{}
	}

	// Track reinforcement & recall metrics for agent searches without touching .md files.
	if q.TrackUse && strings.TrimSpace(q.Text) != "" {
		ids := make([]string, 0, len(hits))
		for _, h := range hits {
			ids = append(ids, h.Memory.ID)
		}
		recordRecall(ids)
	}

	inboxItems, _ := ListInbox()
	return SearchResult{
		Hits:         hits,
		Total:        total,
		Offset:       q.Offset,
		Limit:        q.Limit,
		HasMore:      q.Offset+len(hits) < total,
		PendingInbox: len(inboxItems),
	}, nil
}

func recordRecall(hitIDs []string) {
	storeMu.Lock()
	defer storeMu.Unlock()
	meta, err := loadMetaUnlocked()
	if err != nil {
		return
	}
	now := time.Now()
	day := now.In(time.Local).Format("2006-01-02")
	ds := dayStatOf(meta, now)
	ds.Searches++
	if len(hitIDs) > 0 {
		ds.Found++
		ds.Recalled += len(hitIDs)
	}
	for _, id := range hitIDs {
		u := meta.Uses[id]
		if u == nil {
			u = &useMeta{}
			meta.Uses[id] = u
		}
		u.Uses++
		u.LastUsed = now
		u.Reinforced = addReinforceDay(u.Reinforced, day)
	}
	_ = saveMetaUnlocked(meta)
}

func directLinksDB(db *sql.DB, memID string) []Edge {
	rows, err := db.Query(`
		SELECT e.src_id, e.dst_id, e.rel, e.note,
		       COALESCE(ms.title, e.src_id), COALESCE(md.title, e.dst_id)
		FROM edges e
		LEFT JOIN memories ms ON ms.id = e.src_id
		LEFT JOIN memories md ON md.id = e.dst_id
		WHERE e.src_id = ? OR e.dst_id = ?`, memID, memID)
	if err != nil {
		return nil
	}
	defer rows.Close()
	var out []Edge
	for rows.Next() {
		var e Edge
		if rows.Scan(&e.SrcID, &e.DstID, &e.Rel, &e.Note, &e.SrcTitle, &e.DstTitle) == nil {
			out = append(out, e)
		}
	}
	return out
}

// TraverseGraph returns a bounded directed subgraph rooted at rootID (using a
// recursive CTE) or the most connected recent nodes in space when rootID is empty.
func TraverseGraph(rootID, space string, depth int) (GraphResult, error) {
	if _, err := SyncIndex(false); err != nil {
		return GraphResult{}, err
	}
	if depth <= 0 {
		depth = 2
	}
	if depth > 4 {
		depth = 4
	}

	db, err := openIndexDB()
	if err != nil {
		return GraphResult{}, err
	}
	defer db.Close()

	nodeIDs := map[string]bool{}
	if rootID != "" {
		// Resolve prefix.
		var resolved string
		_ = db.QueryRow(`SELECT id FROM memories WHERE id = ? OR id LIKE ? ORDER BY length(id) ASC LIMIT 1`, rootID, rootID+"%").Scan(&resolved)
		if resolved == "" {
			return GraphResult{}, ErrNotFound
		}
		rootID = resolved
		rows, err := db.Query(`
			WITH RECURSIVE walk(id, d) AS (
				SELECT ?, 0
				UNION
				SELECT CASE WHEN e.src_id = w.id THEN e.dst_id ELSE e.src_id END, w.d + 1
				FROM walk w
				JOIN edges e ON e.src_id = w.id OR e.dst_id = w.id
				WHERE w.d < ?
			)
			SELECT DISTINCT id FROM walk LIMIT 80`, rootID, depth)
		if err != nil {
			return GraphResult{}, err
		}
		for rows.Next() {
			var id string
			if rows.Scan(&id) == nil {
				nodeIDs[id] = true
			}
		}
		rows.Close()
	} else {
		var rows *sql.Rows
		if space != "" && space != "all" {
			rows, err = db.Query(`
				SELECT m.id FROM memories m
				LEFT JOIN edges e ON e.src_id = m.id OR e.dst_id = m.id
				WHERE m.space = ? AND m.status != 'archived'
				GROUP BY m.id
				ORDER BY COUNT(e.src_id) DESC, m.strength DESC, m.updated DESC
				LIMIT 60`, NormalizeSpace(space))
		} else {
			rows, err = db.Query(`
				SELECT m.id FROM memories m
				LEFT JOIN edges e ON e.src_id = m.id OR e.dst_id = m.id
				WHERE m.status != 'archived'
				GROUP BY m.id
				ORDER BY COUNT(e.src_id) DESC, m.strength DESC, m.updated DESC
				LIMIT 60`)
		}
		if err != nil {
			return GraphResult{}, err
		}
		for rows.Next() {
			var id string
			if rows.Scan(&id) == nil {
				nodeIDs[id] = true
			}
		}
		rows.Close()
	}

	res := GraphResult{
		RootID: rootID,
		Space:  space,
		Depth:  depth,
		Nodes:  []GraphNode{},
		Edges:  []Edge{},
	}
	if len(nodeIDs) == 0 {
		return res, nil
	}

	// Fetch edges connecting selected nodes.
	degree := map[string]int{}
	edgeRows, err := db.Query(`SELECT src_id, dst_id, rel, note FROM edges`)
	if err == nil {
		for edgeRows.Next() {
			var e Edge
			if edgeRows.Scan(&e.SrcID, &e.DstID, &e.Rel, &e.Note) == nil {
				if nodeIDs[e.SrcID] && nodeIDs[e.DstID] {
					res.Edges = append(res.Edges, e)
					degree[e.SrcID]++
					degree[e.DstID]++
				}
			}
		}
		edgeRows.Close()
	}

	// Fetch node metadata.
	memRows, err := db.Query(`SELECT id, title, space, kind, status, importance, fixed, source_thread FROM memories`)
	if err == nil {
		for memRows.Next() {
			var gn GraphNode
			var fixedInt int
			if memRows.Scan(&gn.ID, &gn.Title, &gn.Space, &gn.Kind, &gn.Status, &gn.Importance, &fixedInt, &gn.SourceThread) == nil {
				if !nodeIDs[gn.ID] {
					continue
				}
				gn.Fixed = fixedInt != 0
				gn.Degree = degree[gn.ID]
				res.Nodes = append(res.Nodes, gn)
			}
		}
		memRows.Close()
	}
	sort.Slice(res.Nodes, func(i, j int) bool {
		if res.Nodes[i].ID == rootID {
			return true
		}
		if res.Nodes[j].ID == rootID {
			return false
		}
		if res.Nodes[i].Degree != res.Nodes[j].Degree {
			return res.Nodes[i].Degree > res.Nodes[j].Degree
		}
		return res.Nodes[i].Title < res.Nodes[j].Title
	})
	return res, nil
}

// Stats returns overall counts, space distribution, and daily activity series.
func Stats(days int) (StatsView, error) {
	if days != 30 {
		days = 7
	}
	if _, err := SyncIndex(false); err != nil {
		return StatsView{}, err
	}
	db, err := openIndexDB()
	if err != nil {
		return StatsView{}, err
	}
	defer db.Close()

	sv := StatsView{
		Days:   days,
		Spaces: []SpaceCount{},
		Daily:  make([]DayStat, 0, days),
	}

	spaceMap := map[string]*SpaceCount{}
	rows, err := db.Query(`SELECT space, status, COUNT(*) FROM memories GROUP BY space, status`)
	if err == nil {
		for rows.Next() {
			var sp, st string
			var n int
			if rows.Scan(&sp, &st, &n) == nil {
				sc := spaceMap[sp]
				if sc == nil {
					sc = &SpaceCount{Space: sp}
					spaceMap[sp] = sc
				}
				switch st {
				case StatusActive:
					sc.Active += n
					sv.TotalActive += n
				case StatusSuperseded:
					sc.Superseded += n
					sv.TotalSuperseded += n
				case StatusArchived:
					sc.Archived += n
					sv.TotalArchived += n
				}
			}
		}
		rows.Close()
	}
	for _, sc := range spaceMap {
		sv.Spaces = append(sv.Spaces, *sc)
	}
	sort.Slice(sv.Spaces, func(i, j int) bool {
		if sv.Spaces[i].Active != sv.Spaces[j].Active {
			return sv.Spaces[i].Active > sv.Spaces[j].Active
		}
		return sv.Spaces[i].Space < sv.Spaces[j].Space
	})
	_ = db.QueryRow(`SELECT COUNT(*) FROM edges`).Scan(&sv.TotalEdges)

	inboxItems, _ := ListInbox()
	sv.PendingInbox = len(inboxItems)

	storeMu.Lock()
	meta, _ := loadMetaUnlocked()
	storeMu.Unlock()

	now := time.Now().In(time.Local)
	for i := days - 1; i >= 0; i-- {
		d := now.AddDate(0, 0, -i).Format("2006-01-02")
		if meta != nil && meta.Daily[d] != nil {
			sv.Daily = append(sv.Daily, *meta.Daily[d])
		} else {
			sv.Daily = append(sv.Daily, DayStat{Day: d})
		}
	}
	return sv, nil
}

// RenderDigest builds a single-budget reinforcement-ranked Markdown summary
// (optional feature, off by default unless user enables DigestOn).
func RenderDigest(space string, charBudget int) (string, error) {
	if charBudget <= 0 {
		charBudget = 8000
	}
	res, err := Search(SearchQuery{Status: StatusActive, Limit: 500})
	if err != nil {
		return "", err
	}
	var pool []Memory
	for _, h := range res.Hits {
		if space == "" || h.Memory.Space == GlobalSpace || h.Memory.Space == NormalizeSpace(space) {
			pool = append(pool, h.Memory)
		}
	}
	sort.SliceStable(pool, func(i, j int) bool {
		if pool[i].Fixed != pool[j].Fixed {
			return pool[i].Fixed
		}
		if pool[i].Strength != pool[j].Strength {
			return pool[i].Strength > pool[j].Strength
		}
		return pool[i].Updated.After(pool[j].Updated)
	})
	var b strings.Builder
	b.WriteString("# Memory Digest (Project instruction files take precedence)\n\n")
	for _, m := range pool {
		line := fmt.Sprintf("- [%s/%s] %s: %s\n", m.Space, m.Kind, m.Title, strings.Join(strings.Fields(m.Body), " "))
		if b.Len()+len(line) > charBudget {
			break
		}
		b.WriteString(line)
	}
	return b.String(), nil
}
