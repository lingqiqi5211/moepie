package contextops

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"unicode"
	"unicode/utf8"

	"github.com/google/uuid"
	"github.com/yetone/magpie/internal/lazyre"
	"github.com/yetone/magpie/internal/library"
)

const (
	maxChangeSkill = 256 << 10
	maxSkillStep   = 4096
)

var changeSkillName = lazyre.New(`^[a-zA-Z0-9][a-zA-Z0-9_-]{0,63}$`)

func sameChangePath(a, b string) bool {
	a, b = filepath.Clean(a), filepath.Clean(b)
	if runtime.GOOS == "windows" {
		return strings.EqualFold(a, b)
	}
	return a == b
}

// Project changes must never edit a library-managed link or copy. Reading
// just the project directory of the catalog avoids a Library page read's
// automatic migrations and sync side effects.
func changeProject(task ChangeTask) (*library.Project, string, error) {
	dir := library.ProjectSkillsDir(task.Agent)
	if dir == "" || !filepath.IsAbs(task.Project) {
		return nil, "", errors.New("select a registered project and a harness with a project skills folder")
	}
	data, err := readChangeFile(filepath.Join(filepath.Dir(library.Dir()), "library.json"), 16<<20)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, "", errors.New("register the project in the Library first")
	}
	if err != nil {
		return nil, "", err
	}
	var catalog struct {
		Projects []*library.Project
	}
	if err := json.Unmarshal(data, &catalog); err != nil {
		return nil, "", err
	}
	for _, p := range catalog.Projects {
		if p != nil && sameChangePath(task.Project, p.Dir) {
			return p, filepath.FromSlash(dir), nil
		}
	}
	return nil, "", errors.New("register the project in the Library first")
}

type projectChangeSkill struct {
	root *os.Root
	dir  string
	rel  string
	path string
}

func (s *projectChangeSkill) Close() { s.root.Close() }

func openChangeSkill(task ChangeTask, name string) (*projectChangeSkill, error) {
	if !changeSkillName.MatchString(name) || !filepath.IsLocal(name) {
		return nil, errors.New("enter the name of a project-owned skill folder")
	}
	project, dir, err := changeProject(task)
	if err != nil {
		return nil, err
	}
	relDir := filepath.Join(dir, name)
	for managed := range project.Skills {
		if sameChangePath(managed, name) {
			return nil, errors.New("skills distributed by the Library require manual handling")
		}
	}
	for _, placed := range project.Placed {
		if sameChangePath(filepath.ToSlash(placed), filepath.ToSlash(relDir)) {
			return nil, errors.New("skills distributed by the Library require manual handling")
		}
	}
	rel := filepath.Join(relDir, "SKILL.md")
	path := filepath.Join(project.Dir, rel)
	actual, err := filepath.EvalSymlinks(path)
	if err != nil {
		return nil, err
	}
	if !sameChangePath(actual, path) {
		return nil, errors.New("linked project skills require manual handling")
	}
	root, err := os.OpenRoot(project.Dir)
	if err != nil {
		return nil, err
	}
	dialed, err := root.OpenRoot(relDir)
	root.Close()
	if err != nil {
		return nil, err
	}
	return &projectChangeSkill{root: dialed, dir: filepath.Dir(path), rel: "SKILL.md", path: path}, nil
}

func (s *projectChangeSkill) read() ([]byte, fs.FileInfo, error) {
	fi, err := s.root.Lstat(s.rel)
	if err != nil {
		return nil, nil, err
	}
	if !fi.Mode().IsRegular() {
		return nil, nil, errors.New("the project skill must be a regular file")
	}
	f, err := s.root.Open(s.rel)
	if err != nil {
		return nil, nil, err
	}
	defer f.Close()
	opened, err := f.Stat()
	if err != nil {
		return nil, nil, err
	}
	if !os.SameFile(fi, opened) {
		return nil, nil, ErrChangeDrift
	}
	data, err := io.ReadAll(io.LimitReader(f, maxChangeSkill+1))
	if err != nil {
		return nil, nil, err
	}
	if len(data) > maxChangeSkill || !utf8.Valid(data) || bytes.ContainsRune(data, 0) {
		return nil, nil, errors.New("the project skill must be a UTF-8 file of up to 256 KiB")
	}
	return data, fi, nil
}

