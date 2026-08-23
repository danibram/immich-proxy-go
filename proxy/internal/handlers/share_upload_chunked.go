package handlers

import (
	"bytes"
	"crypto/sha1"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"mime"
	"mime/multipart"
	"net/http"
	"net/textproto"
	"os"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"time"

	"github.com/danibram/immich-proxy-go/internal/upload"
	"github.com/go-chi/chi/v5"
	"go.uber.org/zap"
)

// Chunked uploads exist because CDNs cap request bodies: Cloudflare's free
// plan rejects anything over 100 MB at the edge, so a video POSTed in one
// piece never reaches this process. The client splits the file and POSTs each
// piece to one endpoint, tagged with a Content-Range and an X-Upload-Id; the
// proxy spools the pieces and, on the piece that completes the file, streams
// the reassembled file to Immich as one ordinary multipart upload.
const (
	// maxUploadNameLength caps the stored filename (ext4/APFS allow 255).
	maxUploadNameLength = 255
	// maxUploadTimestampLength bounds the client-supplied timestamps before
	// they are parsed.
	maxUploadTimestampLength = 64
	// chunkedSpoolGCInterval is how often the janitor looks for idle sessions.
	chunkedSpoolGCInterval = 5 * time.Minute
	// chunkIdleReadTimeout aborts a chunk body that delivers no bytes for this
	// long, so a slowloris cannot pin a goroutine and an fd forever. The window
	// is generous: it catches wedged connections, not slow-but-alive ones.
	chunkIdleReadTimeout = 60 * time.Second

	headerUploadID       = "X-Upload-Id"
	headerUploadFilename = "X-Upload-Filename"
	headerUploadType     = "X-Upload-Content-Type"
	headerUploadChecksum = "X-Upload-Checksum"
	headerUploadCreated  = "X-Upload-Created-At"
	headerUploadModified = "X-Upload-Modified-At"
)

// uploadIDPattern restricts the client-generated id to an opaque token. It is
// only ever a map key and part of a spool subdir name, but the charset guard
// keeps it that way even if a future path change forgets the invariant.
var uploadIDPattern = regexp.MustCompile(`^[A-Za-z0-9_-]{8,64}$`)

// contentRange is a parsed RFC 7233 `bytes start-end/total` header.
type contentRange struct {
	start int64
	end   int64
	total int64
}

// parseContentRange parses `bytes {start}-{end}/{total}`. It rejects the `*`
// forms (unknown total, unsatisfied range): a chunk always knows its bounds.
func parseContentRange(value string) (contentRange, error) {
	value = strings.TrimSpace(value)
	rest, ok := strings.CutPrefix(value, "bytes ")
	if !ok {
		return contentRange{}, fmt.Errorf("missing bytes unit")
	}
	rangePart, totalPart, ok := strings.Cut(rest, "/")
	if !ok {
		return contentRange{}, fmt.Errorf("missing total")
	}
	startPart, endPart, ok := strings.Cut(rangePart, "-")
	if !ok {
		return contentRange{}, fmt.Errorf("missing range separator")
	}
	start, err := strconv.ParseInt(strings.TrimSpace(startPart), 10, 64)
	if err != nil {
		return contentRange{}, fmt.Errorf("invalid start")
	}
	end, err := strconv.ParseInt(strings.TrimSpace(endPart), 10, 64)
	if err != nil {
		return contentRange{}, fmt.Errorf("invalid end")
	}
	total, err := strconv.ParseInt(strings.TrimSpace(totalPart), 10, 64)
	if err != nil {
		return contentRange{}, fmt.Errorf("invalid total")
	}
	return contentRange{start: start, end: end, total: total}, nil
}

// normalizeMediaContentType parses a declared content type and returns its bare
// `type/subtype`, lowercased, only for images and videos. Parsing through
// mime.ParseMediaType strips parameters and rejects anything with control
// characters (CR/LF), so the value is safe to write verbatim into the Immich
// multipart part header — multipart.CreatePart does not sanitize it.
func normalizeMediaContentType(contentType string) (string, bool) {
	mediaType, _, err := mime.ParseMediaType(contentType)
	if err != nil {
		return "", false
	}
	mediaType = strings.ToLower(mediaType)
	if strings.ContainsAny(mediaType, "\r\n") {
		return "", false
	}
	if !strings.HasPrefix(mediaType, "image/") && !strings.HasPrefix(mediaType, "video/") {
		return "", false
	}
	return mediaType, true
}

