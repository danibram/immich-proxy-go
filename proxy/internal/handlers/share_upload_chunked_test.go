package handlers

import (
	"bytes"
	"crypto/sha1"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/danibram/immich-proxy-go/internal/config"
	"github.com/danibram/immich-proxy-go/internal/immich"
	"github.com/danibram/immich-proxy-go/internal/middleware"
	"github.com/danibram/immich-proxy-go/internal/upload"
	"github.com/go-chi/chi/v5"
	"go.uber.org/zap"
	"go.uber.org/zap/zaptest/observer"
)

// chunkedMockImmich stands in for the upstream during chunked uploads. It
// records what the reassembled multipart body actually carried, which is the
// only way to prove the spool was stitched back in the right order and that no
// smuggled bytes reached the stored asset.
type chunkedMockImmich struct {
	allowUpload bool
	duplicate   bool

	uploadCalls atomic.Int32

	// beforeUpload runs when POST /api/assets arrives, before the body is read.
	// A test uses it to race a write against the in-flight forward.
	beforeUpload func()

	mu             sync.Mutex
	filename       string
	partContent    []byte
	partType       string
	rawPartHeader  []byte
	fields         map[string]string
	uploadChecksum string
}

func (m *chunkedMockImmich) server(t *testing.T) *httptest.Server {
	t.Helper()
	now := time.Now()

	return httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case r.URL.Path == "/api/shared-links/login" && r.Method == http.MethodPost:
			w.WriteHeader(http.StatusUnauthorized) // v3-looking server: no album add

		case r.URL.Path == "/api/shared-links/me":
			link := immich.SharedLink{
				ID:          testLinkID1,
				Key:         "valid-key",
				Type:        "ALBUM",
				AllowUpload: m.allowUpload,
				CreatedAt:   now,
				Album: &immich.Album{
					ID:        testAlbumID1,
					AlbumName: "Upload Album",
					CreatedAt: now,
					UpdatedAt: now,
				},
			}
			w.Header().Set("Content-Type", "application/json")
			json.NewEncoder(w).Encode(link)

		case r.URL.Path == "/api/assets" && r.Method == http.MethodPost:
			m.uploadCalls.Add(1)
			if m.beforeUpload != nil {
				m.beforeUpload()
			}
			// Read the raw body so a smuggled part header (CRLF injection) would
			// be visible even though ParseMultipartForm would hide it.
			raw, _ := io.ReadAll(r.Body)
			m.mu.Lock()
			m.rawPartHeader = raw
			m.mu.Unlock()

			r.Body = io.NopCloser(bytes.NewReader(raw))
			if err := r.ParseMultipartForm(8 << 20); err != nil {
				w.WriteHeader(http.StatusBadRequest)
				return
			}
			m.mu.Lock()
			m.uploadChecksum = r.Header.Get("x-immich-checksum")
			m.fields = map[string]string{}
			for key, values := range r.MultipartForm.Value {
				if len(values) > 0 {
					m.fields[key] = values[0]
				}
			}
			if files := r.MultipartForm.File["assetData"]; len(files) > 0 {
				m.filename = files[0].Filename
				m.partType = files[0].Header.Get("Content-Type")
				if file, err := files[0].Open(); err == nil {
					m.partContent, _ = io.ReadAll(file)
					file.Close()
				}
			}
			m.mu.Unlock()

			w.Header().Set("Content-Type", "application/json")
			if m.duplicate {
				w.WriteHeader(http.StatusOK)
				json.NewEncoder(w).Encode(map[string]string{"status": "duplicate", "id": knownDuplicateID})
				return
			}
			w.WriteHeader(http.StatusCreated)
			json.NewEncoder(w).Encode(immich.UploadResponse{ID: testAssetID1})

		default:
			w.WriteHeader(http.StatusNotFound)
		}
	}))
}

func (m *chunkedMockImmich) received() (string, []byte, string, map[string]string, string) {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.filename, m.partContent, m.partType, m.fields, m.uploadChecksum
}

