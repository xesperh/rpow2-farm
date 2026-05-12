//! Thin wrappers around rpow2 HTTP endpoints.
//!
//! Endpoints discovered (reverse-engineered from `https://rpow2.com/`'s
//! JS bundle, which posts JSON to `https://api.rpow2.com`):
//!
//! ```text
//! POST /auth/request    {email}                   \u2192 magic-link sent (TTL 15 min)
//! GET  /auth/verify     ?token=...                \u2192 sets `rpow_session` cookie
//! POST /auth/logout
//! GET  /me                                          \u2192 {email, balance_base_units, minted_base_units, sent_base_units, received_base_units, ...}
//! POST /challenge                                   \u2192 {challenge_id, nonce_prefix, difficulty_bits}
//! POST /mint            {challenge_id, solution_nonce}
//! POST /send            {recipient_email, amount_base_units, idempotency_key}
//! GET  /activity
//! GET  /ledger
//! ```

pub mod client;
pub mod types;

use reqwest::Method;

pub use client::Rpow2Client;
pub use types::{
    ApiErrorBody, AuthRequest, Challenge, Me, MintRequest, MintResponse, MintedToken, SendRequest,
    SendResponse,
};

use crate::error::FarmResult;

/// Convenience methods. Each is a thin wrapper that picks the correct
/// HTTP method, path, and body for the corresponding rpow2 endpoint.
impl Rpow2Client {
    pub async fn auth_request(
        &self,
        email: &str,
        turnstile_token: Option<&str>,
    ) -> FarmResult<()> {
        self.call::<AuthRequest<'_>>(
            Method::POST,
            "/auth/request",
            Some(&AuthRequest {
                email,
                turnstile_token,
            }),
        )
        .await?;
        Ok(())
    }

    pub async fn me(&self) -> FarmResult<Me> {
        self.call_json::<(), Me>(Method::GET, "/me", None).await
    }

    pub async fn logout(&self) -> FarmResult<()> {
        self.call::<()>(Method::POST, "/auth/logout", None).await?;
        Ok(())
    }

    pub async fn challenge(&self) -> FarmResult<Challenge> {
        self.call_json::<(), Challenge>(Method::POST, "/challenge", None)
            .await
    }

    pub async fn mint(&self, challenge_id: &str, solution_nonce: &str) -> FarmResult<MintResponse> {
        let body = MintRequest {
            challenge_id,
            solution_nonce,
        };
        self.call_json::<MintRequest<'_>, MintResponse>(Method::POST, "/mint", Some(&body))
            .await
    }

    pub async fn send_tokens(
        &self,
        recipient_email: &str,
        amount_base_units: u64,
        idempotency_key: &str,
    ) -> FarmResult<SendResponse> {
        let body = SendRequest {
            recipient_email,
            amount_base_units: amount_base_units.to_string(),
            idempotency_key,
        };
        self.call_json::<SendRequest<'_>, SendResponse>(Method::POST, "/send", Some(&body))
            .await
    }
}