// sanitizeUploadName reduces a client-supplied name to a bare filename. Path
// components are dropped (not rejected) so "../../etc/passwd" becomes
// "passwd"; the result is only ever a multipart filename, never a path on this
// host, but the spool metadata and Immich both see it.
func sanitizeUploadName(name string) (string, bool) {
	name = strings.TrimSpace(name)
	// Windows clients send backslash separators; filepath.Base on Linux would
	// keep them inside the "filename".
	name = strings.ReplaceAll(name, "\\", "/")
	name = filepath.Base(name)
	name = strings.TrimSpace(name)

	if name == "" || name == "." || name == ".." || name == "/" {
		return "", false
	}
	if len(name) > maxUploadNameLength {
		return "", false
	}
	for _, r := range name {
		if r < 0x20 || r == 0x7f {
			return "", false
		}
	}
	return name, true
}

// uploadTimestamp validates a client timestamp, falling back to now so a
// malformed value cannot fail the whole upload.
func uploadTimestamp(value string) string {
	if len(value) > maxUploadTimestampLength {
		return time.Now().UTC().Format(time.RFC3339)
	}
	if parsed, err := time.Parse(time.RFC3339, value); err == nil {
		return parsed.UTC().Format(time.RFC3339)
	}
	return time.Now().UTC().Format(time.RFC3339)
}

// chunkedSessions returns the session store, or nil when chunked uploads are
// disabled or the spool could not open. Every endpoint answers 404 on nil: a
// missing feature must look like it was never routed, so the client falls back
// to single-shot uploads.
func (h *ShareHandler) chunkedSessions() *upload.Store {
	return h.uploadSessions
}

// ChunkedUploadAvailable reports whether the spool store actually opened, so
// the SPA advertises chunking from the resolved state and not the config flag.
func (h *ShareHandler) ChunkedUploadAvailable() bool {
	return h.uploadSessions != nil
}

// authorizeChunkedUpload runs the same gates as UploadAsset: the link must
// load, be unexpired, and allow uploads.
func (h *ShareHandler) authorizeChunkedUpload(w http.ResponseWriter, r *http.Request) (shareCredentials, string, bool) {
	link, creds, _, err := h.loadShareLinkFromRequest(r)
	if err != nil {
		h.handleError(w, err)
		return creds, "", false
	}
	if h.rejectIfExpired(w, link) {
		return creds, "", false
	}
	if !link.AllowUpload {
		http.Error(w, "Uploads are not allowed for this shared link", http.StatusForbidden)
		return creds, "", false
	}

	var albumID string
	if link.Type == "ALBUM" && link.Album != nil {
		albumID = link.Album.ID
	}
	return creds, albumID, true
}

// UploadChunk carries one chunk of a chunked upload. The X-Upload-Id header
// names the session (created implicitly by the chunk at offset 0), the
// Content-Range gives the chunk's place in the file, and the chunk that
// completes the file triggers the forward to Immich in this same request.
func (h *ShareHandler) UploadChunk(w http.ResponseWriter, r *http.Request) {
	store := h.chunkedSessions()
	if store == nil {
		http.NotFound(w, r)
		return
	}

	uploadID := r.Header.Get(headerUploadID)
	if !uploadIDPattern.MatchString(uploadID) {
		http.Error(w, "Invalid or missing X-Upload-Id", http.StatusBadRequest)
		return
	}

	cr, err := parseContentRange(r.Header.Get("Content-Range"))
	if err != nil {
		http.Error(w, "Invalid Content-Range: expected bytes start-end/total", http.StatusBadRequest)
		return
	}
	chunkSize := store.ChunkSize()
	length := cr.end - cr.start + 1
	if cr.total <= 0 || cr.start < 0 || cr.end < cr.start || cr.end >= cr.total {
		http.Error(w, "Invalid Content-Range bounds", http.StatusBadRequest)
		return
	}
	if cr.total > store.MaxSize() {
		http.Error(w, fmt.Sprintf("File too large. Maximum size is %d MB", store.MaxSize()/(1024*1024)), http.StatusRequestEntityTooLarge)
		return
	}
	if length > chunkSize || cr.start%chunkSize != 0 {
		http.Error(w, "Chunk is not aligned to the chunk size", http.StatusBadRequest)
		return
	}
	index := int(cr.start / chunkSize)

	// The declared range must match this index's expected length, so a client
	// cannot misdeclare a boundary. Derive the expected length from the declared
	// total and the chunk size (equals the session's ChunkLen once created) and
	// check it BEFORE resolveSession, so a bad range never reserves a session
	// slot it would otherwise hold until the TTL sweep.
	totalChunks := int((cr.total + chunkSize - 1) / chunkSize)
	expectedLen := chunkSize
	if cr.start+chunkSize > cr.total {
		expectedLen = cr.total - cr.start
	}
	if index >= totalChunks || length != expectedLen {
		http.Error(w, "Chunk length does not match the declared range", http.StatusBadRequest)
		return
	}
	if r.ContentLength >= 0 && r.ContentLength != length {
		http.Error(w, "Content-Length does not match the Content-Range", http.StatusBadRequest)
		return
	}

	creds, albumID, ok := h.authorizeChunkedUpload(w, r)
	if !ok {
		return
	}

	session, ok := h.resolveSession(w, r, store, creds.key, uploadID, cr)
	if !ok {
		return
	}

	rc := http.NewResponseController(w)
	// A chunk (and, on the final chunk, the long forward) outlasts the
	// server-wide 60s write deadline sized for ordinary API responses.
	_ = rc.SetWriteDeadline(time.Time{})

	body := http.MaxBytesReader(w, r.Body, length+1)
	if err := store.WriteChunk(session, index, &idleDeadlineReader{r: body, rc: rc, idle: chunkIdleReadTimeout}); err != nil {
		// A write that never committed a byte (a broken first chunk) leaves the
		// session holding a slot; drop it now instead of at the TTL sweep. No-op
		// once any chunk is committed or another request is mid-write.
		store.DiscardIfEmpty(creds.key, uploadID)
		h.writeChunkError(w, r, err, uploadID, index, length)
		return
	}

	if !store.Complete(session) {
		w.WriteHeader(http.StatusNoContent)
		return
	}

	h.completeChunkedUpload(w, r, store, creds, albumID, uploadID)
}

