package memgraph

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"sort"
	"strings"
	"sync/atomic"
	"time"

	"github.com/yetone/magpie/internal/contextops"
)

const (
	dreamBucketMax      = 20
	dreamJaccardFloor   = 0.50
	dreamMinSharedWords = 4
)

var dreamBusy atomic.Bool

// DreamResult reports what one Dreaming/Tidy pass changed and its Undo ID.
type DreamResult struct {
	BucketsScanned int       `json:"bucketsScanned"`
	Merged         int       `json:"merged"`
	Archived       int       `json:"archived"`
	SkippedFixed   int       `json:"skippedFixed"`
	Errors         []string  `json:"errors,omitempty"`
	UndoID         string    `json:"undoId,omitempty"`
	FinishedAt     time.Time `json:"finishedAt"`
}

// Dreaming reports whether a tidy run is currently in progress.
func Dreaming() bool { return dreamBusy.Load() }

// BucketAlike groups potentially duplicate memories within each space using
// word Jaccard overlap and shared source_thread without comparing every pair
// across spaces. Each bucket is capped at dreamBucketMax to prevent chaining.
func BucketAlike(ms []*Memory) [][]*Memory {
	bySpace := map[string][]*Memory{}
	for _, m := range ms {
		if m.Status == StatusActive {
			bySpace[m.Space] = append(bySpace[m.Space], m)
		}
	}

	var buckets [][]*Memory
	for _, list := range bySpace {
		if len(list) < 2 {
			continue
		}
		// Build inverted index on informative tokens to avoid O(N^2) on large stores.
		wordSets := make([]map[string]struct{}, len(list))
		posting := map[string][]int{}
		byThread := map[string][]int{}
		for i, m := range list {
			ws := WordSet(m.Title + " " + m.Body)
			wordSets[i] = ws
			for w := range ws {
				if len(posting[w]) < 64 { // ignore ultra-common stop tokens
					posting[w] = append(posting[w], i)
				}
			}
			if m.SourceThread != "" {
				byThread[m.SourceThread] = append(byThread[m.SourceThread], i)
			}
		}

		parent := make([]int, len(list))
		size := make([]int, len(list))
		for i := range parent {
			parent[i] = i
			size[i] = 1
		}
		var find func(int) int
		find = func(x int) int {
			for parent[x] != x {
				parent[x] = parent[parent[x]]
				x = parent[x]
			}
			return x
		}
		unite := func(a, b int) {
			ra, rb := find(a), find(b)
			if ra == rb || size[ra]+size[rb] > dreamBucketMax {
				return
			}
			if size[ra] < size[rb] {
				ra, rb = rb, ra
			}
			parent[rb] = ra
			size[ra] += size[rb]
		}

		for i := range list {
			// Compare only with candidate neighbors sharing tokens or source thread.
			cands := map[int]int{}
			for w := range wordSets[i] {
				for _, j := range posting[w] {
					if j > i {
						cands[j]++
					}
				}
			}
			for j, shared := range cands {
				if shared < dreamMinSharedWords && len(wordSets[i]) >= dreamMinSharedWords && len(wordSets[j]) >= dreamMinSharedWords {
					continue
				}
				if Jaccard(wordSets[i], wordSets[j]) >= dreamJaccardFloor {
					unite(i, j)
				}
			}
		}
		for _, idxs := range byThread {
			if len(idxs) >= 2 && len(idxs) <= 6 {
				for k := 1; k < len(idxs); k++ {
					if Jaccard(wordSets[idxs[0]], wordSets[idxs[k]]) >= 0.35 {
						unite(idxs[0], idxs[k])
					}
				}
			}
		}

		groups := map[int][]*Memory{}
		for i, m := range list {
			r := find(i)
			groups[r] = append(groups[r], m)
		}
		for _, g := range groups {
			if len(g) < 2 {
				continue
			}
			// Keep at least one non-fixed memory in the bucket.
			hasMutable := false
			for _, m := range g {
				if !m.Fixed {
					hasMutable = true
					break
				}
			}
			if hasMutable {
				buckets = append(buckets, g)
			}
		}
	}
	sort.Slice(buckets, func(i, j int) bool {
		return len(buckets[i]) > len(buckets[j])
	})
	return buckets
}

type dreamAction struct {
	KeepID    string   `json:"keep_id"`
	MergeIDs  []string `json:"merge_ids"`
	NewTitle  string   `json:"new_title,omitempty"`
	NewBody   string   `json:"new_body,omitempty"`
	ArchiveID string   `json:"archive_id,omitempty"`
	Reason    string   `json:"reason,omitempty"`
}

