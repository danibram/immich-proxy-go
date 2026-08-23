package config

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/spf13/viper"
)

type Config struct {
	Immich    ImmichConfig    `mapstructure:"immich"`
	Proxy     ProxyConfig     `mapstructure:"proxy"`
	Options   OptionsConfig   `mapstructure:"options"`
	Security  SecurityConfig  `mapstructure:"security"`
	Analytics AnalyticsConfig `mapstructure:"analytics"`
}

type ImmichConfig struct {
	URL string `mapstructure:"url"`
}

type ProxyConfig struct {
	Port      int    `mapstructure:"port"`
	PublicURL string `mapstructure:"public_url"`
}

type OptionsConfig struct {
	AllowDownload      bool         `mapstructure:"allow_download"`
	ShowMetadata       bool         `mapstructure:"show_metadata"`
	CacheTTL           int          `mapstructure:"cache_ttl"`
	MaxDownloadQuality MediaQuality `mapstructure:"max_download_quality"`
	MaxZoomQuality     MediaQuality `mapstructure:"max_zoom_quality"`
	// ShareMediaCacheTTL is the max-age (seconds) advertised for thumbnails of
	// PUBLIC shares, so a CDN/browser can cache them and spare Immich the
	// repeat traffic. 0 disables it (thumbnails stay no-store). Password-
	// protected shares are NEVER publicly cached regardless of this value.
	ShareMediaCacheTTL int `mapstructure:"share_media_cache_ttl"`
	// ProtectedMediaCacheTTL is the max-age (seconds) for thumbnails of
	// PASSWORD-PROTECTED shares. These are marked Cache-Control: private, so
	// only the authenticated visitor's own browser caches them — shared caches
	// (CDNs) must not, which prevents serving them without the password. 0
	// disables it (thumbnails stay no-store).
	ProtectedMediaCacheTTL int `mapstructure:"protected_media_cache_ttl"`
}

type MediaQuality string

const (
	QualityPreview  MediaQuality = "preview"
	QualityFullsize MediaQuality = "fullsize"
	QualityOriginal MediaQuality = "original"
)

// DownloadQuality defaults to original for backward compatibility. Invalid
// values can only exist in hand-built configs (tests); Load rejects them.
func (o OptionsConfig) DownloadQuality() MediaQuality {
	switch o.MaxDownloadQuality {
	case QualityPreview, QualityFullsize, QualityOriginal:
		return o.MaxDownloadQuality
	default:
		return QualityOriginal
	}
}

// ZoomQuality defaults to preview, so enabling the feature never silently
// increases bandwidth or exposes more pixels on existing installations.
func (o OptionsConfig) ZoomQuality() MediaQuality {
	if o.MaxZoomQuality == QualityFullsize {
		return QualityFullsize
	}
	return QualityPreview
}