// newChunkedStore builds a spool with byte-level chunk sizes; config only
// exposes megabytes, which no test wants to move around.
func newChunkedStore(t *testing.T, chunkSize, maxSize int64, maxSessions, maxPerShare int, ttl time.Duration) *upload.Store {
	t.Helper()
	store, err := upload.NewStore(upload.Options{
		Root:        filepath.Join(t.TempDir(), "spool"),
		ChunkSize:   chunkSize,
		MaxSize:     maxSize,
		MaxSessions: maxSessions,
		MaxPerShare: maxPerShare,
		TTL:         ttl,
	})
	if err != nil {
		t.Fatalf("failed to build upload store: %v", err)
	}
	t.Cleanup(store.Close)
	return store
}

// setupChunkedHandler routes the chunked endpoint against store. A nil store is
// the "chunked_upload_enabled: false" shape.
func setupChunkedHandler(t *testing.T, mockServer *httptest.Server, store *upload.Store) (*chi.Mux, *observer.ObservedLogs) {
	t.Helper()
	testSecret := "test-secret-key-12345"

	client := immich.NewClient(mockServer.URL)
	cfg := &config.Config{Security: config.SecurityConfig{MaxUploadSize: 100}}
	core, logs := observer.New(zap.DebugLevel)

	middleware.CookieSecret = []byte(testSecret)
	handler := NewShareHandler(client, cfg, zap.New(core), testSecret)
	handler.uploadSessions = store

	r := chi.NewRouter()
	r.Route("/api/share/{key}", func(r chi.Router) {
		r.Use(middleware.ExtractShareKey)
		r.Post("/upload", handler.UploadChunk)
		r.Delete("/upload/{uploadID}", handler.AbortUpload)
	})
	return r, logs
}

func sha1Hex(payload []byte) string {
	sum := sha1.Sum(payload)
	return hex.EncodeToString(sum[:])
}

// chunkMeta carries the first-chunk headers that establish the file.
type chunkMeta struct {
	name        string
	contentType string
	checksum    string
}

func defaultMeta(name, checksum string) *chunkMeta {
	return &chunkMeta{name: name, contentType: "video/mp4", checksum: checksum}
}

// sendChunk posts one chunk. When meta is non-nil the first-chunk headers are
// attached; a nil meta is a follow-on chunk.
func sendChunk(t *testing.T, router *chi.Mux, key, uploadID string, start int64, payload []byte, total int64, meta *chunkMeta) *httptest.ResponseRecorder {
	t.Helper()
	end := start + int64(len(payload)) - 1
	req := httptest.NewRequest(http.MethodPost, "/api/share/"+key+"/upload", bytes.NewReader(payload))
	req.Header.Set("X-Upload-Id", uploadID)
	req.Header.Set("Content-Range", fmt.Sprintf("bytes %d-%d/%d", start, end, total))
	req.ContentLength = int64(len(payload))
	if meta != nil {
		if meta.name != "" {
			req.Header.Set("X-Upload-Filename", meta.name)
		}
		req.Header.Set("X-Upload-Content-Type", meta.contentType)
		if meta.checksum != "" {
			req.Header.Set("X-Upload-Checksum", meta.checksum)
		}
		req.Header.Set("X-Upload-Created-At", "2026-08-22T10:00:00Z")
		req.Header.Set("X-Upload-Modified-At", "2026-08-22T10:00:00Z")
	}
	rec := httptest.NewRecorder()
	router.ServeHTTP(rec, req)
	return rec
}

// uploadFile splits payload into chunkSize pieces and posts them in order,
// returning the final chunk's response (Immich's verdict).
func uploadFile(t *testing.T, router *chi.Mux, key, uploadID string, payload []byte, chunkSize int, meta *chunkMeta) *httptest.ResponseRecorder {
	t.Helper()
	total := int64(len(payload))
	var last *httptest.ResponseRecorder
	for start := 0; start < len(payload); start += chunkSize {
		end := start + chunkSize
		if end > len(payload) {
			end = len(payload)
		}
		var m *chunkMeta
		if start == 0 {
			m = meta
		}
		last = sendChunk(t, router, key, uploadID, int64(start), payload[start:end], total, m)
		if end < len(payload) && last.Code != http.StatusNoContent {
			t.Fatalf("non-final chunk at %d: expected 204, got %d: %s", start, last.Code, last.Body.String())
		}
	}
	return last
}

