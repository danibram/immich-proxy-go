package handlers

import (
	"github.com/danibram/immich-proxy-go/internal/config"
	"github.com/danibram/immich-proxy-go/internal/immich"
	"github.com/danibram/immich-proxy-go/internal/upload"
	"go.uber.org/zap"
)

// ShareHandler handles shared link requests
type ShareHandler struct {
	client       *immich.Client
	config       *config.Config
	logger       *zap.Logger
	cookieSecret []byte
	authzCache   *shareAuthzCache
	// uploadSessions is nil when chunked uploads are disabled (or the spool
	// could not be prepared); the endpoints then answer 404 and the client
	// uploads each file in one request.
	uploadSessions *upload.Store
}

// NewShareHandler creates a new share handler
func NewShareHandler(client *immich.Client, cfg *config.Config, logger *zap.Logger, cookieSecret string) *ShareHandler {
	h := &ShareHandler{
		client:       client,
		config:       cfg,
		logger:       logger,
		cookieSecret: []byte(cookieSecret),
		authzCache:   newShareAuthzCache(),
	}

	if cfg.Security.ChunkedUploadEnabled {
		store, err := upload.NewStore(upload.Options{
			Root:        cfg.Security.SpoolDir(),
			ChunkSize:   cfg.Security.UploadChunkBytes(),
			MaxSize:     cfg.Security.MaxChunkedUploadBytes(),
			MaxSessions: cfg.Security.UploadSessions(),
			MaxPerShare: cfg.Security.UploadSessionsPerShare(),
			TTL:         cfg.Security.SessionTTL(),
			Logger:      logger,
		})
		if err != nil {
			// Falling back to single-shot uploads beats refusing to serve.
			logger.Error("chunked uploads disabled: spool unavailable",
				zap.String("dir", cfg.Security.SpoolDir()), zap.Error(err))
		} else {
			store.StartGC(chunkedSpoolGCInterval)
			h.uploadSessions = store
			logger.Info("chunked uploads enabled",
				zap.String("spool_dir", cfg.Security.SpoolDir()),
				zap.Int64("chunk_size_bytes", store.ChunkSize()),
				zap.Int64("max_file_bytes", store.MaxSize()),
				zap.Int("max_sessions", cfg.Security.UploadSessions()),
			)
		}
	}

	return h
}

// Close releases the chunked upload spool. Safe to call on a handler that
// never had one.
func (h *ShareHandler) Close() {
	if h.uploadSessions != nil {
		h.uploadSessions.Close()
	}
}
