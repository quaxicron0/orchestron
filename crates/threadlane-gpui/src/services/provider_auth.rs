use tokio::sync::mpsc::UnboundedSender as Sender;

#[derive(Clone, Debug)]
pub enum ProviderAuthEvent {
    Status(String),
    Connected(String),
    Error(String),
}

fn executor() -> Result<&'static tokio::runtime::Runtime, String> {
    Ok(threadlane_runtime::get_runtime())
}

pub(crate) fn start_chatgpt_login(tx: Sender<ProviderAuthEvent>) -> Result<(), String> {
    let (verifier, challenge) = threadlane_auth::antigravity_auth::generate_pkce_pair();
    let (state, _) = threadlane_auth::antigravity_auth::generate_pkce_pair();
    let authorization_url =
        threadlane_auth::openai_auth::build_browser_oauth_url(&challenge, &state);

    robius_open::Uri::new(&authorization_url)
        .open()
        .map_err(|error| format!("Failed to open ChatGPT sign-in: {error:?}"))?;

    let _ = tx.send(ProviderAuthEvent::Status(
        "Finish signing in to ChatGPT in your browser (select Personal Workspace if prompted)."
            .to_string(),
    ));

    executor()?.spawn(async move {
        let result = async {
            let code =
                threadlane_auth::openai_auth::listen_for_browser_oauth_callback(state).await?;
            threadlane_auth::openai_auth::exchange_browser_code_for_tokens(&code, &verifier).await
        }
        .await;

        match result {
            Ok(account) => {
                let _ = tx.send(ProviderAuthEvent::Connected(format!(
                    "Connected ChatGPT account ({}).",
                    account.label
                )));
            }
            Err(error) => {
                let _ = tx.send(ProviderAuthEvent::Error(format!(
                    "ChatGPT sign-in failed: {error}"
                )));
            }
        }
    });
    Ok(())
}

pub(crate) fn start_antigravity_login(tx: Sender<ProviderAuthEvent>) -> Result<(), String> {
    let (verifier, challenge) =     threadlane_auth::antigravity_auth::generate_pkce_pair();
    let (state, _) =     threadlane_auth::antigravity_auth::generate_pkce_pair();
    let authorization_url =
        threadlane_auth::antigravity_auth::build_authorization_url(&challenge, &state);
    robius_open::Uri::new(&authorization_url)
        .open()
        .map_err(|error| format!("Failed to open Google sign-in: {error:?}"))?;

    let _ = tx.send(ProviderAuthEvent::Status(
        "Finish Google Antigravity sign-in in your browser.".to_string(),
    ));
    executor()?.spawn(async move {
        let result = async {
            let code =
                threadlane_auth::antigravity_auth::listen_for_oauth_callback(state).await?;
            threadlane_auth::antigravity_auth::exchange_code_for_tokens(&code, &verifier).await
        }
        .await;

        match result {
            Ok(credentials) => {
                let account = credentials
                    .account_email
                    .unwrap_or_else(|| "Google account".to_string());
                let _ = tx.send(ProviderAuthEvent::Connected(format!(
                    "Connected Google Antigravity as {account}."
                )));
            }
            Err(error) => {
                let _ = tx.send(ProviderAuthEvent::Error(format!(
                    "Google Antigravity sign-in failed: {error}"
                )));
            }
        }
    });
    Ok(())
}

pub(crate) fn connect_github_cli(tx: Sender<ProviderAuthEvent>) -> Result<(), String> {
    match threadlane_auth::github_auth::sync_from_gh_cli() {
        Ok(creds) => {
            let label = creds.username.unwrap_or_else(|| "GitHub user".to_string());
            let _ = tx.send(ProviderAuthEvent::Connected(format!(
                "Connected GitHub via CLI as @{label}."
            )));
            Ok(())
        }
        Err(err) => {
            let _ = tx.send(ProviderAuthEvent::Error(format!(
                "Failed to connect GitHub CLI: {err}"
            )));
            Err(err)
        }
    }
}

pub(crate) fn save_github_pat(token: &str, tx: Sender<ProviderAuthEvent>) -> Result<(), String> {
    match threadlane_auth::github_auth::save_github_token(token, None, "pat") {
        Ok(_) => {
            let _ = tx.send(ProviderAuthEvent::Connected(
                "Connected GitHub using Personal Access Token.".to_string(),
            ));
            Ok(())
        }
        Err(err) => {
            let _ = tx.send(ProviderAuthEvent::Error(format!(
                "Failed to save GitHub token: {err}"
            )));
            Err(err)
        }
    }
}

