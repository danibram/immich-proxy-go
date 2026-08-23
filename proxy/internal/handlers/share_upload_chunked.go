package handlers

import (
	"bytes"
	"crypto/sha1"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"mime/multipart"
	"net/http"
	"net/textproto"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"time"

	"github.com/danibram/immich-proxy-go/internal/upload"
	"github.com/go-chi/chi/v5"
	"go.uber.org/zap"
)

// Chunked uploads exist because CDNs cap request bodies: Cloudflare's free
// plan rejects anything over 100 MB at the edge, so a video POSTed in one
// piece never reaches this process. The client splits the file, PUTs chunks
// that fit under the cap, and the proxy streams the reassembled file to
// Immich as one ordinary multipart upload.
const (
	// maxSessionRequestBody bounds the session-creation JSON.
	maxSessionRequestBody = 8 * 1024
	// maxUploadNameLength caps the stored filename (ext4/APFS allow 255).
	maxUploadNameLength = 255
	// maxUploadTimestampLength bounds the client-supplied timestamps before
	// they are parsed.
	maxUploadTimestampLength = 64
	// chunkedSpoolGCInterval is how often the janitor looks for idle sessions.
	chunkedSpoolGCInterval = 5 * time.Minute
)

type createSessionRequest struct {
	Name           string `json:"name"`
	Size           int64  `json:"size"`
	Checksum       string `json:"checksum"`
	ContentType    string `json:"contentType"`
	FileCreatedAt  string `json:"fileCreatedAt"`
	FileModifiedAt string `json:"fileModifiedAt"`
}

type createSessionResponse struct {
	SessionID   string `json:"sessionId"`
	ChunkSize   int64  `json:"chunkSize"`
	TotalChunks int    `json:"totalChunks"`
}

// isAllowedMediaContentType is isAllowedContentType without multipart: chunk
// bodies are raw bytes, and the declared type is what the proxy later hands
// Immich as the part's Content-Type.
func isAllowedMediaContentType(contentType string) bool {
	baseType := contentType
	if idx := strings.Index(contentType, ";"); idx != -1 {
		baseType = strings.TrimSpace(contentType[:idx])
	}
	baseType = strings.ToLower(baseType)
	return strings.HasPrefix(baseType, "image/") || strings.HasPrefix(baseType, "video/")
}

