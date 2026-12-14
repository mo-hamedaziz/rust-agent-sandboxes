//! agent-cli: talk to the agent loop from the host (through `kubectl port-forward`, see
//! `task agent:run`). Every tool the agent uses runs in the session's gVisor sandbox.

use std::io::Write;

mod mcp;
mod tokens;
mod ui;

use agent_protocol::client::{AgentClient, AgentToken, EventStream};
use agent_protocol::{Event, EventKind, State};
use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use sandbox_protocol::archive;
use tokio::io::AsyncBufReadExt;

#[derive(Parser)]
#[command(version, about = "Client for the rust-agent-sandboxes agent loop")]
struct Cli {
    /// Agent loop URL. The default is the Gateway on this machine (step 8f).
    #[arg(
        long,
        env = "AGENT_URL",
        default_value = "https://agents.localhost:8443",
        global = true
    )]
    url: String,
    /// CA bundle (PEM) to trust for https; by default the in-cluster CA, read with kubectl
    /// (ConfigMap in-cluster-ca in agent-control). No other CA is trusted.
    #[arg(long, env = "AGENT_CA_FILE", global = true)]
    ca_file: Option<std::path::PathBuf>,
    /// Connect to this address instead of resolving the URL's host (a port-forward), keeping the
    /// host name for TLS. Hosts ending in .localhost go to 127.0.0.1 without it.
    #[arg(long, env = "AGENT_CONNECT_TO", global = true)]
    connect_to: Option<std::net::SocketAddr>,
    /// Print events as JSON lines instead of text.
    #[arg(long, global = true)]
    json: bool,
    /// Read the bearer token from this file (a projected service-account token; scheduled runs).
    #[arg(long, env = "AGENT_TOKEN_FILE", global = true)]
    token_file: Option<std::path::PathBuf>,
    /// Otherwise act as this person: a service account in `agent-users`, whose 1-hour token is
    /// fetched with `kubectl create token` (your kubeconfig's RBAC decides who you may be).
    #[arg(long, env = "AGENT_USER", default_value = "owner", global = true)]
    user: String,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start a session, send one prompt, stream the turn, end the session.
    Run {
        prompt: String,
        /// Keep the session (and its sandbox) afterwards.
        #[arg(long)]
        keep: bool,
        /// Use the named persistent workspace (created on first use) instead of a throwaway one.
        #[arg(long, short = 'w', value_name = "NAME", conflicts_with = "session")]
        workspace: Option<String>,
        /// Egress profile: which internet hosts the sandbox may reach through the egress proxy
        /// (`agent-cli egress-profiles` lists them). Default: none, no network.
        #[arg(long, short = 'e', value_name = "PROFILE", conflicts_with = "session")]
        egress: Option<String>,
        /// Continue this existing session (open or closed) instead of starting one; it is kept.
        #[arg(long, short = 's', value_name = "ID")]
        session: Option<String>,
    },
    /// Interactive session: one prompt per line, /exit (or Ctrl-D) to end.
    Chat {
        /// Use the named persistent workspace (created on first use) instead of a throwaway one.
        #[arg(long, short = 'w', value_name = "NAME")]
        workspace: Option<String>,
        /// Egress profile: which internet hosts the sandbox may reach through the egress proxy
        /// (`agent-cli egress-profiles` lists them). Default: none, no network.
        #[arg(long, short = 'e', value_name = "PROFILE")]
        egress: Option<String>,
    },
    /// List sessions.
    Sessions,
    /// End a session and release its sandbox.
    Delete { id: String },
    /// Serve the sandbox tools as an MCP server on stdio, for any MCP client: each run gets its own
    /// gVisor sandbox (configure your client to run `agent-cli mcp`).
    Mcp {
        /// Use the named persistent workspace instead of a throwaway one.
        #[arg(long, short = 'w', value_name = "NAME")]
        workspace: Option<String>,
        /// Egress profile: which internet hosts the sandbox may reach through the egress proxy
        /// (`agent-cli egress-profiles` lists them). Default: none, no network.
        #[arg(long, short = 'e', value_name = "PROFILE")]
        egress: Option<String>,
        /// Push this local folder into the workspace before serving (`workspaces push`).
        #[arg(long, value_name = "DIR", requires = "workspace")]
        sync: Option<std::path::PathBuf>,
        /// With --sync: leave out paths matching this glob (repeatable).
        #[arg(long, value_name = "GLOB", requires = "sync")]
        exclude: Vec<String>,
    },
    /// List the egress profiles a session may be created with (`--egress`).
    EgressProfiles,
    /// Open the web UI: a proxy on 127.0.0.1 that adds your token, so the browser holds none.
    Ui {
        /// Local port (0 picks a free one).
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Print the link instead of opening the browser.
        #[arg(long)]
        no_open: bool,
    },
    /// List named workspaces, or delete one with its files.
    Workspaces {
        #[command(subcommand)]
        action: Option<WorkspacesAction>,
    },
}

