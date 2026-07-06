use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use crate::{error::Result, mcp::Tool};

pub mod http;
pub mod stdio;

pub type BoxedUpstream = Arc<dyn UpstreamTransport>;

#[async_trait]
pub trait UpstreamTransport: Send + Sync {
    // The router treats HTTP and stdio servers the same way through this trait.
    async fn initialize(&self) -> Result<()>;
    async fn list_tools(&self) -> Result<Vec<Tool>>;
    async fn call_tool(&self, original_name: &str, arguments: Value) -> Result<Value>;

    async fn shutdown(&self) -> Result<()> {
        // Some transports do not have persistent resources to close.
        Ok(())
    }
}