// sanitizeUploadName reduces a client-supplied name to a bare filename. Path
// components are dropped (not rejected) so "../../etc/passwd" becomes
// "passwd"; the result is only ever used as a multipart filename, never as a
// path on this host, but the spool and Immich both see it.
func sanitizeUploadName(name string) (string, bool) {
	name = strings.TrimSpace(name)
	// Windows clients send backslash separators; filepath.Base on Linux
	// would keep them inside the "filename".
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
// disabled. Every endpoint answers 404 on nil: a disabled feature must look
// like it was never routed, so the client falls back to single-shot uploads.
func (h *ShareHandler) chunkedSessions() *upload.Store {
	return h.uploadSessions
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

// CreateUploadSession opens a chunked upload session for one file.
func (h *ShareHandler) CreateUploadSession(w http.ResponseWriter, r *http.Request) {
	store := h.chunkedSessions()
	if store == nil {
		http.NotFound(w, r)
		return
	}
	r.Body = http.MaxBytesReader(w, r.Body, maxSessionRequestBody)

	creds, _, ok := h.authorizeChunkedUpload(w, r)
	if !ok {
		return
	}

	var req createSessionRequest
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
		http.Error(w, "Invalid JSON body", http.StatusBadRequest)
		return
	}

	name, ok := sanitizeUploadName(req.Name)
	if !ok {
		http.Error(w, "Invalid file name", http.StatusBadRequest)
		return
	}
	if req.Size <= 0 {
		http.Error(w, "size must be greater than 0", http.StatusBadRequest)
		return
	}
	if req.Size > store.MaxSize() {
		http.Error(w, fmt.Sprintf("File too large. Maximum size is %d MB", store.MaxSize()/(1024*1024)), http.StatusRequestEntityTooLarge)
		return
	}
	if !isAllowedMediaContentType(req.ContentType) {
		http.Error(w, "Invalid file type. Only images and videos are allowed", http.StatusUnsupportedMediaType)
		return
	}
	if req.Checksum != "" && !isValidSha1Checksum(req.Checksum) {
		http.Error(w, "Invalid checksum: expected SHA-1 as 40-char hex or base64", http.StatusBadRequest)
		return
	}

	session, err := store.Create(creds.key, upload.Meta{
		Name:           name,
		Size:           req.Size,
		Checksum:       req.Checksum,
		ContentType:    req.ContentType,
		FileCreatedAt:  uploadTimestamp(req.FileCreatedAt),
		FileModifiedAt: uploadTimestamp(req.FileModifiedAt),
	})
	if err != nil {
		switch {
		case errors.Is(err, upload.ErrTooManySessions):
			h.logger.Info("chunked upload rejected: session cap reached", zap.Int("live", store.Count()))
			http.Error(w, "Too many uploads in progress, try again shortly", http.StatusTooManyRequests)
		case errors.Is(err, upload.ErrTooLarge):
			http.Error(w, fmt.Sprintf("File too large. Maximum size is %d MB", store.MaxSize()/(1024*1024)), http.StatusRequestEntityTooLarge)
		default:
			h.logger.Error("failed to create upload session", zap.Error(err))
			http.Error(w, "Failed to create upload session", http.StatusInternalServerError)
		}
		return
	}

	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(http.StatusCreated)
	if err := json.NewEncoder(w).Encode(createSessionResponse{
		SessionID:   session.ID,
		ChunkSize:   session.ChunkSize,
		TotalChunks: session.TotalChunks,
	}); err != nil {
		h.logger.Error("failed to encode upload session response", zap.Error(err))
	}
}

// PutUploadChunk stores one chunk. Re-PUTting an index overwrites it, so a
// client that lost the answer to a chunk can simply send it again.
func (h *ShareHandler) PutUploadChunk(w http.ResponseWriter, r *http.Request) {
	store := h.chunkedSessions()
	if store == nil {
		http.NotFound(w, r)
		return
	}

	creds, _, ok := h.authorizeChunkedUpload(w, r)
	if !ok {
		return
	}

	session, err := store.Get(creds.key, chi.URLParam(r, "sessionID"))
	if err != nil {
		http.NotFound(w, r)
		return
	}

	index, err := strconv.Atoi(chi.URLParam(r, "index"))
	if err != nil || index < 0 || index >= session.TotalChunks {
		http.Error(w, "Invalid chunk index", http.StatusBadRequest)
		return
	}

	expected := session.ChunkLen(index)
	// The server-wide ReadTimeout is sized for small API calls; a 50 MB chunk
	// on a slow uplink needs longer. MaxBytesReader caps the exposure.
	_ = http.NewResponseController(w).SetReadDeadline(time.Time{})
	r.Body = http.MaxBytesReader(w, r.Body, expected+1)

	if err := store.WriteChunk(session, index, r.Body); err != nil {
		switch {
		case errors.Is(err, upload.ErrChunkIndex):
			http.Error(w, "Invalid chunk index", http.StatusBadRequest)
		case errors.Is(err, upload.ErrChunkSize):
			http.Error(w, fmt.Sprintf("Chunk %d must be exactly %d bytes", index, expected), http.StatusBadRequest)
		default:
			var maxBytesErr *http.MaxBytesError
			if errors.As(err, &maxBytesErr) {
				http.Error(w, fmt.Sprintf("Chunk %d must be exactly %d bytes", index, expected), http.StatusBadRequest)
				return
			}
			if r.Context().Err() != nil {
				h.logger.Info("chunk upload aborted by client", zap.String("sessionId", session.ID), zap.Int("index", index))
				return
			}
			h.logger.Error("failed to spool chunk", zap.Error(err), zap.String("sessionId", session.ID), zap.Int("index", index))
			http.Error(w, "Failed to store chunk", http.StatusInternalServerError)
		}
		return
	}

	w.WriteHeader(http.StatusNoContent)
}

// CompleteUploadSession reassembles the spooled chunks and forwards them to
// Immich as one multipart upload.
func (h *ShareHandler) CompleteUploadSession(w http.ResponseWriter, r *http.Request) {
	store := h.chunkedSessions()
	if store == nil {
		http.NotFound(w, r)
		return
	}

	creds, albumID, ok := h.authorizeChunkedUpload(w, r)
	if !ok {
		return
	}

	session, err := store.Get(creds.key, chi.URLParam(r, "sessionID"))
	if err != nil {
		http.NotFound(w, r)
		return
	}

	if err := store.Verify(session); err != nil {
		h.logger.Info("chunked upload completion rejected: spool incomplete",
			zap.String("sessionId", session.ID), zap.Error(err))
		http.Error(w, "Upload is incomplete: some chunks are missing or the wrong size", http.StatusBadRequest)
		return
	}

	if session.Meta.Checksum != "" {
		match, err := checksumMatches(store, session)
		if err != nil {
			h.logger.Error("failed to verify spooled checksum", zap.Error(err), zap.String("sessionId", session.ID))
			http.Error(w, "Failed to verify upload", http.StatusInternalServerError)
			return
		}
		if !match {
			// The reassembled bytes are not the file the client described:
			// nothing good can come from handing them to Immich.
			store.Destroy(session.ID)
			h.logger.Info("chunked upload checksum mismatch; session destroyed", zap.String("sessionId", session.ID))
			http.Error(w, "Checksum mismatch: the reassembled file does not match the declared checksum", http.StatusUnprocessableEntity)
			return
		}
	}

	// Forwarding a multi-gigabyte file upstream outlasts the server-wide
	// write deadline, which is sized for ordinary API responses.
	responseControl := http.NewResponseController(w)
	_ = responseControl.SetWriteDeadline(time.Time{})
	_ = responseControl.SetReadDeadline(time.Time{})

	body, contentType := h.spoolMultipart(store, session)
	uploadResp, err := h.client.UploadAssetWithKeyType(creds.key, creds.password, contentType, session.Meta.Checksum, body, creds.keyType)
	if err != nil {
		if r.Context().Err() != nil {
			h.logger.Info("chunked upload completion aborted by client", zap.String("sessionId", session.ID))
			return
		}
		// Keep the spool: the client can retry completion without re-sending
		// a single byte.
		h.logger.Error("failed to forward spooled upload to Immich", zap.Error(err), zap.String("sessionId", session.ID))
		http.Error(w, "Failed to upload asset", http.StatusInternalServerError)
		return
	}

	status := uploadResp.StatusCode
	h.relayUploadResponse(w, uploadResp, albumID, creds)

	// Immich has the bytes (or refused them for a reason a retry won't fix):
	// the spool has no further use. A 5xx keeps the session so completion can
	// be retried without resending a byte. Destroying only after the relay
	// keeps the chunks alive while the request body may still be streaming.
	if status < http.StatusInternalServerError {
		store.Destroy(session.ID)
	}
}

// AbortUploadSession drops a session the client gave up on.
func (h *ShareHandler) AbortUploadSession(w http.ResponseWriter, r *http.Request) {
	store := h.chunkedSessions()
	if store == nil {
		http.NotFound(w, r)
		return
	}

	creds, _, ok := h.authorizeChunkedUpload(w, r)
	if !ok {
		return
	}

	session, err := store.Get(creds.key, chi.URLParam(r, "sessionID"))
	if err != nil {
		// Already gone: the client's intent is satisfied either way.
		w.WriteHeader(http.StatusNoContent)
		return
	}

	store.Destroy(session.ID)
	w.WriteHeader(http.StatusNoContent)
}

// spoolMultipart streams the session's chunks into a multipart body with the
// same fields the web client sends on the single-shot path. The body is
// produced by a goroutine through an io.Pipe, so no part of the file is ever
// held in memory.
func (h *ShareHandler) spoolMultipart(store *upload.Store, session *upload.Session) (io.Reader, string) {
	pipeReader, pipeWriter := io.Pipe()
	writer := multipart.NewWriter(pipeWriter)

	go func() {
		chunks := store.Open(session)
		defer chunks.Close()

		err := func() error {
			header := make(textproto.MIMEHeader)
			header.Set("Content-Disposition", fmt.Sprintf(`form-data; name="assetData"; filename=%q`, session.Meta.Name))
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
					zap.String("sessionId", session.ID), zap.Error(err))
			} else {
				h.logger.Error("failed to stream spooled upload", zap.Error(err), zap.String("sessionId", session.ID))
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