func TestChunkedUploadLifecycle(t *testing.T) {
	payload := []byte("0123456789")
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	rec := uploadFile(t, router, "valid-key", "upload-abc123", payload, 4, defaultMeta("holiday.mp4", sha1Hex(payload)))
	if rec.Code != http.StatusCreated {
		t.Fatalf("expected 201 on the completing chunk, got %d: %s", rec.Code, rec.Body.String())
	}

	filename, content, partType, fields, checksum := mock.received()
	if filename != "holiday.mp4" {
		t.Fatalf("expected the declared filename upstream, got %q", filename)
	}
	if !bytes.Equal(content, payload) {
		t.Fatalf("expected the reassembled file %q, got %q", payload, content)
	}
	if partType != "video/mp4" {
		t.Fatalf("expected the declared content type on the part, got %q", partType)
	}
	if fields["deviceId"] != "web" {
		t.Fatalf("expected deviceId=web, got %q", fields["deviceId"])
	}
	if fields["fileCreatedAt"] != "2026-08-22T10:00:00Z" || fields["fileModifiedAt"] != "2026-08-22T10:00:00Z" {
		t.Fatalf("expected the declared timestamps upstream, got %+v", fields)
	}
	if !strings.HasSuffix(fields["deviceAssetId"], "holiday.mp4") {
		t.Fatalf("expected deviceAssetId to carry the filename, got %q", fields["deviceAssetId"])
	}
	if checksum != sha1Hex(payload) {
		t.Fatalf("expected the checksum forwarded to Immich, got %q", checksum)
	}
	if store.Count() != 0 {
		t.Fatalf("expected the session destroyed after success, %d still live", store.Count())
	}
	if store.CommittedBytes() != 0 {
		t.Fatalf("expected committed bytes back to 0 after success, got %d", store.CommittedBytes())
	}
}

func TestChunkedUploadRejectsWrongChunkSize(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	// Establish the session with a valid first chunk (size 10 -> 3 chunks).
	if rec := sendChunk(t, router, "valid-key", "up-sizecheck", 0, []byte("0123"), 10, defaultMeta("a.mp4", "")); rec.Code != http.StatusNoContent {
		t.Fatalf("expected 204 establishing the session, got %d: %s", rec.Code, rec.Body.String())
	}

	cases := []struct {
		name    string
		start   int64
		payload []byte
		status  int
	}{
		{name: "short middle chunk", start: 4, payload: []byte("45"), status: http.StatusBadRequest},
		{name: "long middle chunk", start: 4, payload: []byte("456789"), status: http.StatusBadRequest},
		{name: "misaligned start", start: 5, payload: []byte("567"), status: http.StatusBadRequest},
		{name: "past the last byte", start: 12, payload: []byte("xx"), status: http.StatusBadRequest},
		{name: "exact middle chunk", start: 4, payload: []byte("4567"), status: http.StatusNoContent},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			rec := sendChunk(t, router, "valid-key", "up-sizecheck", tc.start, tc.payload, 10, nil)
			if rec.Code != tc.status {
				t.Fatalf("expected %d, got %d: %s", tc.status, rec.Code, rec.Body.String())
			}
		})
	}
}

func TestChunkedUploadBadFirstChunkCreatesNoSession(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	// A first chunk whose body length does not match its declared range is
	// rejected before a session is reserved. Repeating it must not accumulate
	// slots: otherwise a few one-byte requests would fill the per-share cap and
	// lock the share out of uploads until the TTL sweep.
	for i := 0; i < 8; i++ {
		rec := sendChunk(t, router, "valid-key", fmt.Sprintf("up-zombie%05d", i), 0, []byte("x"), 10, defaultMeta("a.mp4", ""))
		if rec.Code != http.StatusBadRequest {
			t.Fatalf("attempt %d: expected 400, got %d: %s", i, rec.Code, rec.Body.String())
		}
		if store.Count() != 0 {
			t.Fatalf("attempt %d: a rejected first chunk must leave no session, %d live", i, store.Count())
		}
	}
}