const dreamSystemPrompt = `You tidy a bucket of potentially overlapping memories within one space.
Return ONLY a JSON array of actions (or [] if all are distinct).
Each action either merges duplicates or archives an obsolete non-fixed memory:
- {"keep_id":"<id>", "merge_ids":["<id2>"], "new_title":"...", "new_body":"...", "reason":"..."}
- {"archive_id":"<id>", "reason":"..."}
Rules:
1. NEVER modify, merge away, or archive any memory marked [FIXED]. If merging with a [FIXED] memory, keep the [FIXED] memory as keep_id and leave its text unchanged.
2. Only merge items that truly state the same fact, rule, or procedure.`

// RunDream performs bucketed duplicate consolidation and stale superseded
// retention cleanup, recording every change into contextops UndoLog for one-click Undo.
// When complete is nil, runs deterministic high-similarity consolidation without calling an LLM.
func RunDream(
	ctx context.Context,
	modelOrGroup string,
	effort string,
	complete contextops.SideJobComplete,
	gate contextops.PrivacyGate,
	retentionDays int,
) (DreamResult, error) {
	if !dreamBusy.CompareAndSwap(false, true) {
		return DreamResult{}, errors.New("dream tidy is already running")
	}
	defer dreamBusy.Store(false)

	if retentionDays <= 0 {
		retentionDays = 30
	}
	if gate == nil {
		gate = contextops.DefaultPrivacyGate{}
	}

	all, err := All()
	if err != nil {
		return DreamResult{}, err
	}

	buckets := BucketAlike(all)
	res := DreamResult{BucketsScanned: len(buckets)}
	var undoSteps []contextops.UndoStep

	byID := map[string]*Memory{}
	for _, m := range all {
		byID[m.ID] = m
	}

	for _, bucket := range buckets {
		if ctx.Err() != nil {
			break
		}
		var actions []dreamAction
		if complete != nil {
			var sb strings.Builder
			for _, m := range bucket {
				tag := ""
				if m.Fixed {
					tag = " [FIXED]"
				}
				fmt.Fprintf(&sb, "- %s | %s | imp=%.2f | uses=%d%s | %s: %s\n",
					m.ID, m.Kind, m.Importance, m.Uses, tag, m.Title, strings.Join(strings.Fields(m.Body), " "))
			}
			cleanPrompt, restore, err := gate.Sanitize(ctx, sb.String(), contextops.SensitivityNormal, true)
			if err != nil {
				res.Errors = append(res.Errors, "privacy gate: "+err.Error())
			} else if reply, err := complete(ctx, modelOrGroup, effort, dreamSystemPrompt, cleanPrompt); err != nil {
				res.Errors = append(res.Errors, "model tidy: "+err.Error())
			} else {
				reply = restore(reply)
				s := strings.TrimSpace(reply)
				if a := strings.IndexByte(s, '['); a >= 0 {
					if b := strings.LastIndexByte(s, ']'); b > a {
						if jerr := json.Unmarshal([]byte(s[a:b+1]), &actions); jerr != nil {
							res.Errors = append(res.Errors, "parse tidy response: "+jerr.Error())
						}
					}
				}
			}
		} else {
			// Deterministic fallback: merge near-exact duplicates (Jaccard >= 0.80) keeping fixed/highest strength.
			sort.Slice(bucket, func(i, j int) bool {
				if bucket[i].Fixed != bucket[j].Fixed {
					return bucket[i].Fixed
				}
				if bucket[i].Strength != bucket[j].Strength {
					return bucket[i].Strength > bucket[j].Strength
				}
				return bucket[i].Updated.After(bucket[j].Updated)
			})
			keeper := bucket[0]
			kw := WordSet(keeper.Title + " " + keeper.Body)
			var dups []string
			for _, other := range bucket[1:] {
				if other.Fixed {
					res.SkippedFixed++
					continue
				}
				if Jaccard(kw, WordSet(other.Title+" "+other.Body)) >= 0.80 {
					dups = append(dups, other.ID)
				}
			}
			if len(dups) > 0 {
				actions = append(actions, dreamAction{
					KeepID:   keeper.ID,
					MergeIDs: dups,
					Reason:   "high-overlap duplicate merge",
				})
			}
		}

		for _, act := range actions {
			if act.ArchiveID != "" {
				m := byID[act.ArchiveID]
				if m == nil || m.Status != StatusActive {
					continue
				}
				if m.Fixed {
					res.SkippedFixed++
					continue
				}
				if n, err := SetStatus([]string{m.ID}, StatusArchived, false); err == nil && n > 0 {
					res.Archived += n
					undoSteps = append(undoSteps, contextops.UndoStep{
						Kind:       "memory_status",
						Target:     m.ID,
						PrevStatus: StatusActive,
						Summary:    "archived by dream: " + m.Title,
					})
				}
				continue
			}
			keeper := byID[act.KeepID]
			if keeper == nil || len(act.MergeIDs) == 0 {
				continue
			}
			for _, dupID := range act.MergeIDs {
				if dupID == keeper.ID {
					continue
				}
				dup := byID[dupID]
				if dup == nil || dup.Status != StatusActive {
					continue
				}
				if dup.Fixed {
					res.SkippedFixed++
					continue
				}
				// Never mutate a user-fixed keeper file on disk; only add a supersedes link
				// when keeper itself is machine-managed, and record it for full Undo.
				if !keeper.Fixed {
					if _, lerr := AddLink(keeper.ID, dup.ID, RelSupersedes, act.Reason); lerr == nil {
						undoSteps = append(undoSteps, contextops.UndoStep{
							Kind:       "memory_link",
							Target:     keeper.ID,
							PrevStatus: RelSupersedes,
							TrashKey:   dup.ID,
							Summary:    fmt.Sprintf("link %s -> %s", keeper.ID, dup.ID),
						})
					}
				}
				if n, err := SetStatus([]string{dup.ID}, StatusSuperseded, false); err == nil && n > 0 {
					res.Merged += n
					undoSteps = append(undoSteps, contextops.UndoStep{
						Kind:       "memory_status",
						Target:     dup.ID,
						PrevStatus: StatusActive,
						Summary:    fmt.Sprintf("merged into %s: %s", keeper.ID, dup.Title),
					})
				}
			}
		}
	}

	// Retention pass: archive old non-fixed superseded memories past retentionDays.
	cutoff := time.Now().Add(-time.Duration(retentionDays) * 24 * time.Hour)
	for _, m := range all {
		if m.Status != StatusSuperseded || m.Fixed {
			continue
		}
		if !m.Updated.IsZero() && m.Updated.Before(cutoff) {
			if n, err := SetStatus([]string{m.ID}, StatusArchived, false); err == nil && n > 0 {
				res.Archived += n
				undoSteps = append(undoSteps, contextops.UndoStep{
					Kind:       "memory_status",
					Target:     m.ID,
					PrevStatus: StatusSuperseded,
					Summary:    "retention archive: " + m.Title,
				})
			}
		}
	}

	if len(undoSteps) > 0 {
		rec, err := contextops.RecordUndo(contextops.UndoRecord{
			Scope: "organize",
			Title: fmt.Sprintf("Dream tidy: merged %d, archived %d", res.Merged, res.Archived),
			Steps: undoSteps,
		})
		if err == nil {
			res.UndoID = rec.ID
		}
	}
	res.FinishedAt = time.Now().UTC()
	return res, nil
}

