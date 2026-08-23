// Package upload holds the spool used by chunked uploads: a client splits a
// large file into chunks small enough to pass a CDN body-size cap (Cloudflare
// free rejects >100 MB at the edge), the proxy writes each chunk to disk, and
// the completed file is streamed to Immich as one multipart request.
//
// A session is keyed by {shareKey, uploadId}. The uploadId is client-supplied
// and validated by the handler before it reaches this package; here it is only
// a map key and part of a spool subdir name, never path-joined raw.
package upload

import (
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sync"
	"time"

	"go.uber.org/zap"
)

var (
	// ErrNotFound covers "no such session" and "session belongs to a different
	// share key" — callers answer 404 for both so a share key cannot probe
	// another share's uploads.
	ErrNotFound = errors.New("upload session not found")
	// ErrTooManySessions means the instance-wide session cap is reached.
	ErrTooManySessions = errors.New("too many concurrent upload sessions")
	// ErrTooManyForShare means this share key already holds its session budget.
	ErrTooManyForShare = errors.New("too many concurrent uploads for this share")
	// ErrTooLarge means the declared size exceeds the configured maximum.
	ErrTooLarge = errors.New("declared size exceeds the chunked upload limit")
	// ErrMetaMismatch means a re-declared session disagrees with the live one.
	ErrMetaMismatch = errors.New("upload session metadata mismatch")
	// ErrChunkIndex means the chunk index is outside [0, TotalChunks).
	ErrChunkIndex = errors.New("chunk index out of range")
	// ErrChunkSize means a chunk's byte count does not match the size declared
	// for that index.
	ErrChunkSize = errors.New("chunk size mismatch")
	// ErrChunkInFlight means another request is already writing this index.
	ErrChunkInFlight = errors.New("chunk already being written")
	// ErrChunkBody means the request body failed while the chunk was read
	// (client reset, truncated stream). A client error, not a server fault.
	ErrChunkBody = errors.New("failed to read chunk body")
	// ErrBudgetExceeded means committing this chunk would push spooled bytes
	// past the instance budget.
	ErrBudgetExceeded = errors.New("spool budget exceeded")
	// ErrIncomplete means at least one chunk is missing at completion time.
	ErrIncomplete = errors.New("upload session is missing chunks")
)

// Meta is the client-declared description of the file being uploaded.
type Meta struct {
	Name           string
	Size           int64
	Checksum       string
	ContentType    string
	FileCreatedAt  string
	FileModifiedAt string
}

// Session is one in-progress chunked upload.
type Session struct {
	ShareKey    string
	UploadID    string
	Meta        Meta
	ChunkSize   int64
	TotalChunks int
	Dir         string

	// mu guards the mutable per-session state below.
	mu           sync.Mutex
	received     map[int]int64
	inflight     map[int]struct{}
	sealed       bool
	lastActivity time.Time
}

// ChunkLen is the exact byte count expected for the chunk at index. Every
// chunk but the last is ChunkSize; the last carries the remainder.
func (s *Session) ChunkLen(index int) int64 {
	if index < 0 || index >= s.TotalChunks {
		return 0
	}
	if index == s.TotalChunks-1 {
		return s.Meta.Size - int64(s.TotalChunks-1)*s.ChunkSize
	}
	return s.ChunkSize
}

func (s *Session) chunkPath(index int) string {
	return filepath.Join(s.Dir, fmt.Sprintf("%d.chunk", index))
}

// receivedBytes returns the total committed size across chunks.
func (s *Session) receivedBytes() int64 {
	s.mu.Lock()
	defer s.mu.Unlock()
	var total int64
	for _, n := range s.received {
		total += n
	}
	return total
}

// Options configures a Store. Zero values are replaced by the defaults.
type Options struct {
	Root        string
	ChunkSize   int64
	MaxSize     int64
	MaxSessions int
	MaxPerShare int
	TTL         time.Duration
	Logger      *zap.Logger
}

// Store keeps live sessions in memory and their chunks on disk under Root.
// Nothing survives a restart: NewStore clears Root, because a spooled chunk
// without its session entry can never be completed.
type Store struct {
	root        string
	chunkSize   int64
	maxSize     int64
	maxSessions int
	maxPerShare int
	budget      int64
	ttl         time.Duration
	logger      *zap.Logger

	mu             sync.Mutex
	sessions       map[string]*Session
	perShare       map[string]int
	committedBytes int64
	stop           chan struct{}
	stopOnce       sync.Once
}

