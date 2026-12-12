use anyhow::{Context, Result, bail, ensure};
use mesh_llm_plugin::{
    PluginConfigSchemaBuilder, config_array, config_object, config_object_property, config_schema,
    config_setting, config_string, config_url, constraint_non_empty, proto,
};
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Deserialize)]
struct Settings {
    url: Option<String>,
    upstreams: Option<Vec<Upstream>>,
}

#[derive(Deserialize)]
pub(crate) struct Upstream {
    pub(crate) name: String,
    pub(crate) url: String,
}

impl Upstream {
    pub(crate) fn single(url: String) -> Self {
        Self {
            name: super::PLUGIN_ID.to_owned(),
            url,
        }
    }
}

pub(crate) fn schema(name: &str) -> PluginConfigSchemaBuilder {
    let url = config_setting("url", config_url())
        .restart_scope(proto::PluginConfigRestartScope::PluginProcess)
        .label("Upstream URL")
        .description(
            "Base URL of a single OpenAI-compatible inference server. Use either url or upstreams.",
        );
    let upstream = config_object([
        config_object_property("name", config_string())
            .required(true)
            .description("Unique name used to identify this inference endpoint.")
            .into(),
        config_object_property("url", config_url())
            .required(true)
            .description("Base URL of the OpenAI-compatible inference server.")
            .into(),
    ]);
    let upstreams = config_setting("upstreams", config_array(upstream))
        .restart_scope(proto::PluginConfigRestartScope::PluginProcess)
        .label("Upstreams")
        .description("Named OpenAI-compatible inference servers. Use either upstreams or url.")
        .constraint(constraint_non_empty());
    config_schema(name).setting(url).setting(upstreams)
}

pub(crate) fn package_manifest(name: &str) -> proto::PluginManifest {
    mesh_llm_plugin::plugin_manifest![schema(name)]
}

pub(crate) fn configured_upstreams(json: &str) -> Result<Option<Vec<Upstream>>> {
    let settings: Settings = serde_json::from_str(json).context("read endpoint settings")?;
    match (settings.url, settings.upstreams) {
        (Some(_), Some(_)) => {
            bail!("configure either plugin.settings.url or plugin.settings.upstreams")
        }
        (Some(url), None) => {
            let url = url.trim();
            validate_url(url).context("plugin.settings.url")?;
            Ok(Some(vec![Upstream::single(url.to_owned())]))
        }
        (None, Some(upstreams)) => validate_upstreams(upstreams).map(Some),
        (None, None) => Ok(None),
    }
}

fn validate_upstreams(mut upstreams: Vec<Upstream>) -> Result<Vec<Upstream>> {
    ensure!(
        !upstreams.is_empty(),
        "plugin.settings.upstreams must contain at least one upstream"
    );
    let mut names = HashSet::new();
    for (index, upstream) in upstreams.iter_mut().enumerate() {
        upstream.name = upstream.name.trim().to_owned();
        upstream.url = upstream.url.trim().to_owned();
        ensure!(
            !upstream.name.is_empty(),
            "plugin.settings.upstreams[{index}].name must not be empty"
        );
        ensure!(
            names.insert(upstream.name.as_str()),
            "duplicate upstream name '{}' in plugin.settings.upstreams",
            upstream.name
        );
        validate_url(&upstream.url)
            .with_context(|| format!("plugin.settings.upstreams[{index}].url"))?;
    }
    Ok(upstreams)
}

pub(crate) fn validate_url(raw: &str) -> Result<()> {
    let parsed = url::Url::parse(raw).ok();
    if !parsed.is_some_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host()) {
        bail!("expected an absolute HTTP or HTTPS URL");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_settings_publish_and_validate_url() {
        assert!(configured_upstreams("{}").unwrap().is_none());
        let upstreams = configured_upstreams(r#"{"url":" http://localhost:8000/v1 "}"#)
            .unwrap()
            .unwrap();
        assert_eq!(upstreams[0].name, super::super::PLUGIN_ID);
        assert_eq!(upstreams[0].url, "http://localhost:8000/v1");
        assert!(configured_upstreams(r#"{"url":"tcp://localhost:8000"}"#).is_err());
    }

    #[test]
    fn package_schema_describes_named_upstreams() {
        let settings = package_manifest("test").config_schema.unwrap().settings;
        assert_eq!(settings[0].key, "url");
        assert_eq!(settings[1].key, "upstreams");
        // No built-in upstream: an empty field must not silently point anywhere.
        assert!(settings[0].default_json.is_none());
        let array = settings[1].value_schema.as_ref().unwrap();
        assert_eq!(array.kind, proto::PluginConfigValueKind::Array as i32);
        let item = array.items.as_ref().unwrap();
        assert_eq!(item.kind, proto::PluginConfigValueKind::Object as i32);
        assert_eq!(
            item.object_properties
                .iter()
                .map(|property| (property.key.as_str(), property.required))
                .collect::<Vec<_>>(),
            [("name", true), ("url", true)]
        );
    }

    #[test]
    fn rejects_invalid_upstream_lists() {
        for (json, message) in [
            (
                r#"{"url":"http://localhost:8000/v1","upstreams":[]}"#,
                "configure either",
            ),
            (r#"{"upstreams":[]}"#, "at least one upstream"),
            (
                r#"{"upstreams":[{"name":" ","url":"http://localhost:8000/v1"}]}"#,
                ".name must not be empty",
            ),
            (
                r#"{"upstreams":[{"name":"alpha","url":"http://localhost:8000/v1"},{"name":" alpha ","url":"http://localhost:8001/v1"}]}"#,
                "duplicate upstream name 'alpha'",
            ),
            (
                r#"{"upstreams":[{"name":"alpha","url":"tcp://localhost:8000"}]}"#,
                "upstreams[0].url: expected an absolute HTTP or HTTPS URL",
            ),
        ] {
            assert!(
                matches!(configured_upstreams(json), Err(error) if format!("{error:#}").contains(message))
            );
        }
    }
}
