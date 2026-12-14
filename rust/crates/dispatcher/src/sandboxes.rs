//! Getting a sandbox for a session: one `SandboxClaim` per session against the warm pool. The
//! agent-sandbox controller binds the claim to a ready sandbox (pod name = sandbox name) and refills
//! the pool. Deleting the claim deletes the sandbox and its pod.
//!
//! Every claim carries `lifecycle.shutdownTime` (its session's maximum lifetime plus a margin), so
//! the controller deletes it even if the dispatcher is gone for good.
//!
//! **Named workspaces** (ADR-0021): a session may ask for a workspace that outlives it. The
//! dispatcher keeps it on a PVC it creates itself, `workspace-ws-<name>`, and claims `ws-<name>`
//! with a `volumeClaimTemplates` entry named `workspace`. The controller finds the existing PVC (it
//! is named `<template>-<claim>`) and mounts it in place of the template's emptyDir. Such a claim
//! does not adopt a warm sandbox: the controller cold-starts a pod named after the claim.
//!
//! The controller only reuses a PVC it may *adopt*: one labelled `agents.x-k8s.io/adoptable=true`.
//! Adopting makes the Sandbox the PVC's controller owner, so garbage collection would delete the
//! workspace with the claim. The dispatcher therefore lends the PVC for the session (sets the
//! label) and takes it back before releasing the claim (removes the owner reference and the label).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use k8s_openapi::api::core::v1::PersistentVolumeClaim;
use kube::api::{
    Api, ApiResource, DeleteParams, DynamicObject, GroupVersionKind, ListParams, Patch,
    PatchParams, PostParams,
};
use serde::Serialize;
use serde_json::json;

pub const MANAGED_BY_LABEL: &str = "app.kubernetes.io/managed-by";
pub const MANAGED_BY: &str = "dispatcher";
pub const SESSION_LABEL: &str = "agents.rust-agent-sandboxes/session";
pub const WORKSPACE_LABEL: &str = "agents.rust-agent-sandboxes/workspace";
/// RFC 3339 time a workspace was last used: set when a session on it starts and when it ends.
pub const LAST_USED_ANNOTATION: &str = "agents.rust-agent-sandboxes/last-used";
/// Control client that created the workspace (a service-account user name); only it may use it.
pub const OWNER_ANNOTATION: &str = "agents.rust-agent-sandboxes/owner";
/// The controller adopts (and then owns) an existing PVC only with this label set to `true`.
pub const ADOPTABLE_LABEL: &str = "agents.x-k8s.io/adoptable";
/// Name of the template's workspace volume; the claim's volume template replaces it.
const WORKSPACE_VOLUME: &str = "workspace";
const WORKSPACE_SIZE: &str = "1Gi";
const WORKSPACE_STORAGE_CLASS: &str = "standard";
/// Longest workspace name: the claim `ws-<name>` names the pod, and `workspace-ws-<name>` the PVC.
pub const WORKSPACE_NAME_MAX: usize = 40;

#[derive(Clone)]
pub enum Sandboxes {
    Kube {
        client: kube::Client,
        namespace: String,
        warm_pool: String,
        bind_timeout: Duration,
    },
    /// Hands out pods named `fake-0`, `fake-1`, ... for tests; see [`Sandboxes::fake`].
    Fake(Arc<Mutex<FakeState>>),
}

#[derive(Default)]
pub struct FakeState {
    next: usize,
    /// claim name -> pod name
    pods: HashMap<String, String>,
    dead: HashSet<String>,
    workspaces: HashMap<String, FakeWorkspace>,
}

struct FakeWorkspace {
    owner: String,
    last_used: SystemTime,
}

/// A claimed sandbox.
#[derive(Debug, Clone, PartialEq)]
pub struct Claimed {
    pub claim: String,
    pub pod: String,
}

/// A named workspace, as listed to its owner.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct WorkspaceInfo {
    pub name: String,
    pub owner: String,
    /// When a session on it last started or ended.
    pub last_used_unix: Option<u64>,
    /// Filled in by the session layer.
    pub in_use: bool,
}

/// Margin between a session's maximum lifetime and its claim's shutdown time: the dispatcher ends
/// the session first; the controller only steps in if the dispatcher did not.
const SHUTDOWN_MARGIN: Duration = Duration::from_secs(10 * 60);

