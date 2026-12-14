//! Wire types shared by the dispatcher, the sandbox relay and the sandbox executor.
//!
//! Two hops use these types:
//! - dispatcher <-> relay: HTTP + JSON ([`NEXT_PATH`], [`RESULTS_PATH`]), authenticated with the
//!   sandbox pod's projected service-account token (audience [`TOKEN_AUDIENCE`]).
//! - relay <-> executor: one JSON line per request and per response over a Unix socket shared by
//!   the two containers of the sandbox pod.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[cfg(feature = "archive")]
pub mod archive;

/// Audience of the projected service-account token the relay presents to the dispatcher.
pub const TOKEN_AUDIENCE: &str = "agent-dispatcher";

/// Long-poll for the next tool call of this sandbox's session.
/// `GET {NEXT_PATH}?wait=<seconds>` returns 200 with a [`ToolCall`], or 204 when nothing arrived
/// before the wait ran out.
pub const NEXT_PATH: &str = "/v1/sandbox/next";

/// Post the result of a tool call. `POST {RESULTS_PATH}` with a [`ToolResult`]; returns 204.
pub const RESULTS_PATH: &str = "/v1/sandbox/results";

/// One tool call, addressed to one sandbox.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    /// Chosen by the dispatcher; echoed back in the [`ToolResult`].
    pub id: String,
    pub call: Tool,
}

/// The tools a sandbox exposes. Serialized as `{"tool": "<name>", "input": {...}}`, so a model's
/// tool name and arguments map onto it directly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "tool", content = "input", rename_all = "snake_case")]
pub enum Tool {
    Bash(BashInput),
    Read(ReadInput),
    Write(WriteInput),
    Edit(EditInput),
    Glob(GlobInput),
    Grep(GrepInput),
    /// Internal (step 13): unpack an archive into `/workspace`. Sent by the dispatcher for a
    /// workspace push; never offered to models or MCP clients.
    WorkspaceUnpack(UnpackInput),
    /// Internal (step 13): pack `/workspace` into an archive, for a workspace pull.
    WorkspacePack(PackInput),
}

/// Tools only the dispatcher sends; [`Tool::from_name_and_input`] refuses them.
pub const INTERNAL_TOOLS: [&str; 2] = ["workspace_unpack", "workspace_pack"];

/// Largest workspace archive (gzip-compressed tar), either way (ADR-0036).
pub const ARCHIVE_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Largest JSON body on the sandbox hop: a tool call or result carrying an archive, base64-encoded
/// (4/3 of [`ARCHIVE_MAX_BYTES`]), with room to spare.
pub const MAX_SANDBOX_MESSAGE: usize = 16 * 1024 * 1024;

/// How long a pack or an unpack may take in the sandbox.
pub const ARCHIVE_TOOL_TIMEOUT_SECS: u64 = 120;

impl Tool {
    /// Build a tool call from a tool name and its JSON arguments, as a model or an MCP client
    /// sends them.
    pub fn from_name_and_input(name: &str, input: Value) -> Result<Self, serde_json::Error> {
        if INTERNAL_TOOLS.contains(&name) {
            return Err(serde::de::Error::custom(format!("unknown tool {name}")));
        }
        serde_json::from_value(json!({ "tool": name, "input": input }))
    }