// resolveSession returns the session for this chunk, creating it on the chunk
// at offset 0. Every failure has already written its response.
func (h *ShareHandler) resolveSession(w http.ResponseWriter, r *http.Request, store *upload.Store, shareKey, uploadID string, cr contentRange) (*upload.Session, bool) {
	if cr.start != 0 {
		session, err := store.Get(shareKey, uploadID)
		if err != nil {
			// Unknown session, or one belonging to another share key. The
			// chunk at offset 0 must arrive first to create it.
			http.NotFound(w, r)
			return nil, false
		}
		if cr.total != session.Meta.Size {
			http.Error(w, "Content-Range total does not match the session", http.StatusBadRequest)
			return nil, false
		}
		return session, true
	}

	// Offset 0 establishes and validates the file metadata. Reject a bad name,
	// content type or oversize total BEFORE spooling any bytes.
	name, ok := sanitizeUploadName(r.Header.Get(headerUploadFilename))
	if !ok {
		http.Error(w, "Invalid or missing X-Upload-Filename", http.StatusBadRequest)
		return nil, false
	}
	contentType, ok := normalizeMediaContentType(r.Header.Get(headerUploadType))
	if !ok {
		http.Error(w, "Invalid file type. Only images and videos are allowed", http.StatusUnsupportedMediaType)
		return nil, false
	}
	checksum := r.Header.Get(headerUploadChecksum)
	if checksum != "" && !isValidSha1Checksum(checksum) {
		http.Error(w, "Invalid checksum: expected SHA-1 as 40-char hex or base64", http.StatusBadRequest)
		return nil, false
	}

	session, err := store.Ensure(shareKey, uploadID, upload.Meta{
		Name:           name,
		Size:           cr.total,
		Checksum:       checksum,
		ContentType:    contentType,
		FileCreatedAt:  uploadTimestamp(r.Header.Get(headerUploadCreated)),
		FileModifiedAt: uploadTimestamp(r.Header.Get(headerUploadModified)),
	})
	if err != nil {
		switch {
		case errors.Is(err, upload.ErrTooManySessions), errors.Is(err, upload.ErrTooManyForShare):
			h.logger.Info("chunked upload rejected: session cap reached",
				zap.String("uploadId", uploadID), zap.Int("live", store.Count()))
			http.Error(w, "Too many uploads in progress, try again shortly", http.StatusTooManyRequests)
		case errors.Is(err, upload.ErrTooLarge):
			http.Error(w, fmt.Sprintf("File too large. Maximum size is %d MB", store.MaxSize()/(1024*1024)), http.StatusRequestEntityTooLarge)
		case errors.Is(err, upload.ErrMetaMismatch):
			http.Error(w, "Upload id already in use with a different size", http.StatusConflict)
		default:
			h.logger.Error("failed to create upload session", zap.Error(err), zap.String("uploadId", uploadID))
			http.Error(w, "Failed to create upload session", http.StatusInternalServerError)
		}
		return nil, false
	}
	return session, true
}