#[derive(Subcommand)]
enum WorkspacesAction {
    /// List named workspaces (the default).
    List,
    /// Delete a workspace and its files. Refused while a session uses it.
    Delete { name: String },
    /// Copy a local folder into a workspace (created if needed). Files already there are
    /// overwritten, others kept; links are left out. At most 8 MiB compressed.
    Push {
        dir: std::path::PathBuf,
        name: String,
        /// Leave out paths matching this glob, relative to DIR (repeatable): `target`,
        /// `**/node_modules`, `*.pyc`.
        #[arg(long, value_name = "GLOB")]
        exclude: Vec<String>,
    },
    /// Copy a workspace's files into a local folder (created if needed). Files already there are
    /// overwritten, others kept; nothing is written through a link.
    Pull {
        name: String,
        dir: std::path::PathBuf,
        /// Leave out paths matching this glob, relative to the workspace (repeatable).
        #[arg(long, value_name = "GLOB")]
        exclude: Vec<String>,
    },
}

/// A client for the agent loop with the caller's token.
fn agent_client(cli: &Cli) -> Result<AgentClient> {
    let token = match &cli.token_file {
        Some(path) => AgentToken::File(path.clone()),
        None => AgentToken::Static(kubectl_token(&cli.user)?),
    };
    Ok(AgentClient::new(&cli.url)
        .with_token(token)
        .with_http(http_client(cli)?))
}

