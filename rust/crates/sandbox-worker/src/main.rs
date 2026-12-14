use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use sandbox_protocol::{Tool, ToolCall, tool_definitions};
use sandbox_worker::limits::ProcessLimits;
use sandbox_worker::{egress, executor, relay, workspace::Workspace};

#[derive(Parser)]
#[command(
    version,
    about = "Runs inside each sandbox pod: the relay and the tool executor"
)]
struct Cli {
    /// Executor address on the pod's loopback, shared by the relay and the executor.
    #[arg(
        long,
        env = "EXECUTOR_ADDR",
        default_value = "127.0.0.1:7070",
        global = true
    )]
    executor_addr: String,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve tool calls on the executor address (executor container).
    Executor {
        #[arg(long, env = "WORKSPACE", default_value = "/workspace")]
        workspace: PathBuf,
        /// RLIMIT_NPROC for commands (0 = leave as inherited).
        #[arg(long, env = "MAX_PROCS", default_value_t = 256)]
        max_procs: u64,
        /// Kill every other process of the executor's user after each command. Only inside the
        /// sandbox: elsewhere it would kill the user's own processes.
        #[arg(long, env = "SWEEP_USER_PROCESSES", default_value_t = false)]
        sweep_user_processes: bool,
        /// HTTP proxy for commands (the relay's egress forwarder, ADR-0034), e.g.
        /// `http://127.0.0.1:3128`.
        #[arg(long, env = "EGRESS_PROXY")]
        egress_proxy: Option<String>,
    },
    /// Long-poll the dispatcher and forward tool calls to the executor (relay container).
    Relay {
        #[arg(long, env = "DISPATCHER_URL")]
        dispatcher_url: String,
        #[arg(
            long,
            env = "TOKEN_FILE",
            default_value = "/var/run/secrets/agent-dispatcher/token"
        )]
        token_file: PathBuf,
        /// CA bundle (PEM) to trust for an https DISPATCHER_URL.
        #[arg(long, env = "DISPATCHER_CA_FILE")]
        dispatcher_ca_file: Option<PathBuf>,
        /// Long-poll wait, in seconds.
        #[arg(long, env = "POLL_WAIT_SECS", default_value_t = 25)]
        wait: u64,
        /// The egress proxy (https). Unset: no forwarder, so commands have no way out at all.
        #[arg(long, env = "EGRESS_PROXY_URL", requires = "dispatcher_ca_file")]
        egress_proxy_url: Option<String>,
        /// Where the executor's commands find the forwarder: the pod's loopback.
        #[arg(long, env = "EGRESS_LISTEN", default_value = "127.0.0.1:3128")]
        egress_listen: String,
        /// The pod's token for the egress proxy (audience `agent-egress`).
        #[arg(
            long,
            env = "EGRESS_TOKEN_FILE",
            default_value = "/var/run/secrets/agent-egress/token"
        )]
        egress_token_file: PathBuf,
    },
    /// Send one tool call to the executor and print the result (debugging and smoke tests).
    Call {
        /// Tool name: bash, read, write, edit, glob, grep.
        tool: String,
        /// Tool input as JSON, e.g. '{"command": "uname -a"}'.
        input: String,
    },
    /// Print the tool definitions (JSON schemas) offered to the model.
    Tools,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_target(false)
        // Colors only on a terminal: `kubectl logs` should show plain text.
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    match cli.command {
        Command::Executor {
            workspace,
            max_procs,
            sweep_user_processes,
            egress_proxy,
        } => {
            let limits = ProcessLimits {
                max_procs: (max_procs > 0).then_some(max_procs),
                sweep_after_command: sweep_user_processes,
            };
            tracing::info!(?limits, "process limits");
            let ws = Workspace::new(&workspace)
                .with_context(|| format!("workspace {}", workspace.display()))?
                .with_process_limits(limits)
                .with_proxy(egress_proxy);
            executor::serve(executor::bind(&cli.executor_addr).await?, ws).await
        }
        Command::Relay {
            dispatcher_url,
            token_file,
            dispatcher_ca_file,
            wait,
            egress_proxy_url,
            egress_listen,
            egress_token_file,
        } => {
            let egress = match (egress_proxy_url, &dispatcher_ca_file) {
                (Some(proxy_url), Some(ca_file)) => Some(egress::Config {
                    listen: egress_listen,
                    proxy_url,
                    token_file: egress_token_file,
                    ca_file: ca_file.clone(),
                }),
                _ => None,
            };
            relay::run(relay::Config {
                egress,
                dispatcher_url,
                token_file,
                executor_addr: cli.executor_addr,
                wait: Duration::from_secs(wait),
                ca_file: dispatcher_ca_file,
            })
            .await
        }
        Command::Call { tool, input } => {
            let input = serde_json::from_str(&input).context("input is not JSON")?;
            let call = ToolCall {
                id: "cli".into(),
                call: Tool::from_name_and_input(&tool, input)?,
            };
            let result = executor::call(&cli.executor_addr, &call).await?;
            print!("{}", result.content);
            if !result.content.ends_with('\n') {
                println!();
            }
            std::process::exit(if result.is_error { 1 } else { 0 });
        }
        Command::Tools => {
            println!("{}", serde_json::to_string_pretty(&tool_definitions())?);
            Ok(())
        }
    }
}