type SecurityConfig struct {
	// RateLimit is the number of requests per minute for general endpoints
	RateLimit int `mapstructure:"rate_limit"`
	// PasswordRateLimit is the number of password attempts per minute
	PasswordRateLimit int `mapstructure:"password_rate_limit"`
	// MaxUploadSize is the maximum upload size in MB
	MaxUploadSize int64 `mapstructure:"max_upload_size"`
	// AllowedOrigins is a list of allowed CORS origins (empty = same origin only)
	AllowedOrigins []string `mapstructure:"allowed_origins"`
	// EnableHSTS enables HTTP Strict Transport Security header
	EnableHSTS bool `mapstructure:"enable_hsts"`
	// CookieSecret is used for signing cookies (auto-generated if empty)
	CookieSecret string `mapstructure:"cookie_secret"`
	// HotlinkProtection blocks direct URL access to images/videos (must be loaded via web app)
	HotlinkProtection bool `mapstructure:"hotlink_protection"`
	// TrustProxyHeaders enables trusting X-Forwarded-For / X-Real-IP /
	// X-Forwarded-Proto headers. MUST only be true when the proxy is run
	// behind a reverse proxy that sets / strips those headers, otherwise
	// clients can spoof their IP to bypass per-IP rate limits.
	TrustProxyHeaders bool `mapstructure:"trust_proxy_headers"`
	// ForceSecureCookies, when true, always marks auth cookies with the
	// Secure attribute regardless of the request scheme. Useful behind a
	// reverse proxy that terminates TLS.
	ForceSecureCookies bool `mapstructure:"force_secure_cookies"`
	// MaxConcurrentDownloadJobs caps simultaneous ZIP download jobs to
	// prevent disk-fill DoS. 0 disables the cap.
	MaxConcurrentDownloadJobs int `mapstructure:"max_concurrent_download_jobs"`
	// ChunkedUploadEnabled advertises the chunked upload endpoints to the web
	// client. When false, session creation answers 404 and the client sends
	// every file in one request.
	ChunkedUploadEnabled bool `mapstructure:"chunked_upload_enabled"`
	// UploadChunkSize is the chunk size in MB. Must stay below the smallest
	// body limit on the path to this proxy — Cloudflare's free plan rejects
	// request bodies over 100 MB at the edge, so the origin never sees them.
	UploadChunkSize int64 `mapstructure:"upload_chunk_size"`
	// MaxChunkedUploadSize is the largest file (MB) a chunked upload may
	// declare. Bounds spool disk use together with MaxUploadSessions.
	MaxChunkedUploadSize int64 `mapstructure:"max_chunked_upload_size"`
	// UploadSpoolDir holds the per-session chunk files. Empty resolves to
	// <temp dir>/ipp-upload-spool. Wiped on startup.
	UploadSpoolDir string `mapstructure:"upload_spool_dir"`
	// MaxUploadSessions caps live chunked sessions across all shares.
	MaxUploadSessions int `mapstructure:"max_upload_sessions"`
	// MaxUploadSessionsPerShare caps live chunked sessions for one share key,
	// so a single share cannot claim the whole instance-wide pool. 0 lets the
	// store derive a fair fraction of MaxUploadSessions.
	MaxUploadSessionsPerShare int `mapstructure:"max_upload_sessions_per_share"`
	// UploadSessionTTL is how long a session may stay idle before the janitor
	// destroys it and its chunks.
	UploadSessionTTL time.Duration `mapstructure:"upload_session_ttl"`
}

// Defaults applied when a value is missing or nonsensical. Exported so the
// meta-tag injection and the spool store agree on the same numbers.
const (
	DefaultUploadChunkSizeMB      int64 = 50
	DefaultMaxChunkedUploadSizeMB int64 = 2048
	DefaultMaxUploadSessions            = 20
	DefaultUploadSessionTTL             = 2 * time.Hour
	// MaxAllowedChunkSizeMB keeps a configured chunk under the 100 MB CDN
	// body cap this feature exists to work around.
	MaxAllowedChunkSizeMB int64 = 95
	// MaxAllowedChunkedUploadSizeMB bounds the largest declarable file. The
	// spool worst case is max_upload_sessions * this value, so an unbounded
	// value would let one config fill the disk. 16 GB is generous for photos
	// and long videos while keeping the ceiling explicit.
	MaxAllowedChunkedUploadSizeMB int64 = 16384
	// spoolDirName is appended to the OS temp dir when upload_spool_dir is
	// empty.
	spoolDirName = "ipp-upload-spool"
)

// UploadChunkBytes is the chunk size in bytes, falling back to the default
// when the configured value is unusable (hand-built configs in tests).
func (s SecurityConfig) UploadChunkBytes() int64 {
	size := s.UploadChunkSize
	if size <= 0 || size > MaxAllowedChunkSizeMB {
		size = DefaultUploadChunkSizeMB
	}
	return size * 1024 * 1024
}

// MaxChunkedUploadBytes is the largest declared chunked file size in bytes.
// Never smaller than one chunk, otherwise no chunked upload could start.
func (s SecurityConfig) MaxChunkedUploadBytes() int64 {
	size := s.MaxChunkedUploadSize
	if size <= 0 {
		size = DefaultMaxChunkedUploadSizeMB
	}
	bytes := size * 1024 * 1024
	if chunk := s.UploadChunkBytes(); bytes < chunk {
		return chunk
	}
	return bytes
}

// MaxUploadBytes is the single-request upload cap in bytes.
func (s SecurityConfig) MaxUploadBytes() int64 {
	if s.MaxUploadSize <= 0 {
		return 0
	}
	return s.MaxUploadSize * 1024 * 1024
}

