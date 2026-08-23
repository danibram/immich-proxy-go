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
// only way to prove the spool was stitched back in the right order.
type chunkedMockImmich struct {
	allowUpload bool
	duplicate   bool

	uploadCalls atomic.Int32

	mu             sync.Mutex
	filename       string
	partContent    []byte
	partType       string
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
func newChunkedStore(t *testing.T, chunkSize, maxSize int64, maxSessions int, ttl time.Duration) *upload.Store {
	t.Helper()
	store, err := upload.NewStore(upload.Options{
		Root:        filepath.Join(t.TempDir(), "spool"),
		ChunkSize:   chunkSize,
		MaxSize:     maxSize,
		MaxSessions: maxSessions,
		TTL:         ttl,
	})
	if err != nil {
		t.Fatalf("failed to build upload store: %v", err)
	}
	t.Cleanup(store.Close)
	return store
}

// setupChunkedHandler routes the chunked endpoints against store. A nil store
// is the "chunked_upload_enabled: false" shape.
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
		r.Post("/upload/sessions", handler.CreateUploadSession)
		r.Put("/upload/sessions/{sessionID}/chunks/{index}", handler.PutUploadChunk)
		r.Post("/upload/sessions/{sessionID}/complete", handler.CompleteUploadSession)
		r.Delete("/upload/sessions/{sessionID}", handler.AbortUploadSession)
	})
	return r, logs
}

func createSession(t *testing.T, router *chi.Mux, key string, body string) *httptest.ResponseRecorder {
	t.Helper()
	req := httptest.NewRequest(http.MethodPost, "/api/share/"+key+"/upload/sessions", strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	rec := httptest.NewRecorder()
	router.ServeHTTP(rec, req)
	return rec
}

func putChunk(t *testing.T, router *chi.Mux, key, sessionID string, index int, payload []byte) *httptest.ResponseRecorder {
	t.Helper()
	url := fmt.Sprintf("/api/share/%s/upload/sessions/%s/chunks/%d", key, sessionID, index)
	req := httptest.NewRequest(http.MethodPut, url, bytes.NewReader(payload))
	req.Header.Set("Content-Type", "application/octet-stream")
	rec := httptest.NewRecorder()
	router.ServeHTTP(rec, req)
	return rec
}

func completeSession(t *testing.T, router *chi.Mux, key, sessionID string) *httptest.ResponseRecorder {
	t.Helper()
	url := fmt.Sprintf("/api/share/%s/upload/sessions/%s/complete", key, sessionID)
	req := httptest.NewRequest(http.MethodPost, url, nil)
	rec := httptest.NewRecorder()
	router.ServeHTTP(rec, req)
	return rec
}

func decodeSession(t *testing.T, rec *httptest.ResponseRecorder) createSessionResponse {
	t.Helper()
	var resp createSessionResponse
	if err := json.Unmarshal(rec.Body.Bytes(), &resp); err != nil {
		t.Fatalf("failed to decode session response: %v (%s)", err, rec.Body.String())
	}
	return resp
}

func sha1Hex(payload []byte) string {
	sum := sha1.Sum(payload)
	return hex.EncodeToString(sum[:])
}

func sessionBody(name string, size int, checksum string) string {
	return fmt.Sprintf(
		`{"name":%q,"size":%d,"checksum":%q,"contentType":"video/mp4","fileCreatedAt":"2026-08-22T10:00:00Z","fileModifiedAt":"2026-08-22T10:00:00Z"}`,
		name, size, checksum)
}

func TestChunkedUploadLifecycle(t *testing.T) {
	payload := []byte("0123456789")
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	rec := createSession(t, router, "valid-key", sessionBody("holiday.mp4", len(payload), sha1Hex(payload)))
	if rec.Code != http.StatusCreated {
		t.Fatalf("expected 201 on session create, got %d: %s", rec.Code, rec.Body.String())
	}
	session := decodeSession(t, rec)
	if session.SessionID == "" {
		t.Fatal("expected a session id")
	}
	if session.ChunkSize != 4 || session.TotalChunks != 3 {
		t.Fatalf("expected 3 chunks of 4 bytes, got %d chunks of %d", session.TotalChunks, session.ChunkSize)
	}

	for index := 0; index < session.TotalChunks; index++ {
		start := int64(index) * session.ChunkSize
		end := start + session.ChunkSize
		if end > int64(len(payload)) {
			end = int64(len(payload))
		}
		if rec := putChunk(t, router, "valid-key", session.SessionID, index, payload[start:end]); rec.Code != http.StatusNoContent {
			t.Fatalf("chunk %d: expected 204, got %d: %s", index, rec.Code, rec.Body.String())
		}
	}

	rec = completeSession(t, router, "valid-key", session.SessionID)
	if rec.Code != http.StatusCreated {
		t.Fatalf("expected 201 on complete, got %d: %s", rec.Code, rec.Body.String())
	}

	filename, content, partType, fields, checksum := mock.received()
	if filename != "holiday.mp4" {
		t.Fatalf("expected the session filename upstream, got %q", filename)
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
	if _, err := os.Stat(filepath.Join(store.Root(), session.SessionID)); !os.IsNotExist(err) {
		t.Fatalf("expected the spool dir removed after success, stat err = %v", err)
	}
}

func TestChunkedUploadRejectsWrongChunkSize(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	session := decodeSession(t, createSession(t, router, "valid-key", sessionBody("a.mp4", 10, "")))

	cases := []struct {
		name    string
		index   int
		payload []byte
		status  int
	}{
		{name: "short non-final chunk", index: 0, payload: []byte("01"), status: http.StatusBadRequest},
		{name: "long non-final chunk", index: 0, payload: []byte("012345"), status: http.StatusBadRequest},
		{name: "wrong final chunk", index: 2, payload: []byte("890"), status: http.StatusBadRequest},
		{name: "index past the last chunk", index: 3, payload: []byte("0123"), status: http.StatusBadRequest},
		{name: "negative index", index: -1, payload: []byte("0123"), status: http.StatusBadRequest},
		{name: "exact non-final chunk", index: 0, payload: []byte("0123"), status: http.StatusNoContent},
		{name: "exact final chunk", index: 2, payload: []byte("89"), status: http.StatusNoContent},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			rec := putChunk(t, router, "valid-key", session.SessionID, tc.index, tc.payload)
			if rec.Code != tc.status {
				t.Fatalf("expected %d, got %d: %s", tc.status, rec.Code, rec.Body.String())
			}
		})
	}
}

