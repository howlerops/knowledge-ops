//! Request signature verification (before the body is parsed).

use hmac::{Hmac, Mac};
use ko_auth::Secret;
use sha2::Sha256;

/// Requests whose timestamp is further than this from the clock are refused.
pub(crate) const MAX_SKEW_SECS: i64 = 300;

/// `true` when `signature` (`v0=<hex>`) is the HMAC-SHA256 of `v0:{timestamp}:{body}` under
/// `secret` and `timestamp` is within [`MAX_SKEW_SECS`] of `now` (unix seconds). The MAC is
/// compared in constant time.
pub(crate) fn verify(
    secret: &Secret,
    now: i64,
    timestamp: &str,
    signature: &str,
    body: &[u8],
) -> bool {
    let Ok(ts) = timestamp.parse::<i64>() else {
        return false;
    };
    if now.saturating_sub(ts).saturating_abs() > MAX_SKEW_SECS {
        return false;
    }
    let Some(hex_sig) = signature.strip_prefix("v0=") else {
        return false;
    };
    let Ok(sig) = hex::decode(hex_sig) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.expose().as_bytes()) else {
        return false;
    };
    mac.update(b"v0:");
    mac.update(timestamp.as_bytes());
    mac.update(b":");
    mac.update(body);
    mac.verify_slice(&sig).is_ok()
}
