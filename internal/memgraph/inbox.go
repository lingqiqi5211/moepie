package memgraph

import (
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/yetone/magpie/internal/contextops"
	"github.com/yetone/magpie/internal/edit"
	"github.com/yetone/magpie/internal/filelock"
)

var inboxMu = filelock.Mutex{
	Path: func() string { return filepath.Join(contextops.ConfigDir(), "inbox.lock") },
}

// InboxItem represents a conflict between a distilled candidate and an existing
// high-importance or user-fixed memory awaiting explicit human decision.
type InboxItem struct {
	ID            string    `json:"id"`
	CreatedAt     time.Time `json:"createdAt"`
	Reason        string    `json:"reason"`
	ConflictID    string    `json:"conflictId"`
	ConflictTitle string    `json:"conflictTitle"`
	ConflictBody  string    `json:"conflictBody"`
	ConflictFixed bool      `json:"conflictFixed"`
	ConflictImp   float64   `json:"conflictImportance"`
	Candidate     SaveInput `json:"candidate"`
	SourceThread  string    `json:"sourceThread,omitempty"`
	SourceQuote   string    `json:"sourceQuote,omitempty"`
}

func inboxPath() string { return filepath.Join(contextops.ConfigDir(), "inbox.json") }

func loadInboxUnlocked() ([]InboxItem, error) {
	b, err := os.ReadFile(inboxPath())
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, fmt.Errorf("read inbox.json: %w", err)
	}
	var out []InboxItem
	if err := json.Unmarshal(b, &out); err != nil {
		return nil, fmt.Errorf("parse inbox.json: %w", err)
	}
	return out, nil
}

func saveInboxUnlocked(items []InboxItem) error {
	if err := os.MkdirAll(contextops.ConfigDir(), 0o700); err != nil {
		return err
	}
	b, err := json.MarshalIndent(items, "", "  ")
	if err != nil {
		return err
	}
	b = append(b, '\n')
	return edit.WriteAtomic(inboxPath(), b)
}

// ListInbox returns all pending conflict items, newest first.
func ListInbox() ([]InboxItem, error) {
	inboxMu.Lock()
	defer inboxMu.Unlock()
	items, err := loadInboxUnlocked()
	if err != nil {
		return nil, err
	}
	if items == nil {
		return []InboxItem{}, nil
	}
	slices.Reverse(items)
	return items, nil
}

// EnqueueConflict appends a conflict item unless an equivalent conflict is already queued.
func EnqueueConflict(cand SaveInput, existing *Memory, reason string) (InboxItem, bool, error) {
	if existing == nil {
		return InboxItem{}, false, errors.New("existing memory is required for conflict")
	}
	inboxMu.Lock()
	defer inboxMu.Unlock()

	items, err := loadInboxUnlocked()
	if err != nil {
		return InboxItem{}, false, err
	}
	candSig := textSignature(cand.Title, cand.Body)
	for _, it := range items {
		if it.ConflictID == existing.ID && textSignature(it.Candidate.Title, it.Candidate.Body) == candSig {
			return it, false, nil
		}
	}
	item := InboxItem{
		ID:            strings.ReplaceAll(uuid.NewString(), "-", "")[:12],
		CreatedAt:     time.Now().UTC(),
		Reason:        strings.TrimSpace(reason),
		ConflictID:    existing.ID,
		ConflictTitle: existing.Title,
		ConflictBody:  existing.Body,
		ConflictFixed: existing.Fixed,
		ConflictImp:   existing.Importance,
		Candidate:     cand,
		SourceThread:  cand.SourceThread,
		SourceQuote:   cand.SourceQuote,
	}
	items = append(items, item)
	if err := saveInboxUnlocked(items); err != nil {
		return InboxItem{}, false, err
	}
	return item, true, nil
}

// ResolveResult summarizes what a human conflict decision produced.
type ResolveResult struct {
	InboxID string  `json:"inboxId"`
	Action  string  `json:"action"` // evolve | keep | coexist | dismiss
	Created *Memory `json:"created,omitempty"`
	Updated *Memory `json:"updated,omitempty"`
}

var inboxResolveMu sync.Mutex

// ResolveInbox executes a human decision on one queued conflict item:
//   - "evolve": supersede the old memory with the candidate (optionally edited)
//   - "coexist": save candidate as active and add a `relates` link to existing
//   - "keep" / "dismiss": leave existing untouched and dismiss the candidate text
//
// Lock ordering is strictly inboxResolveMu -> .inbox.lock -> (inboxMu | storeMu).
func ResolveInbox(inboxID, action string, edited *SaveInput) (ResolveResult, error) {
	action = strings.ToLower(strings.TrimSpace(action))
	if action != "evolve" && action != "keep" && action != "coexist" && action != "dismiss" {
		return ResolveResult{}, fmt.Errorf("invalid inbox action %q", action)
	}

	inboxResolveMu.Lock()
	defer inboxResolveMu.Unlock()

	unlockInbox, err := filelock.Take(filepath.Join(MemoryDir(), ".inbox.lock"), filelock.Wait)
	if err != nil {
		return ResolveResult{}, fmt.Errorf("lock inbox resolve: %w", err)
	}
	defer unlockInbox()

	inboxMu.Lock()
	items, err := loadInboxUnlocked()
	if err != nil {
		inboxMu.Unlock()
		return ResolveResult{}, err
	}
	idx := slices.IndexFunc(items, func(it InboxItem) bool { return it.ID == inboxID })
	if idx < 0 {
		inboxMu.Unlock()
		return ResolveResult{}, fmt.Errorf("inbox item %q not found", inboxID)
	}
	item := items[idx]
	inboxMu.Unlock()

	cand := item.Candidate
	if edited != nil {
		if strings.TrimSpace(edited.Title) != "" {
			cand.Title = edited.Title
		}
		if strings.TrimSpace(edited.Body) != "" {
			cand.Body = edited.Body
		}
		if edited.Space != "" {
			cand.Space = edited.Space
		}
		if edited.Kind != "" {
			cand.Kind = edited.Kind
		}
		if edited.Tags != nil {
			cand.Tags = edited.Tags
		}
		if edited.Importance > 0 {
			cand.Importance = edited.Importance
		}
	}
	cand.ByUser = true
	cand.Origin = OriginUser

	res := ResolveResult{InboxID: inboxID, Action: action}
	switch action {
	case "evolve":
		newMem, oldMem, err := Evolve(item.ConflictID, cand, "resolved conflict via inbox")
		if err != nil {
			return res, err
		}
		res.Created = newMem
		res.Updated = oldMem
	case "coexist":
		cand.Links = append(cand.Links, Link{Target: item.ConflictID, Rel: RelRelates, Note: "coexists after conflict review"})
		newMem, _, err := Save(cand)
		if err != nil {
			return res, err
		}
		res.Created = newMem
	case "keep", "dismiss":
		// Record dismissed signature so distiller never re-proposes the same rejected text.
		storeMu.Lock()
		meta, merr := loadMetaUnlocked()
		if merr == nil {
			meta.Dismissed[textSignature(cand.Title, cand.Body)] = time.Now().Unix()
			merr = saveMetaUnlocked(meta)
		}
		storeMu.Unlock()
		if merr != nil {
			return res, merr
		}
	}

	inboxMu.Lock()
	defer inboxMu.Unlock()
	latest, err := loadInboxUnlocked()
	if err != nil {
		return res, err
	}
	latest = slices.DeleteFunc(latest, func(it InboxItem) bool { return it.ID == inboxID })
	if err := saveInboxUnlocked(latest); err != nil {
		return res, err
	}
	return res, nil
}