func TestChunkedUploadCompleteRequiresEveryChunk(t *testing.T) {
	payload := []byte("0123456789")
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	session := decodeSession(t, createSession(t, router, "valid-key", sessionBody("a.mp4", len(payload), "")))
	// Middle chunk deliberately never sent.
	putChunk(t, router, "valid-key", session.SessionID, 0, payload[0:4])
	putChunk(t, router, "valid-key", session.SessionID, 2, payload[8:10])

	rec := completeSession(t, router, "valid-key", session.SessionID)
	if rec.Code != http.StatusBadRequest {
		t.Fatalf("expected 400 for an incomplete spool, got %d: %s", rec.Code, rec.Body.String())
	}
	if calls := mock.uploadCalls.Load(); calls != 0 {
		t.Fatalf("an incomplete spool must never reach Immich, got %d uploads", calls)
	}
	if store.Count() != 1 {
		t.Fatalf("an incomplete session must survive so the client can resend, %d live", store.Count())
	}
}

func TestChunkedUploadChecksumMismatchDestroysSession(t *testing.T) {
	payload := []byte("0123456789")
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	// Declare the checksum of a different file.
	session := decodeSession(t, createSession(t, router, "valid-key", sessionBody("a.mp4", len(payload), sha1Hex([]byte("something else")))))
	for index, start := 0, 0; start < len(payload); index, start = index+1, start+4 {
		end := start + 4
		if end > len(payload) {
			end = len(payload)
		}
		putChunk(t, router, "valid-key", session.SessionID, index, payload[start:end])
	}

	rec := completeSession(t, router, "valid-key", session.SessionID)
	if rec.Code != http.StatusUnprocessableEntity {
		t.Fatalf("expected 422 on checksum mismatch, got %d: %s", rec.Code, rec.Body.String())
	}
	if calls := mock.uploadCalls.Load(); calls != 0 {
		t.Fatalf("a mismatched file must never reach Immich, got %d uploads", calls)
	}
	if store.Count() != 0 {
		t.Fatalf("expected the session destroyed on mismatch, %d live", store.Count())
	}
}

func TestChunkedUploadRejectsCrossShareKeyAccess(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	session := decodeSession(t, createSession(t, router, "valid-key", sessionBody("a.mp4", 10, "")))

	if rec := putChunk(t, router, "other-key", session.SessionID, 0, []byte("0123")); rec.Code != http.StatusNotFound {
		t.Fatalf("expected 404 on a chunk PUT from another share key, got %d", rec.Code)
	}
	if rec := completeSession(t, router, "other-key", session.SessionID); rec.Code != http.StatusNotFound {
		t.Fatalf("expected 404 on completion from another share key, got %d", rec.Code)
	}
	if store.Count() != 1 {
		t.Fatalf("a foreign key must not be able to destroy the session, %d live", store.Count())
	}
}

