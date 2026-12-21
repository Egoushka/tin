//! tin: app functions and system tools as MCP tools, gated by a policy and an approvals app. Android: AppFunctions,
//! served by a process running as the shell user. macOS: App Intents and Mac system tools.

pub mod agent;
pub mod backend;
pub mod doctor;
pub mod gate;
pub mod hub;
pub mod macos;
pub mod marks;
pub mod mcp;
pub mod metadata;
pub mod policy;
pub mod presence;
pub mod scene;
pub mod redact;
pub mod system;
pub mod telemetry;
pub mod speech;
pub mod transport;
