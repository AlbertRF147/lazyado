//! Azure DevOps Services backend. Owned by the API agent.

mod auth;
mod client;

use anyhow::Result;

pub use auth::Auth;
pub use client::AdoBackend;

use crate::backend::Backend;

const DEFAULT_BASE: &str = "https://dev.azure.com";
const DEFAULT_VSSPS: &str = "https://app.vssps.visualstudio.com";

/// Authenticate from `AZURE_DEVOPS_PAT`, `AZURE_DEVOPS_EXT_PAT`, or Azure CLI sign-in
/// (in that order). Errors say how to sign in and never contain secrets.
pub fn connect() -> Result<Box<dyn Backend>> {
    Ok(Box::new(AdoBackend::new(
        DEFAULT_BASE,
        DEFAULT_VSSPS,
        Auth::from_env()?,
    )?))
}
