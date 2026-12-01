use anyhow::{Result, bail};
use mesh_llm_plugin::{
    PluginConfigSchemaBuilder, config_schema, config_setting, config_url, proto,
};
use serde::Deserialize;

#[derive(Deserialize)]
struct Settings {
    url: Option<String>,
}

pub(crate) fn url_schema(name: &str) -> PluginConfigSchemaBuilder {
    let setting = config_setting("url", config_url())
        .restart_scope(proto::PluginConfigRestartScope::PluginProcess)
        .label("Upstream URL")
        .description("Base URL of an already-running OpenAI-compatible inference server.");
    let setting = setting.default_value(&super::DEFAULT_BASE_URL);
    config_schema(name).setting(setting)
}

pub(crate) fn package_manifest(name: &str) -> proto::PluginManifest {
    mesh_llm_plugin::plugin_manifest![url_schema(name)]
}

pub(crate) fn configured_url(json: &str) -> Result<Option<String>> {
    let Settings { url } = serde_json::from_str(json)?;
    let Some(raw) = url else {
        return Ok(None);
    };
    let raw = raw.trim();
    let parsed = url::Url::parse(raw).ok();
    if !parsed.is_some_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host()) {
        bail!("plugin.settings.url must be an absolute HTTP or HTTPS URL");
    }
    Ok(Some(raw.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_settings_publish_and_validate_url() {
        assert_eq!(configured_url("{}").unwrap(), None);
        assert_eq!(
            configured_url(r#"{"url":" http://localhost:8000/v1 "}"#)
                .unwrap()
                .as_deref(),
            Some("http://localhost:8000/v1")
        );
        assert!(configured_url(r#"{"url":"tcp://localhost:8000"}"#).is_err());
        let manifest = package_manifest("test");
        assert_eq!(manifest.config_schema.unwrap().settings[0].key, "url");
    }
}