// SpoolDir is the resolved chunk spool directory.
func (s SecurityConfig) SpoolDir() string {
	if s.UploadSpoolDir != "" {
		return s.UploadSpoolDir
	}
	return filepath.Join(os.TempDir(), spoolDirName)
}

// UploadSessions is the live-session cap.
func (s SecurityConfig) UploadSessions() int {
	if s.MaxUploadSessions <= 0 {
		return DefaultMaxUploadSessions
	}
	return s.MaxUploadSessions
}

// UploadSessionsPerShare is the per-share session cap. 0 lets the store derive
// a fraction of the instance cap.
func (s SecurityConfig) UploadSessionsPerShare() int {
	if s.MaxUploadSessionsPerShare < 0 {
		return 0
	}
	return s.MaxUploadSessionsPerShare
}

// SessionTTL is the idle lifetime of a chunked upload session.
func (s SecurityConfig) SessionTTL() time.Duration {
	if s.UploadSessionTTL <= 0 {
		return DefaultUploadSessionTTL
	}
	return s.UploadSessionTTL
}

type AnalyticsConfig struct {
	PostHog PostHogConfig `mapstructure:"posthog"`
}

// PostHogConfig is injected into index.html at runtime when the proxy serves the SPA.
type PostHogConfig struct {
	Enabled                 bool   `mapstructure:"enabled"`
	APIKey                  string `mapstructure:"api_key"`
	Host                    string `mapstructure:"host"`
	DisableSessionRecording bool   `mapstructure:"disable_session_recording"`
	Autocapture             bool   `mapstructure:"autocapture"`
}

func Load(configPath string) (*Config, error) {
	v := viper.New()

	// Set defaults
	v.SetDefault("immich.url", "http://localhost:2283")
	v.SetDefault("proxy.port", 3000)
	v.SetDefault("proxy.public_url", "")
	v.SetDefault("options.allow_download", true)
	v.SetDefault("options.show_metadata", true)
	v.SetDefault("options.cache_ttl", 3600)
	v.SetDefault("options.max_download_quality", string(QualityOriginal))
	v.SetDefault("options.max_zoom_quality", string(QualityPreview))
	v.SetDefault("options.share_media_cache_ttl", 0)     // off: public thumbnails are not CDN-cached unless opted in
	v.SetDefault("options.protected_media_cache_ttl", 0) // off: protected thumbnails stay no-store unless opted in

	// Security defaults
	v.SetDefault("security.rate_limit", 1000)            // 1000 requests per minute
	v.SetDefault("security.password_rate_limit", 5)      // 5 password attempts per minute
	v.SetDefault("security.max_upload_size", 100)        // 100 MB max upload
	v.SetDefault("security.allowed_origins", []string{}) // Empty = same origin only
	v.SetDefault("security.enable_hsts", false)
	v.SetDefault("security.cookie_secret", "")
	v.SetDefault("security.hotlink_protection", false)   // Disable by default for compatibility
	v.SetDefault("security.trust_proxy_headers", false)  // Safe default: don't trust spoofable headers
	v.SetDefault("security.force_secure_cookies", false) // Opt-in for behind-TLS-proxy deployments
	v.SetDefault("security.max_concurrent_download_jobs", 5)
	v.SetDefault("security.chunked_upload_enabled", true)
	v.SetDefault("security.upload_chunk_size", DefaultUploadChunkSizeMB)
	v.SetDefault("security.max_chunked_upload_size", DefaultMaxChunkedUploadSizeMB)
	v.SetDefault("security.upload_spool_dir", "")
	v.SetDefault("security.max_upload_sessions", DefaultMaxUploadSessions)
	v.SetDefault("security.max_upload_sessions_per_share", 0)
	v.SetDefault("security.upload_session_ttl", DefaultUploadSessionTTL.String())

	setPostHogViperDefaults(v)

	// Environment variables
	v.SetEnvPrefix("IPP")
	v.SetEnvKeyReplacer(strings.NewReplacer(".", "_"))
	v.AutomaticEnv()

	// Also support legacy env vars
	v.BindEnv("immich.url", "IMMICH_URL")
	v.BindEnv("proxy.port", "IPP_PORT", "PORT")
	v.BindEnv("proxy.public_url", "PUBLIC_BASE_URL", "PUBLIC_URL")
	v.BindEnv("security.cookie_secret", "IPP_COOKIE_SECRET", "COOKIE_SECRET")

	// Config file
	if configPath != "" {
		v.SetConfigFile(configPath)
	} else {
		v.SetConfigName("config")
		v.SetConfigType("yaml")
		v.AddConfigPath(".")
		v.AddConfigPath("/app")
	}

	// Read config file (optional)
	if err := v.ReadInConfig(); err != nil {
		if _, ok := err.(viper.ConfigFileNotFoundError); !ok {
			// Only return error if it's not a "file not found" error
			// Config file is optional - env vars can be used instead
			return nil, err
		}
	}

	var cfg Config
	if err := v.Unmarshal(&cfg); err != nil {
		return nil, err
	}
	if err := validateMediaQualities(cfg.Options); err != nil {
		return nil, err
	}
	if err := validateChunkedUpload(cfg.Security); err != nil {
		return nil, err
	}

	// PostHog is config-file only (no IPP_ANALYTICS_POSTHOG_* env overrides).
	if err := applyAnalyticsFromConfigFile(&cfg, v); err != nil {
		return nil, err
	}

	return &cfg, nil
}

