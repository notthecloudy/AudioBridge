use axum::http::{HeaderMap, header::AUTHORIZATION};
use std::collections::HashMap;
use subtle::ConstantTimeEq;

/// Constant-time token comparison. `subtle` short-circuits when the lengths
/// differ, but the token length is fixed (64 hex characters) and is not itself
/// secret, so the early return does not leak anything useful.
pub fn token_matches(expected: &str, presented: &str) -> bool {
    bool::from(expected.as_bytes().ct_eq(presented.as_bytes()))
}

/// Accepts `?token=` for browser and QR links, or `Authorization: Bearer`.
pub fn authorized(expected: &str, query: &HashMap<String, String>, headers: &HeaderMap) -> bool {
    if let Some(token) = query.get("token")
        && token_matches(expected, token)
    {
        return true;
    }
    let Some(value) = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let Some((scheme, token)) = value.split_once(' ') else {
        return false;
    };
    scheme.eq_ignore_ascii_case("bearer") && token_matches(expected, token.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_tokens_match() {
        assert!(token_matches("0123456789abcdef", "0123456789abcdef"));
    }

    #[test]
    fn different_tokens_do_not_match() {
        assert!(!token_matches("0123456789abcdef", "0123456789abcdee"));
    }

    #[test]
    fn different_lengths_do_not_match() {
        assert!(!token_matches("0123456789abcdef", "0123456789abcdef0"));
    }

    #[test]
    fn query_token_authorizes() {
        let query = HashMap::from([("token".to_owned(), "secret".to_owned())]);
        assert!(authorized("secret", &query, &HeaderMap::new()));
        assert!(!authorized("other", &query, &HeaderMap::new()));
    }

    #[test]
    fn bearer_header_authorizes() {
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, "Bearer secret".parse().unwrap());
        assert!(authorized("secret", &HashMap::new(), &headers));
        assert!(!authorized("other", &HashMap::new(), &headers));
    }
}