// UndoDream restores every memory status changed in the referenced (or latest)
// Dream tidy run, leaving memories that the user edited since intact.
func UndoDream(undoID string) (contextops.UndoRecord, error) {
	rec, err := contextops.FindUndo(undoID, "organize")
	if err != nil {
		return contextops.UndoRecord{}, err
	}
	if rec.Undone {
		return rec, errors.New("that tidy run was already undone")
	}
	for i := len(rec.Steps) - 1; i >= 0; i-- {
		st := rec.Steps[i]
		switch st.Kind {
		case "memory_link":
			if st.Target != "" && st.TrashKey != "" && st.PrevStatus != "" {
				_ = RemoveLink(st.Target, st.TrashKey, st.PrevStatus, false)
			}
		case "memory_status":
			if !slices.Contains(ValidStatuses, st.PrevStatus) {
				continue
			}
			m, err := Get(st.Target)
			if err != nil {
				continue
			}
			// Never overwrite a user-fixed / hand-edited memory on Dream undo.
			if m.Fixed {
				continue
			}
			_, _ = SetStatus([]string{m.ID}, st.PrevStatus, false)
		}
	}
	if err := contextops.MarkUndone(rec.ID); err != nil {
		return rec, err
	}
	rec.Undone = true
	return rec, nil
}