func TestChunkedUploadRequiresUploadPermission(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: false}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	rec := createSession(t, router, "valid-key", sessionBody("a.mp4", 10, ""))
	if rec.Code != http.StatusForbidden {
		t.Fatalf("expected 403 on an upload-disabled share, got %d: %s", rec.Code, rec.Body.String())
	}
	if store.Count() != 0 {
		t.Fatalf("expected no session created, %d live", store.Count())
	}
}

func TestChunkedUploadSessionCap(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 1, time.Hour)
	router, logs := setupChunkedHandler(t, server, store)

	if rec := createSession(t, router, "valid-key", sessionBody("a.mp4", 10, "")); rec.Code != http.StatusCreated {
		t.Fatalf("expected the first session to be created, got %d", rec.Code)
	}
	rec := createSession(t, router, "valid-key", sessionBody("b.mp4", 10, ""))
	if rec.Code != http.StatusTooManyRequests {
		t.Fatalf("expected 429 once the session cap is reached, got %d: %s", rec.Code, rec.Body.String())
	}
	if logs.FilterLevelExact(zap.InfoLevel).Len() == 0 {
		t.Fatal("expected an info log for the rejected session")
	}
}

func TestChunkedUploadRejectsOversizedFile(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 16, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	rec := createSession(t, router, "valid-key", sessionBody("a.mp4", 17, ""))
	if rec.Code != http.StatusRequestEntityTooLarge {
		t.Fatalf("expected 413 above the chunked maximum, got %d: %s", rec.Code, rec.Body.String())
	}
}

func TestChunkedUploadSweepDestroysIdleSessions(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, time.Millisecond)
	router, _ := setupChunkedHandler(t, server, store)

	session := decodeSession(t, createSession(t, router, "valid-key", sessionBody("a.mp4", 10, "")))
	putChunk(t, router, "valid-key", session.SessionID, 0, []byte("0123"))
	spoolDir := filepath.Join(store.Root(), session.SessionID)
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
	if rec := completeSession(t, router, "valid-key", session.SessionID); rec.Code != http.StatusNotFound {
		t.Fatalf("expected 404 completing a swept session, got %d", rec.Code)
	}
}

func TestChunkedUploadRePutOverwritesChunk(t *testing.T) {
	payload := []byte("0123456789")
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	session := decodeSession(t, createSession(t, router, "valid-key", sessionBody("a.mp4", len(payload), sha1Hex(payload))))
	// First attempt sends wrong bytes for chunk 0, then resends the right ones.
	putChunk(t, router, "valid-key", session.SessionID, 0, []byte("xxxx"))
	if rec := putChunk(t, router, "valid-key", session.SessionID, 0, payload[0:4]); rec.Code != http.StatusNoContent {
		t.Fatalf("expected 204 on the re-PUT, got %d: %s", rec.Code, rec.Body.String())
	}
	putChunk(t, router, "valid-key", session.SessionID, 1, payload[4:8])
	putChunk(t, router, "valid-key", session.SessionID, 2, payload[8:10])

	if rec := completeSession(t, router, "valid-key", session.SessionID); rec.Code != http.StatusCreated {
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

	if rec := createSession(t, router, "valid-key", sessionBody("a.mp4", 10, "")); rec.Code != http.StatusNotFound {
		t.Fatalf("expected 404 when chunked uploads are disabled, got %d", rec.Code)
	}
	if rec := putChunk(t, router, "valid-key", "deadbeef", 0, []byte("0123")); rec.Code != http.StatusNotFound {
		t.Fatalf("expected 404 on a chunk PUT when disabled, got %d", rec.Code)
	}
	if rec := completeSession(t, router, "valid-key", "deadbeef"); rec.Code != http.StatusNotFound {
		t.Fatalf("expected 404 on completion when disabled, got %d", rec.Code)
	}
}

func TestChunkedUploadValidatesSessionRequest(t *testing.T) {
	mock := &chunkedMockImmich{allowUpload: true}
	server := mock.server(t)
	defer server.Close()

	store := newChunkedStore(t, 4, 1<<20, 50, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	cases := []struct {
		name   string
		body   string
		status int
	}{
		{
			name:   "empty name",
			body:   `{"name":"","size":10,"contentType":"video/mp4"}`,
			status: http.StatusBadRequest,
		},
		{
			name:   "dot-dot name",
			body:   `{"name":"..","size":10,"contentType":"video/mp4"}`,
			status: http.StatusBadRequest,
		},
		{
			name:   "control character in name",
			body:   `{"name":"a\u0000b.mp4","size":10,"contentType":"video/mp4"}`,
			status: http.StatusBadRequest,
		},
		{
			name:   "zero size",
			body:   `{"name":"a.mp4","size":0,"contentType":"video/mp4"}`,
			status: http.StatusBadRequest,
		},
		{
			name:   "negative size",
			body:   `{"name":"a.mp4","size":-5,"contentType":"video/mp4"}`,
			status: http.StatusBadRequest,
		},
		{
			name:   "multipart content type",
			body:   `{"name":"a.mp4","size":10,"contentType":"multipart/form-data"}`,
			status: http.StatusUnsupportedMediaType,
		},
		{
			name:   "text content type",
			body:   `{"name":"a.txt","size":10,"contentType":"text/plain"}`,
			status: http.StatusUnsupportedMediaType,
		},
		{
			name:   "malformed checksum",
			body:   `{"name":"a.mp4","size":10,"contentType":"video/mp4","checksum":"nope"}`,
			status: http.StatusBadRequest,
		},
		{
			name:   "not json",
			body:   `not json`,
			status: http.StatusBadRequest,
		},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			rec := createSession(t, router, "valid-key", tc.body)
			if rec.Code != tc.status {
				t.Fatalf("expected %d, got %d: %s", tc.status, rec.Code, rec.Body.String())
			}
		})
	}
}

