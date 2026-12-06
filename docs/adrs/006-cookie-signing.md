# ADR-006: Share sessions

## Status

Accepted. Replaces the signed password cookie design.

## Decision

After Immich confirms a password, the proxy issues a random 256-bit session ID
in the `immich-share-session` cookie. The cookie uses `HttpOnly` and
`SameSite=Strict`, with `Secure` on HTTPS or when forced by configuration.

The proxy holds the credentials in memory for Immich v2 and v3. It checks the
link identifier, whether the URL uses a key or a slug, and the expiry on each
cookie lookup. Sessions last up to 24 hours and end earlier if the link expires.
Signing in again replaces the previous session under the store lock. Concurrent
renewals of the same session produce one successor. Issuing that successor
requires the Immich check to still be current.

The proxy revokes cookie sessions when Immich rejects their credentials or
confirms that the link became public. The same authorization result invalidates
cached media permissions. A rejected password affects that credential. A missing
or expired link invalidates all its permissions. A public transition keeps the
anonymous permission and drops the protected ones. Responses can expire the legacy
`immich-share-password` cookie without touching a newer session.

An in-flight check cannot recreate a media grant after invalidation. Link-wide
invalidation preserves sessions and grants established by newer checks.
Transient failures preserve sessions. Only a link authorization check can
revoke a session. A denied media response does not make that decision.

The proxy stores up to 4,096 live sessions. It reclaims expired entries and
keeps active sessions when the store is full.

## Consequences

Users sign in again after upgrading from signed password cookies or after a
proxy restart. Each instance has its own sessions.

[Session storage](../../proxy-rs/src/share/sessions.rs) ·
[Password endpoint](../../proxy-rs/src/share/read.rs)