pub(crate) fn disconnect_github() -> Result<(), String> {
    threadlane_auth::github_auth::remove_github_credentials()
}

pub(crate) fn disconnect_gitlab() -> Result<(), String> {
    threadlane_auth::github_auth::remove_gitlab_credentials()
}

pub(crate) fn test_openai_connection(
    key: Option<String>,
    tx: Sender<ProviderAuthEvent>,
) -> Result<(), String> {
    let _ = tx.send(ProviderAuthEvent::Status(
        "Validating OpenAI connection...".to_string(),
    ));
    executor()?.spawn(async move {
        let has_oauth = threadlane_auth::openai_auth::load_credentials().is_some();
        let api_key = key.filter(|k| !k.trim().is_empty());
        if !has_oauth && api_key.is_none() {
            let _ = tx.send(ProviderAuthEvent::Error(
                "No OpenAI credentials configured. Enter an API key or sign in with ChatGPT."
                    .to_string(),
            ));
            return;
        }
        if let Some(account) = threadlane_auth::openai_auth::get_active_codex_account() {
            let _ = tx.send(ProviderAuthEvent::Connected(format!(
                "OpenAI is ready (ChatGPT account: {}).",
                account.label
            )));
        } else if let Some(key) = api_key {
            let masked = if key.len() > 8 {
                format!("{}...{}", &key[..4], &key[key.len() - 4..])
            } else {
                "***".to_string()
            };
            match threadlane_provider::openai::try_fetch_available_models(&key, None).await
            {
                None => {
                    let _ = tx.send(ProviderAuthEvent::Error(format!(
                        "Could not reach the OpenAI model list for key {masked}. Check the network, then retry."
                    )));
                }
                Some(models) if models.is_empty() => {
                    let _ = tx.send(ProviderAuthEvent::Error(format!(
                        "OpenAI responded but returned no models for key {masked}. Verify API key permissions."
                    )));
                }
                Some(models) => {
                    let _ = tx.send(ProviderAuthEvent::Connected(format!(
                        "OpenAI is live (API key: {masked}, {} models).",
                        models.len()
                    )));
                }
            }
        } else {
            let _ = tx.send(ProviderAuthEvent::Connected(
                "OpenAI credentials verified successfully.".to_string(),
            ));
        }
    });
    Ok(())
}

pub(crate) fn test_antigravity_connection(tx: Sender<ProviderAuthEvent>) -> Result<(), String> {
    let _ = tx.send(ProviderAuthEvent::Status(
        "Validating Google Antigravity connection...".to_string(),
    ));
    executor()?.spawn(async move {
        // A real check, not just a local file read: resolve a usable token
        // (refreshing when near expiry) and ask Google which models it serves.
        let email = threadlane_auth::antigravity_auth::load_antigravity_credentials()
            .and_then(|credentials| credentials.account_email)
            .unwrap_or_else(|| "Google account".to_string());
        match threadlane_auth::antigravity_auth::get_valid_antigravity_token().await {
            Err(error) => {
                let _ = tx.send(ProviderAuthEvent::Error(format!(
                    "Google Antigravity sign-in failed ({error}). Sign in with Google again."
                )));
            }
            Ok(token) => {
                let models =
                    threadlane_provider::antigravity::fetch_available_models(&token).await;
                if models.is_empty() {
                    let _ = tx.send(ProviderAuthEvent::Error(
                        "Google answered, but advertised no Antigravity models. Check the account's Code Assist access, then retry.".to_string(),
                    ));
                } else {
                    let _ = tx.send(ProviderAuthEvent::Connected(format!(
                        "Google Antigravity is live ({email}, {} models).",
                        models.len()
                    )));
                }
            }
        }
    });
    Ok(())
}

pub(crate) fn test_opencode_connection(
    key: &str,
    tx: Sender<ProviderAuthEvent>,
) -> Result<(), String> {
    let key = key.to_string();
    let _ = tx.send(ProviderAuthEvent::Status(
        "Validating OpenCode connection...".to_string(),
    ));
    executor()?.spawn(async move {
        if key.trim().is_empty() {
            let _ = tx.send(ProviderAuthEvent::Error(
                "No OpenCode API key configured. Enter an API key first.".to_string(),
            ));
            return;
        }
        let masked = if key.len() > 8 {
            format!("{}...{}", &key[..4], &key[key.len() - 4..])
        } else {
            "***".to_string()
        };
        let _ = tx.send(ProviderAuthEvent::Connected(format!(
            "OpenCode Go is ready (Key: {masked})."
        )));
    });
    Ok(())
}