    pub fn name(&self) -> &'static str {
        match self {
            Tool::Bash(_) => "bash",
            Tool::Read(_) => "read",
            Tool::Write(_) => "write",
            Tool::Edit(_) => "edit",
            Tool::Glob(_) => "glob",
            Tool::Grep(_) => "grep",
            Tool::WorkspaceUnpack(_) => "workspace_unpack",
            Tool::WorkspacePack(_) => "workspace_pack",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BashInput {
    pub command: String,
    /// Default [`BASH_DEFAULT_TIMEOUT_SECS`], at most [`BASH_MAX_TIMEOUT_SECS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

pub const BASH_DEFAULT_TIMEOUT_SECS: u64 = 60;
pub const BASH_MAX_TIMEOUT_SECS: u64 = 300;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadInput {
    pub path: String,
    /// First line to return, 1-based.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
    /// Number of lines to return.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    /// Prefix each line with its number. Off by default: small models copied the prefixes into
    /// files they wrote back (step 7, docs/steps/07d-model-check.md).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub line_numbers: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteInput {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditInput {
    pub path: String,
    pub old_string: String,
    pub new_string: String,
    #[serde(default)]
    pub replace_all: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobInput {
    pub pattern: String,
    /// Directory to search, default the workspace root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrepInput {
    /// Regular expression (Rust `regex` syntax).
    pub pattern: String,
    /// File or directory to search, default the workspace root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Only search files whose path matches this glob, e.g. `*.rs`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glob: Option<String>,
    #[serde(default)]
    pub case_insensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnpackInput {
    /// The gzip-compressed tar, base64-encoded ([`encode_archive`]).
    pub archive: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackInput {
    /// Glob patterns of paths to leave out, relative to `/workspace`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
}

/// What a `workspace_pack` call returns, as JSON in [`ToolResult::content`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Packed {
    /// The gzip-compressed tar, base64-encoded.
    pub archive: String,
    /// What was packed and skipped, for people.
    pub summary: String,
}

/// Archives travel base64-encoded inside the JSON of tool calls and results.
pub fn encode_archive(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn decode_archive(text: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|e| format!("archive is not valid base64: {e}"))
}

/// The outcome of one tool call, as text for the model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    pub id: String,
    pub content: String,
    /// True when the tool could not do what was asked (bad input, path outside the workspace,
    /// timeout). A command that ran and exited non-zero is not an error: its exit code is in
    /// `content`.
    pub is_error: bool,
}

impl ToolResult {
    pub fn ok(id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            content: content.into(),
            is_error: false,
        }
    }

    pub fn error(id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            content: content.into(),
            is_error: true,
        }
    }
}

/// A tool as offered to a model or listed by an MCP server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
}

/// Definitions of every sandbox tool, with JSON schemas matching the input types above.
pub fn tool_definitions() -> Vec<ToolDefinition> {
    let string = |d: &str| json!({ "type": "string", "description": d });
    vec![
        ToolDefinition {
            name: "bash",
            description: "Run a bash command in /workspace and return its exit code, stdout and stderr. The sandbox reaches no network, except the hosts of its session's egress profile, through the proxy commands are set up to use.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "command": string("The command to run"),
                    "timeout_secs": { "type": "integer", "minimum": 1, "maximum": BASH_MAX_TIMEOUT_SECS, "description": "Timeout in seconds (default 60)" }
                },
                "required": ["command"]
            }),
        },
        ToolDefinition {
            name: "read",
            description: "Read a text file in /workspace. Returns the file's text exactly as it is, so it can be written back unchanged. Set line_numbers to see line numbers (for offset); they are not part of the file.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": string("Path, relative to /workspace or absolute under it"),
                    "offset": { "type": "integer", "minimum": 1, "description": "First line to return (1-based)" },
                    "limit": { "type": "integer", "minimum": 1, "description": "Number of lines to return" },
                    "line_numbers": { "type": "boolean", "description": "Prefix each line with its number (default false)" }
                },
                "required": ["path"]
            }),
        },
        ToolDefinition {
            name: "write",
            description: "Create or overwrite a text file in /workspace. Parent directories are created.",
            input_schema: json!({
                "type": "object",
                "properties": { "path": string("Path, relative to /workspace or absolute under it"), "content": string("Full file content") },
                "required": ["path", "content"]
            }),
        },
        ToolDefinition {
            name: "edit",
            description: "Replace exact text in a file in /workspace. old_string must occur exactly once unless replace_all is true.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": string("Path, relative to /workspace or absolute under it"),
                    "old_string": string("Exact text to replace"),
                    "new_string": string("Replacement text"),
                    "replace_all": { "type": "boolean", "description": "Replace every occurrence (default false)" }
                },
                "required": ["path", "old_string", "new_string"]
            }),
        },
        ToolDefinition {
            name: "glob",
            description: "List files in /workspace whose path matches a glob pattern, e.g. **/*.rs.",
            input_schema: json!({
                "type": "object",
                "properties": { "pattern": string("Glob pattern"), "path": string("Directory to search (default /workspace)") },
                "required": ["pattern"]
            }),
        },
        ToolDefinition {
            name: "grep",
            description: "Search file contents in /workspace with a regular expression. Returns path:line:text.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "pattern": string("Regular expression"),
                    "path": string("File or directory to search (default /workspace)"),
                    "glob": string("Only search files matching this glob, e.g. *.py"),
                    "case_insensitive": { "type": "boolean" }
                },
                "required": ["pattern"]
            }),
        },
    ]
}

/// Install rustls' `ring` crypto provider as the process default, once. Every HTTP client in this
/// workspace is reqwest with `rustls-no-provider` (one provider, `ring`, shared with kube-rs), and
/// reqwest panics when it builds any client without a default provider, TLS or not.
pub fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_call_wire_format() {
        let call = ToolCall {
            id: "c1".into(),
            call: Tool::Bash(BashInput {
                command: "uname -a".into(),
                timeout_secs: None,
            }),
        };
        let json = serde_json::to_value(&call).unwrap();
        assert_eq!(
            json,
            json!({"id": "c1", "call": {"tool": "bash", "input": {"command": "uname -a"}}})
        );
        assert_eq!(serde_json::from_value::<ToolCall>(json).unwrap(), call);
    }

    #[test]
    fn from_model_arguments() {
        let tool = Tool::from_name_and_input(
            "edit",
            json!({"path": "a.txt", "old_string": "x", "new_string": "y"}),
        )
        .unwrap();
        assert_eq!(tool.name(), "edit");
        assert!(Tool::from_name_and_input("rm", json!({})).is_err());
        assert!(
            Tool::from_name_and_input("bash", json!({"cmd": "ls"})).is_err(),
            "unknown fields are rejected"
        );
    }

    #[test]
    fn every_definition_names_a_tool_and_its_required_fields_parse() {
        for def in tool_definitions() {
            let required = def.input_schema["required"].as_array().unwrap();
            let input: serde_json::Map<String, Value> = required
                .iter()
                .map(|k| (k.as_str().unwrap().to_string(), json!("x")))
                .collect();
            let tool = Tool::from_name_and_input(def.name, Value::Object(input))
                .unwrap_or_else(|e| panic!("{}: {e}", def.name));
            assert_eq!(tool.name(), def.name);
        }
    }

    #[test]
    fn internal_tools_are_not_offered_and_cannot_be_called_by_name() {
        for name in INTERNAL_TOOLS {
            assert!(tool_definitions().iter().all(|d| d.name != name));
            let err = Tool::from_name_and_input(name, json!({ "archive": "" })).unwrap_err();
            assert!(err.to_string().contains("unknown tool"), "{err}");
        }
        // The dispatcher's own calls still travel to the sandbox.
        let call = ToolCall {
            id: "1".into(),
            call: Tool::WorkspacePack(PackInput::default()),
        };
        let back: ToolCall = serde_json::from_str(&serde_json::to_string(&call).unwrap()).unwrap();
        assert_eq!(back, call);
        assert_eq!(decode_archive(&encode_archive(b"tar")).unwrap(), b"tar");
    }
}
