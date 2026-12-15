package memgraph

import (
	"database/sql"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"runtime"
	"strings"

	"github.com/yetone/magpie/internal/sqlitedb"
)

const (
	maxImportRows      = 5000
	maxImportFiles     = 2000
	maxImportDepth     = 12
	maxImportFileBytes = 512 * 1024
)

var errImportCapReached = errors.New("import cap reached")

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

	existing, err := All()
	if err != nil {
		return ImportReport{Source: dbPath}, fmt.Errorf("load existing memories: %w", err)
	}
	existingSigs := map[string]bool{}
	for _, m := range existing {
		existingSigs[textSignature(m.Title, m.Body)] = true
	}

	quoted := make([]string, len(cols))
	for i, c := range cols {
		quoted[i] = quoteSQLIdent(c)
	}
	sel := fmt.Sprintf("SELECT %s FROM %s LIMIT %d", strings.Join(quoted, ", "), quoteSQLIdent(table), maxImportRows+1)
	rows, err := db.Query(sel)
	if err != nil {
		return ImportReport{Source: dbPath}, fmt.Errorf("query %s: %w", table, err)
	}
	defer rows.Close()

	rep := ImportReport{Source: dbPath}
	rawCols, err := rows.Columns()
	if err != nil {
		return rep, fmt.Errorf("read %s columns: %w", table, err)
	}
	vals := make([]sql.NullString, len(rawCols))
	ptrs := make([]any, len(rawCols))
	for i := range vals {
		ptrs[i] = &vals[i]
	}

	var batch []SaveInput
	rowsSeen := 0
	for rows.Next() {
		if rowsSeen >= maxImportRows {
			rep.Errors = append(rep.Errors, fmt.Sprintf("import capped at %d rows; remaining rows skipped", maxImportRows))
			break
		}
		rowsSeen++
		if err := rows.Scan(ptrs...); err != nil {
			rep.Errors = append(rep.Errors, err.Error())
			continue
		}
		fields := map[string]string{}
		for i, c := range rawCols {
			fields[strings.ToLower(c)] = strings.TrimSpace(vals[i].String)
		}
		rawTitle := firstNonEmpty(fields["title"], fields["subtitle"], fields["topic"])
		body := firstNonEmpty(fields["narrative"], fields["text"], fields["content"], fields["body"], fields["facts"])
		title := deriveTitle(rawTitle, body)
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
		existingSigs[sig] = true
		batch = append(batch, SaveInput{
			Title:        title,
			Body:         body,
			Space:        space,
			Kind:         kind,
			Importance:   0.55,
			Origin:       OriginImported,
			SourceThread: firstNonEmpty(fields["session_id"], fields["memory_session_id"]),
		})
	}
	if err := rows.Err(); err != nil {
		rep.Errors = append(rep.Errors, err.Error())
	}

	batchRes, err := saveBatch(batch)
	rep.Imported += batchRes.Added
	rep.Skipped += batchRes.Skipped
	rep.Errors = append(rep.Errors, batchRes.Errors...)
	if err != nil {
		return rep, err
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

func resolvePathForCompare(p string) string {
	abs, err := filepath.Abs(p)
	if err != nil {
		return filepath.Clean(p)
	}
	abs = filepath.Clean(abs)
	if resolved, err := filepath.EvalSymlinks(abs); err == nil {
		return filepath.Clean(resolved)
	}
	var tail []string
	cur := abs
	for {
		parent := filepath.Dir(cur)
		if parent == cur {
			return abs
		}
		tail = append(tail, filepath.Base(cur))
		cur = parent
		if resolved, err := filepath.EvalSymlinks(cur); err == nil {
			out := resolved
			for i := len(tail) - 1; i >= 0; i-- {
				out = filepath.Join(out, tail[i])
			}
			return filepath.Clean(out)
		}
	}
}

func sameOrWithinDir(path, base string) bool {
	p := filepath.Clean(path)
	b := filepath.Clean(base)
	if runtime.GOOS == "windows" {
		p = strings.ToLower(p)
		b = strings.ToLower(b)
	}
	rel, err := filepath.Rel(b, p)
	if err != nil {
		return false
	}
	return rel == "." || (rel != ".." && !strings.HasPrefix(rel, ".."+string(filepath.Separator)) && !filepath.IsAbs(rel))
}

func overlapsDir(a, b string) bool {
	if sameOrWithinDir(a, b) || sameOrWithinDir(b, a) {
		return true
	}
	ra, rb := resolvePathForCompare(a), resolvePathForCompare(b)
	return sameOrWithinDir(ra, rb) || sameOrWithinDir(rb, ra)
}

// ImportMarkdownDir recursively imports Markdown files (with optional YAML
// frontmatter and directed links) from any external directory without modifying
// the source files.
func ImportMarkdownDir(srcDir string) (ImportReport, error) {
	srcDir = strings.TrimSpace(srcDir)
	if srcDir == "" {
		return ImportReport{}, errors.New("source directory is required")
	}
	absSrc, err := filepath.Abs(srcDir)
	if err != nil {
		return ImportReport{Source: srcDir}, fmt.Errorf("resolve source directory: %w", err)
	}
	absSrc = filepath.Clean(absSrc)
	if filepath.Dir(absSrc) == absSrc {
		return ImportReport{Source: srcDir}, errors.New("cannot import from filesystem root")
	}
	info, err := os.Stat(absSrc)
	if err != nil || !info.IsDir() {
		return ImportReport{Source: srcDir}, fmt.Errorf("source directory not found: %s", srcDir)
	}
	if memRoot := strings.TrimSpace(MemoryDir()); memRoot != "" {
		if absMem, err := filepath.Abs(memRoot); err == nil && overlapsDir(absSrc, absMem) {
			return ImportReport{Source: srcDir}, errors.New("source directory must not overlap the memory store directory")
		}
	}

	existing, err := All()
	if err != nil {
		return ImportReport{Source: srcDir}, fmt.Errorf("load existing memories: %w", err)
	}
	existingSigs := map[string]bool{}
	existingIDs := map[string]bool{}
	for _, m := range existing {
		existingIDs[m.ID] = true
		existingSigs[textSignature(m.Title, m.Body)] = true
	}

	rep := ImportReport{Source: srcDir}
	var batch []SaveInput
	filesSeen := 0

	walkErr := filepath.WalkDir(absSrc, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			if p == absSrc {
				return err
			}
			rep.Errors = append(rep.Errors, fmt.Sprintf("%s: %v", p, err))
			return nil
		}
		// Never follow symlinks (file or directory) during external import.
		if d.Type()&fs.ModeSymlink != 0 {
			if strings.HasSuffix(strings.ToLower(d.Name()), ".md") {
				rep.Skipped++
			}
			return nil
		}
		rel, rerr := filepath.Rel(absSrc, p)
		if rerr != nil {
			rep.Errors = append(rep.Errors, fmt.Sprintf("%s: %v", p, rerr))
			return nil
		}
		var parts []string
		if rel != "." {
			parts = strings.Split(filepath.ToSlash(rel), "/")
		}
		if d.IsDir() {
			if p != absSrc && strings.HasPrefix(d.Name(), ".") {
				return filepath.SkipDir
			}
			if len(parts) > maxImportDepth {
				return filepath.SkipDir
			}
			return nil
		}
		if len(parts)-1 > maxImportDepth {
			return nil
		}
		if !strings.HasSuffix(strings.ToLower(d.Name()), ".md") {
			return nil
		}
		if filesSeen >= maxImportFiles {
			rep.Errors = append(rep.Errors, fmt.Sprintf("import capped at %d markdown files", maxImportFiles))
			return errImportCapReached
		}
		filesSeen++

		fi, err := d.Info()
		if err != nil {
			rep.Errors = append(rep.Errors, fmt.Sprintf("%s: %v", p, err))
			return nil
		}
		if !fi.Mode().IsRegular() {
			return nil
		}
		if fi.Size() > maxImportFileBytes {
			rep.Skipped++
			rep.Errors = append(rep.Errors, fmt.Sprintf("%s: exceeds %d byte limit", p, maxImportFileBytes))
			return nil
		}
		raw, err := os.ReadFile(p)
		if err != nil {
			rep.Errors = append(rep.Errors, fmt.Sprintf("%s: %v", p, err))
			return nil
		}

		archived := false
		for _, seg := range parts[:len(parts)-1] {
			if seg == "_archive" {
				archived = true
				break
			}
		}
		space := GlobalSpace
		if archived && len(parts) >= 3 && parts[0] == "_archive" && parts[1] != "" && !strings.HasPrefix(parts[1], "_") {
			space = parts[1]
		} else if len(parts) >= 2 && parts[0] != "" && !strings.HasPrefix(parts[0], "_") {
			space = parts[0]
		}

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
		existingIDs[m.ID] = true
		existingSigs[sig] = true
		batch = append(batch, SaveInput{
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
			Skill:        m.Skill,
		})
		return nil
	})
	if walkErr != nil && !errors.Is(walkErr, errImportCapReached) {
		return rep, fmt.Errorf("walk %s: %w", srcDir, walkErr)
	}

	batchRes, err := saveBatch(batch)
	rep.Imported += batchRes.Added
	rep.Skipped += batchRes.Skipped
	rep.Errors = append(rep.Errors, batchRes.Errors...)
	if err != nil {
		return rep, err
	}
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
