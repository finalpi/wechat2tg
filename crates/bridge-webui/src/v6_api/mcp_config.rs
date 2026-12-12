use super::*;
use bridge_mcp::McpSettings;
fn new_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}
fn digest(s: &McpSettings) -> String {
    fingerprint(&json!(s))
}
fn metadata(data: &McpSettings) -> Value {
    let effective = data.effective();
    let overrides = ["MCP_ENABLED", "MCP_TOKEN", "MCP_READ_TOKEN"]
        .into_iter()
        .filter(|k| overridden(k))
        .collect::<Vec<_>>();
    json!({"enabled":effective.enabled,"available":effective.valid_credentials(),"endpoint":data.endpoint,
        "scriptPath":data.script_path,"revision":digest(data),"writeConfigured":!effective.write.is_empty(),
        "readConfigured":!effective.read.is_empty(),"envOverridden":overrides})
}
fn overridden(k: &str) -> bool {
    std::env::var(k).is_ok_and(|v| !v.trim().is_empty())
}
fn valid_endpoint(value: &str) -> bool {
    if value.is_empty() {
        return true;
    }
    let Ok(u) = reqwest::Url::parse(value) else {
        return false;
    };
    value.len() <= 2048
        && u.path() == "/mcp"
        && u.username().is_empty()
        && u.password().is_none()
        && u.query().is_none()
        && u.fragment().is_none()
        && (u.scheme() == "https"
            || u.scheme() == "http"
                && matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
}
async fn load(state: &WebUiState) -> Result<McpSettings, Response> {
    let mut data = McpSettings::read(state.store.as_ref())
        .await
        .map_err(|_| error(StatusCode::SERVICE_UNAVAILABLE, "mcpInvalidSettings"))?;
    if data.write.is_empty() {
        data.write = state
            .store
            .get_or_create_app_setting("mcp-token", &new_token())
            .await
            .map_err(internal_err)?;
    }
    if data.read.is_empty() {
        data.read = state
            .store
            .get_or_create_app_setting("mcp-read-token", &new_token())
            .await
            .map_err(internal_err)?;
    }
    Ok(data)
}
async fn save(state: &WebUiState, data: &McpSettings) -> Result<(), Response> {
    if !data.write.is_empty() && data.write == data.read {
        return Err(error(StatusCode::BAD_REQUEST, "mcpTokensMustDiffer"));
    }
    if !data.valid_credentials() || !data.effective().valid_credentials() {
        return Err(error(StatusCode::BAD_REQUEST, "mcpInvalidToken"));
    }
    if !valid_endpoint(&data.endpoint) {
        let code = if data.endpoint.starts_with("http://") {
            "mcpHTTPSRequired"
        } else {
            "mcpInvalidEndpoint"
        };
        return Err(error(StatusCode::BAD_REQUEST, code));
    }
    let path = &data.script_path;
    if !(path.starts_with('/')
        || path.as_bytes().get(1) == Some(&b':')
            && path.get(2..3).is_some_and(|v| v == "/" || v == "\\")
        || path.starts_with("\\\\"))
        || path.len() > 1000
        || path.chars().any(char::is_control)
    {
        return Err(error(StatusCode::BAD_REQUEST, "mcpInvalidSettings"));
    }
    state
        .store
        .set_app_setting("mcp", &json!(data).to_string())
        .await
        .map_err(internal_err)
}
pub(super) async fn handle_mcp_settings_get(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Result<Json<Value>, Response> {
    check_auth(&state, &headers, auth.token.as_deref())?;
    let _guard = state.config_write.lock().await;
    Ok(Json(metadata(&load(&state).await?)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct McpSettingsPatchBody {
    revision: String,
    enabled: Option<bool>,
    endpoint: Option<String>,
    script_path: Option<String>,
}
pub(super) async fn handle_mcp_settings_patch(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<McpSettingsPatchBody>,
) -> Result<Json<Value>, Response> {
    check_auth(&state, &headers, auth.token.as_deref())?;
    let _guard = state.config_write.lock().await;
    let mut cfg = load(&state).await?;
    if body.revision != digest(&cfg) {
        return Err(error(StatusCode::CONFLICT, "mcpConflict"));
    }
    if let Some(enabled) = body.enabled {
        if overridden("MCP_ENABLED") && enabled != cfg.effective().enabled {
            return Err(error(StatusCode::CONFLICT, "mcpEnvironmentOverride"));
        }
        if !overridden("MCP_ENABLED") {
            cfg.enabled = enabled;
        }
    }
    if let Some(v) = body.endpoint {
        cfg.endpoint = v.trim().into();
    }
    if let Some(v) = body.script_path {
        cfg.script_path = v.trim().into();
    }
    save(&state, &cfg).await?;
    Ok(Json(metadata(&cfg)))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct McpTokenBody {
    revision: String,
    role: String,
    action: String,
    token: Option<String>,
}
pub(super) async fn handle_mcp_token(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<McpTokenBody>,
) -> Result<Json<Value>, Response> {
    check_auth(&state, &headers, auth.token.as_deref())?;
    let _guard = state.config_write.lock().await;
    let mut cfg = load(&state).await?;
    if body.revision != digest(&cfg) {
        return Err(error(StatusCode::CONFLICT, "mcpConflict"));
    }
    let (token, key) = match body.role.as_str() {
        "read" => (&mut cfg.read, "MCP_READ_TOKEN"),
        "write" => (&mut cfg.write, "MCP_TOKEN"),
        _ => return Err(error(StatusCode::BAD_REQUEST, "mcpInvalidSettings")),
    };
    if overridden(key) {
        return Err(error(StatusCode::CONFLICT, "mcpEnvironmentOverride"));
    }
    match body.action.as_str() {
        "rotate" => *token = new_token(),
        "replace" => {
            let v = body.token.unwrap_or_default();
            if !bridge_mcp::valid_token(&v) {
                return Err(error(StatusCode::BAD_REQUEST, "mcpInvalidToken"));
            }
            *token = v;
        }
        "reveal" => {}
        _ => return Err(error(StatusCode::BAD_REQUEST, "mcpInvalidSettings")),
    }
    let value = token.clone();
    if body.action != "reveal" {
        save(&state, &cfg).await?;
    }
    let mut response = metadata(&cfg);
    response["token"] = json!(value);
    response["role"] = json!(body.role);
    Ok(Json(response))
}