func TestChunkedUploadRejectsCrlfContentType(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	// A CRLF in the declared content type would terminate the multipart part
	// header and smuggle bytes into the stored asset. It must be refused before
	// anything is spooled.
	meta := &chunkMeta{name: "evil.mp4", contentType: "video/mp4\r\n\r\nSMUGGLED"}
	rec := sendChunk(t, router, "valid-key", "up-crlf12345", 0, []byte("0123"), 10, meta)
	if rec.Code != http.StatusUnsupportedMediaType {
		t.Fatalf("expected 415 for a CRLF content type, got %d: %s", rec.Code, rec.Body.String())
	}
	if store.Count() != 0 {
		t.Fatalf("a rejected first chunk must not create a session, %d live", store.Count())
	}
	if mock.uploadCalls.Load() != 0 {
		t.Fatalf("nothing should reach Immich, got %d uploads", mock.uploadCalls.Load())
	}
}

func TestChunkedUploadCompleteRequiresEveryChunk(t *testing.T) {
	payload := []byte("0123456789")
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	// Send chunk 0 and the final chunk 2, skipping the middle. The final chunk
	// does not complete the file (bytes 4-7 never arrived), so no forward runs.
	if rec := sendChunk(t, router, "valid-key", "up-incomplete", 0, payload[0:4], 10, defaultMeta("a.mp4", "")); rec.Code != http.StatusNoContent {
		t.Fatalf("chunk 0: expected 204, got %d", rec.Code)
	}
	if rec := sendChunk(t, router, "valid-key", "up-incomplete", 8, payload[8:10], 10, nil); rec.Code != http.StatusNoContent {
		t.Fatalf("chunk 2: expected 204 (file still incomplete), got %d: %s", rec.Code, rec.Body.String())
	}
	if mock.uploadCalls.Load() != 0 {
		t.Fatalf("an incomplete spool must never reach Immich, got %d uploads", mock.uploadCalls.Load())
	}
	if store.Count() != 1 {
		t.Fatalf("an incomplete session must survive so the client can resend, %d live", store.Count())
	}
}

func TestChunkedUploadChecksumMismatch(t *testing.T) {
	payload := []byte("0123456789")
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	rec := uploadFile(t, router, "valid-key", "up-mismatch12", payload, 4, defaultMeta("a.mp4", sha1Hex([]byte("something else"))))
	if rec.Code != http.StatusUnprocessableEntity {
		t.Fatalf("expected 422 on checksum mismatch, got %d: %s", rec.Code, rec.Body.String())
	}
	if mock.uploadCalls.Load() != 0 {
		t.Fatalf("a mismatched file must never reach Immich, got %d uploads", mock.uploadCalls.Load())
	}
	if store.Count() != 0 {
		t.Fatalf("expected the session destroyed on mismatch, %d live", store.Count())
	}
}

func TestChunkedUploadRejectsCrossShareKeyAccess(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	if rec := sendChunk(t, router, "valid-key", "up-crossshare", 0, []byte("0123"), 10, defaultMeta("a.mp4", "")); rec.Code != http.StatusNoContent {
		t.Fatalf("expected 204 establishing the session, got %d", rec.Code)
	}

	// A follow-on chunk under a different key cannot reach the session.
	if rec := sendChunk(t, router, "other-key", "up-crossshare", 4, []byte("4567"), 10, nil); rec.Code != http.StatusNotFound {
		t.Fatalf("expected 404 for a chunk under another share key, got %d", rec.Code)
	}
	// Neither can a DELETE.
	req := httptest.NewRequest(http.MethodDelete, "/api/share/other-key/upload/up-crossshare", nil)
	rec := httptest.NewRecorder()
	router.ServeHTTP(rec, req)
	if store.Count() != 1 {
		t.Fatalf("a foreign key must not touch the session, %d live", store.Count())
	}
}

