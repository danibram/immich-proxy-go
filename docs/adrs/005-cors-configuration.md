# ADR-005: CORS Configuration

## Status
Accepted

## Context
The original implementation used `AllowedOrigins: ["*"]` with `AllowCredentials: true`, which is insecure and browsers may reject it.

## Decision
Implement a tiered CORS configuration:

1. **Explicit origins** (most secure): If `security.allowed_origins` is set, use that list
2. **Public URL**: If `proxy.public_url` is set, use that as the single allowed origin
3. **Reject all** (default): If neither is configured, reject all cross-origin requests

[CORS middleware](../../proxy-rs/src/middleware.rs)

## Consequences
### Positive
- No insecure wildcard CORS
- Clear configuration requirements for production
- Works correctly with reverse proxies

### Negative
- Requires explicit configuration in production
- May cause confusion during development if not configured