// writeChunkError maps a WriteChunk failure to a status. Client-side faults
// (wrong size, truncated body, aborted request) are 4xx at Info; only a store
// or disk fault is a 5xx at Error.
func (h *ShareHandler) writeChunkError(w http.ResponseWriter, r *http.Request, err error, uploadID string, index int, expected int64) {
	var maxBytesErr *http.MaxBytesError
	switch {
	case errors.Is(err, upload.ErrChunkIndex):
		http.Error(w, "Invalid chunk index", http.StatusBadRequest)
	case errors.Is(err, upload.ErrChunkSize), errors.As(err, &maxBytesErr):
		http.Error(w, fmt.Sprintf("Chunk %d must be exactly %d bytes", index, expected), http.StatusBadRequest)
	case errors.Is(err, upload.ErrChunkInFlight):
		http.Error(w, "This chunk is already being uploaded", http.StatusConflict)
	case errors.Is(err, upload.ErrBudgetExceeded):
		http.Error(w, "Upload spool is full, try again shortly", http.StatusTooManyRequests)
	case errors.Is(err, upload.ErrNotFound):
		// Sealed mid-write by a concurrent completion, or already gone.
		http.NotFound(w, r)
	case errors.Is(err, upload.ErrChunkBody):
		if r.Context().Err() != nil {
			h.logger.Info("chunk upload aborted by client", zap.String("uploadId", uploadID), zap.Int("index", index))
			return
		}
		h.logger.Info("chunk body failed", zap.String("uploadId", uploadID), zap.Int("index", index), zap.Error(err))
		http.Error(w, "Chunk body was truncated", http.StatusBadRequest)
	default:
		if r.Context().Err() != nil {
			h.logger.Info("chunk upload aborted by client", zap.String("uploadId", uploadID), zap.Int("index", index))
			return
		}
		h.logger.Error("failed to spool chunk", zap.Error(err), zap.String("uploadId", uploadID), zap.Int("index", index))
		http.Error(w, "Failed to store chunk", http.StatusInternalServerError)
	}
}

// completeChunkedUpload seals the session, verifies the reassembled file, and
// forwards it to Immich as one multipart upload. Sealing removes the session
// from the live map before the forward, so no re-write, DELETE or sweep can
// change the verified bytes or unlink them mid-stream. The spool is dropped on
// every terminal outcome.
func (h *ShareHandler) completeChunkedUpload(w http.ResponseWriter, r *http.Request, store *upload.Store, creds shareCredentials, albumID, uploadID string) {
	session, err := store.Seal(creds.key, uploadID)
	if err != nil {
		// A concurrent request already sealed it (double-sent final chunk).
		http.NotFound(w, r)
		return
	}
	defer store.Reclaim(session)

	if err := store.Verify(session); err != nil {
		h.logger.Info("chunked upload completion rejected: spool incomplete",
			zap.String("uploadId", uploadID), zap.Error(err))
		http.Error(w, "Upload is incomplete: some chunks are missing or the wrong size", http.StatusBadRequest)
		return
	}

	if session.Meta.Checksum != "" {
		match, err := checksumMatches(store, session)
		if err != nil {
			h.logger.Error("failed to verify spooled checksum", zap.Error(err), zap.String("uploadId", uploadID))
			http.Error(w, "Failed to verify upload", http.StatusInternalServerError)
			return
		}
		if !match {
			h.logger.Info("chunked upload checksum mismatch", zap.String("uploadId", uploadID))
			http.Error(w, "Checksum mismatch: the reassembled file does not match the declared checksum", http.StatusUnprocessableEntity)
			return
		}
	}

	// The body is fully read; the forward may run for minutes.
	rc := http.NewResponseController(w)
	_ = rc.SetReadDeadline(time.Time{})
	_ = rc.SetWriteDeadline(time.Time{})

	body, contentType := h.spoolMultipart(store, session)
	// The streaming client has no total timeout, so a multi-gigabyte forward is
	// never killed mid-write by the 30s API client.
	uploadResp, err := h.client.UploadAssetStreaming(creds.key, creds.password, contentType, session.Meta.Checksum, body, creds.keyType)
	if err != nil {
		if r.Context().Err() != nil {
			h.logger.Info("chunked upload completion aborted by client", zap.String("uploadId", uploadID))
			return
		}
		h.logger.Error("failed to forward spooled upload to Immich", zap.Error(err), zap.String("uploadId", uploadID))
		http.Error(w, "Failed to upload asset", http.StatusInternalServerError)
		return
	}
	h.relayUploadResponse(w, uploadResp, albumID, creds)
}