func TestChunkedUploadRequiresUploadPermission(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: false}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	rec := sendChunk(t, router, "valid-key", "up-noperm1234", 0, []byte("0123"), 10, defaultMeta("a.mp4", ""))
	if rec.Code != http.StatusForbidden {
		t.Fatalf("expected 403 on an upload-disabled share, got %d: %s", rec.Code, rec.Body.String())
	}
	if store.Count() != 0 {
		t.Fatalf("expected no session created, %d live", store.Count())
	}
}

func TestChunkedUploadPerShareBudgetAndNoRefreshOnFailure(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	// Instance cap 5, per-share cap 2: one share cannot claim the whole pool.
	store := newChunkedStore(t, 4, 1<<20, 5, 2, time.Hour)
	router, logs := setupChunkedHandler(t, server, store)

	// Two sessions on valid-key fill its per-share budget.
	if rec := sendChunk(t, router, "valid-key", "up-share-a111", 0, []byte("0123"), 10, defaultMeta("a.mp4", "")); rec.Code != http.StatusNoContent {
		t.Fatalf("session A: expected 204, got %d", rec.Code)
	}
	if rec := sendChunk(t, router, "valid-key", "up-share-b222", 0, []byte("0123"), 10, defaultMeta("b.mp4", "")); rec.Code != http.StatusNoContent {
		t.Fatalf("session B: expected 204, got %d", rec.Code)
	}
	// A third first chunk on the same share is rejected.
	if rec := sendChunk(t, router, "valid-key", "up-share-c333", 0, []byte("0123"), 10, defaultMeta("c.mp4", "")); rec.Code != http.StatusTooManyRequests {
		t.Fatalf("expected 429 once the per-share cap is reached, got %d: %s", rec.Code, rec.Body.String())
	}
	if logs.FilterLevelExact(zap.InfoLevel).Len() == 0 {
		t.Fatal("expected an info log for the rejected session")
	}

	// A different share key still gets a slot (the pool is not exhausted).
	if rec := sendChunk(t, router, "valid-key", "up-share-a111", 4, []byte("4567"), 10, nil); rec.Code != http.StatusNoContent {
		t.Fatalf("a valid follow-on chunk on session A should be accepted, got %d", rec.Code)
	}

	// A bare failed request (wrong size) must not refresh lastActivity: after a
	// sweep past the TTL, the session is gone even though a request just touched
	// it.
	shortTTL := newChunkedStore(t, 4, 1<<20, 5, 2, 20*time.Millisecond)
	router2, _ := setupChunkedHandler(t, server, shortTTL)
	if rec := sendChunk(t, router2, "valid-key", "up-refresh1234", 0, []byte("0123"), 10, defaultMeta("d.mp4", "")); rec.Code != http.StatusNoContent {
		t.Fatalf("expected 204 establishing the refresh session, got %d", rec.Code)
	}
	time.Sleep(25 * time.Millisecond)
	// A failing request (wrong chunk size) after the idle window.
	sendChunk(t, router2, "valid-key", "up-refresh1234", 4, []byte("zz"), 10, nil)
	if swept := shortTTL.Sweep(); swept != 1 {
		t.Fatalf("a failed request must not refresh lastActivity; expected the sweep to remove 1, got %d", swept)
	}
}

func TestChunkedUploadRejectsOversizedFile(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 16, 5, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	rec := sendChunk(t, router, "valid-key", "up-oversized1", 0, []byte("0123"), 17, defaultMeta("a.mp4", ""))
	if rec.Code != http.StatusRequestEntityTooLarge {
		t.Fatalf("expected 413 above the chunked maximum, got %d: %s", rec.Code, rec.Body.String())
	}
}

