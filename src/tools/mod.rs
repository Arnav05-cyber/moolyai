pub mod read_tools;
pub mod write_tools;

use std::fmt;

#[derive(Debug)]
pub struct ToolMsgError(pub String);

impl fmt::Display for ToolMsgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ToolMsgError {}

impl From<anyhow::Error> for ToolMsgError {
    fn from(err: anyhow::Error) -> Self {
        Self(err.to_string())
    }
}
