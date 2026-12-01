//! Authentication of the API and WebSocket.
//!
//! A request is let in when it carries `Authorization: Bearer <token>`
//! (CLI, desktop app; see [`odhive_core::token`]) or the session cookie
//! (web UI). The cookie holds a separate session secret, never the token:
//! signing out (`POST /auth/sign-out`) replaces that secret, so every
//! cookie handed out before stops working, and `POST /auth/rotate` replaces
//! both. The browser gets the cookie by opening `/login?t=<code>` with a
//! one-time code: valid for 60 s, used once, issued only to clients that
//! already hold the token or a cookie. The cookie is `HttpOnly` and
//! `SameSite=Strict`; `/login` then redirects to `/` so the code leaves
//! the address bar.

use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use odhive_core::token::{self, Token, TokenError};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::api::error::{ApiError, ApiResult, ErrorBody};
use crate::service::Service;

/// Name of the session cookie.
pub const SESSION_COOKIE: &str = "odhive_session";

/// Where the browser trades a one-time code for the session cookie.
pub const LOGIN_PATH: &str = "/login";

/// How long a one-time login code stays valid.
pub const CODE_TTL: Duration = Duration::from_secs(60);

/// How long the browser keeps the session cookie.
pub const SESSION_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Most unused codes kept at once; issuing more drops the oldest.
const MAX_CODES: usize = 32;

/// Bytes of randomness in a login code.
const CODE_BYTES: usize = 32;

/// The token, the session secret and the outstanding login codes. Cheap to
/// clone.
#[derive(Clone)]
pub struct Auth {
    inner: Arc<Inner>,
}

struct Inner {
    /// What bearer headers must carry.
    token: RwLock<Token>,
    /// What the session cookie must carry.
    session: RwLock<Token>,
    ttl: Duration,
    /// Unused codes (hex) with the moment they expire, oldest first.
    codes: Mutex<Vec<(String, Instant)>>,
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Auth").finish_non_exhaustive()
    }
}

/// A one-time login code.
#[derive(Debug, Clone, Serialize, serde::Deserialize, ToSchema)]
pub struct LoginCode {
    /// The code (64 hex characters).
    pub code: String,
    /// Path to open in the browser: `/login?t=<code>`.
    #[schema(example = "/login?t=0123…")]
    pub path: String,
    /// Seconds until the code expires.
    #[schema(example = 60)]
    pub expires_in: u64,
}

impl Auth {
    /// Authentication with the API `token`, cookies carrying `session` and
    /// codes valid for [`CODE_TTL`].
    #[must_use]
    pub fn new(token: Token, session: Token) -> Self {
        Self::with_code_ttl(token, session, CODE_TTL)
    }

    /// Like [`Auth::new`] with codes valid for `ttl`.
    #[must_use]
    pub fn with_code_ttl(token: Token, session: Token, ttl: Duration) -> Self {
        Self {
            inner: Arc::new(Inner {
                token: RwLock::new(token),
                session: RwLock::new(session),
                ttl,
                codes: Mutex::new(Vec::new()),
            }),
        }
    }

    /// Issues a new one-time login code.
    ///
    /// # Errors
    /// When no secure random numbers are available.
    pub fn issue_code(&self) -> Result<LoginCode, TokenError> {
        let mut raw = [0u8; CODE_BYTES];
        token::fill_random(&mut raw)?;
        let code = token::to_hex(&raw);
        let now = Instant::now();
        let mut codes = self.codes();
        codes.retain(|(_, expires)| *expires > now);
        if codes.len() >= MAX_CODES {
            codes.remove(0);
        }
        codes.push((code.clone(), now + self.inner.ttl));
        Ok(LoginCode {
            path: format!("{LOGIN_PATH}?t={code}"),
            code,
            expires_in: self.inner.ttl.as_secs(),
        })
    }

    /// Uses up `code`: true if it was issued, unused and not expired.
    #[must_use]
    pub fn redeem(&self, code: &str) -> bool {
        let now = Instant::now();
        let mut codes = self.codes();
        codes.retain(|(_, expires)| *expires > now);
        // Compare against every code so timing says nothing about which matched.
        let mut found = None;
        for (i, (known, _)) in codes.iter().enumerate() {
            if token::constant_time_eq(known.as_bytes(), code.as_bytes()) {
                found = Some(i);
            }
        }
        found.map(|i| codes.remove(i)).is_some()
    }