func TestChunkedUploadSweepDestroysIdleSessions(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, 5, time.Millisecond)
	router, _ := setupChunkedHandler(t, server, store)

	sendChunk(t, router, "valid-key", "up-idlesweep1", 0, []byte("0123"), 10, defaultMeta("a.mp4", ""))
	spoolDir := singleSpoolDir(t, store)
	if _, err := os.Stat(spoolDir); err != nil {
		t.Fatalf("expected the spool dir to exist before the sweep: %v", err)
	}

	time.Sleep(5 * time.Millisecond)
	if swept := store.Sweep(); swept != 1 {
		t.Fatalf("expected the sweep to destroy 1 session, got %d", swept)
	}
	if store.Count() != 0 {
		t.Fatalf("expected no live sessions after the sweep, got %d", store.Count())
	}
	if _, err := os.Stat(spoolDir); !os.IsNotExist(err) {
		t.Fatalf("expected the spool dir removed by the sweep, stat err = %v", err)
	}
	// A follow-on chunk after the sweep is a fresh, unknown session -> 404.
	if rec := sendChunk(t, router, "valid-key", "up-idlesweep1", 4, []byte("4567"), 10, nil); rec.Code != http.StatusNotFound {
		t.Fatalf("expected 404 for a chunk on a swept session, got %d", rec.Code)
	}
}

func TestChunkedUploadRePutOverwritesChunk(t *testing.T) {
	payload := []byte("0123456789")
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	// Chunk 0 sent wrong first, then re-sent correctly.
	sendChunk(t, router, "valid-key", "up-reput12345", 0, []byte("xxxx"), 10, defaultMeta("a.mp4", sha1Hex(payload)))
	if rec := sendChunk(t, router, "valid-key", "up-reput12345", 0, payload[0:4], 10, defaultMeta("a.mp4", sha1Hex(payload))); rec.Code != http.StatusNoContent {
		t.Fatalf("expected 204 on the re-PUT, got %d: %s", rec.Code, rec.Body.String())
	}
	sendChunk(t, router, "valid-key", "up-reput12345", 4, payload[4:8], 10, nil)
	rec := sendChunk(t, router, "valid-key", "up-reput12345", 8, payload[8:10], 10, nil)
	if rec.Code != http.StatusCreated {
		t.Fatalf("expected 201 after the re-PUT, got %d: %s", rec.Code, rec.Body.String())
	}
	if _, content, _, _, _ := mock.received(); !bytes.Equal(content, payload) {
		t.Fatalf("expected the re-PUT chunk to win, got %q", content)
	}
}

func TestChunkedUploadDisabledReturns404(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	router, _ := setupChunkedHandler(t, server, nil)

	if rec := sendChunk(t, router, "valid-key", "up-disabled12", 0, []byte("0123"), 10, defaultMeta("a.mp4", "")); rec.Code != http.StatusNotFound {
		t.Fatalf("expected 404 when chunked uploads are disabled, got %d", rec.Code)
	}
	req := httptest.NewRequest(http.MethodDelete, "/api/share/valid-key/upload/up-disabled12", nil)
	rec := httptest.NewRecorder()
	router.ServeHTTP(rec, req)
	if rec.Code != http.StatusNotFound {
		t.Fatalf("expected 404 on DELETE when disabled, got %d", rec.Code)
	}
}

func TestChunkedUploadValidatesFirstChunk(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 50, 50, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	cases := []struct {
		name   string
		meta   *chunkMeta
		status int
	}{
		{name: "empty name", meta: &chunkMeta{name: "", contentType: "video/mp4"}, status: http.StatusBadRequest},
		{name: "dot-dot name", meta: &chunkMeta{name: "..", contentType: "video/mp4"}, status: http.StatusBadRequest},
		{name: "multipart content type", meta: &chunkMeta{name: "a.mp4", contentType: "multipart/form-data"}, status: http.StatusUnsupportedMediaType},
		{name: "text content type", meta: &chunkMeta{name: "a.txt", contentType: "text/plain"}, status: http.StatusUnsupportedMediaType},
		{name: "malformed checksum", meta: &chunkMeta{name: "a.mp4", contentType: "video/mp4", checksum: "nope"}, status: http.StatusBadRequest},
	}
	for i, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			uploadID := fmt.Sprintf("up-validate%02d", i)
			rec := sendChunk(t, router, "valid-key", uploadID, 0, []byte("0123"), 10, tc.meta)
			if rec.Code != tc.status {
				t.Fatalf("expected %d, got %d: %s", tc.status, rec.Code, rec.Body.String())
			}
		})
	}

	// Bad upload id (too short / illegal chars) is a 400 before anything else.
	if rec := sendChunk(t, router, "valid-key", "short", 0, []byte("0123"), 10, defaultMeta("a.mp4", "")); rec.Code != http.StatusBadRequest {
		t.Fatalf("expected 400 for a short upload id, got %d", rec.Code)
	}
}

