//! Azure DevOps personal access token storage and validation.
//!
//! A PAT is a credential, not a cache value. It is kept in the platform credential store under
//! [`CREDENTIAL_SERVICE`] and is never written to SQLite, logs or fixtures. Every operation
//! blocks, so callers must run it off the UI thread.

use std::time::Duration;

use reqwest::blocking::Client;
use reqwest::header::ACCEPT;
use rune::credentials::Credentials;
use serde_json::Value;

use crate::model::Me;

/// Service name used in the platform credential store.
pub const CREDENTIAL_SERVICE: &str = "com.trojanmartin.devbridge.azure.pat";
const ACCOUNT: &str = "azure-devops";
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const USER_AGENT: &str = "DevBridge/0.1";
const MAX_TOKEN_LEN: usize = 4_096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatError {
    /// The token is empty or has characters Azure DevOps tokens never contain.
    Invalid(String),
    /// The platform credential store could not be read or written.
    Store(String),
    /// Azure DevOps rejected the token, or the token cannot see the organization.
    Rejected(String),
    /// The validation request could not reach Azure DevOps.
    Request(String),
}

impl PatError {
    pub fn message(&self) -> String {
        match self {
            PatError::Invalid(message)
            | PatError::Store(message)
            | PatError::Rejected(message)
            | PatError::Request(message) => message.clone(),
        }
    }
}

impl std::fmt::Display for PatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for PatError {}

/// Read the saved personal access token.
///
/// Blocking: the platform credential store may show an unlock or access prompt, so call this off
/// the UI thread. Returns `Ok(None)` when nothing is stored.
pub fn read() -> Result<Option<String>, PatError> {
    read_from(&Credentials::system())
}

fn read_from(store: &Credentials) -> Result<Option<String>, PatError> {
    let credential = store.read(CREDENTIAL_SERVICE).map_err(|err| {
        PatError::Store(format!(
            "Could not read the Azure DevOps personal access token from the system credential store: {err}"
        ))
    })?;
    let Some(credential) = credential else {
        return Ok(None);
    };
    let token = std::str::from_utf8(credential.secret()).map_err(|_| {
        PatError::Store(
            "The saved Azure DevOps personal access token is not valid UTF-8. Save it again."
                .into(),
        )
    })?;
    let token = token.trim();
    if token.is_empty() {
        return Ok(None);
    }
    Ok(Some(token.to_string()))
}

/// Save `token`, replacing any previous Azure DevOps PAT.
///
/// Blocking: call this off the UI thread. Surrounding whitespace is trimmed and the token is
/// validated before the credential store is touched.
pub fn write(token: &str) -> Result<(), PatError> {
    let token = normalize_token(token)?;
    Credentials::system()
        .write(CREDENTIAL_SERVICE, ACCOUNT, token.as_bytes())
        .map_err(|err| {
            PatError::Store(format!(
                "Could not save the Azure DevOps personal access token in the system credential store: {err}"
            ))
        })
}

/// Remove the saved Azure DevOps PAT. Nothing stored is not an error.
///
/// Blocking: call this off the UI thread.
pub fn delete() -> Result<(), PatError> {
    Credentials::system()
        .delete(CREDENTIAL_SERVICE)
        .map(|_| ())
        .map_err(|err| {
            PatError::Store(format!(
                "Could not remove the Azure DevOps personal access token from the system credential store: {err}"
            ))
        })
}