fn claims_api(client: &kube::Client, namespace: &str) -> Api<DynamicObject> {
    let gvk = GroupVersionKind::gvk("extensions.agents.x-k8s.io", "v1beta1", "SandboxClaim");
    Api::namespaced_with(client.clone(), namespace, &ApiResource::from_gvk(&gvk))
}

/// Claim name for an ephemeral session.
pub fn claim_name(session_id: &str) -> String {
    format!("session-{session_id}")
}

/// Claim name for a session on a named workspace. Unique per workspace, so the API server itself
/// refuses a second claim on a busy workspace.
pub fn workspace_claim_name(workspace: &str) -> String {
    format!("ws-{workspace}")
}

/// PVC name the controller looks for: `<volume template name>-<claim name>`.
pub fn workspace_pvc_name(workspace: &str) -> String {
    format!("{WORKSPACE_VOLUME}-{}", workspace_claim_name(workspace))
}

/// A workspace name is a DNS label of at most [`WORKSPACE_NAME_MAX`] characters.
pub fn validate_workspace_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= WORKSPACE_NAME_MAX
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "workspace name {name:?}: use 1 to {WORKSPACE_NAME_MAX} lowercase letters, digits and '-', \
             starting and ending with a letter or digit"
        ))
    }
}

fn claim_ready(claim: &DynamicObject) -> (Option<String>, bool) {
    let status = claim.data.get("status");
    let pod = status
        .and_then(|s| s.pointer("/sandbox/name"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let ready = status
        .and_then(|s| s.get("conditions"))
        .and_then(|c| c.as_array())
        .is_some_and(|c| {
            c.iter()
                .any(|c| c["type"] == "Ready" && c["status"] == "True")
        });
    (pod, ready)
}

fn now_rfc3339() -> String {
    jiff::Timestamp::now()
        .round(jiff::Unit::Second)
        .map(|t| t.to_string())
        .unwrap_or_default()
}

fn unix(t: SystemTime) -> Option<u64> {
    t.duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

fn pvc_info(pvc: &PersistentVolumeClaim) -> Option<WorkspaceInfo> {
    let meta = &pvc.metadata;
    let name = meta.labels.as_ref()?.get(WORKSPACE_LABEL)?.clone();
    let annotation = |key: &str| meta.annotations.as_ref().and_then(|a| a.get(key)).cloned();
    let last_used_unix = annotation(LAST_USED_ANNOTATION)
        .and_then(|t| t.parse::<jiff::Timestamp>().ok())
        .and_then(|t| u64::try_from(t.as_second()).ok());
    Some(WorkspaceInfo {
        name,
        owner: annotation(OWNER_ANNOTATION).unwrap_or_default(),
        last_used_unix,
        in_use: false,
    })
}

/// Errors from workspace operations that the API reports with their own status code.
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum WorkspaceError {
    #[error("workspace belongs to another client")]
    NotOwner,
    #[error("workspace is being deleted")]
    Deleting,
}

impl Sandboxes {
    pub fn fake() -> Self {
        Sandboxes::Fake(Arc::default())
    }

    /// Tests: make a fake pod's health check fail from now on.
    pub fn kill_fake(&self, pod: &str) {
        if let Sandboxes::Fake(state) = self {
            state.lock().unwrap().dead.insert(pod.to_string());
        }
    }

    /// Tests: pretend a workspace was last used `age` ago.
    pub fn age_fake_workspace(&self, name: &str, age: Duration) {
        if let Sandboxes::Fake(state) = self
            && let Some(ws) = state.lock().unwrap().workspaces.get_mut(name)
        {
            ws.last_used = SystemTime::now() - age;
        }
    }

    /// Claim a sandbox for the session and wait until it is bound and ready. With a workspace, the
    /// sandbox mounts that workspace's volume, which [`Self::ensure_workspace`] must have created.
    /// The claim expires (controller-side) `lifetime` plus a margin from now.
    pub async fn claim(
        &self,
        session_id: &str,
        lifetime: Duration,
        workspace: Option<&str>,
    ) -> Result<Claimed> {
        let name = match workspace {
            Some(ws) => workspace_claim_name(ws),
            None => claim_name(session_id),
        };
        match self {
            Sandboxes::Fake(state) => {
                let mut state = state.lock().unwrap();
                if state.pods.contains_key(&name) {
                    bail!("SandboxClaim {name} already exists");
                }
                let pod = format!("fake-{}", state.next);
                state.next += 1;
                state.pods.insert(name.clone(), pod.clone());
                Ok(Claimed { claim: name, pod })
            }
            Sandboxes::Kube {
                client,
                namespace,
                warm_pool,
                bind_timeout,
            } => {
                let api = claims_api(client, namespace);
                let shutdown = jiff::Timestamp::now()
                    .checked_add(jiff::SignedDuration::try_from(lifetime + SHUTDOWN_MARGIN)?)?
                    .round(jiff::Unit::Second)?;
                let mut labels = json!({ MANAGED_BY_LABEL: MANAGED_BY, SESSION_LABEL: session_id });
                let mut spec = json!({
                    "warmPoolRef": { "name": warm_pool },
                    "lifecycle": { "shutdownTime": shutdown.to_string(), "shutdownPolicy": "Delete" }
                });
                if let Some(ws) = workspace {
                    labels[WORKSPACE_LABEL] = json!(ws);
                    spec["volumeClaimTemplates"] = json!([{
                        "metadata": { "name": WORKSPACE_VOLUME },
                        "spec": {
                            "accessModes": ["ReadWriteOnce"],
                            "storageClassName": WORKSPACE_STORAGE_CLASS,
                            "resources": { "requests": { "storage": WORKSPACE_SIZE } }
                        }
                    }]);
                }
                let claim: DynamicObject = serde_json::from_value(json!({
                    "apiVersion": "extensions.agents.x-k8s.io/v1beta1",
                    "kind": "SandboxClaim",
                    "metadata": { "name": name, "labels": labels },
                    "spec": spec
                }))?;

                let deadline = tokio::time::Instant::now() + *bind_timeout;
                // The previous session's claim on this workspace may still be terminating
                // (foreground deletion waits for its pod): retry until it is gone.
                loop {
                    match api.create(&PostParams::default(), &claim).await {
                        Ok(_) => break,
                        Err(kube::Error::Api(e))
                            if e.code == 409
                                && workspace.is_some()
                                && tokio::time::Instant::now() < deadline =>
                        {
                            tokio::time::sleep(Duration::from_millis(500)).await;
                        }
                        Err(e) => {
                            return Err(e).with_context(|| format!("create SandboxClaim {name}"));
                        }
                    }
                }

                loop {
                    let current = api
                        .get(&name)
                        .await
                        .with_context(|| format!("get SandboxClaim {name}"))?;
                    if let (Some(pod), true) = claim_ready(&current) {
                        return Ok(Claimed { claim: name, pod });
                    }
                    if tokio::time::Instant::now() >= deadline {
                        if let Some(ws) = workspace {
                            let _ = self.reclaim_workspace(ws).await;
                        }
                        let _ = self.release(&name).await;
                        bail!(
                            "SandboxClaim {name} not bound to a ready sandbox within {bind_timeout:?}"
                        );
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
        }
    }

    /// Whether the claim still exists and its sandbox is ready. `Ok(false)` when the claim is gone
    /// (deleted, or expired by the controller) or its sandbox is not ready (e.g. evicted).
    pub async fn alive(&self, claim: &str) -> Result<bool> {
        match self {
            Sandboxes::Fake(state) => {
                let state = state.lock().unwrap();
                Ok(state
                    .pods
                    .get(claim)
                    .is_some_and(|pod| !state.dead.contains(pod)))
            }
            Sandboxes::Kube {
                client, namespace, ..
            } => match claims_api(client, namespace).get(claim).await {
                Ok(claim) => Ok(matches!(claim_ready(&claim), (Some(_), true))),
                Err(kube::Error::Api(e)) if e.code == 404 => Ok(false),
                Err(e) => Err(e).context("get SandboxClaim"),
            },
        }
    }

    /// Delete a claim; the controller deletes the sandbox. A workspace volume stays.
    pub async fn release(&self, claim: &str) -> Result<()> {
        match self {
            Sandboxes::Fake(state) => {
                state.lock().unwrap().pods.remove(claim);
                Ok(())
            }
            Sandboxes::Kube {
                client, namespace, ..
            } => match claims_api(client, namespace)
                .delete(claim, &DeleteParams::foreground())
                .await
            {
                Ok(_) => Ok(()),
                Err(kube::Error::Api(e)) if e.code == 404 => Ok(()),
                Err(e) => Err(e).with_context(|| format!("delete SandboxClaim {claim}")),
            },
        }
    }

    /// Sessions live in memory, so claims left by a previous dispatcher process belong to nobody.
    /// Delete them at startup, after taking every workspace volume back from them.
    pub async fn delete_orphaned_claims(&self) -> Result<usize> {
        match self {
            Sandboxes::Fake(_) => Ok(0),
            Sandboxes::Kube {
                client, namespace, ..
            } => {
                for ws in self.workspaces().await? {
                    self.reclaim_workspace(&ws.name).await?;
                }
                let api = claims_api(client, namespace);
                let selector = format!("{MANAGED_BY_LABEL}={MANAGED_BY}");
                let claims = api
                    .list(&ListParams::default().labels(&selector))
                    .await
                    .context("list SandboxClaims")?;
                let mut deleted = 0;
                for claim in claims {
                    if let Some(name) = claim.metadata.name {
                        api.delete(&name, &DeleteParams::default())
                            .await
                            .with_context(|| format!("delete {name}"))?;
                        deleted += 1;
                    }
                }
                Ok(deleted)
            }
        }
    }

    /// Create the workspace's volume if it does not exist yet, and mark it used now. Fails with a
    /// [`WorkspaceError`] if it belongs to another client or is being deleted.
    pub async fn ensure_workspace(&self, name: &str, owner: &str) -> Result<()> {
        match self {
            Sandboxes::Fake(state) => {
                let mut state = state.lock().unwrap();
                let ws =
                    state
                        .workspaces
                        .entry(name.to_string())
                        .or_insert_with(|| FakeWorkspace {
                            owner: owner.to_string(),
                            last_used: SystemTime::now(),
                        });
                if ws.owner != owner {
                    return Err(WorkspaceError::NotOwner.into());
                }
                ws.last_used = SystemTime::now();
                Ok(())
            }
            Sandboxes::Kube {
                client, namespace, ..
            } => {
                let api: Api<PersistentVolumeClaim> = Api::namespaced(client.clone(), namespace);
                let pvc_name = workspace_pvc_name(name);
                let existing = api
                    .get_opt(&pvc_name)
                    .await
                    .with_context(|| format!("get PVC {pvc_name}"))?;
                match existing {
                    Some(pvc) => {
                        if pvc.metadata.deletion_timestamp.is_some() {
                            return Err(WorkspaceError::Deleting.into());
                        }
                        let info = pvc_info(&pvc).unwrap_or_else(|| WorkspaceInfo {
                            name: name.to_string(),
                            owner: String::new(),
                            last_used_unix: None,
                            in_use: false,
                        });
                        if info.owner != owner {
                            return Err(WorkspaceError::NotOwner.into());
                        }
                        // Lend it to the coming claim, and record the use.
                        let patch = json!({ "metadata": {
                            "labels": { ADOPTABLE_LABEL: "true" },
                            "annotations": { LAST_USED_ANNOTATION: now_rfc3339() }
                        } });
                        api.patch(&pvc_name, &PatchParams::default(), &Patch::Merge(&patch))
                            .await
                            .with_context(|| format!("lend workspace {name}"))?;
                        Ok(())
                    }
                    None => {
                        let pvc: PersistentVolumeClaim = serde_json::from_value(json!({
                            "metadata": {
                                "name": pvc_name,
                                "labels": {
                                    MANAGED_BY_LABEL: MANAGED_BY,
                                    WORKSPACE_LABEL: name,
                                    ADOPTABLE_LABEL: "true"
                                },
                                "annotations": {
                                    OWNER_ANNOTATION: owner,
                                    LAST_USED_ANNOTATION: now_rfc3339()
                                }
                            },
                            "spec": {
                                "accessModes": ["ReadWriteOnce"],
                                "storageClassName": WORKSPACE_STORAGE_CLASS,
                                "resources": { "requests": { "storage": WORKSPACE_SIZE } }
                            }
                        }))?;
                        api.create(&PostParams::default(), &pvc)
                            .await
                            .with_context(|| format!("create PVC {pvc_name}"))?;
                        tracing::info!(workspace = name, pvc = pvc_name, "workspace created");
                        Ok(())
                    }
                }
            }
        }
    }

    /// Take a workspace volume back from its claim before the claim is deleted: remove the
    /// Sandbox's owner reference (or garbage collection deletes the volume with the sandbox) and
    /// the adoptable label (or the controller adopts it again).
    pub async fn reclaim_workspace(&self, name: &str) -> Result<()> {
        match self {
            Sandboxes::Fake(_) => Ok(()),
            Sandboxes::Kube {
                client, namespace, ..
            } => {
                let api: Api<PersistentVolumeClaim> = Api::namespaced(client.clone(), namespace);
                let patch = json!({ "metadata": {
                    "ownerReferences": null,
                    "labels": { ADOPTABLE_LABEL: null }
                } });
                match api
                    .patch(
                        &workspace_pvc_name(name),
                        &PatchParams::default(),
                        &Patch::Merge(&patch),
                    )
                    .await
                {
                    Ok(_) => Ok(()),
                    Err(kube::Error::Api(e)) if e.code == 404 => Ok(()),
                    Err(e) => Err(e).with_context(|| format!("reclaim workspace {name}")),
                }
            }
        }
    }

    /// Record that the workspace was used now.
    pub async fn touch_workspace(&self, name: &str) -> Result<()> {
        match self {
            Sandboxes::Fake(state) => {
                if let Some(ws) = state.lock().unwrap().workspaces.get_mut(name) {
                    ws.last_used = SystemTime::now();
                }
                Ok(())
            }
            Sandboxes::Kube {
                client, namespace, ..
            } => {
                let api: Api<PersistentVolumeClaim> = Api::namespaced(client.clone(), namespace);
                let patch = json!({ "metadata": { "annotations": { LAST_USED_ANNOTATION: now_rfc3339() } } });
                api.patch(
                    &workspace_pvc_name(name),
                    &PatchParams::default(),
                    &Patch::Merge(&patch),
                )
                .await
                .with_context(|| format!("annotate workspace {name}"))?;
                Ok(())
            }
        }
    }

    /// Every workspace, of every owner.
    pub async fn workspaces(&self) -> Result<Vec<WorkspaceInfo>> {
        let mut out = match self {
            Sandboxes::Fake(state) => state
                .lock()
                .unwrap()
                .workspaces
                .iter()
                .map(|(name, ws)| WorkspaceInfo {
                    name: name.clone(),
                    owner: ws.owner.clone(),
                    last_used_unix: unix(ws.last_used),
                    in_use: false,
                })
                .collect(),
            Sandboxes::Kube {
                client, namespace, ..
            } => {
                let api: Api<PersistentVolumeClaim> = Api::namespaced(client.clone(), namespace);
                api.list(&ListParams::default().labels(WORKSPACE_LABEL))
                    .await
                    .context("list workspace PVCs")?
                    .items
                    .iter()
                    .filter(|pvc| pvc.metadata.deletion_timestamp.is_none())
                    .filter_map(pvc_info)
                    .collect::<Vec<_>>()
            }
        };
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// Delete a workspace's volume and its data (reclaim policy Delete).
    pub async fn delete_workspace(&self, name: &str) -> Result<()> {
        match self {
            Sandboxes::Fake(state) => {
                state.lock().unwrap().workspaces.remove(name);
                Ok(())
            }
            Sandboxes::Kube {
                client, namespace, ..
            } => {
                let api: Api<PersistentVolumeClaim> = Api::namespaced(client.clone(), namespace);
                match api
                    .delete(&workspace_pvc_name(name), &DeleteParams::default())
                    .await
                {
                    Ok(_) => Ok(()),
                    Err(kube::Error::Api(e)) if e.code == 404 => Ok(()),
                    Err(e) => Err(e).with_context(|| format!("delete workspace {name}")),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_names() {
        for ok in ["a", "nightly", "team-1", &"a".repeat(WORKSPACE_NAME_MAX)] {
            assert!(validate_workspace_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "-a",
            "a-",
            "A",
            "a_b",
            "a.b",
            "a/b",
            "ä",
            &"a".repeat(WORKSPACE_NAME_MAX + 1),
        ] {
            assert!(validate_workspace_name(bad).is_err(), "{bad}");
        }
        assert_eq!(workspace_pvc_name("x"), "workspace-ws-x");
    }
}
