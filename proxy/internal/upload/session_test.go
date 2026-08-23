package upload

import (
	"bytes"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sync"
	"testing"
	"time"
)

func newTestStore(t *testing.T, chunkSize, maxSize int64, maxSessions, maxPerShare int, ttl time.Duration) *Store {
	t.Helper()
	store, err := NewStore(Options{
		Root:        filepath.Join(t.TempDir(), "spool"),
		ChunkSize:   chunkSize,
		MaxSize:     maxSize,
		MaxSessions: maxSessions,
		MaxPerShare: maxPerShare,
		TTL:         ttl,
	})
	if err != nil {
		t.Fatalf("NewStore: %v", err)
	}
	t.Cleanup(store.Close)
	return store
}

func meta(size int64) Meta {
	return Meta{Name: "a.mp4", Size: size, ContentType: "video/mp4"}
}

func writeAll(t *testing.T, store *Store, session *Session, payload []byte) {
	t.Helper()
	for index := 0; index < session.TotalChunks; index++ {
		start := int64(index) * session.ChunkSize
		end := start + session.ChunkSize
		if end > int64(len(payload)) {
			end = int64(len(payload))
		}
		if err := store.WriteChunk(session, index, bytes.NewReader(payload[start:end])); err != nil {
			t.Fatalf("WriteChunk %d: %v", index, err)
		}
	}
}