func TestChunkedUploadSanitizesName(t *testing.T) {
	cases := []struct {
		name string
		in   string
		want string
	}{
		{name: "unix traversal", in: "../../etc/passwd", want: "passwd"},
		{name: "windows path", in: `C:\Users\me\clip.mp4`, want: "clip.mp4"},
		{name: "plain name", in: "IMG_0001.mp4", want: "IMG_0001.mp4"},
	}
	for i, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			payload := []byte("0123456789")
			mock := &chunkedMockImmich{allowUpload: true}
			server := mock.server(t)
			defer server.Close()

			store := newChunkedStore(t, 4, 1<<20, 5, 5, time.Hour)
			router, _ := setupChunkedHandler(t, server, store)

			uploadID := fmt.Sprintf("up-sanitize%02d", i)
			rec := uploadFile(t, router, "valid-key", uploadID, payload, 4, defaultMeta(tc.in, ""))
			if rec.Code != http.StatusCreated {
				t.Fatalf("expected 201, got %d: %s", rec.Code, rec.Body.String())
			}
			filename, _, _, _, _ := mock.received()
			if filename != tc.want {
				t.Fatalf("expected filename %q upstream, got %q", tc.want, filename)
			}
		})
	}
}

func TestChunkedUploadRelaysDuplicateResponse(t *testing.T) {
	payload := []byte("0123456789")
	mock := &chunkedMockImmich{allowUpload: true, duplicate: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	rec := uploadFile(t, router, "valid-key", "up-duplicate1", payload, 4, defaultMeta("a.mp4", sha1Hex(payload)))
	if rec.Code != http.StatusOK {
		t.Fatalf("expected Immich's 200 relayed verbatim, got %d: %s", rec.Code, rec.Body.String())
	}
	var body map[string]string
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatalf("failed to decode relayed body: %v (%s)", err, rec.Body.String())
	}
	if body["status"] != "duplicate" || body["id"] != knownDuplicateID {
		t.Fatalf("expected the duplicate verdict relayed, got %+v", body)
	}
	if store.Count() != 0 {
		t.Fatalf("expected the session destroyed after a duplicate, %d live", store.Count())
	}
}

func TestChunkedUploadAbortDestroysSpool(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	sendChunk(t, router, "valid-key", "up-abort12345", 0, []byte("0123"), 10, defaultMeta("a.mp4", ""))
	spoolDir := singleSpoolDir(t, store)

	url := "/api/share/valid-key/upload/up-abort12345"
	req := httptest.NewRequest(http.MethodDelete, url, nil)
	rec := httptest.NewRecorder()
	router.ServeHTTP(rec, req)
	if rec.Code != http.StatusNoContent {
		t.Fatalf("expected 204 on abort, got %d: %s", rec.Code, rec.Body.String())
	}
	if store.Count() != 0 {
		t.Fatalf("expected the session gone after abort, %d live", store.Count())
	}
	if _, err := os.Stat(spoolDir); !os.IsNotExist(err) {
		t.Fatalf("expected the spool dir removed by abort, stat err = %v", err)
	}

	// Aborting twice is the client's normal cleanup path after a failure.
	req = httptest.NewRequest(http.MethodDelete, url, nil)
	rec = httptest.NewRecorder()
	router.ServeHTTP(rec, req)
	if rec.Code != http.StatusNoContent {
		t.Fatalf("expected 204 on a repeated abort, got %d", rec.Code)
	}
}

