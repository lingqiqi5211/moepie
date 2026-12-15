package memgraph

import (
	"database/sql"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"strings"

	"github.com/yetone/magpie/internal/sqlitedb"
)

// ImportReport summarizes an external read-only migration into standard Markdown memories.
type ImportReport struct {
	Source   string   `json:"source"`
	Imported int      `json:"imported"`
	Skipped  int      `json:"skipped"`
	Errors   []string `json:"errors,omitempty"`
}

// ImportClaudeMem safely reads a claude-mem SQLite database in read-only mode
// (copying WAL to a temp folder via sqlitedb.OpenReadOnly so the source DB is
// never modified) and converts entries into canonical Markdown files.
func ImportClaudeMem(dbPath string) (ImportReport, error) {
	if strings.TrimSpace(dbPath) == "" {
		home, _ := os.UserHomeDir()
		dbPath = filepath.Join(home, ".claude-mem", "claude-mem.db")
	}
	if _, err := os.Stat(dbPath); err != nil {
		return ImportReport{Source: dbPath}, fmt.Errorf("claude-mem database not found at %s: %w", dbPath, err)
	}

	db, done, err := sqlitedb.OpenReadOnly(dbPath, sqlitedb.WALState(dbPath))
	if err != nil {
		return ImportReport{Source: dbPath}, fmt.Errorf("open claude-mem read-only: %w", err)
	}
	defer done()

	// Discover compatible table & column layout (supports legacy & newer claude-mem schemas).
	table, cols, err := detectClaudeMemSchema(db)
	if err != nil {
		return ImportReport{Source: dbPath}, err
	}

	existing, _ := All()
	existingSigs := map[string]bool{}
	for _, m := range existing {
		existingSigs[textSignature(m.Title, m.Body)] = true
	}

	quoted := make([]string, len(cols))
	for i, c := range cols {
		quoted[i] = quoteSQLIdent(c)
	}
	sel := fmt.Sprintf("SELECT %s FROM %s", strings.Join(quoted, ", "), quoteSQLIdent(table))
	rows, err := db.Query(sel)
	if err != nil {
		return ImportReport{Source: dbPath}, fmt.Errorf("query %s: %w", table, err)
	}
	defer rows.Close()

	rep := ImportReport{Source: dbPath}
	rawCols, _ := rows.Columns()
	vals := make([]sql.NullString, len(rawCols))
	ptrs := make([]any, len(rawCols))
	for i := range vals {
		ptrs[i] = &vals[i]
	}

	for rows.Next() {
		if err := rows.Scan(ptrs...); err != nil {
			rep.Errors = append(rep.Errors, err.Error())
			continue
		}
		fields := map[string]string{}
		for i, c := range rawCols {
			fields[strings.ToLower(c)] = strings.TrimSpace(vals[i].String)
		}
		title := firstNonEmpty(fields["title"], fields["subtitle"], fields["topic"])
		body := firstNonEmpty(fields["narrative"], fields["text"], fields["content"], fields["body"], fields["facts"])
		if title == "" && body == "" {
			rep.Skipped++
			continue
		}
		sig := textSignature(title, body)
		if existingSigs[sig] {
			rep.Skipped++
			continue
		}
		space := GlobalSpace
		if proj := firstNonEmpty(fields["project"], fields["space"]); proj != "" {
			space = NormalizeSpace(filepath.Base(proj))
		}
		kind := NormalizeKind(firstNonEmpty(fields["type"], fields["kind"], KindFact))
		_, added, err := Save(SaveInput{
			Title:        title,
			Body:         body,
			Space:        space,
			Kind:         kind,
			Importance:   0.55,
			Origin:       OriginImported,
			SourceThread: firstNonEmpty(fields["session_id"], fields["memory_session_id"]),
		})
		if err != nil {
			rep.Errors = append(rep.Errors, err.Error())
			continue
		}
		if added {
			existingSigs[sig] = true
			rep.Imported++
		} else {
			rep.Skipped++
		}
	}
	if err := rows.Err(); err != nil {
		rep.Errors = append(rep.Errors, err.Error())
	}
	return rep, nil
}