func TestStoreRefusesNonEmptyForeignDir(t *testing.T) {
	root := filepath.Join(t.TempDir(), "spool")
	if err := os.MkdirAll(root, 0o700); err != nil {
		t.Fatal(err)
	}
	// A regular file the proxy did not create.
	if err := os.WriteFile(filepath.Join(root, "important.txt"), []byte("keep me"), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := NewStore(Options{Root: root, ChunkSize: 4, MaxSize: 1 << 20, MaxSessions: 2, TTL: time.Hour}); err == nil {
		t.Fatal("expected NewStore to refuse a non-empty foreign dir")
	}
	if _, err := os.Stat(filepath.Join(root, "important.txt")); err != nil {
		t.Fatalf("NewStore must not delete a foreign file: %v", err)
	}
}

func TestStoreEnsureReassemblesInOrder(t *testing.T) {
	store := newTestStore(t, 4, 1<<20, 5, 5, time.Hour)
	payload := []byte("0123456789")
	session, err := store.Ensure("share", "up-order12345", meta(int64(len(payload))))
	if err != nil {
		t.Fatal(err)
	}
	if session.TotalChunks != 3 {
		t.Fatalf("expected 3 chunks, got %d", session.TotalChunks)
	}
	writeAll(t, store, session, payload)
	if !store.Complete(session) {
		t.Fatal("expected the session complete")
	}
	if err := store.Verify(session); err != nil {
		t.Fatalf("Verify: %v", err)
	}
	reader := store.Open(session)
	defer reader.Close()
	got := new(bytes.Buffer)
	if _, err := got.ReadFrom(reader); err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(got.Bytes(), payload) {
		t.Fatalf("reassembled %q, want %q", got.Bytes(), payload)
	}
}

func TestStoreCapReservation(t *testing.T) {
	store := newTestStore(t, 4, 1<<20, 2, 2, time.Hour)
	if _, err := store.Ensure("s", "up-cap0000001", meta(10)); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Ensure("s", "up-cap0000002", meta(10)); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Ensure("s", "up-cap0000003", meta(10)); !errors.Is(err, ErrTooManySessions) {
		t.Fatalf("expected ErrTooManySessions at the instance cap, got %v", err)
	}
}

func TestStoreDiscardIfEmptyFreesSlot(t *testing.T) {
	store := newTestStore(t, 4, 1<<20, 5, 2, time.Hour)
	session, err := store.Ensure("share-a", "up-discard0001", meta(10))
	if err != nil {
		t.Fatal(err)
	}
	if store.Count() != 1 {
		t.Fatalf("expected 1 live session, got %d", store.Count())
	}
	// A session that never committed a chunk is discarded, its slot and dir freed.
	store.DiscardIfEmpty("share-a", "up-discard0001")
	if store.Count() != 0 {
		t.Fatalf("expected the empty session gone, got %d", store.Count())
	}
	if _, err := os.Stat(session.Dir); !os.IsNotExist(err) {
		t.Fatalf("expected the spool dir removed, stat err = %v", err)
	}
	// The per-share slot is free again: two fresh sessions fit under the cap of 2.
	if _, err := store.Ensure("share-a", "up-discard0002", meta(10)); err != nil {
		t.Fatalf("slot should be free: %v", err)
	}
	if _, err := store.Ensure("share-a", "up-discard0003", meta(10)); err != nil {
		t.Fatalf("slot should be free: %v", err)
	}
}

func TestStoreDiscardIfEmptyKeepsSessionWithCommittedChunk(t *testing.T) {
	store := newTestStore(t, 4, 1<<20, 5, 5, time.Hour)
	session, err := store.Ensure("s", "up-discard0004", meta(10))
	if err != nil {
		t.Fatal(err)
	}
	if err := store.WriteChunk(session, 0, bytes.NewReader([]byte("0123"))); err != nil {
		t.Fatal(err)
	}
	store.DiscardIfEmpty("s", "up-discard0004")
	if store.Count() != 1 {
		t.Fatalf("a session with a committed chunk must survive, got %d", store.Count())
	}
	if _, err := os.Stat(session.chunkPath(0)); err != nil {
		t.Fatalf("committed chunk must remain: %v", err)
	}
}

func TestStorePerShareCap(t *testing.T) {
	store := newTestStore(t, 4, 1<<20, 5, 2, time.Hour)
	if _, err := store.Ensure("share-a", "up-pershare01", meta(10)); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Ensure("share-a", "up-pershare02", meta(10)); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Ensure("share-a", "up-pershare03", meta(10)); !errors.Is(err, ErrTooManyForShare) {
		t.Fatalf("expected ErrTooManyForShare at the per-share cap, got %v", err)
	}
	// A different share still has room within the instance cap.
	if _, err := store.Ensure("share-b", "up-pershare04", meta(10)); err != nil {
		t.Fatalf("a different share must still get a slot: %v", err)
	}
}

func TestStoreRePutIsIdempotent(t *testing.T) {
	store := newTestStore(t, 4, 1<<20, 5, 5, time.Hour)
	session, _ := store.Ensure("s", "up-reput00001", meta(10))
	if err := store.WriteChunk(session, 0, bytes.NewReader([]byte("xxxx"))); err != nil {
		t.Fatal(err)
	}
	if err := store.WriteChunk(session, 0, bytes.NewReader([]byte("0123"))); err != nil {
		t.Fatal(err)
	}
	if store.CommittedBytes() != 4 {
		t.Fatalf("a re-PUT of the same index must not double-count: committed=%d", store.CommittedBytes())
	}
}

func TestStoreConcurrentSameIndexAccounting(t *testing.T) {
	store := newTestStore(t, 1<<16, 1<<20, 5, 5, time.Hour)
	session, _ := store.Ensure("s", "up-concurrent1", meta(1<<16))
	payload := bytes.Repeat([]byte("z"), 1<<16)

	// A blocking reader keeps the first writer in flight so the second collides.
	block := make(chan struct{})
	started := make(chan struct{})
	var firstErr, secondErr error
	var wg sync.WaitGroup
	wg.Add(2)
	go func() {
		defer wg.Done()
		firstErr = store.WriteChunk(session, 0, &gatedReader{data: payload, started: started, release: block})
	}()
	<-started
	go func() {
		defer wg.Done()
		secondErr = store.WriteChunk(session, 0, bytes.NewReader(payload))
	}()
	// Give the second writer time to hit the in-flight guard, then release.
	time.Sleep(20 * time.Millisecond)
	close(block)
	wg.Wait()

	if firstErr != nil {
		t.Fatalf("first writer: %v", firstErr)
	}
	if !errors.Is(secondErr, ErrChunkInFlight) {
		t.Fatalf("expected the second concurrent writer to be refused, got %v", secondErr)
	}
	if store.CommittedBytes() != 1<<16 {
		t.Fatalf("concurrent same-index writes must account one chunk, got %d", store.CommittedBytes())
	}
}

func TestStoreBudgetBounded(t *testing.T) {
	// Budget = maxSessions * maxSize = 2 * 8 = 16 bytes. One 8-byte session
	// fits; a second full one would exceed it, but the per-session cap already
	// bounds it, so drive the budget directly with two sessions.
	store := newTestStore(t, 8, 8, 2, 2, time.Hour)
	s1, _ := store.Ensure("s", "up-budget0001", meta(8))
	if err := store.WriteChunk(s1, 0, bytes.NewReader(bytes.Repeat([]byte("a"), 8))); err != nil {
		t.Fatal(err)
	}
	s2, _ := store.Ensure("s2", "up-budget0002", meta(8))
	if err := store.WriteChunk(s2, 0, bytes.NewReader(bytes.Repeat([]byte("b"), 8))); err != nil {
		t.Fatal(err)
	}
	if store.CommittedBytes() != 16 {
		t.Fatalf("expected 16 committed bytes, got %d", store.CommittedBytes())
	}
	// Budget is now full. Reserving more must fail.
	if err := store.reserveBudget(1); !errors.Is(err, ErrBudgetExceeded) {
		t.Fatalf("expected ErrBudgetExceeded when the budget is full, got %v", err)
	}
}

func TestStoreSweepRemovesSpoolAndAccounting(t *testing.T) {
	store := newTestStore(t, 4, 1<<20, 5, 5, 10*time.Millisecond)
	session, _ := store.Ensure("s", "up-sweep00001", meta(10))
	if err := store.WriteChunk(session, 0, bytes.NewReader([]byte("0123"))); err != nil {
		t.Fatal(err)
	}
	dir := session.Dir
	time.Sleep(15 * time.Millisecond)
	if swept := store.Sweep(); swept != 1 {
		t.Fatalf("expected 1 swept, got %d", swept)
	}
	if _, err := os.Stat(dir); !os.IsNotExist(err) {
		t.Fatalf("expected the spool dir removed, stat err = %v", err)
	}
	if store.CommittedBytes() != 0 {
		t.Fatalf("expected committed bytes released, got %d", store.CommittedBytes())
	}
}

// TestStoreDestroyRacingWriteLeavesNoOrphan drives the DELETE-vs-write race
// (M7). RemoveAll can hit ENOTEMPTY when a rename lands between its readdir and
// rmdir; removeAllRetry must still leave no dir behind.
func TestStoreDestroyRacingWriteLeavesNoOrphan(t *testing.T) {
	store := newTestStore(t, 4, 1<<20, 200, 200, time.Hour)
	var dirs []string
	for round := 0; round < 300; round++ {
		uploadID := fmt.Sprintf("up-orphan%06d", round)
		session, err := store.Ensure("s", uploadID, meta(10))
		if err != nil {
			t.Fatalf("Ensure: %v", err)
		}
		dirs = append(dirs, session.Dir)

		var wg sync.WaitGroup
		wg.Add(2)
		go func() {
			defer wg.Done()
			_ = store.WriteChunk(session, 1, bytes.NewReader([]byte("4567")))
		}()
		go func() {
			defer wg.Done()
			store.Destroy("s", uploadID)
		}()
		wg.Wait()
		// Whichever order they ran, Destroy (or a follow-up) must leave nothing.
		store.Destroy("s", uploadID)
	}
	store.Close()
	for _, dir := range dirs {
		if _, err := os.Stat(dir); !os.IsNotExist(err) {
			t.Fatalf("orphan spool dir survived: %s", dir)
		}
	}
	if store.Count() != 0 {
		t.Fatalf("expected no live sessions, got %d", store.Count())
	}
}

func TestStoreSealHidesFromSweepAndReclaims(t *testing.T) {
	store := newTestStore(t, 4, 1<<20, 5, 5, time.Millisecond)
	session, _ := store.Ensure("s", "up-seal000001", meta(10))
	writeAll(t, store, session, []byte("0123456789"))

	sealed, err := store.Seal("s", "up-seal000001")
	if err != nil {
		t.Fatalf("Seal: %v", err)
	}
	if store.Count() != 0 {
		t.Fatalf("a sealed session must leave the live map, got %d", store.Count())
	}
	// It is invisible to a sweep, even past the TTL.
	time.Sleep(5 * time.Millisecond)
	if swept := store.Sweep(); swept != 0 {
		t.Fatalf("a sealed session must not be swept, got %d", swept)
	}
	if _, err := os.Stat(sealed.Dir); err != nil {
		t.Fatalf("the sealed spool must survive until Reclaim: %v", err)
	}
	store.Reclaim(sealed)
	if _, err := os.Stat(sealed.Dir); !os.IsNotExist(err) {
		t.Fatalf("Reclaim must remove the spool, stat err = %v", err)
	}
	if store.CommittedBytes() != 0 {
		t.Fatalf("Reclaim must release the budget, got %d", store.CommittedBytes())
	}
}

func TestChunkReaderZeroLengthRead(t *testing.T) {
	store := newTestStore(t, 4, 1<<20, 5, 5, time.Hour)
	session, _ := store.Ensure("s", "up-zeroread01", meta(4))
	if err := store.WriteChunk(session, 0, bytes.NewReader([]byte("0123"))); err != nil {
		t.Fatal(err)
	}
	reader := store.Open(session)
	defer reader.Close()
	// A zero-length read must return (0, nil) immediately, not spin.
	n, err := reader.Read(nil)
	if n != 0 || err != nil {
		t.Fatalf("expected (0, nil) on a zero-length read, got (%d, %v)", n, err)
	}
}

// gatedReader delivers its data only after release is closed, signalling on
// started once Read is first entered. It lets a test hold one writer in flight.
type gatedReader struct {
	data    []byte
	off     int
	started chan struct{}
	release chan struct{}
	once    bool
}

func (g *gatedReader) Read(p []byte) (int, error) {
	if !g.once {
		g.once = true
		close(g.started)
		<-g.release
	}
	if g.off >= len(g.data) {
		return 0, io.EOF
	}
	n := copy(p, g.data[g.off:])
	g.off += n
	return n, nil
}