    /// From now on, cookies must carry `session`: every older cookie is
    /// refused.
    pub fn set_session(&self, session: Token) {
        *self
            .inner
            .session
            .write()
            .unwrap_or_else(PoisonError::into_inner) = session;
    }

    /// From now on, bearer headers must carry `token`. Codes issued before
    /// are dropped.
    pub fn set_token(&self, token: Token) {
        *self
            .inner
            .token
            .write()
            .unwrap_or_else(PoisonError::into_inner) = token;
        self.codes().clear();
    }

    /// Whether `headers` carry the token as a bearer token or the session
    /// secret in the session cookie (not the other way round).
    #[must_use]
    pub fn is_authorized(&self, headers: &HeaderMap) -> bool {
        let bearer = headers
            .get_all(header::AUTHORIZATION)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(bearer_token);
        let cookies = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .filter(|(name, _)| *name == SESSION_COOKIE)
            .map(|(_, value)| value);
        let token = self
            .inner
            .token
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        let session = self
            .inner
            .session
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        let mut ok = false;
        for candidate in bearer {
            ok |= token.matches(candidate);
        }
        for candidate in cookies {
            ok |= session.matches(candidate);
        }
        ok
    }

    /// The `Set-Cookie` value that logs a browser in.
    fn session_cookie(&self) -> String {
        format!(
            "{SESSION_COOKIE}={}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}",
            self.inner
                .session
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .to_hex(),
            SESSION_MAX_AGE.as_secs()
        )
    }

    fn codes(&self) -> std::sync::MutexGuard<'_, Vec<(String, Instant)>> {
        self.inner
            .codes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// The token of an `Authorization: Bearer <token>` value.
fn bearer_token(value: &str) -> Option<&str> {
    let (scheme, rest) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| rest.trim_matches(' '))
}

/// Rejects requests that carry no valid token with `401 unauthorized`.
pub async fn require_auth(State(auth): State<Auth>, req: Request, next: Next) -> Response {
    if auth.is_authorized(req.headers()) {
        return next.run(req).await;
    }
    let mut resp = ApiError::new(
        StatusCode::UNAUTHORIZED,
        "unauthorized",
        "not signed in: run `odhive` to open a sign-in link",
    )
    .into_response();
    resp.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer realm=\"odhive\""),
    );
    resp
}

/// Query of [`login`].
#[derive(Debug, Deserialize)]
pub(crate) struct LoginQuery {
    t: Option<String>,
}

const LOGIN_FAILED: &str = "This OdHive sign-in link is invalid, expired or was already used.\n\
Run `odhive` in a terminal to get a new one.\n";

/// `GET /login?t=<code>`: trades a one-time code for the session cookie and
/// redirects to `/`. A browser that is already signed in is just redirected.
pub(crate) async fn login(
    State(auth): State<Auth>,
    headers: HeaderMap,
    query: Result<Query<LoginQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let code = query.ok().and_then(|Query(q)| q.t);
    let redeemed = code.as_deref().is_some_and(|c| auth.redeem(c));
    let mut resp = if redeemed {
        let mut resp = redirect_home();
        if let Ok(cookie) = HeaderValue::from_str(&auth.session_cookie()) {
            resp.headers_mut().insert(header::SET_COOKIE, cookie);
        }
        resp
    } else if auth.is_authorized(&headers) {
        redirect_home()
    } else {
        (
            StatusCode::UNAUTHORIZED,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            LOGIN_FAILED,
        )
            .into_response()
    };
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn redirect_home() -> Response {
    (StatusCode::SEE_OTHER, [(header::LOCATION, "/")]).into_response()
}

/// Issues a one-time code that signs a browser in when it opens
/// `path` (valid for 60 s, once).
#[utoipa::path(operation_id = "create_login_code", post, path = "/auth/codes", tag = "service",
    responses(
        (status = CREATED, description = "A new code", body = LoginCode),
        (status = INTERNAL_SERVER_ERROR, description = "No random numbers", body = ErrorBody),
    ))]
pub(crate) async fn create_code(
    State(svc): State<Service>,
) -> ApiResult<(StatusCode, Json<LoginCode>)> {
    let code = svc
        .auth()
        .issue_code()
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok((StatusCode::CREATED, Json(code)))
}