/// Pack `dir` (links left out) and push it into workspace `name`; the summary of both sides.
async fn push(
    client: &AgentClient,
    dir: &std::path::Path,
    name: &str,
    exclude: &[String],
) -> Result<String> {
    let (bytes, packed) = tokio::task::spawn_blocking({
        let (dir, exclude) = (dir.to_path_buf(), exclude.to_vec());
        move || archive::pack(&dir, &exclude)
    })
    .await?
    .map_err(|e| anyhow::anyhow!("pack {}: {e}", dir.display()))?;
    let size = archive::human(bytes.len() as u64);
    let summary = client.push_workspace(name, bytes).await?;
    Ok(format!(
        "pushed {} ({packed}, {size} compressed) into workspace {name}: {summary}",
        dir.display()
    ))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    // One crypto provider (ring) for every HTTP client, built before any of them.
    let _ = rustls::crypto::ring::default_provider().install_default();
    if let Command::Mcp {
        workspace,
        egress,
        sync,
        exclude,
    } = &cli.command
    {
        if let (Some(dir), Some(name)) = (sync, workspace) {
            // stdout is the MCP channel: report on stderr.
            let summary = push(&agent_client(&cli)?, dir, name, exclude).await?;
            eprintln!("agent-cli mcp: {summary}");
        }
        let source = match &cli.token_file {
            Some(path) => ui::TokenSource::File(path.clone()),
            None => ui::TokenSource::Kubectl(cli.user.clone()),
        };
        return mcp::serve(
            &cli.url,
            http_client(&cli)?,
            source,
            workspace.clone(),
            egress.clone(),
        )
        .await;
    }
    if let Command::Ui { port, no_open } = &cli.command {
        let source = match &cli.token_file {
            Some(path) => ui::TokenSource::File(path.clone()),
            None => ui::TokenSource::Kubectl(cli.user.clone()),
        };
        return ui::serve(&cli.url, http_client(&cli)?, source, *port, !no_open).await;
    }
    let client = agent_client(&cli)?;
    let out = Printer { json: cli.json };
    match cli.command {
        Command::Run {
            prompt,
            keep,
            workspace,
            egress,
            session: existing,
        } => {
            let (id, after) = match &existing {
                Some(id) => {
                    let seen = client
                        .list_sessions()
                        .await?
                        .into_iter()
                        .find(|s| &s.id == id)
                        .ok_or_else(|| anyhow::anyhow!("no session {id}"))?
                        .events;
                    (id.clone(), seen)
                }
                None => (
                    client
                        .create_session_with(workspace.as_deref(), egress.as_deref())
                        .await?
                        .id,
                    0,
                ),
            };
            let keep = keep || existing.is_some();
            let session = agent_protocol::SessionCreated {
                id,
                sandbox: String::new(),
                model: String::new(),
                workspace: None,
                egress: String::new(),
            };
            let mut events = client.events(&session.id, after).await?;
            client.send(&session.id, &prompt).await?;
            let outcome = tokio::select! {
                r = follow_turn(&mut events, &out) => r,
                _ = tokio::signal::ctrl_c() => { eprintln!("\ninterrupted"); Ok(false) }
            };
            if keep {
                eprintln!(
                    "session {} kept (agent-cli delete {} to end it)",
                    session.id, session.id
                );
            } else {
                client.delete_session(&session.id).await?;
            }
            if !outcome? {
                std::process::exit(1);
            }
        }
        Command::Chat { workspace, egress } => {
            let session = client
                .create_session_with(workspace.as_deref(), egress.as_deref())
                .await?;
            let mut events = client.events(&session.id, 0).await?;
            let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
            // Print the session header before the first prompt.
            if let Some(e) = events.next().await? {
                out.event(&e);
            }
            loop {
                eprint!("\n> ");
                std::io::stderr().flush().ok();
                let Some(line) = lines.next_line().await? else {
                    break;
                };
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                if line == "/exit" {
                    break;
                }
                client.send(&session.id, line).await?;
                tokio::select! {
                    r = follow_turn(&mut events, &out) => { r?; }
                    _ = tokio::signal::ctrl_c() => { eprintln!("\ninterrupted"); break; }
                }
            }
            client.delete_session(&session.id).await?;
        }
        Command::Sessions => {
            for s in client.list_sessions().await? {
                let state = match (s.active, s.running) {
                    (_, true) => "running",
                    (true, false) => "idle",
                    (false, false) => "closed",
                };
                println!(
                    "{}  {state}  {}  {} events{}  network {}",
                    s.id,
                    s.title.as_deref().unwrap_or("-"),
                    s.events,
                    s.workspace
                        .map(|w| format!("  workspace {w}"))
                        .unwrap_or_default(),
                    s.egress
                );
            }
        }
        Command::Delete { id } => client.delete_session(&id).await?,
        Command::EgressProfiles => {
            let list = client.egress_profiles().await?;
            if cli.json {
                println!("{}", serde_json::to_string(&list)?);
            } else {
                for p in list {
                    let hosts = if p.hosts.is_empty() {
                        "no network".to_string()
                    } else {
                        p.hosts.join(", ")
                    };
                    println!(
                        "{}  {}  ({hosts}; {} MiB per session)",
                        p.name,
                        p.description,
                        p.byte_cap >> 20
                    );
                }
            }
        }
        Command::Ui { .. } | Command::Mcp { .. } => unreachable!("handled above"),
        Command::Workspaces { action } => match action.unwrap_or(WorkspacesAction::List) {
            WorkspacesAction::List => {
                let list = client.list_workspaces().await?;
                if cli.json {
                    println!("{}", serde_json::to_string(&list)?);
                } else {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    for w in list {
                        let used = w
                            .last_used_unix
                            .map(|t| format!("last used {} ago", ago(now.saturating_sub(t))))
                            .unwrap_or_else(|| "never used".into());
                        let state = if w.in_use { "in use" } else { "free" };
                        println!("{}  {state}  {used}", w.name);
                    }
                }
            }
            WorkspacesAction::Delete { name } => client.delete_workspace(&name).await?,
            WorkspacesAction::Push { dir, name, exclude } => {
                println!("{}", push(&client, &dir, &name, &exclude).await?);
            }
            WorkspacesAction::Pull { name, dir, exclude } => {
                let (bytes, summary) = client.pull_workspace(&name, &exclude).await?;
                std::fs::create_dir_all(&dir)
                    .with_context(|| format!("create {}", dir.display()))?;
                let written = tokio::task::spawn_blocking({
                    let dir = dir.clone();
                    move || archive::unpack(&bytes, &dir)
                })
                .await?
                .map_err(|e| anyhow::anyhow!("unpack into {}: {e}", dir.display()))?;
                println!("{summary}");
                println!("pulled into {}: {written}", dir.display());
            }
        },
    }
    Ok(())
}

/// Print events until the current turn is idle. Returns false if the turn reported an error.
async fn follow_turn(events: &mut EventStream, out: &Printer) -> Result<bool> {
    let mut ok = true;
    let mut started = false;
    while let Some(e) = events.next().await? {
        out.event(&e);
        match e.kind {
            EventKind::Status {
                state: State::Running,
            } => started = true,
            EventKind::Error { .. } => ok = false,
            EventKind::Closed { .. } => return Ok(false),
            EventKind::Status { state: State::Idle } if started => return Ok(ok),
            _ => {}
        }
    }
    anyhow::bail!("event stream ended before the turn finished")
}

