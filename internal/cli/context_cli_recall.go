package cli

import (
	"errors"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/yetone/magpie/internal/memgraph"
)

type memoryReadFlags struct {
	cwd     string
	preview bool
}

func addMemoryReadFlags(fs *flag.FlagSet) *memoryReadFlags {
	flags := &memoryReadFlags{}
	fs.StringVar(&flags.cwd, "cwd", "", "workspace directory")
	fs.BoolVar(&flags.preview, "preview", false, "skip usage tracking")
	return flags
}

func (f memoryReadFlags) directory() string {
	if strings.TrimSpace(f.cwd) != "" {
		abs, err := filepath.Abs(f.cwd)
		if err != nil {
			return ""
		}
		return abs
	}
	cwd, _ := os.Getwd()
	return cwd
}

func (f memoryReadFlags) scope() (memgraph.RecallScope, error) {
	return memgraph.AuthorizeRecall(f.directory(), os.Getenv(memgraph.RecallTokenEnv))
}

func memFeedbackCmd(action string, args []string) error {
	fs := flag.NewFlagSet("mem "+action, flag.ContinueOnError)
	access := addMemoryReadFlags(fs)
	version := fs.Int("version", 0, "memory version")
	var reason string
	if action == "correct" {
		fs.StringVar(&reason, "reason", "", "why this memory needs a correction")
	}
	if err := parseFlexible(fs, args); err != nil {
		return err
	}
	if fs.NArg() != 1 || *version < 1 {
		return errors.New("a memory id and version are required")
	}
	if action == "correct" && strings.TrimSpace(reason) == "" {
		return errors.New("a correction reason is required")
	}
	scope, err := access.scope()
	if err != nil {
		return err
	}
	if access.preview {
		return errors.New("preview does not submit memory feedback")
	}
	if err := scope.Feedback(fs.Arg(0), *version, reason); err != nil {
		return err
	}
	_, err = fmt.Fprintln(os.Stdout, "Memory feedback recorded.")
	return err
}
