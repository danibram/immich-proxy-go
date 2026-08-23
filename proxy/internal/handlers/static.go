package handlers

import (
	"embed"
	"fmt"
	"html"
	"io"
	"io/fs"
	"net/http"
	"os"
	"path/filepath"
	"strconv"
	"strings"

	"github.com/danibram/immich-proxy-go/internal/config"
	"go.uber.org/zap"
)

const posthogInjectMarker = "</head>"

// StaticHandler serves static files from the web directory
type StaticHandler struct {
	webDir     string
	embedFS    *embed.FS
	fileServer http.Handler
	logger     *zap.Logger
	posthog    config.PostHogConfig
	security   config.SecurityConfig
	cacheTTL   int
	// chunkedAvailable is the resolved spool state, not the config flag: when
	// the spool fails to open the SPA must fall back to single-shot instead of
	// routing large files to a 404.
	chunkedAvailable bool
}

// NewStaticHandler creates a new static file handler
// If webDir is provided and exists, it serves from disk
// Otherwise, it will use the embedded filesystem if provided
func NewStaticHandler(webDir string, embedFS *embed.FS, posthog config.PostHogConfig, security config.SecurityConfig, chunkedAvailable bool, cacheTTL int, logger *zap.Logger) *StaticHandler {
	h := &StaticHandler{
		webDir:           webDir,
		embedFS:          embedFS,
		logger:           logger,
		posthog:          posthog,
		security:         security,
		cacheTTL:         cacheTTL,
		chunkedAvailable: chunkedAvailable,
	}

	// Try to serve from disk first
	if webDir != "" {
		if info, err := os.Stat(webDir); err == nil && info.IsDir() {
			h.fileServer = http.FileServer(http.Dir(webDir))
			logger.Info("serving static files from disk", zap.String("dir", webDir))
			return h
		}
	}

	// Fall back to embedded filesystem
	if embedFS != nil {
		subFS, err := fs.Sub(*embedFS, "web/dist")
		if err != nil {
			logger.Warn("failed to create sub filesystem", zap.Error(err))
		} else {
			h.fileServer = http.FileServer(http.FS(subFS))
			logger.Info("serving static files from embedded filesystem")
		}
	}

	return h
}

// ServeHTTP serves static files
func (h *StaticHandler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if h.fileServer == nil {
		http.Error(w, "Static files not configured", http.StatusNotFound)
		return
	}

	// Clean the path
	path := r.URL.Path

	// Remove /share/{key} or /s/{key} prefix to get the actual file path
	parts := strings.Split(strings.TrimPrefix(path, "/"), "/")
	if len(parts) >= 2 && (parts[0] == "share" || parts[0] == "s") {
		// Skip "share"/"s" and the key, serve the rest
		if len(parts) > 2 {
			path = "/" + strings.Join(parts[2:], "/")
		} else {
			path = "/"
		}
	}

	// For root path, serve index.html
	if path == "/" || path == "" {
		h.serveIndexHTML(w, r)
		return
	}

	// Check if file exists (for disk-based serving)
	if h.webDir != "" {
		filePath := filepath.Join(h.webDir, path)
		if info, err := os.Stat(filePath); err == nil && !info.IsDir() {
			// Set cache headers for static assets
			// Assets with hashes (js, css) can be cached for a long time
			h.setCacheHeaders(w, path)

			// File exists, serve it
			r.URL.Path = path
			h.fileServer.ServeHTTP(w, r)
			return
		}
	}

	// File doesn't exist, serve index.html for SPA routing
	h.serveIndexHTML(w, r)
}

// setCacheHeaders sets appropriate cache headers based on file type
func (h *StaticHandler) setCacheHeaders(w http.ResponseWriter, path string) {
	if h.cacheTTL <= 0 {
		w.Header().Set("Cache-Control", "no-store, no-cache, must-revalidate, max-age=0")
		w.Header().Set("Pragma", "no-cache")
		w.Header().Set("Expires", "0")
		return
	}

	// Assets in /assets/ folder typically have content hashes and can be cached long
	// e.g., /assets/index-abc123.js, /assets/style-def456.css
	if strings.HasPrefix(path, "/assets/") {
		w.Header().Set("Cache-Control", fmt.Sprintf("public, max-age=%d, immutable", h.cacheTTL))
		return
	}

	// For other static files (favicon, etc), cache for shorter time
	switch {
	case strings.HasSuffix(path, ".ico"):
		w.Header().Set("Cache-Control", fmt.Sprintf("public, max-age=%d", h.cacheTTL))
	case strings.HasSuffix(path, ".png"), strings.HasSuffix(path, ".jpg"), strings.HasSuffix(path, ".svg"):
		w.Header().Set("Cache-Control", fmt.Sprintf("public, max-age=%d", h.cacheTTL))
	default:
		w.Header().Set("Cache-Control", fmt.Sprintf("public, max-age=%d, must-revalidate", h.cacheTTL))
	}
}