func quoteSQLIdent(s string) string {
	return `"` + strings.ReplaceAll(s, `"`, `""`) + `"`
}

func detectClaudeMemSchema(db *sql.DB) (string, []string, error) {
	candidates := []string{"observations", "memories", "items"}
	for _, tbl := range candidates {
		rows, err := db.Query(fmt.Sprintf("PRAGMA table_info(%s)", tbl))
		if err != nil {
			continue
		}
		var cols []string
		for rows.Next() {
			var cid int
			var name, ctype string
			var notnull, pk int
			var dflt sql.NullString
			if rows.Scan(&cid, &name, &ctype, &notnull, &dflt, &pk) == nil {
				cols = append(cols, name)
			}
		}
		rows.Close()
		if len(cols) > 0 {
			return tbl, cols, nil
		}
	}
	return "", nil, errors.New("no supported memory table found in SQLite database")
}

// ImportMarkdownDir recursively imports Markdown files (with optional YAML
// frontmatter and directed links) from any external directory without modifying
// the source files.
func ImportMarkdownDir(srcDir string) (ImportReport, error) {
	srcDir = strings.TrimSpace(srcDir)
	if srcDir == "" {
		return ImportReport{}, errors.New("source directory is required")
	}
	info, err := os.Stat(srcDir)
	if err != nil || !info.IsDir() {
		return ImportReport{Source: srcDir}, fmt.Errorf("source directory not found: %s", srcDir)
	}

	existing, _ := All()
	existingSigs := map[string]bool{}
	existingIDs := map[string]bool{}
	for _, m := range existing {
		existingIDs[m.ID] = true
		existingSigs[textSignature(m.Title, m.Body)] = true
	}

	rep := ImportReport{Source: srcDir}
	_ = filepath.WalkDir(srcDir, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return nil
		}
		if d.IsDir() {
			if strings.HasPrefix(d.Name(), ".") {
				return filepath.SkipDir
			}
			return nil
		}
		if !strings.HasSuffix(strings.ToLower(d.Name()), ".md") {
			return nil
		}
		raw, err := os.ReadFile(p)
		if err != nil {
			rep.Errors = append(rep.Errors, fmt.Sprintf("%s: %v", p, err))
			return nil
		}
		fi, err := d.Info()
		if err != nil {
			return nil
		}
		rel, _ := filepath.Rel(srcDir, p)
		parts := strings.Split(filepath.ToSlash(rel), "/")
		space := GlobalSpace
		if len(parts) >= 2 && parts[0] != "" && !strings.HasPrefix(parts[0], "_") {
			space = parts[0]
		}
		archived := strings.Contains(filepath.ToSlash(rel), "_archive")
		m, err := DecodeMarkdown(space, archived, p, raw, fi.ModTime())
		if err != nil {
			rep.Errors = append(rep.Errors, err.Error())
			return nil
		}
		if !IsValidID(m.ID) {
			m.ID = newID()
		}
		sig := textSignature(m.Title, m.Body)
		if existingIDs[m.ID] || existingSigs[sig] {
			rep.Skipped++
			return nil
		}
		fixed := m.Fixed
		_, added, err := Save(SaveInput{
			ID:           m.ID,
			Title:        m.Title,
			Body:         m.Body,
			Space:        m.Space,
			Kind:         m.Kind,
			Tags:         m.Tags,
			Importance:   m.Importance,
			Status:       m.Status,
			Origin:       OriginImported,
			Fixed:        &fixed,
			Sensitivity:  m.Sensitivity,
			SourceThread: m.SourceThread,
			SourceQuote:  m.SourceQuote,
			Links:        m.Links,
		})
		if err != nil {
			rep.Errors = append(rep.Errors, fmt.Sprintf("%s: %v", p, err))
			return nil
		}
		if added {
			existingIDs[m.ID] = true
			existingSigs[sig] = true
			rep.Imported++
		} else {
			rep.Skipped++
		}
		return nil
	})
	return rep, nil
}

func firstNonEmpty(xs ...string) string {
	for _, x := range xs {
		if strings.TrimSpace(x) != "" {
			return strings.TrimSpace(x)
		}
	}
	return ""
}