// AbortUpload drops a session the client gave up on, freeing the spool now
// instead of waiting for the idle TTL sweep.
func (h *ShareHandler) AbortUpload(w http.ResponseWriter, r *http.Request) {
	store := h.chunkedSessions()
	if store == nil {
		http.NotFound(w, r)
		return
	}

	uploadID := chi.URLParam(r, "uploadID")
	if !uploadIDPattern.MatchString(uploadID) {
		// Nothing could exist under an invalid id; the client's intent is met.
		w.WriteHeader(http.StatusNoContent)
		return
	}

	creds, _, ok := h.authorizeChunkedUpload(w, r)
	if !ok {
		return
	}

	store.Destroy(creds.key, uploadID)
	w.WriteHeader(http.StatusNoContent)
}

// idleDeadlineReader re-arms the request read deadline before every Read, so a
// body that stops delivering bytes for idle is aborted by the transport while a
// slow-but-alive upload keeps going.
type idleDeadlineReader struct {
	r    io.Reader
	rc   *http.ResponseController
	idle time.Duration
}

func (d *idleDeadlineReader) Read(p []byte) (int, error) {
	if d.idle > 0 {
		_ = d.rc.SetReadDeadline(time.Now().Add(d.idle))
	}
	return d.r.Read(p)
}

// spoolMultipart streams the session's chunks into a multipart body with the
// same fields the web client sends on the single-shot path. A goroutine feeds
// an io.Pipe, so no part of the file is ever held in memory.
func (h *ShareHandler) spoolMultipart(store *upload.Store, session *upload.Session) (io.Reader, string) {
	pipeReader, pipeWriter := io.Pipe()
	writer := multipart.NewWriter(pipeWriter)

	go func() {
		chunks := store.Open(session)
		defer chunks.Close()

		err := func() error {
			header := make(textproto.MIMEHeader)
			header.Set("Content-Disposition", fmt.Sprintf(`form-data; name="assetData"; filename=%q`, session.Meta.Name))
			// ContentType was normalized to a bare type/subtype at session
			// creation, so this cannot inject header bytes.
			header.Set("Content-Type", session.Meta.ContentType)
			part, err := writer.CreatePart(header)
			if err != nil {
				return err
			}
			if _, err := io.Copy(part, chunks); err != nil {
				return err
			}
			for field, value := range map[string]string{
				"deviceAssetId":  fmt.Sprintf("web-%d-%s", time.Now().UnixMilli(), session.Meta.Name),
				"deviceId":       "web",
				"fileCreatedAt":  session.Meta.FileCreatedAt,
				"fileModifiedAt": session.Meta.FileModifiedAt,
			} {
				if err := writer.WriteField(field, value); err != nil {
					return err
				}
			}
			return writer.Close()
		}()

		if err != nil {
			// Immich answers duplicates from the checksum header before it
			// reads the body, which closes the pipe under this goroutine.
			// Nothing went wrong upstream, so don't log it as an error.
			if errors.Is(err, io.ErrClosedPipe) || errors.Is(err, os.ErrNotExist) {
				h.logger.Info("upstream stopped reading the spooled upload",
					zap.String("uploadId", session.UploadID), zap.Error(err))
			} else {
				h.logger.Error("failed to stream spooled upload", zap.Error(err), zap.String("uploadId", session.UploadID))
			}
			pipeWriter.CloseWithError(err)
			return
		}
		pipeWriter.Close()
	}()

	return pipeReader, writer.FormDataContentType()
}

// checksumMatches streams SHA-1 over the reassembled chunks and compares it
// with the client's declared checksum (hex or base64, as Immich accepts both).
func checksumMatches(store *upload.Store, session *upload.Session) (bool, error) {
	declared, err := decodeSha1(session.Meta.Checksum)
	if err != nil {
		return false, err
	}

	chunks := store.Open(session)
	defer chunks.Close()

	digest := sha1.New()
	if _, err := io.Copy(digest, chunks); err != nil {
		return false, err
	}
	return bytes.Equal(digest.Sum(nil), declared), nil
}

func decodeSha1(checksum string) ([]byte, error) {
	if sha1HexPattern.MatchString(checksum) {
		return hex.DecodeString(checksum)
	}
	return base64.StdEncoding.DecodeString(checksum)
}
