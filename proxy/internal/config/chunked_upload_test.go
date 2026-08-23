package config

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func writeConfig(t *testing.T, body string) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "config.yaml")
	if err := os.WriteFile(path, []byte(body), 0o600); err != nil {
		t.Fatal(err)
	}
	return path
}

func TestLoadChunkedUploadDefaults(t *testing.T) {
	cfg, err := Load(writeConfig(t, "{}\n"))
	if err != nil {
		t.Fatal(err)
	}
	security := cfg.Security
	if !security.ChunkedUploadEnabled {
		t.Fatal("chunked uploads must be on by default")
	}
	if security.UploadChunkBytes() != 50*1024*1024 {
		t.Fatalf("chunk bytes = %d", security.UploadChunkBytes())
	}
	if security.MaxChunkedUploadBytes() != 2048*1024*1024 {
		t.Fatalf("max chunked bytes = %d", security.MaxChunkedUploadBytes())
	}
	if security.UploadSessions() != 20 {
		t.Fatalf("session cap = %d", security.UploadSessions())
	}
	if security.SessionTTL() != 2*time.Hour {
		t.Fatalf("session ttl = %s", security.SessionTTL())
	}
	if !strings.HasSuffix(security.SpoolDir(), "ipp-upload-spool") {
		t.Fatalf("spool dir = %q", security.SpoolDir())
	}
}

func TestLoadRejectsChunkSizeAboveCDNCap(t *testing.T) {
	// A 120 MB chunk would be rejected by the very CDN this feature works
	// around, so refuse to start rather than fail every large upload.
	path := writeConfig(t, "security:\n  upload_chunk_size: 120\n")
	if _, err := Load(path); err == nil {
		t.Fatal("expected a chunk size above the CDN cap to fail config loading")
	}
}

func TestLoadRejectsMaxSmallerThanChunk(t *testing.T) {
	path := writeConfig(t, "security:\n  upload_chunk_size: 50\n  max_chunked_upload_size: 10\n")
	if _, err := Load(path); err == nil {
		t.Fatal("expected max_chunked_upload_size below one chunk to fail config loading")
	}
}

func TestLoadRejectsMaxAboveUpperBound(t *testing.T) {
	// The spool worst case is max_upload_sessions * max_chunked_upload_size, so
	// an unbounded declared max would let one config fill the disk.
	path := writeConfig(t, "security:\n  max_chunked_upload_size: 100000\n")
	if _, err := Load(path); err == nil {
		t.Fatal("expected a max above the upper bound to fail config loading")
	}
}

func TestLoadRejectsNegativePerShareCap(t *testing.T) {
	path := writeConfig(t, "security:\n  max_upload_sessions_per_share: -1\n")
	if _, err := Load(path); err == nil {
		t.Fatal("expected a negative per-share cap to fail config loading")
	}
}

func TestLoadSkipsChunkedValidationWhenDisabled(t *testing.T) {
	path := writeConfig(t, "security:\n  chunked_upload_enabled: false\n  upload_chunk_size: 0\n")
	cfg, err := Load(path)
	if err != nil {
		t.Fatalf("a disabled feature must not block startup: %v", err)
	}
	if cfg.Security.ChunkedUploadEnabled {
		t.Fatal("expected chunked uploads to stay off")
	}
}

func TestUploadLimitAccessorsFallBackOnUnusableValues(t *testing.T) {
	// Hand-built configs (tests, embedded use) can leave these at zero.
	empty := SecurityConfig{}
	if empty.UploadChunkBytes() != 50*1024*1024 {
		t.Fatalf("chunk bytes = %d", empty.UploadChunkBytes())
	}
	if empty.MaxUploadBytes() != 0 {
		t.Fatalf("expected no advertised single cap, got %d", empty.MaxUploadBytes())
	}

	// A maximum below one chunk would make every chunked upload impossible.
	tiny := SecurityConfig{UploadChunkSize: 50, MaxChunkedUploadSize: 1}
	if tiny.MaxChunkedUploadBytes() != tiny.UploadChunkBytes() {
		t.Fatalf("expected the maximum raised to one chunk, got %d", tiny.MaxChunkedUploadBytes())
	}
}
