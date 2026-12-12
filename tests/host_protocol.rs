//! Exercise the executable's control connection, not just its declared URL.
#![cfg(unix)]

use anyhow::{Context, Result};
use mesh_llm_plugin::{LocalStream, proto, read_envelope, write_envelope};
use std::time::Duration;
use tokio::{net::UnixListener, process::Command, time::timeout};

#[tokio::test]
async fn executable_initializes_with_mesh_076_protocol() -> Result<()> {
    assert_registered_endpoints(
        r#"{"url":"http://127.0.0.1:8001/v1"}"#,
        None,
        &[("openai-endpoint", "http://127.0.0.1:8001/v1")],
    )
    .await
}

#[tokio::test]
async fn executable_registers_multiple_configured_upstreams() -> Result<()> {
    assert_registered_endpoints(
        r#"{"upstreams":[
            {"name":"ollama","url":"http://127.0.0.1:11434/v1"},
            {"name":" vllm ","url":" http://127.0.0.1:8000/v1 "}
        ]}"#,
        None,
        &[
            ("ollama", "http://127.0.0.1:11434/v1"),
            ("vllm", "http://127.0.0.1:8000/v1"),
        ],
    )
    .await
}

#[tokio::test]
async fn executable_is_inert_without_configuration() -> Result<()> {
    // No settings and no legacy launch URL: nothing to advertise, nothing to probe.
    assert_registered_endpoints("{}", None, &[]).await
}

#[tokio::test]
async fn executable_uses_the_legacy_launch_url_when_explicitly_set() -> Result<()> {
    assert_registered_endpoints(
        "{}",
        Some("http://127.0.0.1:8002/v1"),
        &[("openai-endpoint", "http://127.0.0.1:8002/v1")],
    )
    .await
}

async fn assert_registered_endpoints(
    settings_json: &str,
    legacy_url: Option<&str>,
    expected: &[(&str, &str)],
) -> Result<()> {
    // Keep the socket path short enough for macOS, regardless of checkout path.
    let directory = tempfile::Builder::new().prefix("ep-").tempdir_in("/tmp")?;
    let socket = directory.path().join("host.sock");
    let listener = UnixListener::bind(&socket)?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_openai-endpoint"));
    command
        .env("MESH_LLM_PLUGIN_ENDPOINT", &socket)
        .env("MESH_LLM_PLUGIN_TRANSPORT", "unix")
        .env_remove("MESH_LLM_PLUGIN_URL")
        .kill_on_drop(true);
    if let Some(url) = legacy_url {
        command.env("MESH_LLM_PLUGIN_URL", url);
    }
    let mut child = command.spawn()?;

    let outcome = timeout(Duration::from_secs(10), async {
        let (socket, _) = listener.accept().await?;
        let mut stream = LocalStream::Unix(socket);
        write_envelope(
            &mut stream,
            &proto::Envelope {
                // Pin the consumer contract independently of the SDK constant.
                protocol_version: 3,
                plugin_id: "openai-endpoint".into(),
                request_id: 1,
                payload: Some(proto::envelope::Payload::InitializeRequest(
                    proto::InitializeRequest {
                        host_protocol_version: 3,
                        host_version: "0.76.0".into(),
                        host_info_json: "{}".into(),
                        mesh_visibility: proto::MeshVisibility::Private as i32,
                        settings_json: settings_json.into(),
                        ..Default::default()
                    },
                )),
            },
        )
        .await?;
        let response = read_envelope(&mut stream).await?;
        anyhow::ensure!(response.protocol_version == 3, "wrong envelope protocol");
        anyhow::ensure!(response.request_id == 1, "wrong response request ID");
        let Some(proto::envelope::Payload::InitializeResponse(init)) = response.payload else {
            anyhow::bail!("expected successful initialize response");
        };
        anyhow::ensure!(
            init.plugin_protocol_version == 3,
            "incompatible plugin protocol"
        );
        anyhow::ensure!(
            init.plugin_id == "openai-endpoint",
            "changed install identity"
        );
        let manifest = init.manifest.context("missing manifest")?;
        assert_eq!(manifest.endpoints.len(), expected.len());
        for (endpoint, (name, url)) in manifest.endpoints.iter().zip(expected) {
            assert_eq!(endpoint.endpoint_id, *name);
            assert_eq!(endpoint.address.as_deref(), Some(*url));
            assert!(!endpoint.managed_by_plugin);
        }
        if expected.is_empty() {
            anyhow::ensure!(
                manifest.capabilities.is_empty(),
                "unconfigured plugin must not advertise capabilities: {:?}",
                manifest.capabilities
            );
        }
        Ok::<_, anyhow::Error>(())
    })
    .await;

    // Reap our own child even when the protocol assertion fails.
    child.kill().await?;
    child.wait().await?;
    outcome.context("plugin handshake timed out")?
}