struct Printer {
    json: bool,
}

impl Printer {
    fn event(&self, e: &Event) {
        if self.json {
            println!("{}", serde_json::to_string(e).unwrap_or_default());
            return;
        }
        match &e.kind {
            EventKind::Session {
                id,
                sandbox,
                model,
                workspace,
                egress,
                ..
            } => {
                let ws = workspace
                    .as_ref()
                    .map(|w| format!("  workspace {w}"))
                    .unwrap_or_default();
                let net = egress.as_deref().unwrap_or(agent_protocol::NO_EGRESS);
                println!(
                    "session {id}  sandbox {sandbox} (gVisor)  model {model}{ws}  network {net}"
                )
            }
            EventKind::User { text } => println!("\nyou: {text}"),
            EventKind::ToolUse { name, input, .. } => {
                match (name.as_str(), input.get("command").and_then(|c| c.as_str())) {
                    ("bash", Some(cmd)) => println!("\n  $ {cmd}"),
                    _ => println!("\n  {name} {input}"),
                }
            }
            EventKind::ToolResult {
                content, is_error, ..
            } => {
                let lines: Vec<&str> = content.lines().collect();
                let shown = 25;
                for line in lines.iter().take(shown) {
                    println!("  │ {line}");
                }
                if lines.len() > shown {
                    println!("  │ … {} more lines", lines.len() - shown);
                }
                if *is_error {
                    println!("  └ (tool error)");
                }
            }
            EventKind::Assistant { text } => println!("\nagent: {text}"),
            EventKind::Status { .. } => {}
            EventKind::Error { message } => println!("\nerror: {message}"),
            EventKind::Closed { reason } => println!("\nsession closed: {reason}"),
        }
    }
}

/// "3d", "5h", "12m", "40s"
fn ago(secs: u64) -> String {
    match secs {
        s if s >= 86400 => format!("{}d", s / 86400),
        s if s >= 3600 => format!("{}h", s / 3600),
        s if s >= 60 => format!("{}m", s / 60),
        s => format!("{s}s"),
    }
}

/// Namespace of people's service accounts, and the audience of agent-loop tokens (ADR-0024).
const USERS_NAMESPACE: &str = "agent-users";
const AUDIENCE: &str = "agent-loop";

/// A 1-hour token for the person's service account, from the Kubernetes TokenRequest API.
pub(crate) fn kubectl_token(user: &str) -> Result<String> {
    let out = std::process::Command::new("kubectl")
        .args([
            "create",
            "token",
            user,
            "-n",
            USERS_NAMESPACE,
            "--audience",
            AUDIENCE,
            "--duration",
            "1h",
        ])
        .output()
        .map_err(|e| anyhow::anyhow!("run kubectl: {e} (or pass --token-file)"))?;
    if !out.status.success() {
        anyhow::bail!(
            "kubectl create token {user} -n {USERS_NAMESPACE}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_string())
}

/// The HTTP client: for https, trust only the given or in-cluster CA; resolve the host to the
/// port-forward or, for *.localhost, to this machine.
fn http_client(cli: &Cli) -> Result<reqwest::Client> {
    let url = reqwest::Url::parse(&cli.url)?;
    // Never follow redirects: the UI proxy must hand them to the browser as they are.
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        // Do not keep idle connections long: the Gateway or the agent loop may close them first.
        .pool_idle_timeout(std::time::Duration::from_secs(2));
    let certs = if url.scheme() == "https" {
        let pem = match &cli.ca_file {
            Some(path) => std::fs::read(path)?,
            None => kubectl(&[
                "-n",
                "agent-control",
                "get",
                "configmap",
                "in-cluster-ca",
                "-o",
                "jsonpath={.data.ca\\.crt}",
            ])?
            .into_bytes(),
        };
        reqwest::Certificate::from_pem_bundle(&pem)?
    } else {
        Vec::new()
    };
    builder = builder.tls_certs_only(certs);
    if let Some(host) = url.host_str() {
        let port = url.port_or_known_default().unwrap_or(443);
        if let Some(addr) = cli.connect_to {
            builder = builder.resolve(host, addr);
        } else if host.ends_with(".localhost") {
            builder = builder.resolve(host, std::net::SocketAddr::from(([127, 0, 0, 1], port)));
        }
    }
    Ok(builder.build()?)
}

fn kubectl(args: &[&str]) -> Result<String> {
    let out = std::process::Command::new("kubectl")
        .args(args)
        .output()
        .map_err(|e| anyhow::anyhow!("run kubectl: {e}"))?;
    if !out.status.success() {
        anyhow::bail!(
            "kubectl {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_string())
}
