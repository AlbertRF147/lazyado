use std::fmt;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use reqwest::blocking::RequestBuilder;

const ADO_RESOURCE: &str = "499b84ac-1321-427f-aa17-267ca6975798";
const REFRESH_MARGIN: Duration = Duration::from_secs(300);

pub enum Auth {
    Pat(String),
    Bearer(String),
    AzureCli(Mutex<Option<(String, Instant)>>),
}

impl Auth {
    pub fn from_env() -> Result<Auth> {
        for var in ["AZURE_DEVOPS_PAT", "AZURE_DEVOPS_EXT_PAT"] {
            if let Ok(v) = std::env::var(var)
                && !v.trim().is_empty()
            {
                return Ok(Auth::Pat(v.trim().to_string()));
            }
        }
        let auth = Auth::AzureCli(Mutex::new(None));
        auth.bearer().context(
            "not signed in to Azure DevOps: set AZURE_DEVOPS_PAT (or AZURE_DEVOPS_EXT_PAT) to a \
             personal access token, or run `az login`",
        )?;
        Ok(auth)
    }

    fn bearer(&self) -> Result<String> {
        match self {
            Auth::AzureCli(cache) => {
                let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
                if let Some((tok, exp)) = cache.as_ref()
                    && Instant::now() + REFRESH_MARGIN < *exp
                {
                    return Ok(tok.clone());
                }
                let (tok, ttl) = az_token()?;
                *cache = Some((tok.clone(), Instant::now() + ttl));
                Ok(tok)
            }
            Auth::Bearer(t) => Ok(t.clone()),
            Auth::Pat(_) => bail!("not a bearer credential"),
        }
    }

    pub fn apply(&self, rb: RequestBuilder) -> Result<RequestBuilder> {
        Ok(match self {
            Auth::Pat(p) => rb.basic_auth("", Some(p)),
            _ => rb.bearer_auth(self.bearer()?),
        })
    }
}

impl fmt::Debug for Auth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Auth::Pat(_) => "Auth::Pat(<redacted>)",
            Auth::Bearer(_) => "Auth::Bearer(<redacted>)",
            Auth::AzureCli(_) => "Auth::AzureCli(<redacted>)",
        })
    }
}

fn az_token() -> Result<(String, Duration)> {
    let out = Command::new("az")
        .args(["account", "get-access-token", "--resource", ADO_RESOURCE, "-o", "json"])
        .output()
        .context("could not run the Azure CLI (`az`)")?;
    if !out.status.success() {
        bail!("`az account get-access-token` failed; run `az login`");
    }
    parse_az_token(&out.stdout, now_epoch())
}

fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn parse_az_token(json: &[u8], now: i64) -> Result<(String, Duration)> {
    let v: serde_json::Value = serde_json::from_slice(json).context("unexpected `az` output")?;
    let tok = v["accessToken"]
        .as_str()
        .filter(|t| !t.trim().is_empty())
        .context("`az` output has no accessToken")?;
    let ttl = v["expires_on"]
        .as_i64()
        .or_else(|| v["expires_on"].as_str().and_then(|s| s.parse().ok()))
        .map_or(REFRESH_MARGIN.as_secs(), |e| e.saturating_sub(now).clamp(0, 86400) as u64);
    if ttl == 0 {
        bail!("Azure CLI returned an expired token; run `az login`");
    }
    Ok((tok.to_string(), Duration::from_secs(ttl)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_az_output() {
        let j = br#"{"accessToken":"t","expires_on":1100}"#;
        assert_eq!(parse_az_token(j, 1000).unwrap(), ("t".into(), Duration::from_secs(100)));
        let j = br#"{"accessToken":"t","expiresOn":"2030-01-01 00:00:00.000000"}"#;
        assert_eq!(parse_az_token(j, 1000).unwrap().1, REFRESH_MARGIN);
        assert_eq!(parse_az_token(br#"{"accessToken":"t","expires_on":"1100"}"#, 1000).unwrap().1, Duration::from_secs(100));
        assert!(parse_az_token(br#"{"accessToken":"t","expires_on":-9223372036854775808}"#, 1000).is_err());
        assert!(parse_az_token(br#"{"accessToken":""}"#, 1000).is_err());
    }

    #[test]
    fn debug_hides_secrets() {
        let s = format!("{:?}", Auth::Pat("hunter2".into()));
        assert!(!s.contains("hunter2"));
    }
}