/// `Set-Cookie` value that removes the session cookie.
const CLEAR_COOKIE: &str = "odhive_session=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0";

/// 204 that removes the browser's session cookie.
fn signed_out() -> Response {
    (
        StatusCode::NO_CONTENT,
        [
            (header::SET_COOKIE, CLEAR_COOKIE),
            (header::CACHE_CONTROL, "no-store"),
        ],
    )
        .into_response()
}

/// Writes a new session secret and puts it to use.
fn rotate_session(svc: &Service) -> ApiResult<()> {
    let session = token::replace(&svc.paths().session_file())
        .map_err(|e| ApiError::internal(format!("could not replace the session secret: {e}")))?;
    svc.auth().set_session(session);
    Ok(())
}

/// Signs out every browser: the session secret is replaced, so every
/// session cookie handed out so far stops working, and this browser's
/// cookie is removed. The API token (CLI, desktop app) stays.
#[utoipa::path(operation_id = "sign_out", post, path = "/auth/sign-out", tag = "service",
    responses(
        (status = NO_CONTENT, description = "Signed out; the cookie is removed"),
        (status = INTERNAL_SERVER_ERROR, description = "The new secret could not be written", body = ErrorBody),
    ))]
pub(crate) async fn sign_out(State(svc): State<Service>) -> ApiResult<Response> {
    rotate_session(&svc)?;
    Ok(signed_out())
}

/// Replaces the API token (in its `0600` file, which clients read again)
/// and the session secret: every browser is signed out and older tokens
/// and sign-in codes stop working.
#[utoipa::path(operation_id = "rotate_token", post, path = "/auth/rotate", tag = "service",
    responses(
        (status = NO_CONTENT, description = "New token written; every browser is signed out"),
        (status = INTERNAL_SERVER_ERROR, description = "The new token could not be written", body = ErrorBody),
    ))]