// TestChunkedUploadReWriteDuringForwardCannotChangeBytes proves H4/M6: a write
// arriving while the completing forward streams cannot change the bytes Immich
// receives, because the session is sealed (removed from the live map) before
// the forward runs.
func TestChunkedUploadReWriteDuringForwardCannotChangeBytes(t *testing.T) {
	good := []byte("0123456789")
	mock := &chunkedMockImmich{allowUpload: true}

	var router *chi.Mux
	// While the forward reads the body, try to overwrite chunk 0 with evil
	// bytes. The session is sealed, so the write must be refused (404) and the
	// forwarded bytes stay the verified ones.
	var raceStatus int32
	mock.beforeUpload = func() {
		// A follow-on chunk arriving mid-forward. The session is sealed (out of
		// the live map), so it cannot be reached to change any spooled byte.
		rec := sendChunk(t, router, "valid-key", "up-sealrace12", 4, []byte("EVIL"), 10, nil)
		atomic.StoreInt32(&raceStatus, int32(rec.Code))
	}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, 5, time.Hour)
	router, _ = setupChunkedHandler(t, server, store)

	rec := uploadFile(t, router, "valid-key", "up-sealrace12", good, 4, defaultMeta("a.mp4", sha1Hex(good)))
	if rec.Code != http.StatusCreated {
		t.Fatalf("expected 201, got %d: %s", rec.Code, rec.Body.String())
	}
	if got := atomic.LoadInt32(&raceStatus); got != http.StatusNotFound {
		t.Fatalf("expected the mid-forward write refused with 404, got %d", got)
	}
	if _, content, _, _, _ := mock.received(); !bytes.Equal(content, good) {
		t.Fatalf("forwarded bytes changed under the seal: got %q", content)
	}
	if store.Count() != 0 {
		t.Fatalf("expected the session gone after success, %d live", store.Count())
	}
}

func TestInjectUploadLimits(t *testing.T) {
	page := "<!DOCTYPE html><html><head></head><body></body></html>"

	enabled := injectUploadLimits(page, config.SecurityConfig{
		MaxUploadSize:        100,
		ChunkedUploadEnabled: true,
		UploadChunkSize:      50,
		MaxChunkedUploadSize: 2048,
	}, true)
	for _, want := range []string{
		`<meta name="ipp-upload-chunk-size" content="52428800">`,
		`<meta name="ipp-upload-chunked-max" content="2147483648">`,
		`<meta name="ipp-upload-single-max" content="104857600">`,
	} {
		if !strings.Contains(enabled, want) {
			t.Fatalf("missing %q in:\n%s", want, enabled)
		}
	}

	// Config on, but the spool did not open: advertise 0 so the client falls
	// back to single-shot instead of routing large files to a 404.
	unavailable := injectUploadLimits(page, config.SecurityConfig{
		MaxUploadSize:        100,
		ChunkedUploadEnabled: true,
		UploadChunkSize:      50,
		MaxChunkedUploadSize: 2048,
	}, false)
	if !strings.Contains(unavailable, `<meta name="ipp-upload-chunked-max" content="0">`) {
		t.Fatalf("an unavailable spool must advertise 0: %s", unavailable)
	}
}

// singleSpoolDir returns the one spool subdirectory under the store root,
// failing when there is not exactly one.
func singleSpoolDir(t *testing.T, store *upload.Store) string {
	t.Helper()
	entries, err := os.ReadDir(store.Root())
	if err != nil {
		t.Fatalf("failed to read spool root: %v", err)
	}
	var dirs []string
	for _, e := range entries {
		if e.IsDir() {
			dirs = append(dirs, filepath.Join(store.Root(), e.Name()))
		}
	}
	if len(dirs) != 1 {
		t.Fatalf("expected exactly one spool dir, got %d", len(dirs))
	}
	return dirs[0]
}
