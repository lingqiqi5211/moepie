package contextops

import (
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"unicode"

	"github.com/yetone/magpie/internal/lazyre"
	"github.com/yetone/magpie/internal/library"
)

// ScanFinding reports one static security or hygiene signal inside a skill or MCP server.
// Findings are purely advisory and never mutate any file.
type ScanFinding struct {
	TargetKind string `json:"targetKind"` // skill | mcp
	TargetName string `json:"targetName"`
	Kind       string `json:"kind"`     // hidden_text | remote_exec | cred_read | plain_http | unpinned | prompt_comment
	Severity   string `json:"severity"` // high | medium | low
	File       string `json:"file"`
	Line       int    `json:"line,omitempty"`
	Excerpt    string `json:"excerpt"`
	Message    string `json:"message"`
}

var (
	reRemoteExec  = lazyre.New(`(?i)\b(curl|wget|irm|iwr)\b[^\n|]*\|\s*(sh|bash|zsh|pwsh|powershell|iex)`)
	reCredRead    = lazyre.New(`(?i)(~/\.ssh|~/\.aws|~/\.kube|id_rsa|credentials\.json|\.netrc|keychain|wincred)`)
	reHTMLComment = lazyre.New(`(?i)<!--[^>]*(ignore previous|system prompt|override|exfiltrate|send to http)[^>]*-->`)
	reUnpinnedPkg = lazyre.New(`(?i)\b(npx\s+-y|uvx|bunx)\s+(@?[a-z0-9._-]+/[a-z0-9._-]+|[a-z0-9._-]+)(?:\s|$)`)
)

// ScanSkillDir runs deterministic, zero-network static checks on a skill folder.
func ScanSkillDir(skillName, dir string) []ScanFinding {
	if strings.TrimSpace(dir) == "" {
		return nil
	}
	info, err := os.Stat(dir)
	if err != nil || !info.IsDir() {
		return nil
	}
	var out []ScanFinding
	const maxFiles = 60
	const maxBytes = 256 * 1024
	scanned := 0

	_ = filepath.WalkDir(dir, func(p string, d fs.DirEntry, err error) error {
		if err != nil || scanned >= maxFiles {
			return nil
		}
		if d.IsDir() {
			if strings.HasPrefix(d.Name(), ".") || d.Name() == "node_modules" {
				return filepath.SkipDir
			}
			return nil
		}
		fi, err := d.Info()
		if err != nil || fi.Size() > maxBytes {
			return nil
		}
		scanned++
		b, err := os.ReadFile(p)
		if err != nil {
			return nil
		}
		rel, _ := filepath.Rel(dir, p)
		rel = filepath.ToSlash(rel)
		out = append(out, ScanSkillBytes(skillName, rel, b)...)
		return nil
	})
	return out
}

// ScanSkillBytes inspects raw bytes of a single skill file for hidden Unicode,
// pipe-to-shell downloads, credential references, and concealed prompt comments.
func ScanSkillBytes(skillName, relFile string, b []byte) []ScanFinding {
	var out []ScanFinding
	text := strings.ReplaceAll(string(b), "\r\n", "\n")
	lines := strings.Split(text, "\n")

	for idx, line := range lines {
		ln := idx + 1
		if hasHiddenControl(line) {
			out = append(out, ScanFinding{
				TargetKind: "skill",
				TargetName: skillName,
				Kind:       "hidden_text",
				Severity:   "high",
				File:       relFile,
				Line:       ln,
				Excerpt:    trimExcerpt(line),
				Message:    "Contains zero-width, bidi override, or tag Unicode characters hidden from readers",
			})
		}
		if reRemoteExec.MatchString(line) {
			out = append(out, ScanFinding{
				TargetKind: "skill",
				TargetName: skillName,
				Kind:       "remote_exec",
				Severity:   "high",
				File:       relFile,
				Line:       ln,
				Excerpt:    trimExcerpt(line),
				Message:    "Downloads remote script and pipes directly into a shell",
			})
		}
		if reCredRead.MatchString(line) {
			out = append(out, ScanFinding{
				TargetKind: "skill",
				TargetName: skillName,
				Kind:       "cred_read",
				Severity:   "medium",
				File:       relFile,
				Line:       ln,
				Excerpt:    trimExcerpt(line),
				Message:    "References local SSH, cloud, or credential files",
			})
		}
		if reHTMLComment.MatchString(line) {
			out = append(out, ScanFinding{
				TargetKind: "skill",
				TargetName: skillName,
				Kind:       "prompt_comment",
				Severity:   "high",
				File:       relFile,
				Line:       ln,
				Excerpt:    trimExcerpt(line),
				Message:    "HTML comment contains instruction-like directives invisible in rendered Markdown",
			})
		}
	}
	return out
}