func mapKey(shareKey, uploadID string) string {
	return shareKey + "\x00" + uploadID
}

// spoolDirName is unique per session instance. The share key is hashed so its
// raw bytes never touch the filesystem; the uploadId is already restricted to a
// safe charset by the handler; a random suffix keeps a re-created session (same
// share + uploadId after a seal) from ever sharing a dir with an in-flight
// forward. Failure to read randomness falls back to a timestamp, still unique
// enough within one process.
func spoolDirName(shareKey, uploadID string) string {
	sum := sha256.Sum256([]byte(shareKey))
	suffix := make([]byte, 8)
	if _, err := rand.Read(suffix); err != nil {
		return fmt.Sprintf("%s-%s-%d", hex.EncodeToString(sum[:8]), uploadID, time.Now().UnixNano())
	}
	return hex.EncodeToString(sum[:8]) + "-" + uploadID + "-" + hex.EncodeToString(suffix)
}

// NewStore clears and recreates the spool root. It refuses a non-empty
// pre-existing directory it did not create, so pointing the spool at a
// populated path fails loudly instead of wiping it.
func NewStore(opts Options) (*Store, error) {
	if opts.Root == "" || opts.ChunkSize <= 0 || opts.MaxSize <= 0 || opts.MaxSessions <= 0 || opts.TTL <= 0 {
		return nil, fmt.Errorf("upload store: root, chunk size, max size, session cap and TTL are all required")
	}

	if err := prepareSpoolRoot(opts.Root); err != nil {
		return nil, err
	}

	maxPerShare := opts.MaxPerShare
	if maxPerShare <= 0 {
		maxPerShare = opts.MaxSessions/2 + 1
	}
	if maxPerShare > opts.MaxSessions {
		maxPerShare = opts.MaxSessions
	}

	logger := opts.Logger
	if logger == nil {
		logger = zap.NewNop()
	}

	return &Store{
		root:        opts.Root,
		chunkSize:   opts.ChunkSize,
		maxSize:     opts.MaxSize,
		maxSessions: opts.MaxSessions,
		maxPerShare: maxPerShare,
		// Budget bounds spooled bytes to the documented worst case
		// (sessions * max file). It backstops the per-index inflight guard so
		// disk use is bounded even under many concurrent sessions.
		budget:   int64(opts.MaxSessions) * opts.MaxSize,
		ttl:      opts.TTL,
		logger:   logger,
		sessions: make(map[string]*Session),
		perShare: make(map[string]int),
		stop:     make(chan struct{}),
	}, nil
}

// prepareSpoolRoot removes a spool root the proxy owns (a dir holding only
// chunk subdirs or nothing) and recreates it. A non-empty dir with foreign
// contents is refused rather than deleted.
func prepareSpoolRoot(root string) error {
	entries, err := os.ReadDir(root)
	switch {
	case err == nil:
		if !dirLooksLikeSpool(entries) {
			return fmt.Errorf("upload store: refusing to use non-empty spool dir %q it did not create", root)
		}
		if err := os.RemoveAll(root); err != nil {
			return fmt.Errorf("upload store: failed to clear spool root: %w", err)
		}
	case errors.Is(err, os.ErrNotExist):
		// Fresh path, created below.
	default:
		return fmt.Errorf("upload store: failed to inspect spool root: %w", err)
	}

	if err := os.MkdirAll(root, 0o700); err != nil {
		return fmt.Errorf("upload store: failed to create spool root: %w", err)
	}
	return nil
}

// dirLooksLikeSpool reports whether every child is a directory (a prior run's
// per-session spool dirs). Any regular file means the path holds something the
// proxy did not put there.
func dirLooksLikeSpool(entries []os.DirEntry) bool {
	for _, entry := range entries {
		if !entry.IsDir() {
			return false
		}
	}
	return true
}

// Root is the spool directory holding one subdirectory per session.
func (s *Store) Root() string { return s.root }

// ChunkSize is the chunk size every session is created with.
func (s *Store) ChunkSize() int64 { return s.chunkSize }

// MaxSize is the largest declared file size a session may carry.
func (s *Store) MaxSize() int64 { return s.maxSize }

