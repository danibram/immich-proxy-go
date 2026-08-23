// Package upload holds the spool used by chunked uploads: a client splits a
// large file into chunks small enough to pass a CDN body-size cap (Cloudflare
// free rejects >100 MB at the edge), the proxy writes each chunk to disk, and
// the completed file is streamed to Immich as one multipart request.
package upload

import (
	"crypto/rand"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sync"
	"time"
)

var (
	// ErrNotFound covers both "no such session" and "session belongs to a
	// different share key" — callers must answer 404 for both so a share key
	// cannot probe another share's session ids.
	ErrNotFound = errors.New("upload session not found")
	// ErrTooManySessions means the live-session cap is reached.
	ErrTooManySessions = errors.New("too many concurrent upload sessions")
	// ErrTooLarge means the declared size exceeds the configured maximum.
	ErrTooLarge = errors.New("declared size exceeds the chunked upload limit")
	// ErrChunkIndex means the chunk index is outside [0, TotalChunks).
	ErrChunkIndex = errors.New("chunk index out of range")
	// ErrChunkSize means a chunk's byte count does not match the size the
	// session declared for that index.
	ErrChunkSize = errors.New("chunk size mismatch")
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

// Session is one in-progress chunked upload. Fields are immutable after
// Create except lastActivity, which the Store guards.
type Session struct {
	ID          string
	ShareKey    string
	Meta        Meta
	ChunkSize   int64
	TotalChunks int
	Dir         string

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

// Options configures a Store. Zero values are replaced by the defaults.
type Options struct {
	Root        string
	ChunkSize   int64
	MaxSize     int64
	MaxSessions int
	TTL         time.Duration
}

// Store keeps live sessions in memory and their chunks on disk under Root.
// Nothing survives a restart: NewStore wipes Root, because a spooled chunk
// without its session entry can never be completed.
type Store struct {
	root        string
	chunkSize   int64
	maxSize     int64
	maxSessions int
	ttl         time.Duration

	mu       sync.Mutex
	sessions map[string]*Session
	stop     chan struct{}
	stopOnce sync.Once
}

// NewStore wipes and recreates the spool root.
func NewStore(opts Options) (*Store, error) {
	if opts.Root == "" || opts.ChunkSize <= 0 || opts.MaxSize <= 0 || opts.MaxSessions <= 0 || opts.TTL <= 0 {
		return nil, fmt.Errorf("upload store: root, chunk size, max size, session cap and TTL are all required")
	}
	if err := os.RemoveAll(opts.Root); err != nil {
		return nil, fmt.Errorf("upload store: failed to clear spool root: %w", err)
	}
	if err := os.MkdirAll(opts.Root, 0o700); err != nil {
		return nil, fmt.Errorf("upload store: failed to create spool root: %w", err)
	}
	return &Store{
		root:        opts.Root,
		chunkSize:   opts.ChunkSize,
		maxSize:     opts.MaxSize,
		maxSessions: opts.MaxSessions,
		ttl:         opts.TTL,
		sessions:    make(map[string]*Session),
		stop:        make(chan struct{}),
	}, nil
}

// Root is the spool directory holding one subdirectory per session.
func (s *Store) Root() string { return s.root }

// ChunkSize is the chunk size every session is created with.
func (s *Store) ChunkSize() int64 { return s.chunkSize }

// MaxSize is the largest declared file size a session may carry.
func (s *Store) MaxSize() int64 { return s.maxSize }

// Create registers a session bound to shareKey and creates its spool dir.
func (s *Store) Create(shareKey string, meta Meta) (*Session, error) {
	if meta.Size <= 0 || meta.Size > s.maxSize {
		return nil, ErrTooLarge
	}

	id, err := newSessionID()
	if err != nil {
		return nil, err
	}

	totalChunks := int((meta.Size + s.chunkSize - 1) / s.chunkSize)
	session := &Session{
		ID:          id,
		ShareKey:    shareKey,
		Meta:        meta,
		ChunkSize:   s.chunkSize,
		TotalChunks: totalChunks,
		Dir:         filepath.Join(s.root, id),
	}

	s.mu.Lock()
	if len(s.sessions) >= s.maxSessions {
		s.mu.Unlock()
		return nil, ErrTooManySessions
	}
	// Reserve the slot before touching the disk so two concurrent creates
	// cannot both pass the cap check.
	session.lastActivity = time.Now()
	s.sessions[id] = session
	s.mu.Unlock()

	if err := os.MkdirAll(session.Dir, 0o700); err != nil {
		s.Destroy(id)
		return nil, fmt.Errorf("upload store: failed to create session dir: %w", err)
	}
	return session, nil
}

// Get returns the session only when shareKey matches the one that created it.
func (s *Store) Get(shareKey, id string) (*Session, error) {
	s.mu.Lock()
	defer s.mu.Unlock()

	session, ok := s.sessions[id]
	if !ok || session.ShareKey != shareKey {
		return nil, ErrNotFound
	}
	session.lastActivity = time.Now()
	return session, nil
}

// Count is the number of live sessions.
func (s *Store) Count() int {
	s.mu.Lock()
	defer s.mu.Unlock()
	return len(s.sessions)
}

// WriteChunk stores at most the chunk's declared length from r. Writes land in
// a temp file and are renamed into place, so a re-PUT of the same index either
// fully replaces the chunk or leaves the previous one intact.
func (s *Store) WriteChunk(session *Session, index int, r io.Reader) error {
	if index < 0 || index >= session.TotalChunks {
		return ErrChunkIndex
	}
	expected := session.ChunkLen(index)

	temp, err := os.CreateTemp(session.Dir, fmt.Sprintf("%d.chunk.*", index))
	if err != nil {
		return fmt.Errorf("upload store: failed to create temp chunk: %w", err)
	}
	tempName := temp.Name()
	defer func() {
		temp.Close()
		os.Remove(tempName)
	}()

	// Read one byte past the expected length so an oversized chunk is caught
	// here instead of silently truncating the file.
	written, err := io.Copy(temp, io.LimitReader(r, expected+1))
	if err != nil {
		return err
	}
	if written != expected {
		return ErrChunkSize
	}
	if err := temp.Close(); err != nil {
		return fmt.Errorf("upload store: failed to flush chunk: %w", err)
	}
	if err := os.Rename(tempName, session.chunkPath(index)); err != nil {
		return fmt.Errorf("upload store: failed to commit chunk: %w", err)
	}

	s.mu.Lock()
	session.lastActivity = time.Now()
	s.mu.Unlock()
	return nil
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

// Destroy removes the session entry and its spool dir. Safe to call twice.
func (s *Store) Destroy(id string) {
	s.mu.Lock()
	session, ok := s.sessions[id]
	delete(s.sessions, id)
	s.mu.Unlock()

	if ok {
		os.RemoveAll(session.Dir)
	}
}

// Sweep destroys sessions idle for longer than the TTL and returns how many
// it removed.
func (s *Store) Sweep() int {
	cutoff := time.Now().Add(-s.ttl)

	s.mu.Lock()
	var stale []*Session
	for id, session := range s.sessions {
		if session.lastActivity.Before(cutoff) {
			stale = append(stale, session)
			delete(s.sessions, id)
		}
	}
	s.mu.Unlock()

	for _, session := range stale {
		os.RemoveAll(session.Dir)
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
	for id, session := range s.sessions {
		sessions = append(sessions, session)
		delete(s.sessions, id)
	}
	s.mu.Unlock()

	for _, session := range sessions {
		os.RemoveAll(session.Dir)
	}
}

// chunkReader concatenates chunk files, opening each one only when the
// previous is exhausted so a 2 GB upload never holds more than one fd.
type chunkReader struct {
	paths   []string
	current *os.File
	index   int
}

func (c *chunkReader) Read(p []byte) (int, error) {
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

func newSessionID() (string, error) {
	buf := make([]byte, 16)
	if _, err := rand.Read(buf); err != nil {
		return "", fmt.Errorf("upload store: failed to generate session id: %w", err)
	}
	return hex.EncodeToString(buf), nil
}
