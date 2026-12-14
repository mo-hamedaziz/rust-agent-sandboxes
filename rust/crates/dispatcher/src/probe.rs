//! `dispatcher probe`: run from agent-control with the agent loop's identity (task dispatcher:verify).
//! Exercises the real path end to end: control API -> SandboxClaim -> warm gVisor sandbox -> relay
//! long-poll -> executor -> result over MCP. Prints PASS/FAIL lines; exits 1 on any failure.

use std::time::Instant;

use anyhow::Result;
use dispatcher::client::{ControlClient, Lifecycle, Token};
use serde_json::json;

#[derive(clap::Args)]
pub struct Args {
    #[arg(
        long,
        env = "DISPATCHER_CONTROL_URL",
        default_value = "https://dispatcher.agent-sandboxes.svc.cluster.local:8081"
    )]
    control_url: String,
    #[arg(
        long,
        env = "TOKEN_FILE",
        default_value = "/var/run/secrets/agent-dispatcher/token"
    )]
    token_file: std::path::PathBuf,
    /// CA bundle (PEM) to trust for an https control URL.
    #[arg(long, env = "DISPATCHER_CA_FILE")]
    ca_file: Option<std::path::PathBuf>,
}

struct Report {
    failed: bool,
}

impl Report {
    fn check(&mut self, ok: bool, what: &str, detail: impl std::fmt::Display) {
        if ok {
            println!("PASS {what}");
        } else {
            println!("FAIL {what}: {detail}");
            self.failed = true;
        }
    }
}

pub async fn run(args: Args) -> Result<()> {
    let control = ControlClient::with_ca(
        &args.control_url,
        Token::File(args.token_file),
        args.ca_file.as_deref(),
    )?;
    let mut r = Report { failed: false };

    let started = Instant::now();
    let a = control.create_session(None).await?;
    r.check(
        true,
        &format!(
            "session {} bound to sandbox {} in {} ms",
            a.id,
            a.sandbox,
            started.elapsed().as_millis()
        ),
        "",
    );

    for lifecycle in [Lifecycle::Stateless, Lifecycle::Legacy] {
        let label = match lifecycle {
            Lifecycle::Stateless => "mcp 2026-07-28 (stateless)",
            Lifecycle::Legacy => "mcp initialize handshake (legacy)",
        };
        let mcp = control.mcp(&a, lifecycle).await?;
        let tools: Vec<String> = mcp
            .tools()
            .await?
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        r.check(
            tools.len() == 6,
            &format!("{label}: tools/list -> {}", tools.join(", ")),
            format!("{tools:?}"),
        );
        let started = Instant::now();
        let (text, err) = mcp
            .call(
                "bash",
                json!({"command": "dmesg | head -1; uname -r; id -u"}),
            )
            .await?;
        r.check(
            !err && text.contains("Starting gVisor") && text.contains("1001"),
            &format!(
                "{label}: bash ran in the gVisor sandbox as uid 1001 ({} ms)",
                started.elapsed().as_millis()
            ),
            &text,
        );
        mcp.close().await?;
    }

    let mcp_a = control.mcp(&a, Lifecycle::Stateless).await?;
    let (_, err) = mcp_a
        .call(
            "write",
            json!({"path": "probe/secret.txt", "content": "session a\n"}),
        )
        .await?;
    let (text, _) = mcp_a
        .call("read", json!({"path": "probe/secret.txt"}))
        .await?;
    r.check(
        !err && text.contains("session a"),
        "tools: write then read in the session's /workspace",
        &text,
    );

    // Egress: the sandbox cannot reach the internet.
    let (text, _) = mcp_a
        .call(
            "bash",
            json!({"command": "curl -sS -m 5 -o /dev/null https://example.com; echo rc=$?"}),
        )
        .await?;
    r.check(
        !text.contains("rc=0"),
        "egress: curl example.com from the sandbox fails",
        &text,
    );

    // A second session gets its own sandbox and cannot see the first one's files.
    let b = control.create_session(None).await?;
    let mcp_b = control.mcp(&b, Lifecycle::Stateless).await?;
    let (text, err) = mcp_b
        .call("read", json!({"path": "probe/secret.txt"}))
        .await?;
    r.check(
        b.sandbox != a.sandbox && err,
        &format!(
            "isolation: session {} (sandbox {}) cannot read session a's file",
            b.id, b.sandbox
        ),
        &text,
    );

    mcp_a.close().await?;
    mcp_b.close().await?;
    control.delete_session(&a.id).await?;
    control.delete_session(&b.id).await?;
    r.check(true, "sessions deleted", "");
    // The probe prints the sandbox names so the calling script can check the claims and pods are gone.
    println!("SANDBOXES {} {}", a.sandbox, b.sandbox);

    if r.failed {
        std::process::exit(1);
    }
    Ok(())
}