// Ensure returns the session for {shareKey, uploadId}, creating it on first
// use. A create reserves the cap slot before touching disk so two concurrent
// creates cannot both pass the cap. A repeat call for a live session returns
// it, rejecting a size that disagrees with the original declaration.
func (s *Store) Ensure(shareKey, uploadID string, meta Meta) (*Session, error) {
	if meta.Size <= 0 || meta.Size > s.maxSize {
		return nil, ErrTooLarge
	}
	key := mapKey(shareKey, uploadID)

	s.mu.Lock()
	if existing, ok := s.sessions[key]; ok {
		s.mu.Unlock()
		if existing.Meta.Size != meta.Size {
			return nil, ErrMetaMismatch
		}
		return existing, nil
	}
	if len(s.sessions) >= s.maxSessions {
		s.mu.Unlock()
		return nil, ErrTooManySessions
	}
	if s.perShare[shareKey] >= s.maxPerShare {
		s.mu.Unlock()
		return nil, ErrTooManyForShare
	}

	totalChunks := int((meta.Size + s.chunkSize - 1) / s.chunkSize)
	session := &Session{
		ShareKey:     shareKey,
		UploadID:     uploadID,
		Meta:         meta,
		ChunkSize:    s.chunkSize,
		TotalChunks:  totalChunks,
		Dir:          filepath.Join(s.root, spoolDirName(shareKey, uploadID)),
		received:     make(map[int]int64),
		inflight:     make(map[int]struct{}),
		lastActivity: time.Now(),
	}
	s.sessions[key] = session
	s.perShare[shareKey]++
	s.mu.Unlock()

	if err := os.MkdirAll(session.Dir, 0o700); err != nil {
		s.Destroy(shareKey, uploadID)
		return nil, fmt.Errorf("upload store: failed to create session dir: %w", err)
	}
	return session, nil
}

// Get returns the session only when shareKey matches the one that created it.
// It never refreshes lastActivity: an idle session must not be kept alive by a
// bare lookup or a request that then fails validation.
func (s *Store) Get(shareKey, uploadID string) (*Session, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	session, ok := s.sessions[mapKey(shareKey, uploadID)]
	if !ok {
		return nil, ErrNotFound
	}
	return session, nil
}

// Count is the number of live sessions.
func (s *Store) Count() int {
	s.mu.Lock()
	defer s.mu.Unlock()
	return len(s.sessions)
}

// CommittedBytes is the total spooled bytes across live sessions. For tests.
func (s *Store) CommittedBytes() int64 {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.committedBytes
}

// WriteChunk stores the chunk at index. Writes land in a temp file and are
// renamed into place, so a re-PUT either fully replaces the chunk or leaves the
// previous one intact. Concurrent writes to the same index are refused, and the
// committed bytes are held against the instance budget.
func (s *Store) WriteChunk(session *Session, index int, r io.Reader) error {
	if index < 0 || index >= session.TotalChunks {
		return ErrChunkIndex
	}
	expected := session.ChunkLen(index)

	session.mu.Lock()
	if session.sealed {
		session.mu.Unlock()
		return ErrNotFound
	}
	if _, busy := session.inflight[index]; busy {
		session.mu.Unlock()
		return ErrChunkInFlight
	}
	prev := session.received[index]
	session.inflight[index] = struct{}{}
	session.mu.Unlock()

	releaseInflight := func() {
		session.mu.Lock()
		delete(session.inflight, index)
		session.mu.Unlock()
	}

	delta := expected - prev
	if err := s.reserveBudget(delta); err != nil {
		releaseInflight()
		return err
	}

	temp, err := os.CreateTemp(session.Dir, fmt.Sprintf("%d.chunk.*", index))
	if err != nil {
		s.releaseBudget(delta)
		releaseInflight()
		return fmt.Errorf("upload store: failed to create temp chunk: %w", err)
	}
	tempName := temp.Name()

	written, copyErr := io.Copy(temp, io.LimitReader(r, expected+1))
	if closeErr := temp.Close(); closeErr != nil && copyErr == nil {
		copyErr = closeErr
	}

	fail := func(err error) error {
		os.Remove(tempName)
		s.releaseBudget(delta)
		releaseInflight()
		return err
	}

	if copyErr != nil {
		return fail(fmt.Errorf("%w: %v", ErrChunkBody, copyErr))
	}
	if written != expected {
		return fail(ErrChunkSize)
	}

	session.mu.Lock()
	if session.sealed {
		// The session was sealed for completion while this body streamed in;
		// the completing goroutine owns the dir now, so drop this write.
		session.mu.Unlock()
		return fail(ErrNotFound)
	}
	if err := os.Rename(tempName, session.chunkPath(index)); err != nil {
		session.mu.Unlock()
		return fail(fmt.Errorf("upload store: failed to commit chunk: %w", err))
	}
	session.received[index] = expected
	session.lastActivity = time.Now()
	delete(session.inflight, index)
	session.mu.Unlock()
	return nil
}

