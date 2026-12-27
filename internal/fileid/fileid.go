// Package fileid looks at a file so that it can be told later from
// another one put at its path.
package fileid

import (
	"io"
	"os"
)

// Stat is os.Stat for a FileInfo that is kept. On Windows, os.Stat's holds
// the path and not which file was there: os.SameFile opens the path when it
// is first asked, and finds the file that has taken the first one's place.
// Asked here at once, it holds the file that is there now.
func Stat(path string) (os.FileInfo, error) {
	fi, err := os.Stat(path)
	if err == nil {
		os.SameFile(fi, fi)
	}
	return fi, err
}

// ReadFile reads path and returns its bytes together with the FileInfo
// from the same open file handle, so the identity and bytes cannot drift
// across a concurrent rename/replace.
func ReadFile(path string) ([]byte, os.FileInfo, error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, nil, err
	}
	defer f.Close()
	fi, err := f.Stat()
	if err != nil {
		return nil, nil, err
	}
	os.SameFile(fi, fi)
	b, err := io.ReadAll(f)
	if err != nil {
		return nil, nil, err
	}
	return b, fi, nil
}
