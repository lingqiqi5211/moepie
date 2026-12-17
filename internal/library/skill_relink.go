package library

import (
	"log"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"

	"github.com/yetone/magpie/internal/appdir"
)

const maxPrevSkillsDirs = 8

// prevSkillsExe is os.Executable; a var for tests simulating portable ↔
// installed data directory moves.
var prevSkillsExe = os.Executable

func cleanLinkPath(p string) string {
	if runtime.GOOS == "windows" {
		p = strings.TrimPrefix(p, `\??\`)
		p = strings.TrimPrefix(p, `\\?\`)
	}
	return filepath.Clean(p)
}

func sameLinkPath(a, b string) bool {
	if a == "" || b == "" {
		return false
	}
	a, b = cleanLinkPath(a), cleanLinkPath(b)
	if runtime.GOOS == "windows" {
		return strings.EqualFold(a, b)
	}
	return a == b
}

// linkAbsTarget returns the cleaned absolute target of the symlink or Windows
// junction at p without dereferencing the target (so broken links still report
// where they pointed).
func linkAbsTarget(p string) (string, bool) {
	fi, err := os.Lstat(p)
	if err != nil || !linkEntry(fi) {
		return "", false
	}
	to, err := os.Readlink(p)
	if err != nil || to == "" {
		return "", false
	}
	if runtime.GOOS == "windows" {
		to = strings.TrimPrefix(to, `\??\`)
		to = strings.TrimPrefix(to, `\\?\`)
	}
	if !filepath.IsAbs(to) {
		to = filepath.Join(filepath.Dir(p), to)
	}
	return filepath.Clean(to), true
}

// prevSkillsDirs returns previous library/skills directories that magpie or
// moepie may have linked skills from before a data-directory move or the
// magpie → moepie path consolidation, excluding the current skillsDir.
func (l *Library) prevSkillsDirs() []string {
	cur := filepath.Clean(skillsDir())
	var out []string
	add := func(d string) {
		if d == "" {
			return
		}
		d = cleanLinkPath(d)
		if sameLinkPath(d, cur) {
			return
		}
		if slices.ContainsFunc(out, func(x string) bool { return sameLinkPath(x, d) }) {
			return
		}
		out = append(out, d)
	}
	if l != nil {
		add(l.SkillsDir)
		for _, d := range l.PrevSkillsDirs {
			add(d)
		}
	}
	if inst := appdir.Installed(); inst != "" {
		add(filepath.Join(inst, "library", "skills"))
		cfgRoot := filepath.Dir(inst)
		add(filepath.Join(cfgRoot, "magpie", "library", "skills"))
		add(filepath.Join(cfgRoot, "dial", "library", "skills"))
	}
	if exe, err := prevSkillsExe(); err == nil && exe != "" {
		if port := appdir.PortableData(exe); port != "" {
			add(filepath.Join(port, "library", "skills"))
		}
	}
	return out
}

// movedLink reports whether p is a symlink or Windows junction that points to
// skill name inside one of magpie's previous library/skills directories. It
// never matches a regular directory or a link to a user-owned folder outside
// magpie's known library roots.
func (l *Library) movedLink(p, name string) bool {
	to, ok := linkAbsTarget(p)
	if !ok || sameLinkPath(to, skillDir(name)) {
		return false
	}
	toReal := realBelow(to)
	for _, prev := range l.prevSkillsDirs() {
		want := filepath.Join(prev, name)
		if sameLinkPath(to, want) || sameLinkPath(toReal, realBelow(want)) {
			return true
		}
	}
	return false
}

// recordSkillsDir remembers the current skillsDir in library.json and shifts
// any different previous skillsDir into PrevSkillsDirs so offline agents or
// projects can still relink on a later sync.
func (l *Library) recordSkillsDir() {
	if len(l.Skills) == 0 && len(l.Projects) == 0 {
		return
	}
	cur := cleanLinkPath(skillsDir())
	if l.SkillsDir != "" && !sameLinkPath(l.SkillsDir, cur) {
		prev := cleanLinkPath(l.SkillsDir)
		kept := []string{prev}
		for _, d := range l.PrevSkillsDirs {
			if !sameLinkPath(d, prev) && !sameLinkPath(d, cur) {
				kept = append(kept, cleanLinkPath(d))
			}
			if len(kept) >= maxPrevSkillsDirs {
				break
			}
		}
		l.PrevSkillsDirs = kept
	}
	l.SkillsDir = cur
}

// RelinkMovedSkills repairs external agent and project skill symlinks that
// still point at an earlier library/skills directory after a data-directory
// move or a legacy magpie → moepie config migration. When force is false, it
// is a fast no-op unless library.json records a different SkillsDir than the
// active one.
func RelinkMovedSkills(force bool) {
	if _, err := os.Stat(path()); err != nil {
		return
	}
	mu.Lock()
	defer mu.Unlock()
	l, err := load()
	if err != nil || (len(l.Skills) == 0 && len(l.Projects) == 0) {
		return
	}
	cur := cleanLinkPath(skillsDir())
	if !force && (l.SkillsDir == "" || sameLinkPath(l.SkillsDir, cur)) {
		return
	}
	all := Targets()
	gone := l.held(all)
	relinked := 0
	removed := 0
	repairTarget := func(t *Target) {
		if t.Skills == "" || t.Desktop != nil || t.Unreached != nil {
			return
		}
		id := t.Agent.ID
		sharers := []string{}
		for _, o := range all {
			if o != t && o.Skills != "" && realDir(o.Skills) == realDir(t.Skills) {
				sharers = append(sharers, o.Agent.ID)
			}
		}
		cp := l.copies(t, sharers)
		wanted := func(s *Skill) bool {
			return s != nil && (s.gives(id) || slices.ContainsFunc(sharers, s.gives))
		}
		seen := map[string]bool{}
		check := func(name string, s *Skill) {
			if seen[name] {
				return
			}
			seen[name] = true
			p := filepath.Join(t.Skills, name)
			if !l.movedLink(p, name) {
				return
			}
			if err := unlink(p); err != nil {
				log.Printf("library: relink %s/%s: %v", id, name, err)
				return
			}
			if wanted(s) {
				put := link
				if cp {
					put = copyIn
				}
				if err := put(p, name); err != nil {
					log.Printf("library: relink %s/%s: %v", id, name, err)
					return
				}
				a := l.applied(id)
				if !slices.Contains(a.Skills, name) {
					a.Skills = append(a.Skills, name)
				}
				relinked++
			} else {
				removed++
			}
		}
		if a := l.Applied[id]; a != nil {
			for _, name := range a.Skills {
				check(name, l.skill(name))
			}
		}
		for _, s := range l.Skills {
			check(s.Name, s)
		}
	}
	for _, t := range all {
		repairTarget(t)
	}
	for _, t := range gone {
		repairTarget(t)
	}
	for _, pr := range l.Projects {
		if fi, err := os.Stat(pr.Dir); err != nil || !fi.IsDir() {
			continue
		}
		want := map[string]string{}
		copies := map[string]bool{}
		for name, agents := range pr.Skills {
			if l.skill(name) == nil {
				continue
			}
			for _, id := range agents {
				if d := ProjectSkillsDir(id); d != "" {
					e := d + "/" + name
					want[e] = name
					copies[e] = copies[e] || pr.Copy || projectCopies(id)
				}
			}
		}
		for _, e := range pr.Placed {
			if _, ok := want[e]; ok {
				continue
			}
			name, abs := filepath.Base(filepath.FromSlash(e)), filepath.Join(pr.Dir, filepath.FromSlash(e))
			if l.movedLink(abs, name) {
				if err := unlink(abs); err == nil {
					removed++
				}
			}
		}
		for e, name := range want {
			abs := filepath.Join(pr.Dir, filepath.FromSlash(e))
			if !l.movedLink(abs, name) {
				continue
			}
			if err := pr.place(l, e, name, copies[e]); err != nil {
				log.Printf("library: relink project %s/%s: %v", pr.Dir, e, err)
				continue
			}
			relinked++
		}
	}
	l.recordSkillsDir()
	if err := l.save(); err != nil {
		log.Printf("library: saving relinked skillsDir: %v", err)
	}
	if relinked > 0 || removed > 0 {
		log.Printf("library: updated skill links for new data directory (%d relinked, %d removed)", relinked, removed)
	}
}