pub(crate) async fn rotate(State(svc): State<Service>) -> ApiResult<Response> {
    let token = token::replace(&svc.paths().token_file())
        .map_err(|e| ApiError::internal(format!("could not replace the API token: {e}")))?;
    svc.auth().set_token(token);
    rotate_session(&svc)?;
    Ok(signed_out())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Auth plus the hex of its token and of its session secret.
    fn auth() -> (Auth, String, String) {
        let token = Token::generate().expect("token");
        let session = Token::generate().expect("session");
        let (hex, sess) = (token.to_hex(), session.to_hex());
        (Auth::new(token, session), hex, sess)
    }

    fn headers(pairs: &[(header::HeaderName, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (name, value) in pairs {
            h.append(name.clone(), HeaderValue::from_str(value).expect("value"));
        }
        h
    }

    #[test]
    fn codes_work_once() {
        let (auth, ..) = auth();
        let a = auth.issue_code().expect("a");
        let b = auth.issue_code().expect("b");
        assert_ne!(a.code, b.code);
        assert_eq!(a.code.len(), 64);
        assert_eq!(a.path, format!("/login?t={}", a.code));
        assert_eq!(a.expires_in, 60);
        assert!(auth.redeem(&b.code));
        assert!(!auth.redeem(&b.code), "reused");
        assert!(auth.redeem(&a.code));
        assert!(!auth.redeem(""));
        assert!(!auth.redeem("nope"));
    }

    #[test]
    fn codes_expire() {
        let token = Token::generate().expect("token");
        let session = Token::generate().expect("session");
        let auth = Auth::with_code_ttl(token, session, Duration::from_millis(30));
        let code = auth.issue_code().expect("code");
        std::thread::sleep(Duration::from_millis(60));
        assert!(!auth.redeem(&code.code));
    }

    #[test]
    fn too_many_codes_drop_the_oldest() {
        let (auth, ..) = auth();
        let first = auth.issue_code().expect("first");
        let rest: Vec<_> = (0..MAX_CODES)
            .map(|_| auth.issue_code().expect("code"))
            .collect();
        assert!(!auth.redeem(&first.code));
        assert!(rest.iter().all(|c| auth.redeem(&c.code)));
    }

    #[test]
    fn cookie_or_bearer_authorizes() {
        let (auth, hex, sess) = auth();
        let cookie = format!("theme=dark; {SESSION_COOKIE}={sess}; x=1");
        assert!(auth.is_authorized(&headers(&[(header::COOKIE, &cookie)])));
        let split = [
            (header::COOKIE, "theme=dark"),
            (header::COOKIE, &*format!("{SESSION_COOKIE}={sess}")),
        ];
        assert!(auth.is_authorized(&headers(&split)));
        for value in [format!("Bearer {hex}"), format!("bearer  {hex}")] {
            assert!(
                auth.is_authorized(&headers(&[(header::AUTHORIZATION, &value)])),
                "{value}"
            );
        }
    }

    #[test]
    fn anything_else_is_refused() {
        let (auth, hex, sess) = auth();
        let other = Token::generate().expect("other").to_hex();
        let refused = [
            vec![],
            // The token never works as a cookie, the session secret never
            // as a bearer token.
            vec![(header::COOKIE, format!("{SESSION_COOKIE}={hex}"))],
            vec![(header::AUTHORIZATION, format!("Bearer {sess}"))],
            vec![(header::COOKIE, format!("{SESSION_COOKIE}={other}"))],
            vec![(header::COOKIE, format!("{SESSION_COOKIE}={}", &hex[..63]))],
            vec![(header::COOKIE, format!("{SESSION_COOKIE}= {hex}x"))],
            vec![(header::COOKIE, format!("other_session={hex}"))],
            vec![(header::COOKIE, format!("x{SESSION_COOKIE}={hex}"))],
            vec![(header::AUTHORIZATION, hex.clone())],
            vec![(header::AUTHORIZATION, format!("Basic {hex}"))],
            vec![(header::AUTHORIZATION, format!("Bearer {other}"))],
            vec![(header::AUTHORIZATION, "Bearer".to_owned())],
            vec![(
                header::AUTHORIZATION,
                format!("Bearer {}", hex.to_uppercase()),
            )],
        ];
        for pairs in refused {
            let pairs: Vec<_> = pairs.iter().map(|(n, v)| (n.clone(), v.as_str())).collect();
            assert!(!auth.is_authorized(&headers(&pairs)), "{pairs:?}");
        }
    }

    #[test]
    fn session_cookie_is_http_only_and_strict() {
        let (auth, hex, sess) = auth();
        let cookie = auth.session_cookie();
        assert!(cookie.starts_with(&format!("{SESSION_COOKIE}={sess};")));
        assert!(!cookie.contains(&hex), "the token stays out of the cookie");
        assert!(CLEAR_COOKIE.starts_with(&format!("{SESSION_COOKIE}=;")));
        assert!(cookie.contains("; HttpOnly"));
        assert!(cookie.contains("; SameSite=Strict"));
        assert!(cookie.contains("; Path=/"));
        assert!(!cookie.contains("Domain"));
        assert_eq!(format!("{auth:?}"), "Auth { .. }");
    }

    #[test]
    fn new_secrets_refuse_the_old_ones() {
        let (auth, hex, sess) = auth();
        let old_cookie = format!("{SESSION_COOKIE}={sess}");
        let old_bearer = format!("Bearer {hex}");
        let code = auth.issue_code().expect("code");

        let session = Token::generate().expect("session");
        auth.set_session(session.clone());
        assert!(!auth.is_authorized(&headers(&[(header::COOKIE, &old_cookie)])));
        let cookie = format!("{SESSION_COOKIE}={}", session.to_hex());
        assert!(auth.is_authorized(&headers(&[(header::COOKIE, &cookie)])));
        assert!(auth.session_cookie().starts_with(&format!("{cookie};")));
        // A new session secret leaves the token and codes alone.
        assert!(auth.is_authorized(&headers(&[(header::AUTHORIZATION, &old_bearer)])));
        let kept = auth.issue_code().expect("kept");

        let token = Token::generate().expect("token");
        auth.set_token(token.clone());
        assert!(!auth.is_authorized(&headers(&[(header::AUTHORIZATION, &old_bearer)])));
        let bearer = format!("Bearer {}", token.to_hex());
        assert!(auth.is_authorized(&headers(&[(header::AUTHORIZATION, &bearer)])));
        assert!(!auth.redeem(&code.code), "codes go with the old token");
        assert!(!auth.redeem(&kept.code));
    }
}