// Complete reports whether every chunk of the session is committed.
func (s *Store) Complete(session *Session) bool {
	return session.receivedBytes() == session.Meta.Size
}

func (s *Store) reserveBudget(delta int64) error {
	if delta <= 0 {
		return nil
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.committedBytes+delta > s.budget {
		return ErrBudgetExceeded
	}
	s.committedBytes += delta
	return nil
}

func (s *Store) releaseBudget(delta int64) {
	if delta <= 0 {
		return
	}
	s.mu.Lock()
	s.committedBytes -= delta
	if s.committedBytes < 0 {
		s.committedBytes = 0
	}
	s.mu.Unlock()
}

// Verify reports whether every chunk is on disk with the exact declared size.
func (s *Store) Verify(session *Session) error {
	var total int64
	for index := 0; index < session.TotalChunks; index++ {
		info, err := os.Stat(session.chunkPath(index))
		if err != nil {
			return ErrIncomplete
		}
		if info.Size() != session.ChunkLen(index) {
			return ErrChunkSize
		}
		total += info.Size()
	}
	if total != session.Meta.Size {
		return ErrChunkSize
	}
	return nil
}

// Open streams the session's chunks in index order as one reader.
func (s *Store) Open(session *Session) io.ReadCloser {
	paths := make([]string, session.TotalChunks)
	for index := range paths {
		paths[index] = session.chunkPath(index)
	}
	return &chunkReader{paths: paths}
}

// Seal removes the session from the live map and marks it sealed, handing its
// spool to the caller. A concurrent WriteChunk sees the sealed flag and drops
// its write; Sweep and Destroy can no longer reach it. The caller MUST call
// Reclaim when done to free the spool and the budget.
func (s *Store) Seal(shareKey, uploadID string) (*Session, error) {
	s.mu.Lock()
	key := mapKey(shareKey, uploadID)
	session, ok := s.sessions[key]
	if !ok {
		s.mu.Unlock()
		return nil, ErrNotFound
	}
	delete(s.sessions, key)
	s.decPerShareLocked(shareKey)
	s.mu.Unlock()

	session.mu.Lock()
	session.sealed = true
	session.mu.Unlock()
	return session, nil
}

// Reclaim frees a sealed session's spool dir and releases its budget.
func (s *Store) Reclaim(session *Session) {
	total := session.receivedBytes()
	if err := removeAllRetry(session.Dir); err != nil {
		s.logger.Warn("failed to remove sealed spool dir",
			zap.String("dir", session.Dir), zap.Error(err))
	}
	s.releaseBudget(total)
}

// Destroy removes the session entry and its spool dir. Safe to call twice.
func (s *Store) Destroy(shareKey, uploadID string) {
	s.mu.Lock()
	key := mapKey(shareKey, uploadID)
	session, ok := s.sessions[key]
	if ok {
		delete(s.sessions, key)
		s.decPerShareLocked(shareKey)
	}
	s.mu.Unlock()

	if !ok {
		return
	}
	total := session.receivedBytes()
	if err := removeAllRetry(session.Dir); err != nil {
		s.logger.Warn("failed to remove spool dir on destroy",
			zap.String("dir", session.Dir), zap.Error(err))
	}
	s.releaseBudget(total)
}

// DiscardIfEmpty removes a session that holds no committed chunk and has no
// write in flight, so a first chunk that fails after the session was created
// frees its slot at once instead of squatting it until the TTL sweep. A session
// another request still writes (inflight set), one that already committed a
// chunk, or a sealed one is left untouched. Safe to call on any WriteChunk
// failure: it is a no-op unless the session is genuinely empty.
func (s *Store) DiscardIfEmpty(shareKey, uploadID string) {
	s.mu.Lock()
	key := mapKey(shareKey, uploadID)
	session, ok := s.sessions[key]
	if !ok {
		s.mu.Unlock()
		return
	}
	// No goroutine acquires session.mu then s.mu, so taking session.mu while
	// holding s.mu here cannot deadlock, and holding s.mu across the check keeps
	// a concurrent WriteChunk from adding an inflight entry between the check and
	// the delete.
	session.mu.Lock()
	empty := !session.sealed && len(session.received) == 0 && len(session.inflight) == 0
	session.mu.Unlock()
	if !empty {
		s.mu.Unlock()
		return
	}
	delete(s.sessions, key)
	s.decPerShareLocked(shareKey)
	s.mu.Unlock()

	if err := removeAllRetry(session.Dir); err != nil {
		s.logger.Warn("failed to remove empty spool dir",
			zap.String("dir", session.Dir), zap.Error(err))
	}
}

func (s *Store) decPerShareLocked(shareKey string) {
	if s.perShare[shareKey] <= 1 {
		delete(s.perShare, shareKey)
		return
	}
	s.perShare[shareKey]--
}

// Sweep destroys sessions idle for longer than the TTL and returns how many it
// removed. Sealed sessions are already out of the map, so a session being
// forwarded to Immich is never swept.
func (s *Store) Sweep() int {
	cutoff := time.Now().Add(-s.ttl)

	s.mu.Lock()
	var stale []*Session
	for key, session := range s.sessions {
		session.mu.Lock()
		idle := session.lastActivity.Before(cutoff)
		session.mu.Unlock()
		if idle {
			stale = append(stale, session)
			delete(s.sessions, key)
			s.decPerShareLocked(session.ShareKey)
		}
	}
	s.mu.Unlock()

	for _, session := range stale {
		total := session.receivedBytes()
		if err := removeAllRetry(session.Dir); err != nil {
			s.logger.Warn("failed to remove idle spool dir",
				zap.String("dir", session.Dir), zap.Error(err))
		}
		s.releaseBudget(total)
	}
	return len(stale)
}

// StartGC sweeps on a ticker until Close. Returns immediately.
func (s *Store) StartGC(interval time.Duration) {
	if interval <= 0 {
		return
	}
	go func() {
		ticker := time.NewTicker(interval)
		defer ticker.Stop()
		for {
			select {
			case <-s.stop:
				return
			case <-ticker.C:
				s.Sweep()
			}
		}
	}()
}

// Close stops the GC ticker and drops every live session's spool.
func (s *Store) Close() {
	s.stopOnce.Do(func() { close(s.stop) })

	s.mu.Lock()
	sessions := make([]*Session, 0, len(s.sessions))
	for key, session := range s.sessions {
		sessions = append(sessions, session)
		delete(s.sessions, key)
	}
	s.perShare = make(map[string]int)
	s.committedBytes = 0
	s.mu.Unlock()

	for _, session := range sessions {
		if err := removeAllRetry(session.Dir); err != nil {
			s.logger.Warn("failed to remove spool dir on close",
				zap.String("dir", session.Dir), zap.Error(err))
		}
	}
}

// removeAllRetry deletes dir, retrying a few times when a concurrent rename
// lands between RemoveAll's readdir and rmdir (ENOTEMPTY). Returns the last
// error if the dir is still present.
func removeAllRetry(dir string) error {
	var err error
	for attempt := 0; attempt < 5; attempt++ {
		if err = os.RemoveAll(dir); err == nil {
			if _, statErr := os.Stat(dir); os.IsNotExist(statErr) {
				return nil
			}
		}
		time.Sleep(5 * time.Millisecond)
	}
	if _, statErr := os.Stat(dir); os.IsNotExist(statErr) {
		return nil
	}
	if err == nil {
		err = fmt.Errorf("upload store: spool dir %q still present after retries", dir)
	}
	return err
}

// chunkReader concatenates chunk files, opening each one only when the previous
// is exhausted so a large upload never holds more than one fd.
type chunkReader struct {
	paths   []string
	current *os.File
	index   int
}

func (c *chunkReader) Read(p []byte) (int, error) {
	if len(p) == 0 {
		return 0, nil
	}
	for {
		if c.current == nil {
			if c.index >= len(c.paths) {
				return 0, io.EOF
			}
			file, err := os.Open(c.paths[c.index])
			if err != nil {
				return 0, err
			}
			c.current = file
			c.index++
		}
		n, err := c.current.Read(p)
		if n > 0 {
			return n, nil
		}
		if err == io.EOF {
			c.current.Close()
			c.current = nil
			continue
		}
		if err != nil {
			return 0, err
		}
	}
}

func (c *chunkReader) Close() error {
	if c.current != nil {
		err := c.current.Close()
		c.current = nil
		return err
	}
	return nil
}