func (s *projectChangeSkill) version() (string, error) {
	data, _, err := s.read()
	if err != nil {
		return "", err
	}
	return changeVersion(data), nil
}

func changeVersion(data []byte) string {
	sum := sha256.Sum256(data)
	return hex.EncodeToString(sum[:])
}

func (s *projectChangeSkill) replace(original fs.FileInfo, expected string, next []byte) error {
	tmp := ".SKILL.md." + uuid.NewString()
	f, err := s.root.OpenFile(tmp, os.O_WRONLY|os.O_CREATE|os.O_EXCL, original.Mode().Perm())
	if err != nil {
		return err
	}
	defer s.root.Remove(tmp)
	_, err = f.Write(next)
	if err == nil {
		err = f.Chmod(original.Mode().Perm())
	}
	if err == nil {
		err = f.Sync()
	}
	if closeErr := f.Close(); err == nil {
		err = closeErr
	}
	if err != nil {
		return err
	}
	// Recheck identity and contents immediately before the replacement. Root
	// keeps the rename inside the already-open skill directory even if a
	// parent directory is concurrently replaced with a link.
	actual, err := filepath.EvalSymlinks(s.path)
	if err != nil || !sameChangePath(actual, s.path) {
		return ErrChangeDrift
	}
	dir, err := os.Stat(s.dir)
	if err != nil {
		return ErrChangeDrift
	}
	openedDir, err := s.root.Stat(".")
	if err != nil || !os.SameFile(dir, openedDir) {
		return ErrChangeDrift
	}
	current, info, err := s.read()
	if err != nil {
		return err
	}
	if !os.SameFile(original, info) || changeVersion(current) != expected || info.Mode() != original.Mode() {
		return ErrChangeDrift
	}
	return s.root.Rename(tmp, s.rel)
}

func prepareSkillChange(rec *ChangeRecord) error {
	skill, err := openChangeSkill(rec.Task, rec.Skill)
	if err != nil {
		return err
	}
	defer skill.Close()
	current, _, err := skill.read()
	if err != nil {
		return err
	}
	next, err := replaceSkillStep(current, rec.Before, rec.After)
	if err != nil {
		return err
	}
	rec.Target = skill.path
	rec.BeforeVersion = changeVersion(current)
	rec.AfterVersion = changeVersion(next)
	return nil
}

func replaceSkillStep(data []byte, before, after string) ([]byte, error) {
	if before == after {
		return nil, errors.New("the old and new step must differ")
	}
	for _, step := range []string{before, after} {
		trimmed := strings.TrimSpace(step)
		if trimmed == "" || len(step) > maxSkillStep || strings.ContainsAny(step, "\r\n") ||
			strings.IndexFunc(step, func(r rune) bool { return unicode.IsControl(r) && r != '\t' }) >= 0 ||
			strings.HasPrefix(trimmed, "---") || strings.HasPrefix(trimmed, "```") || strings.HasPrefix(trimmed, "~~~") ||
			strings.HasPrefix(trimmed, "#") || strings.HasPrefix(trimmed, "<") {
			return nil, errors.New("enter one complete body step of up to 4096 bytes on each side")
		}
	}
	lines := strings.Split(string(data), "\n")
	if strings.TrimSuffix(strings.TrimPrefix(lines[0], "\ufeff"), "\r") != "---" {
		return nil, errors.New("the skill needs a frontmatter header before its steps")
	}
	inBody := false
	at := -1
	for i := 1; i < len(lines); i++ {
		line := strings.TrimSuffix(lines[i], "\r")
		if !inBody {
			inBody = line == "---"
			continue
		}
		if line == after || line == before && at >= 0 {
			return nil, errors.New("the old step must occur once and the new step must be unique for undo")
		}
		if line == before {
			at = i
		}
	}
	if at < 0 {
		return nil, errors.New("the old step was not found in the skill body; copy the complete line")
	}
	lines[at] = after + strings.Repeat("\r", len(lines[at])-len(before))
	out := []byte(strings.Join(lines, "\n"))
	if len(out) > maxChangeSkill {
		return nil, fmt.Errorf("the edited skill exceeds %d bytes", maxChangeSkill)
	}
	return out, nil
}