func validateMediaQualities(options OptionsConfig) error {
	switch options.MaxDownloadQuality {
	case QualityPreview, QualityFullsize, QualityOriginal:
	default:
		return fmt.Errorf("options.max_download_quality must be preview, fullsize, or original")
	}
	switch options.MaxZoomQuality {
	case QualityPreview, QualityFullsize:
	default:
		return fmt.Errorf("options.max_zoom_quality must be preview or fullsize")
	}
	return nil
}

func validateChunkedUpload(security SecurityConfig) error {
	if !security.ChunkedUploadEnabled {
		return nil
	}
	if security.UploadChunkSize <= 0 || security.UploadChunkSize > MaxAllowedChunkSizeMB {
		return fmt.Errorf("security.upload_chunk_size must be between 1 and %d MB (CDN body caps start at 100 MB)", MaxAllowedChunkSizeMB)
	}
	if security.MaxChunkedUploadSize < security.UploadChunkSize {
		return fmt.Errorf("security.max_chunked_upload_size must be at least security.upload_chunk_size")
	}
	if security.MaxChunkedUploadSize > MaxAllowedChunkedUploadSizeMB {
		return fmt.Errorf("security.max_chunked_upload_size must be at most %d MB (spool worst case is max_upload_sessions times this value)", MaxAllowedChunkedUploadSizeMB)
	}
	if security.MaxUploadSessions <= 0 {
		return fmt.Errorf("security.max_upload_sessions must be greater than 0")
	}
	if security.MaxUploadSessionsPerShare < 0 {
		return fmt.Errorf("security.max_upload_sessions_per_share must not be negative")
	}
	if security.UploadSessionTTL <= 0 {
		return fmt.Errorf("security.upload_session_ttl must be greater than 0")
	}
	if clean := filepath.Clean(security.UploadSpoolDir); security.UploadSpoolDir != "" && (clean == "/" || clean == ".") {
		return fmt.Errorf("security.upload_spool_dir must not be the filesystem root or the working directory")
	}
	return nil
}

func applyAnalyticsFromConfigFile(cfg *Config, v *viper.Viper) error {
	configFile := v.ConfigFileUsed()
	if configFile == "" {
		cfg.Analytics = AnalyticsConfig{PostHog: defaultPostHogConfig()}
		return nil
	}

	fv := viper.New()
	fv.SetConfigFile(configFile)
	setPostHogViperDefaults(fv)

	if err := fv.ReadInConfig(); err != nil {
		return err
	}

	var section struct {
		Analytics AnalyticsConfig `mapstructure:"analytics"`
	}
	if err := fv.Unmarshal(&section); err != nil {
		return err
	}

	cfg.Analytics = section.Analytics
	cfg.Analytics.PostHog.Normalize()
	return nil
}
