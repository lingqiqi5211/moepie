package sessions

import "path/filepath"

// agyConvAt is one of agy's conversations and the data folder it is in.
type agyConvAt struct{ id, dir string }

// agyConversations are the conversations in the files fs of the session id:
// its own, and those of the subagents agyFold filed under it, each with its
// own folder (Orca's slots are folders of their own, and a subagent's may be
// in another than its parent's).
func agyConversations(id string, fs []file) []agyConvAt {
	var out []agyConvAt
	for _, f := range fs {
		c := agyConvAt{id: id, dir: agyDataDir(f.path)}
		if !f.main {
			if c.id = f.m().sid; !safeID.MatchString(c.id) {
				continue
			}
		}
		out = append(out, c)
	}
	return out
}

// agyDataDir is the agy data folder the file at path is in: a transcript is
// brain/<id>/.system_generated/logs/transcript_full.jsonl in it, a
// conversation listed from its row alone conversations/<id>.db.
func agyDataDir(path string) string {
	up := 5
	if agyRowOnly(path) {
		up = 2
	}
	for range up {
		path = filepath.Dir(path)
	}
	return path
}
