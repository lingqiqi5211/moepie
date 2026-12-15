//go:build !windows

package contextops

import (
	"os"
	"path/filepath"
	"syscall"
	"testing"
)

func TestScanSkillDirSkipsFIFO(t *testing.T) {
	dir := t.TempDir()
	fifoPath := filepath.Join(dir, "blocker.pipe")
	if err := syscall.Mkfifo(fifoPath, 0o600); err != nil {
		t.Skipf("mkfifo unavailable: %v", err)
	}
	if err := os.WriteFile(filepath.Join(dir, "SKILL.md"), []byte("Read ~/.ssh/id_rsa\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	findings := ScanSkillDir("fifo-skill", dir)
	if len(findings) != 1 || findings[0].Kind != "cred_read" {
		t.Fatalf("expected FIFO skipped without blocking and SKILL.md scanned, got %+v", findings)
	}
}
