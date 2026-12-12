mod endpoint_settings;

use anyhow::{Context, Result};
use endpoint_settings::Upstream;
use mesh_llm_plugin::{
    DeclarativePluginBuilder, Plugin, PluginContext, PluginError, PluginInitializeRequest,
    PluginMetadata, PluginResult, PluginRuntime, PluginStartupPolicy, SimplePlugin, async_trait,
    capability, inference, plugin_server_info, proto,
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const PLUGIN_ID: &str = "openai-endpoint";

/// Explicit upstream from the legacy `[[plugin]].url` launch environment.
///
/// There is deliberately no built-in default: with neither plugin settings nor
/// this variable there is nothing to route to, and the plugin stays inert.
fn legacy_upstream_url() -> Option<String> {
    std::env::var("MESH_LLM_PLUGIN_URL")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn build_plugin(name: String, upstreams: Vec<Upstream>) -> SimplePlugin {
    let schema = endpoint_settings::schema(&name);
    let metadata = PluginMetadata::new(
        name,
        VERSION,
        plugin_server_info(
            "mesh-openai-endpoint",
            VERSION,
            "External Model Endpoint",
            "Routes inference to external OpenAI-compatible servers (vLLM, TGI, Ollama, etc.).",
            Some(
                "Configure one url under [plugin.settings] or add [[plugin.settings.upstreams]] blocks.",
            ),
        ),
    );
    let health = match upstreams.as_slice() {
        [] => "unconfigured: set plugin.settings.url or plugin.settings.upstreams".to_owned(),
        [upstream] => format!("base_url={}", upstream.url),
        _ => format!("upstreams={}", upstreams.len()),
    };

    // An unconfigured plugin advertises nothing: no capabilities, no endpoints.
    // The host then has nothing to probe or route to and the adapter stays inert.
    let mut builder = DeclarativePluginBuilder::new(metadata)
        .startup_policy(PluginStartupPolicy::Any)
        .config_item(schema);
    if !upstreams.is_empty() {
        builder = builder
            .provide(capability("endpoint:inference"))
            .provide(capability("endpoint:inference/openai_compatible"));
    }
    for upstream in upstreams {
        builder = builder.inference_item(
            inference::openai_http(upstream.name, upstream.url).managed_by_plugin(false),
        );
    }
    builder.build().with_health(move |_context| {
        let health = health.clone();
        Box::pin(async move { Ok(health) })
    })
}

#[derive(Clone)]
struct EndpointPlugin {
    name: String,
    plugin: Option<SimplePlugin>,
}

#[async_trait]
impl Plugin for EndpointPlugin {
    fn plugin_id(&self) -> &str {
        &self.name
    }

    fn plugin_version(&self) -> String {
        VERSION.to_owned()
    }

    fn server_info(&self) -> rmcp::model::ServerConfig {
        self.plugin
            .as_ref()
            .map(Plugin::server_info)
            .unwrap_or_default()
    }

    fn capabilities(&self) -> Vec<String> {
        self.plugin
            .as_ref()
            .map(Plugin::capabilities)
            .unwrap_or_default()
    }

    fn manifest(&self) -> Option<proto::PluginManifest> {
        self.plugin
            .as_ref()
            .and_then(Plugin::manifest)
            .or_else(|| Some(endpoint_settings::package_manifest(&self.name)))
    }

    async fn initialize(
        &mut self,
        request: PluginInitializeRequest,
        _context: &mut PluginContext<'_>,
    ) -> PluginResult<()> {
        if self.plugin.is_some() {
            return Err(PluginError::invalid_request(
                "endpoint is already initialized",
            ));
        }
        let upstreams = match endpoint_settings::configured_upstreams(&request.settings_json)
            .map_err(|error| PluginError::invalid_request(format!("{error:#}")))?
        {
            Some(upstreams) => upstreams,
            None => match legacy_upstream_url() {
                Some(url) => {
                    endpoint_settings::validate_url(&url).map_err(|error| {
                        PluginError::invalid_request(format!("MESH_LLM_PLUGIN_URL: {error:#}"))
                    })?;
                    vec![Upstream::single(url)]
                }
                None => Vec::new(),
            },
        };
        self.plugin = Some(build_plugin(self.name.clone(), upstreams));
        Ok(())
    }

    async fn on_initialized(&mut self, context: &mut PluginContext<'_>) -> Result<()> {
        self.plugin
            .as_mut()
            .context("endpoint is not initialized")?
            .on_initialized(context)
            .await
    }

    async fn health(&mut self, context: &mut PluginContext<'_>) -> Result<String> {
        self.plugin
            .as_mut()
            .context("endpoint is not initialized")?
            .health(context)
            .await
    }
}

async fn run_plugin(name: String) -> Result<()> {
    PluginRuntime::run(EndpointPlugin { name, plugin: None }).await
}

pub fn run_main() -> i32 {
    let name = std::env::var("MESH_LLM_PLUGIN_NAME").unwrap_or_else(|_| PLUGIN_ID.to_owned());
    if std::env::args().nth(1).as_deref() == Some("--print-package-manifest") {
        return match mesh_llm_plugin::package_manifest_json(&endpoint_settings::package_manifest(
            &name,
        )) {
            Ok(json) => {
                println!("{json}");
                0
            }
            Err(error) => {
                eprintln!("{error:#}");
                1
            }
        };
    }
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    builder.enable_all();
    let runtime = builder.build().expect("build tokio runtime");
    runtime.block_on(async move {
        match run_plugin(name).await {
            Ok(()) => 0,
            Err(err) => {
                eprintln!("{err:#}");
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                1
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, bail};
    use serde_json::{Value, json};
    use std::time::Duration;

    const TEST_URL: &str = "http://127.0.0.1:8001/v1";

    #[test]
    fn targets_mesh_076_protocol_and_preserves_install_identity() {
        // The published 0.1.2 adapter used protocol 2 and could install but not
        // initialize on Mesh 0.76. Updating the SDK must preserve this contract.
        assert_eq!(mesh_llm_plugin::PROTOCOL_VERSION, 3);
        let plugin = build_plugin(
            PLUGIN_ID.to_string(),
            vec![Upstream::single(TEST_URL.to_owned())],
        );
        assert_eq!(plugin.plugin_id(), "openai-endpoint");
        let info = serde_json::to_value(plugin.server_info()).expect("server info");
        assert_eq!(info["serverInfo"]["title"], "External Model Endpoint");
    }

    #[test]
    fn manifest_declares_external_openai_endpoint() {
        let plugin = build_plugin(
            PLUGIN_ID.to_string(),
            vec![Upstream::single(TEST_URL.to_owned())],
        );
        let manifest = plugin.manifest().expect("manifest");

        assert!(
            manifest
                .capabilities
                .iter()
                .any(|capability| capability == "endpoint:inference/openai_compatible")
        );
        assert_eq!(manifest.endpoints.len(), 1);
        assert_eq!(manifest.endpoints[0].endpoint_id, PLUGIN_ID);
        assert!(!manifest.endpoints[0].managed_by_plugin);
    }

    #[test]
    fn unconfigured_plugin_registers_no_capabilities_or_endpoints() {
        // Nothing configured must mean nothing advertised: the host has no
        // endpoint to probe, so no adapter traffic and no routable models.
        let plugin = build_plugin(PLUGIN_ID.to_string(), Vec::new());
        let manifest = plugin.manifest().expect("manifest");

        assert!(manifest.capabilities.is_empty());
        assert!(manifest.endpoints.is_empty());
        assert!(manifest.config_schema.is_some());
    }

    #[test]
    fn legacy_launch_url_is_optional_and_not_defaulted() {
        // Reading the launch environment must never invent an upstream.
        let url = legacy_upstream_url();
        match std::env::var("MESH_LLM_PLUGIN_URL") {
            Ok(value) if !value.trim().is_empty() => {
                assert_eq!(url.as_deref(), Some(value.trim()))
            }
            _ => assert_eq!(url, None),
        }
    }

    #[tokio::test]
    async fn e2e_llama_server_answers_openai_requests() -> Result<()> {
        if std::env::var_os("OPENAI_ENDPOINT_E2E").is_none() {
            return Ok(());
        }

        let base_url =
            std::env::var("MESH_LLM_PLUGIN_URL").context("MESH_LLM_PLUGIN_URL for e2e")?;
        let base_url = base_url.trim().to_owned();
        let plugin = build_plugin(
            PLUGIN_ID.to_string(),
            vec![Upstream::single(base_url.clone())],
        );
        let manifest = plugin.manifest().context("plugin manifest")?;
        let endpoint = manifest
            .endpoints
            .iter()
            .find(|endpoint| endpoint.endpoint_id == PLUGIN_ID)
            .context("openai endpoint manifest entry")?;

        assert_eq!(endpoint.address.as_deref(), Some(base_url.as_str()));
        assert!(!endpoint.managed_by_plugin);

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()?;
        let model = wait_for_model(&client, &base_url).await?;
        let body = client
            .post(endpoint_url(&base_url, "chat/completions"))
            .json(&json!({
                "model": model,
                "messages": [{"role": "user", "content": "Reply with one short word."}],
                "max_tokens": 8,
                "temperature": 0.0,
                "stream": false
            }))
            .send()
            .await
            .context("send chat completion")?;
        let status = body.status();
        let value = body.json::<Value>().await.context("parse chat response")?;
        if !status.is_success() {
            bail!("chat completion failed with {status}: {value}");
        }
        let content = value
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if content.is_empty() {
            bail!("chat completion returned empty content: {value}");
        }
        Ok(())
    }

    async fn wait_for_model(client: &reqwest::Client, base_url: &str) -> Result<String> {
        let mut last_error = None;
        for _ in 0..60 {
            match fetch_first_model(client, base_url).await {
                Ok(model) => return Ok(model),
                Err(error) => last_error = Some(error),
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        Err(last_error.unwrap_or_else(|| anyhow::anyhow!("llama-server did not become ready")))
    }

    async fn fetch_first_model(client: &reqwest::Client, base_url: &str) -> Result<String> {
        let response = client
            .get(endpoint_url(base_url, "models"))
            .send()
            .await
            .context("fetch models")?;
        let status = response.status();
        let value = response.json::<Value>().await.context("parse models")?;
        if !status.is_success() {
            bail!("models request failed with {status}: {value}");
        }
        value
            .get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find_map(|entry| entry.get("id").and_then(Value::as_str))
            .map(str::to_string)
            .context("no model ids in /v1/models response")
    }

    fn endpoint_url(base_url: &str, tail: &str) -> String {
        format!("{}/{}", base_url.trim_end_matches('/'), tail)
    }
}
