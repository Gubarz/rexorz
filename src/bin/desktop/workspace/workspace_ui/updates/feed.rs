//! Detached Ed25519 signatures cover the exact manifest bytes, including the
//! target platform, channel, release sequence and the digest of the executable.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::{digest, signature};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    time::Duration,
};

const MAX_EXECUTABLE: u64 = 512 * 1024 * 1024;
const MAX_METADATA: u64 = 64 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    pub public_key: String,
    pub executable: PathBuf,
    pub initial_sequence: u64,
    pub feeds: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Envelope {
    pub manifest: String,
    pub signature: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Release {
    pub product: String,
    pub os: String,
    pub arch: String,
    pub version: String,
    pub channel: String,
    pub sequence: u64,
    pub artifact: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<Delta>,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Delta {
    pub from_sequence: u64,
    pub artifact: String,
    pub size: u64,
}

fn artifact_name(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
}

impl Config {
    pub fn verify(&self, envelope: &Envelope, channel: &str) -> Result<Release> {
        let key = STANDARD.decode(&self.public_key)?;
        let message = STANDARD.decode(&envelope.manifest)?;
        let sig = STANDARD.decode(&envelope.signature)?;
        signature::UnparsedPublicKey::new(&signature::ED25519, key)
            .verify(&message, &sig)
            .map_err(|_| anyhow::anyhow!("Invalid update signature"))?;
        let release: Release =
            serde_json::from_slice(&message).context("Invalid release manifest")?;
        ensure!(
            release.product == "rexorz"
                && release.os == "linux"
                && release.arch == std::env::consts::ARCH
                && release.channel == channel,
            "Release is for a different product, platform, or channel"
        );
        ensure!(
            !release.version.trim().is_empty() && (1..=MAX_EXECUTABLE).contains(&release.size),
            "Invalid release version or size"
        );
        ensure!(
            release.sha256.len() == 64
                && release
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "Invalid SHA-256 digest"
        );
        ensure!(
            artifact_name(&release.artifact)
                && release
                    .delta
                    .as_ref()
                    .is_none_or(|delta| delta.from_sequence < release.sequence
                        && artifact_name(&delta.artifact)
                        && (1..release.size).contains(&delta.size)),
            "Invalid release artifact name"
        );
        Ok(release)
    }

    fn source(&self, channel: &str) -> Result<&str> {
        self.feeds
            .get(channel)
            .map(String::as_str)
            .context("No configured feed for this channel")
    }

    fn get(&self, channel: &str, name: &str) -> Result<Box<dyn Read>> {
        let base = self.source(channel)?;
        if let Some(authority) = base.strip_prefix("https://") {
            ensure!(
                !authority.is_empty()
                    && !authority.starts_with('/')
                    && !base.contains(['?', '#', '@']),
                "Invalid HTTPS feed root"
            );
            let agent = ureq::Agent::config_builder()
                .https_only(true)
                .max_redirects(0)
                .timeout_global(Some(Duration::from_secs(90)))
                .build()
                .new_agent();
            let response = agent
                .get(format!("{}/{}", base.trim_end_matches('/'), name))
                .call()?;
            ensure!(
                response.status().is_success(),
                "Update fetch returned HTTP {}",
                response.status()
            );
            return Ok(Box::new(response.into_body().into_reader()));
        }
        let root = Path::new(base);
        ensure!(
            root.is_absolute(),
            "Feed root must be an HTTPS URL or an absolute directory"
        );
        let path = root.join(name);
        ensure!(
            fs::symlink_metadata(&path)?.is_file(),
            "Feed member is not an ordinary file"
        );
        Ok(Box::new(File::open(path)?))
    }

    pub fn check(&self, channel: &str) -> Result<(Envelope, Release)> {
        let mut buf = Vec::new();
        self.get(channel, "release.json")?
            .take(MAX_METADATA + 1)
            .read_to_end(&mut buf)?;
        ensure!(
            buf.len() as u64 <= MAX_METADATA,
            "Update manifest too large"
        );
        let envelope = serde_json::from_slice(&buf)?;
        let release = self.verify(&envelope, channel)?;
        Ok((envelope, release))
    }

    pub fn download(&self, release: &Release, installed: u64, output: &mut File) -> Result<()> {
        if let Some(delta) = release
            .delta
            .as_ref()
            .filter(|d| d.from_sequence == installed)
        {
            if self.apply_delta(release, delta, output).is_ok() {
                return Ok(());
            }
            output.set_len(0)?;
            output.rewind()?;
        }
        let input = self.get(&release.channel, &release.artifact)?;
        verify_copy(input, output, release)
    }
    fn apply_delta(&self, release: &Release, delta: &Delta, output: &mut File) -> Result<()> {
        use std::process::{Command, Stdio};
        let mut patch = tempfile::tempfile()?;
        let bytes = io::copy(
            &mut self
                .get(&release.channel, &delta.artifact)?
                .take(delta.size + 1),
            &mut patch,
        )?;
        ensure!(bytes == delta.size, "Incomplete update delta");
        patch.rewind()?;
        let mut base = std::ffi::OsString::from("--patch-from=");
        base.push(&self.executable);
        let mut child = Command::new("zstd")
            .args(["-qdc"])
            .arg(base)
            .stdin(patch)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let verified = verify_copy(
            child.stdout.take().context("Missing delta output")?,
            output,
            release,
        );
        let status = child.wait()?;
        ensure!(status.success(), "Cannot apply update delta");
        verified
    }
}

pub(super) fn verify_copy(
    mut input: impl Read,
    mut output: impl Write,
    release: &Release,
) -> Result<()> {
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut total = 0u64;
    let mut bytes = [0u8; 64 * 1024];
    loop {
        let n = match input.read(&mut bytes) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > release.size {
            bail!("Artifact exceeds signed size");
        }
        hash.update(&bytes[..n]);
        output.write_all(&bytes[..n])?;
    }
    let digest: String = hash
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    ensure!(
        total == release.size && digest == release.sha256,
        "Artifact does not match signed size or digest"
    );
    Ok(())
}
