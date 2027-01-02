use anyhow::{Result, bail};
use rex_config::release::Channel;
use std::path::Path;

pub use super::{Installation, installation};

#[derive(Clone)]
pub struct Release {
    pub version: String,
}

impl Release {
    pub fn is_selected(&self, _: &Path) -> bool {
        false
    }
}

pub fn catalog(_: Channel) -> Result<Vec<Release>> {
    bail!("Manage Rex server versions through the Rex installation")
}

pub fn install(_: &Release) -> Result<String> {
    bail!("Install the Rex server through its publisher")
}

pub fn activate(_: &Path, _: Option<u64>, _: &Path) -> Result<()> {
    bail!("Change the running server version through the Rex installation")
}