// ServeIndex serves the index.html file directly
func (h *StaticHandler) ServeIndex(w http.ResponseWriter, r *http.Request) {
	h.serveIndexHTML(w, r)
}

func (h *StaticHandler) serveIndexHTML(w http.ResponseWriter, r *http.Request) {
	h.RenderIndexWithHead(w, r, "")
}

// RenderIndexWithHead serves index.html with an optional extra chunk of HTML
// injected into <head> (e.g. per-share OpenGraph tags built by the share
// handler). extraHead is inserted verbatim, so callers must pre-escape it.
func (h *StaticHandler) RenderIndexWithHead(w http.ResponseWriter, r *http.Request, extraHead string) {
	if h.webDir == "" {
		http.Error(w, "Static files not configured", http.StatusNotFound)
		return
	}

	filePath := filepath.Join(h.webDir, "index.html")
	content, err := os.ReadFile(filePath)
	if err != nil {
		h.logger.Error("failed to read index.html", zap.String("path", filePath), zap.Error(err))
		http.Error(w, "File not found", http.StatusNotFound)
		return
	}

	page := injectPostHogConfig(string(content), h.posthog)
	page = injectUploadLimits(page, h.security, h.chunkedAvailable)
	if extraHead != "" {
		page = injectHead(page, extraHead)
	}

	w.Header().Set("Content-Type", "text/html; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store, no-cache, must-revalidate, max-age=0")
	w.Header().Set("Pragma", "no-cache")
	w.Header().Set("Expires", "0")
	w.Header().Set("Content-Length", strconv.Itoa(len(page)))
	w.WriteHeader(http.StatusOK)
	w.Write([]byte(page))
}

// injectHead inserts snippet just before </head> (or prepends it if the page
// has no head marker).
func injectHead(pageHTML, snippet string) string {
	if idx := strings.Index(pageHTML, posthogInjectMarker); idx != -1 {
		return pageHTML[:idx] + snippet + pageHTML[idx:]
	}
	return snippet + pageHTML
}

func injectPostHogConfig(pageHTML string, cfg config.PostHogConfig) string {
	cfg.Normalize()
	snippet := fmt.Sprintf(
		`<meta name="ipp-posthog-enabled" content="%s">`+"\n"+
			`<meta name="ipp-posthog-api-key" content="%s">`+"\n"+
			`<meta name="ipp-posthog-host" content="%s">`+"\n"+
			`<meta name="ipp-posthog-disable-session-recording" content="%s">`+"\n"+
			`<meta name="ipp-posthog-autocapture" content="%s">`+"\n",
		html.EscapeString(strconv.FormatBool(cfg.Active())),
		html.EscapeString(cfg.APIKey),
		html.EscapeString(cfg.Host),
		html.EscapeString(strconv.FormatBool(cfg.DisableSessionRecording)),
		html.EscapeString(strconv.FormatBool(cfg.Autocapture)),
	)
	if idx := strings.Index(pageHTML, posthogInjectMarker); idx != -1 {
		return pageHTML[:idx] + snippet + pageHTML[idx:]
	}
	return snippet + pageHTML
}

// injectUploadLimits advertises the upload size rules to the SPA so it can
// pick the chunked or single-shot path without probing. ipp-upload-chunked-max
// is 0 when the spool did not open, which pins the client to single-shot.
func injectUploadLimits(pageHTML string, security config.SecurityConfig, chunkedAvailable bool) string {
	chunkedMax := int64(0)
	if chunkedAvailable {
		chunkedMax = security.MaxChunkedUploadBytes()
	}
	snippet := fmt.Sprintf(
		`<meta name="ipp-upload-chunk-size" content="%d">`+"\n"+
			`<meta name="ipp-upload-chunked-max" content="%d">`+"\n"+
			`<meta name="ipp-upload-single-max" content="%d">`+"\n",
		security.UploadChunkBytes(),
		chunkedMax,
		security.MaxUploadBytes(),
	)
	return injectHead(pageHTML, snippet)
}

// serveFile serves a specific file from the web directory
func (h *StaticHandler) serveFile(w http.ResponseWriter, r *http.Request, filename string, contentType string) {
	if h.webDir == "" {
		http.Error(w, "Static files not configured", http.StatusNotFound)
		return
	}

	filePath := filepath.Join(h.webDir, filename)
	file, err := os.Open(filePath)
	if err != nil {
		h.logger.Error("failed to open file", zap.String("path", filePath), zap.Error(err))
		http.Error(w, "File not found", http.StatusNotFound)
		return
	}
	defer file.Close()

	// Get file info for content length
	info, err := file.Stat()
	if err != nil {
		http.Error(w, "Failed to get file info", http.StatusInternalServerError)
		return
	}

	w.Header().Set("Content-Type", contentType)
	w.Header().Set("Content-Length", fmt.Sprintf("%d", info.Size()))

	// index.html should not be cached (may change on deploy)
	if filename == "index.html" {
		w.Header().Set("Cache-Control", "no-cache, must-revalidate")
	}

	w.WriteHeader(http.StatusOK)

	io.Copy(w, file)
}
