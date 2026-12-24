use actix_web::{
    dev::{forward_ready, Service, ServiceRequest, ServiceResponse, Transform},
    error::ErrorUnauthorized,
    http::header::AUTHORIZATION,
    Error, HttpMessage,
};
use futures::future::LocalBoxFuture;
use std::rc::Rc;

use super::{Identity, TokenService};

const BEARER_SCHEME: &str = "Bearer";

/// Verifies `Authorization: Bearer <jwt>` and stores the caller's [`Identity`] in the
/// request extensions.
///
/// A request without the header passes through anonymously; handlers that need a caller
/// take [`AuthIdentity`](super::AuthIdentity), which rejects it. A header that is present
/// but does not carry a valid, unexpired token is rejected here with `401`.
pub struct AuthMiddleware {
    secret: String,
}

impl AuthMiddleware {
    pub fn new(secret: String) -> Self {
        AuthMiddleware { secret }
    }
}

impl<S, B> Transform<S, ServiceRequest> for AuthMiddleware
where
    S: Service<ServiceRequest, Response = ServiceResponse<B>, Error = Error> + 'static,
    S::Future: 'static,
    B: 'static,
{
    type Response = ServiceResponse<B>;
    type Error = Error;
    type Transform = AuthMiddlewareService<S>;
    type InitError = ();
    type Future = std::future::Ready<Result<Self::Transform, Self::InitError>>;

    fn new_transform(&self, service: S) -> Self::Future {
        std::future::ready(Ok(AuthMiddlewareService {
            service: Rc::new(service),
            // The TTL only matters when issuing tokens; this service only validates them.
            tokens: TokenService::new(self.secret.clone(), 0),
        }))
    }
}

pub struct AuthMiddlewareService<S> {
    service: Rc<S>,
    tokens: TokenService,
}

impl<S> AuthMiddlewareService<S> {
    /// `Ok(None)` for an anonymous request, the caller for a valid bearer token, and the
    /// reason to reject the request otherwise.
    fn authenticate(&self, req: &ServiceRequest) -> Result<Option<Identity>, &'static str> {
        let Some(header) = req.headers().get(AUTHORIZATION) else {
            return Ok(None);
        };

        // `<scheme> <token>`; scheme names are case-insensitive (RFC 9110).
        let token = header
            .to_str()
            .ok()
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case(BEARER_SCHEME))
            .map(|(_, token)| token.trim())
            .ok_or("Invalid auth header")?;

        self.tokens
            .validate(token)
            .map(Some)
            .map_err(|_| "Invalid or expired token")
    }
}

impl<S, B> Service<ServiceRequest> for AuthMiddlewareService<S>
where
    S: Service<ServiceRequest, Response = ServiceResponse<B>, Error = Error> + 'static,
    S::Future: 'static,
    B: 'static,
{
    type Response = ServiceResponse<B>;
    type Error = Error;
    type Future = LocalBoxFuture<'static, Result<Self::Response, Self::Error>>;

    forward_ready!(service);

    fn call(&self, req: ServiceRequest) -> Self::Future {
        match self.authenticate(&req) {
            Ok(Some(identity)) => {
                req.extensions_mut().insert(identity);
            },
            Ok(None) => {},
            Err(reason) => return Box::pin(std::future::ready(Err(ErrorUnauthorized(reason)))),
        }

        let service = self.service.clone();
        Box::pin(async move { service.call(req).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{AuthIdentity, OptionalAuthIdentity, Role};
    use actix_web::{http::StatusCode, test, web, App, HttpResponse};
    use std::collections::HashSet;

    const SECRET: &str = "middleware-test-secret";

    fn token_signed_with(secret: &str, ttl_secs: i64) -> String {
        let identity = Identity {
            user_id: "u-1".to_string(),
            username: "alice".to_string(),
            roles: HashSet::from([Role::User]),
        };
        TokenService::new(secret.to_string(), ttl_secs)
            .generate(&identity)
            .expect("token")
            .token
    }

    async fn whoami(caller: AuthIdentity) -> HttpResponse {
        HttpResponse::Ok().body(caller.0.username)
    }

    async fn greet(caller: OptionalAuthIdentity) -> HttpResponse {
        let name = caller
            .0
            .map_or("anonymous".to_string(), |identity| identity.username);
        HttpResponse::Ok().body(name)
    }

    /// Status and body for `GET path`, whether the middleware or a handler answered.
    async fn get(path: &str, authorization: Option<&str>) -> (StatusCode, String) {
        let app = test::init_service(
            App::new()
                .wrap(AuthMiddleware::new(SECRET.to_string()))
                .route("/whoami", web::get().to(whoami))
                .route("/greet", web::get().to(greet)),
        )
        .await;

        let mut request = test::TestRequest::get().uri(path);
        if let Some(value) = authorization {
            request = request.insert_header((AUTHORIZATION, value));
        }

        match test::try_call_service(&app, request.to_request()).await {
            Ok(response) => {
                let status = response.status();
                let body = test::read_body(response).await;
                (status, String::from_utf8_lossy(&body).into_owned())
            },
            Err(error) => (error.as_response_error().status_code(), error.to_string()),
        }
    }

    #[actix_web::test]
    async fn valid_token_reaches_the_handler_with_its_identity() {
        let token = token_signed_with(SECRET, 3600);

        for scheme in ["Bearer", "bearer"] {
            for path in ["/whoami", "/greet"] {
                let (status, body) = get(path, Some(&format!("{scheme} {token}"))).await;
                assert_eq!(
                    (status, body.as_str()),
                    (StatusCode::OK, "alice"),
                    "{scheme} on {path}"
                );
            }
        }
    }

    #[actix_web::test]
    async fn anonymous_request_only_reaches_handlers_that_allow_it() {
        let (status, body) = get("/greet", None).await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, "anonymous"));

        let (status, _) = get("/whoami", None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[actix_web::test]
    async fn presented_credentials_that_do_not_verify_are_rejected_everywhere() {
        let valid = token_signed_with(SECRET, 3600);
        let cases = [
            (
                "signed with another secret",
                format!("Bearer {}", token_signed_with("another-secret", 3600)),
            ),
            (
                "expired",
                format!("Bearer {}", token_signed_with(SECRET, -3600)),
            ),
            ("not a JWT", "Bearer not.a.jwt".to_string()),
            ("empty token", "Bearer ".to_string()),
            ("scheme without a token", "Bearer".to_string()),
            ("valid token under another scheme", format!("Basic {valid}")),
            ("valid token without a scheme", valid.clone()),
        ];

        for (case, header) in cases {
            // Even the handler that accepts anonymous callers must not see the request.
            for path in ["/whoami", "/greet"] {
                let (status, _) = get(path, Some(&header)).await;
                assert_eq!(status, StatusCode::UNAUTHORIZED, "{case} on {path}");
            }
        }
    }
}
