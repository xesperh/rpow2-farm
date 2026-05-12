//! Wire types for the rpow2 API.
//!
//! May 2026 schema upgrade: balances are now `_base_units` strings with
//! 9 decimal places (1 RPOW = 1_000_000_000 base units). Mint rewards
//! are also fractional (each mint returns a token with its own
//! `value_base_units`).

use serde::{Deserialize, Serialize};

/// Number of base units representing 1 RPOW (9 decimals, like SOL/lamports).
pub const BASE_UNITS_PER_RPOW: u64 = 1_000_000_000;

/// Format a base-unit amount as a human-readable RPOW string with up to
/// 9 fractional digits, trimming trailing zeros. e.g. `1_500_000_000`
/// becomes `"1.5"`, `1_000_000` becomes `"0.001"`, `0` becomes `"0"`.
pub fn format_rpow(base: u64) -> String {
    let whole = base / BASE_UNITS_PER_RPOW;
    let frac = base % BASE_UNITS_PER_RPOW;
    if frac == 0 {
        whole.to_string()
    } else {
        let frac_str = format!("{:09}", frac);
        let trimmed = frac_str.trim_end_matches('0');
        format!("{whole}.{trimmed}")
    }
}

/// Parse a stringy base-unit field as `u64`. Returns 0 on missing/invalid.
fn parse_bu(s: &Option<String>) -> u64 {
    s.as_deref().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0)
}

#[derive(Debug, Clone, Serialize)]
pub struct AuthRequest<'a> {
    pub email: &'a str,
    /// Cloudflare Turnstile token. The server added this requirement
    /// in May 2026; requests without a valid token return `400
    /// TURNSTILE_REQUIRED` or `401 TURNSTILE_INVALID`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turnstile_token: Option<&'a str>,
}

/// Wire shape returned by `GET /me`. All amount fields are stringly
/// encoded `u64` base units. Optional so we tolerate partial responses
/// or future field renames.
#[derive(Debug, Clone, Deserialize)]
pub struct Me {
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub balance_base_units: Option<String>,
    #[serde(default)]
    pub minted_base_units: Option<String>,
    #[serde(default)]
    pub sent_base_units: Option<String>,
    #[serde(default)]
    pub received_base_units: Option<String>,
    #[serde(default)]
    pub wrap_allowed: Option<bool>,
    #[serde(default)]
    pub solana_wallet: Option<String>,
    #[serde(default)]
    pub srpow_supply_owned_base_units: Option<String>,
    #[serde(default)]
    pub daily_mint_cap_base_units: Option<String>,
    #[serde(default)]
    pub daily_minted_base_units: Option<String>,
    #[serde(default)]
    pub daily_remaining_base_units: Option<String>,
}

impl Me {
    pub fn balance(&self) -> u64 {
        parse_bu(&self.balance_base_units)
    }
    pub fn minted(&self) -> u64 {
        parse_bu(&self.minted_base_units)
    }
    pub fn sent(&self) -> u64 {
        parse_bu(&self.sent_base_units)
    }
    pub fn received(&self) -> u64 {
        parse_bu(&self.received_base_units)
    }
    pub fn daily_remaining(&self) -> u64 {
        parse_bu(&self.daily_remaining_base_units)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Challenge {
    pub challenge_id: String,
    pub nonce_prefix: String,
    pub difficulty_bits: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct MintRequest<'a> {
    pub challenge_id: &'a str,
    pub solution_nonce: &'a str,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MintResponse {
    pub token: MintedToken,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MintedToken {
    pub id: String,
    /// Reward amount for this mint, in base units. Server may vary this
    /// over time (post-May-2026 it is typically 1_000_000 = 0.001 RPOW).
    #[serde(default)]
    pub value_base_units: Option<String>,
    #[serde(default)]
    pub issued_at: Option<String>,
}

impl MintedToken {
    /// Reward base units, defaulting to 0 if the field is missing.
    pub fn value(&self) -> u64 {
        parse_bu(&self.value_base_units)
    }
}

/// New `/send` body. Amount is now a stringly base-units value.
#[derive(Debug, Clone, Serialize)]
pub struct SendRequest<'a> {
    pub recipient_email: &'a str,
    pub amount_base_units: String,
    pub idempotency_key: &'a str,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SendResponse {
    #[serde(default)]
    pub ok: Option<bool>,
    #[serde(default)]
    pub transfer_id: Option<String>,
    #[serde(default)]
    pub recipient_email: Option<String>,
    #[serde(default)]
    pub transferred_base_units: Option<String>,
    #[serde(default)]
    pub pending: bool,
}

impl SendResponse {
    pub fn transferred(&self) -> u64 {
        parse_bu(&self.transferred_base_units)
    }
}

/// Generic error envelope returned by rpow2 endpoints on non-2xx.
/// Example: `{"error":"BAD_REQUEST","message":"invalid or expired link"}`.
#[derive(Debug, Clone, Deserialize)]
pub struct ApiErrorBody {
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}
