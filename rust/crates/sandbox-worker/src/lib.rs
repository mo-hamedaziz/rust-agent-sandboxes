//! Sandbox worker: the code that runs inside each gVisor sandbox pod.
//!
//! One binary, two containers per pod:
//! - `relay` holds the pod's identity token and talks to the dispatcher.
//! - `executor` runs the tools in `/workspace` and holds no credentials.
//!
//! They talk over the pod's loopback interface (`127.0.0.1:7070`). The relay also offers the
//! executor's commands an HTTP proxy there (`127.0.0.1:3128`), their only way out (ADR-0034).

pub mod egress;
pub mod executor;
pub mod limits;
pub mod relay;
pub mod tools;
pub mod workspace;