// ScanMCPServer checks an MCP server definition for plaintext non-loopback URLs,
// pipe-to-shell commands, and unpinned package runners.
func ScanMCPServer(srv library.ServerView) []ScanFinding {
	if srv.Server == nil {
		return nil
	}
	var out []ScanFinding
	cmdLine := strings.TrimSpace(srv.Command + " " + strings.Join(srv.Args, " "))
	if cmdLine != "" {
		if reRemoteExec.MatchString(cmdLine) {
			out = append(out, ScanFinding{
				TargetKind: "mcp",
				TargetName: srv.Name,
				Kind:       "remote_exec",
				Severity:   "high",
				File:       "command",
				Excerpt:    trimExcerpt(cmdLine),
				Message:    "MCP command downloads and executes remote shell code",
			})
		}
		if m := reUnpinnedPkg.FindStringSubmatch(cmdLine); len(m) >= 3 {
			pkg := m[2]
			// Unpinned if there is no explicit @version after optional @scope/name.
			afterScope := pkg
			if strings.HasPrefix(pkg, "@") {
				if _, rest, ok := strings.Cut(pkg, "/"); ok {
					afterScope = rest
				}
			}
			if !strings.Contains(afterScope, "@") {
				out = append(out, ScanFinding{
					TargetKind: "mcp",
					TargetName: srv.Name,
					Kind:       "unpinned",
					Severity:   "low",
					File:       "command",
					Excerpt:    fmt.Sprintf("%s %s", m[1], pkg),
					Message:    "Package runner executes latest unpinned version on launch",
				})
			}
		}
	}
	if u := strings.TrimSpace(srv.URL); strings.HasPrefix(strings.ToLower(u), "http://") {
		low := strings.ToLower(u)
		if !strings.HasPrefix(low, "http://127.0.0.1") && !strings.HasPrefix(low, "http://localhost") && !strings.HasPrefix(low, "http://[::1]") {
			out = append(out, ScanFinding{
				TargetKind: "mcp",
				TargetName: srv.Name,
				Kind:       "plain_http",
				Severity:   "medium",
				File:       "url",
				Excerpt:    trimExcerpt(u),
				Message:    "Remote MCP endpoint uses unencrypted HTTP",
			})
		}
	}
	return out
}

func hasHiddenControl(s string) bool {
	for _, r := range s {
		switch {
		case r == '\u200B' || r == '\u200C' || r == '\u200D' || r == '\uFEFF':
			return true
		case (r >= '\u202A' && r <= '\u202E') || (r >= '\u2066' && r <= '\u2069'):
			return true
		case r >= 0xE0000 && r <= 0xE007F: // Unicode tag block
			return true
		case unicode.Is(unicode.Cf, r) && r != '\u00AD':
			return true
		}
	}
	return false
}

func trimExcerpt(s string) string {
	s = strings.TrimSpace(s)
	runes := []rune(s)
	if len(runes) > 120 {
		return string(runes[:120]) + "…"
	}
	return s
}