func TestChunkedUploadSanitizesName(t *testing.T) {
	cases := []struct {
		name string
		in   string
		want string
	}{
		{name: "unix traversal", in: "../../etc/passwd", want: "passwd"},
		{name: "absolute path", in: "/etc/shadow", want: "shadow"},
		{name: "windows path", in: `C:\Users\me\clip.mp4`, want: "clip.mp4"},
		{name: "windows traversal", in: `..\..\clip.mp4`, want: "clip.mp4"},
		{name: "plain name", in: "IMG_0001.mp4", want: "IMG_0001.mp4"},
		{name: "surrounding spaces", in: "  IMG_0002.mp4  ", want: "IMG_0002.mp4"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			payload := []byte("0123456789")
			mock := &chunkedMockImmich{allowUpload: true}
			server := mock.server(t)
			defer server.Close()

			store := newChunkedStore(t, 4, 1<<20, 5, time.Hour)
			router, _ := setupChunkedHandler(t, server, store)

			body := fmt.Sprintf(`{"name":%q,"size":%d,"contentType":"video/mp4"}`, tc.in, len(payload))
			session := decodeSession(t, createSession(t, router, "valid-key", body))
			putChunk(t, router, "valid-key", session.SessionID, 0, payload[0:4])
			putChunk(t, router, "valid-key", session.SessionID, 1, payload[4:8])
			putChunk(t, router, "valid-key", session.SessionID, 2, payload[8:10])
			if rec := completeSession(t, router, "valid-key", session.SessionID); rec.Code != http.StatusCreated {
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

	store := newChunkedStore(t, 4, 1<<20, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	session := decodeSession(t, createSession(t, router, "valid-key", sessionBody("a.mp4", len(payload), sha1Hex(payload))))
	putChunk(t, router, "valid-key", session.SessionID, 0, payload[0:4])
	putChunk(t, router, "valid-key", session.SessionID, 1, payload[4:8])
	putChunk(t, router, "valid-key", session.SessionID, 2, payload[8:10])

	rec := completeSession(t, router, "valid-key", session.SessionID)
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

	store := newChunkedStore(t, 4, 1<<20, 5, time.Hour)
	router, _ := setupChunkedHandler(t, server, store)

	session := decodeSession(t, createSession(t, router, "valid-key", sessionBody("a.mp4", 10, "")))
	putChunk(t, router, "valid-key", session.SessionID, 0, []byte("0123"))
	spoolDir := filepath.Join(store.Root(), session.SessionID)

	url := "/api/share/valid-key/upload/sessions/" + session.SessionID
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

func TestInjectUploadLimits(t *testing.T) {
	page := "<!DOCTYPE html><html><head></head><body></body></html>"

	enabled := injectUploadLimits(page, config.SecurityConfig{
		MaxUploadSize:        100,
		ChunkedUploadEnabled: true,
		UploadChunkSize:      50,
		MaxChunkedUploadSize: 2048,
	})
	for _, want := range []string{
		`<meta name="ipp-upload-chunk-size" content="52428800">`,
		`<meta name="ipp-upload-chunked-max" content="2147483648">`,
		`<meta name="ipp-upload-single-max" content="104857600">`,
	} {
		if !strings.Contains(enabled, want) {
			t.Fatalf("missing %q in:\n%s", want, enabled)
		}
	}

	disabled := injectUploadLimits(page, config.SecurityConfig{MaxUploadSize: 100})
	if !strings.Contains(disabled, `<meta name="ipp-upload-chunked-max" content="0">`) {
		t.Fatalf("disabled chunking must advertise 0: %s", disabled)
	}
}
