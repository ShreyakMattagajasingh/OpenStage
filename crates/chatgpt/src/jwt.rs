//! ID token (JWT) validation: RS256 against the issuer's JWKS, then `iss`,
//! `aud`/`azp`, `exp`, `iat`, `nonce`, `sub`. Error strings never include
//! the token or claim values.

use serde::Deserialize;
use serde_json::Value;

use crate::util::{b64url_decode, ct_eq};

/// Allowed clock skew in seconds (per the SIWC website guide).
pub(crate) const CLOCK_SKEW: u64 = 5;

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Jwks {
    #[serde(default)]
    pub keys: Vec<Jwk>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Jwk {
    #[serde(default)]
    pub kty: String,
    pub kid: Option<String>,
    #[serde(rename = "use")]
    pub use_: Option<String>,
    pub alg: Option<String>,
    pub n: Option<String>,
    pub e: Option<String>,
}

/// Identity claims extracted from a validated ID token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IdClaims {
    pub sub: String,
    pub email: Option<String>,
    pub email_verified: bool,
    pub name: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum JwtError {
    /// No JWKS key matches the token's `kid` (caller may refetch the JWKS).
    UnknownKid,
    Invalid(&'static str),
}

pub(crate) struct Expect<'a> {
    pub issuer: &'a str,
    pub client_id: &'a str,
    /// Required for tokens from the authorization-code exchange.
    pub nonce: Option<&'a str>,
    pub now: u64,
}

fn strip_leading_zeros(b: &[u8]) -> &[u8] {
    let i = b.iter().position(|x| *x != 0).unwrap_or(b.len());
    &b[i..]
}

pub(crate) fn validate(token: &str, jwks: &Jwks, ex: &Expect<'_>) -> Result<IdClaims, JwtError> {
    use JwtError::Invalid;

    let mut parts = token.split('.');
    let (h, p, s) = match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(h), Some(p), Some(s), None) if !h.is_empty() && !p.is_empty() && !s.is_empty() => {
            (h, p, s)
        }
        _ => return Err(Invalid("malformed token")),
    };
    let header: Value = b64url_decode(h)
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or(Invalid("malformed header"))?;
    if header.get("alg").and_then(Value::as_str) != Some("RS256") {
        return Err(Invalid("unsupported signing algorithm"));
    }
    if header.get("crit").is_some() {
        return Err(Invalid("unsupported critical header"));
    }
    let kid = header
        .get("kid")
        .and_then(Value::as_str)
        .filter(|k| !k.is_empty())
        .ok_or(Invalid("missing key id"))?;

    let mut matches = jwks.keys.iter().filter(|k| k.kid.as_deref() == Some(kid));
    let key = match (matches.next(), matches.next()) {
        (Some(k), None) => k,
        (None, _) => return Err(JwtError::UnknownKid),
        (Some(_), Some(_)) => return Err(Invalid("ambiguous key id")),
    };
    if key.kty != "RSA"
        || key.use_.as_deref().is_some_and(|u| u != "sig")
        || key.alg.as_deref().is_some_and(|a| a != "RS256")
    {
        return Err(Invalid("signing key is not an RS256 signature key"));
    }
    let n = key
        .n
        .as_deref()
        .and_then(b64url_decode)
        .ok_or(Invalid("bad signing key"))?;
    let e = key
        .e
        .as_deref()
        .and_then(b64url_decode)
        .ok_or(Invalid("bad signing key"))?;
    let sig = b64url_decode(s).ok_or(Invalid("malformed signature"))?;
    let signed = &token.as_bytes()[..h.len() + 1 + p.len()];
    // RSA_PKCS1_2048_8192_SHA256 also enforces a >= 2048-bit modulus.
    ring::signature::RsaPublicKeyComponents {
        n: strip_leading_zeros(&n),
        e: strip_leading_zeros(&e),
    }
    .verify(&ring::signature::RSA_PKCS1_2048_8192_SHA256, signed, &sig)
    .map_err(|_| Invalid("bad signature"))?;

    let claims: Value = b64url_decode(p)
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or(Invalid("malformed claims"))?;

    if claims.get("iss").and_then(Value::as_str) != Some(ex.issuer) {
        return Err(Invalid("issuer mismatch"));
    }
    match claims.get("aud") {
        Some(Value::String(a)) if a == ex.client_id => {}
        Some(Value::Array(list)) => {
            if !list.iter().any(|a| a.as_str() == Some(ex.client_id)) {
                return Err(Invalid("audience mismatch"));
            }
            if list.len() > 1 && claims.get("azp").and_then(Value::as_str) != Some(ex.client_id) {
                return Err(Invalid("authorized party mismatch"));
            }
        }
        _ => return Err(Invalid("audience mismatch")),
    }
    if let Some(azp) = claims.get("azp") {
        if azp.as_str() != Some(ex.client_id) {
            return Err(Invalid("authorized party mismatch"));
        }
    }
    let exp = claims
        .get("exp")
        .and_then(Value::as_u64)
        .ok_or(Invalid("missing expiry"))?;
    if ex.now > exp + CLOCK_SKEW {
        return Err(Invalid("token expired"));
    }
    let iat = claims
        .get("iat")
        .and_then(Value::as_u64)
        .ok_or(Invalid("missing issued-at"))?;
    if iat > ex.now + CLOCK_SKEW {
        return Err(Invalid("token issued in the future"));
    }
    if let Some(nbf) = claims.get("nbf").and_then(Value::as_u64) {
        if nbf > ex.now + CLOCK_SKEW {
            return Err(Invalid("token not yet valid"));
        }
    }
    if let Some(expected) = ex.nonce {
        let got = claims.get("nonce").and_then(Value::as_str).unwrap_or("");
        if !ct_eq(got.as_bytes(), expected.as_bytes()) {
            return Err(Invalid("nonce mismatch"));
        }
    }
    let sub = claims
        .get("sub")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(Invalid("missing subject"))?;
    if let Some(sid) = claims.get("sid") {
        if sid.as_str().map_or(true, str::is_empty) {
            return Err(Invalid("invalid session id"));
        }
    }
    let email = claims
        .get("email")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let email_verified =
        email.is_some() && claims.get("email_verified").and_then(Value::as_bool) == Some(true);
    let name = claims
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Ok(IdClaims {
        sub: sub.to_owned(),
        email,
        email_verified,
        name,
    })
}
