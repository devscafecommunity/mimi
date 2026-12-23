use crate::auth::Identity;
use actix_web::dev::Payload;
use actix_web::error::ErrorUnauthorized;
use actix_web::{FromRequest, HttpMessage, HttpRequest};
use std::future::{ready, Ready};

/// The caller that [`AuthMiddleware`](super::AuthMiddleware) verified for this request.
fn verified_identity(req: &HttpRequest) -> Option<Identity> {
    req.extensions().get::<Identity>().cloned()
}

/// Extracts the verified caller; rejects the request with `401` when there is none.
pub struct AuthIdentity(pub Identity);

impl FromRequest for AuthIdentity {
    type Error = actix_web::Error;
    type Future = Ready<Result<Self, Self::Error>>;

    fn from_request(req: &HttpRequest, _: &mut Payload) -> Self::Future {
        ready(
            verified_identity(req)
                .map(AuthIdentity)
                .ok_or_else(|| ErrorUnauthorized("Authentication required")),
        )
    }
}

/// Extracts the verified caller if there is one; never rejects.
pub struct OptionalAuthIdentity(pub Option<Identity>);

impl FromRequest for OptionalAuthIdentity {
    type Error = actix_web::Error;
    type Future = Ready<Result<Self, Self::Error>>;

    fn from_request(req: &HttpRequest, _: &mut Payload) -> Self::Future {
        ready(Ok(OptionalAuthIdentity(verified_identity(req))))
    }
}