/// Check a PAT against one organization and return the authenticated Azure DevOps identity.
///
/// This is an explicit, user-initiated check; it never runs during refresh, render or tests.
pub fn check(org_url: &str, token: &str) -> Result<Option<Me>, PatError> {
    let token = normalize_token(token)?;
    let org_url = org_url.trim_end_matches('/');
    if org_url.is_empty() {
        return Err(PatError::Invalid(
            "Add an Azure DevOps organization before testing the token.".into(),
        ));
    }
    let url = format!("{org_url}/_apis/connectionData?api-version=7.1-preview.1");
    let client = Client::builder()
        .timeout(CHECK_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(USER_AGENT)
        .build()
        .map_err(|err| PatError::Request(format!("Could not build the HTTPS client: {err}")))?;
    let response = client
        .get(&url)
        .basic_auth("", Some(token.as_str()))
        .header(ACCEPT, "application/json")
        .send()
        .map_err(|err| {
            if err.is_timeout() {
                PatError::Request(format!(
                    "The Azure DevOps token check timed out after {}s.",
                    CHECK_TIMEOUT.as_secs()
                ))
            } else {
                PatError::Request(format!(
                    "Could not reach Azure DevOps to verify the personal access token: {err}"
                ))
            }
        })?;

    let status = response.status();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(PatError::Rejected(
            "Azure DevOps rejected the personal access token (HTTP 401). Check that it has not \
             expired and is scoped to this organization."
                .into(),
        ));
    }
    if status == reqwest::StatusCode::FORBIDDEN {
        return Err(PatError::Rejected(
            "The personal access token does not have access to this organization (HTTP 403). \
             Check its organization and scopes."
                .into(),
        ));
    }
    if status.as_u16() == 203 || content_type.contains("text/html") {
        return Err(PatError::Rejected(
            "Azure DevOps returned a sign-in page instead of the organization. Check that the \
             token is scoped to this organization."
                .into(),
        ));
    }
    if !status.is_success() {
        return Err(PatError::Request(format!(
            "The Azure DevOps token check failed (HTTP {status}) for {url}."
        )));
    }
    let text = response.text().map_err(|err| {
        PatError::Request(format!("Could not read the token check response: {err}"))
    })?;
    let value: Value = serde_json::from_str(&text).map_err(|err| {
        PatError::Request(format!("The token check returned invalid JSON: {err}"))
    })?;
    Ok(parse_connection_user(&value))
}

fn normalize_token(token: &str) -> Result<String, PatError> {
    let token = token.trim();
    if token.is_empty() {
        return Err(PatError::Invalid(
            "Paste an Azure DevOps personal access token.".into(),
        ));
    }
    if token.len() > MAX_TOKEN_LEN {
        return Err(PatError::Invalid(
            "That personal access token is too long to be an Azure DevOps token.".into(),
        ));
    }
    if token
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(PatError::Invalid(
            "An Azure DevOps personal access token cannot contain spaces, tabs or line breaks."
                .into(),
        ));
    }
    Ok(token.to_string())
}

fn parse_connection_user(value: &Value) -> Option<Me> {
    let user = value.get("authenticatedUser")?;
    let display_name = user
        .get("providerDisplayName")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let unique_name = user
        .pointer("/properties/Account/$value")
        .and_then(Value::as_str)
        .or_else(|| user.get("uniqueName").and_then(Value::as_str))
        .or_else(|| user.get("mailAddress").and_then(Value::as_str))
        .unwrap_or_default()
        .trim()
        .to_string();
    if display_name.is_empty() && unique_name.is_empty() {
        return None;
    }
    Some(Me {
        id: user
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string(),
        display_name,
        unique_name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tokens_are_trimmed_and_validated() {
        assert_eq!(normalize_token("  abc123  ").unwrap(), "abc123");
        assert!(normalize_token("").is_err());
        assert!(normalize_token("two words").is_err());
        assert!(normalize_token("line\nbreak").is_err());
    }

    #[test]
    fn stored_tokens_round_trip_through_a_memory_store() {
        let store = Credentials::memory();
        assert_eq!(read_from(&store).unwrap(), None);
        store
            .write(CREDENTIAL_SERVICE, ACCOUNT, b"token-123")
            .unwrap();
        assert_eq!(read_from(&store).unwrap().as_deref(), Some("token-123"));
        store.delete(CREDENTIAL_SERVICE).unwrap();
        assert_eq!(read_from(&store).unwrap(), None);
    }

    #[test]
    fn connection_data_yields_the_authenticated_user() {
        let value = json!({
            "authenticatedUser": {
                "id": "f8af34b8-2729-6305-ba16-cab0809c6f0d",
                "providerDisplayName": "Alex Morgan",
                "properties": {
                    "Account": { "$value": "alex@contoso.com" }
                }
            }
        });
        let user = parse_connection_user(&value).expect("user");
        assert_eq!(user.display_name, "Alex Morgan");
        assert_eq!(user.unique_name, "alex@contoso.com");
        assert!(parse_connection_user(&json!({})).is_none());
    }
}
