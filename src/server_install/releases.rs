use super::*;
use anyhow::{Context, Result, bail, ensure};
use rex_api::server_executable::managed_file;
use rex_api::server_executable::{private_root, root, selected};
use rex_config::release::Channel;
use ring::digest;
use rustix::fs::{FlockOperation, flock};
use std::fs;
use std::{
    fs::{DirBuilder, File, OpenOptions},
    io::{Read, Write, copy},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    process::Stdio,
    time::Duration,
};
use tempfile::{NamedTempFile, TempDir};

const APT: &str = "https://pkgs.superlogical.com/rex/apt";
const PACKAGE_STORAGE: &str = "https://dl.superlogical.com/public/pkgs/rex/apt";
const SIGNING_KEY: &[u8] = include_bytes!("../../assets/rex-archive-keyring.gpg");
const FINGERPRINT: &str = "E28636AC71905C6DDE40C1EDFAA6B80F641307A7";
const MAX_METADATA: u64 = 256 * 1024;
const MAX_PACKAGE: u64 = 128 * 1024 * 1024;

pub use super::{Installation, installation};

const fn suite(channel: Channel) -> &'static str {
    match channel {
        Channel::Stable => "stable",
        Channel::Preview => "preview",
        Channel::Snapshot => "snapshot",
    }
}

#[derive(Clone)]
pub struct Release {
    pub version: String,
    artifact: String,
    signed: Digest,
}

impl Release {
    pub fn is_selected(&self, path: &Path) -> bool {
        path.parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            == Some(self.signed.sha256.as_str())
    }
}

#[derive(Clone)]
struct Digest {
    size: u64,
    sha256: String,
}

impl Digest {
    fn parse(size: &str, sha256: &str, maximum: u64) -> Result<Self> {
        let size = size.parse()?;
        ensure!(
            (1..=maximum).contains(&size),
            "Invalid signed download size"
        );
        ensure!(
            sha256.len() == 64
                && sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "Invalid signed release checksum"
        );
        Ok(Self {
            size,
            sha256: sha256.into(),
        })
    }

    fn copy(&self, input: impl Read, mut output: impl Write) -> Result<()> {
        let mut input = input.take(self.size + 1);
        let mut hash = digest::Context::new(&digest::SHA256);
        let mut buffer = vec![0; 64 * 1024];
        let mut total = 0;
        loop {
            let len = input.read(&mut buffer)?;
            if len == 0 {
                break;
            }
            total += len as u64;
            ensure!(total <= self.size, "Download exceeds its signed size");
            hash.update(&buffer[..len]);
            output.write_all(&buffer[..len])?;
        }
        let sha: String = hash
            .finish()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        ensure!(
            total == self.size && sha == self.sha256,
            "Download does not match its signed size and checksum"
        );
        Ok(())
    }
}

struct Archive(ureq::Agent);

impl Archive {
    fn new() -> Self {
        Self(
            ureq::Agent::config_builder()
                .https_only(true)
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(45)))
                .build()
                .new_agent(),
        )
    }

    fn get(&self, path: &str) -> Result<Option<impl Read + use<>>> {
        let request = |url: String| {
            self.0
                .get(url)
                .call()
                .context("Contact the Superlogical package archive")
        };
        let mut response = request(format!("{APT}/{path}"))?;
        if response.status().is_redirection() {
            let storage = format!("{PACKAGE_STORAGE}/{path}");
            ensure!(
                response
                    .headers()
                    .get("location")
                    .and_then(|value| value.to_str().ok())
                    == Some(storage.as_str()),
                "Unexpected redirect from the Superlogical package archive"
            );
            response = request(storage)?;
        }
        match response.status().as_u16() {
            200 => Ok(Some(response.into_body().into_reader())),
            404 => Ok(None),
            status => bail!("Superlogical returned HTTP {status}"),
        }
    }

    fn download(&self, path: &str) -> Result<impl Read + use<>> {
        self.get(path)?
            .context("This Superlogical release is no longer listed")
    }

    fn catalog(&self, channel: Channel) -> Result<Vec<Release>> {
        let arch = architecture()?;
        let path = format!("dists/{}", suite(channel));
        let Some(signed) = self.get(&format!("{path}/InRelease"))? else {
            return Ok(Vec::new());
        };
        let stage = TempDir::new()?;
        let signed_path = stage.path().join("InRelease");
        ensure!(
            copy(
                &mut signed.take(MAX_METADATA + 1),
                &mut File::create(&signed_path)?
            )? <= MAX_METADATA,
            "Superlogical release metadata is too large"
        );
        let index = format!("main/binary-{arch}/Packages");
        let release = verify_signature(&stage, &signed_path)?;
        let signed_index = index_digest(&release, channel, &index)?;
        let mut packages = Vec::new();
        let index_url = if release.lines().any(|line| line == "Acquire-By-Hash: yes") {
            format!(
                "{path}/main/binary-{arch}/by-hash/SHA256/{}",
                signed_index.sha256
            )
        } else {
            format!("{path}/{index}")
        };
        signed_index.copy(self.download(&index_url)?, &mut packages)?;
        parse_packages(std::str::from_utf8(&packages)?, arch)
    }
}

fn verify_signature(stage: &TempDir, signed: &Path) -> Result<String> {
    let keyring = stage.path().join("superlogical.gpg");
    let release = stage.path().join("Release");
    fs::write(&keyring, SIGNING_KEY)?;
    let signature = Command::new("gpgv")
        .arg("--homedir")
        .arg(stage.path())
        .arg("--keyring")
        .arg(keyring)
        .args(["--status-fd", "1", "--output"])
        .arg(&release)
        .arg(signed)
        .stdin(Stdio::null())
        .output()
        .context("Install gpgv to verify the Superlogical package signature")?;
    ensure!(
        signature.status.success()
            && String::from_utf8_lossy(&signature.stdout)
                .lines()
                .any(|line| {
                    line.strip_prefix("[GNUPG:] VALIDSIG ")
                        .and_then(|status| status.split_ascii_whitespace().last())
                        == Some(FINGERPRINT)
                }),
        "Invalid Superlogical archive signature"
    );
    Ok(fs::read_to_string(release)?)
}

fn index_digest(release: &str, channel: Channel, index: &str) -> Result<Digest> {
    ensure!(
        release.lines().any(|line| line == "Origin: Superlogical")
            && release
                .lines()
                .any(|line| line.strip_prefix("Suite: ") == Some(suite(channel))),
        "Signed metadata belongs to a different package archive or channel"
    );
    release
        .lines()
        .skip_while(|line| *line != "SHA256:")
        .skip(1)
        .take_while(|line| line.starts_with(' '))
        .find_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            let sha = fields.next()?;
            let size = fields.next()?;
            (fields.next()? == index && fields.next().is_none())
                .then(|| Digest::parse(size, sha, MAX_METADATA))
        })
        .context("No signed package index for this architecture")?
}

fn version_key(version: &str) -> Vec<u64> {
    version
        .split(|part: char| !part.is_ascii_digit())
        .filter_map(|number| number.parse().ok())
        .collect()
}

fn parse_packages(input: &str, arch: &str) -> Result<Vec<Release>> {
    let mut releases = Vec::new();
    for package in input.split("\n\n") {
        let field = |name| package.lines().find_map(|line| line.strip_prefix(name));
        if field("Package: ") != Some("rex") || field("Architecture: ") != Some(arch) {
            continue;
        }
        let version = field("Version: ").context("Missing signed package version")?;
        ensure!(
            !version.is_empty()
                && version
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".~-+".contains(&b)),
            "Invalid signed package version"
        );
        let artifact = format!("pool/main/r/rex/rex_{version}_{arch}.deb");
        ensure!(
            field("Filename: ") == Some(artifact.as_str()),
            "Unexpected signed package location"
        );
        let signed = Digest::parse(
            field("Size: ").context("Missing signed package size")?,
            field("SHA256: ").context("Missing signed package checksum")?,
            MAX_PACKAGE,
        )?;
        releases.push(Release {
            version: version.into(),
            artifact,
            signed,
        });
    }
    releases.sort_by_cached_key(|release| std::cmp::Reverse(version_key(&release.version)));
    Ok(releases)
}

pub fn catalog(channel: Channel) -> Result<Vec<Release>> {
    Archive::new().catalog(channel)
}

fn open_store() -> Result<PathBuf> {
    let path = root().context("Cannot locate the Rexorz data directory")?;
    fs::create_dir_all(path.parent().context("Missing Rexorz data directory")?)?;
    match DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    private_root().context("The Rex server installation directory must be private")
}

fn extract(package: &Path, stage: &Path) -> Result<PathBuf> {
    let output = Command::new("dpkg-deb")
        .arg("--extract")
        .arg(package)
        .arg(stage)
        .output()
        .context("Install dpkg-deb to unpack signed Superlogical packages")?;
    ensure!(
        output.status.success(),
        "Cannot unpack Rex: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let directory = stage.join("usr/bin");
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
    for entry in fs::read_dir(&directory)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o700))?;
        }
    }
    if !directory.join("rex-open").try_exists()? {
        std::os::unix::fs::symlink("rex", directory.join("rex-open"))?;
    }
    Ok(directory)
}

fn lock_store(root: &Path) -> Result<File> {
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(root.join("install.lock"))?;
    flock(&lock, FlockOperation::NonBlockingLockExclusive)
        .context("Another Rex installation is already in progress")?;
    Ok(lock)
}

fn select(root: &Path, name: &str) -> Result<()> {
    let directory = File::open(root)?;
    directory.sync_all()?;
    let mut selection = NamedTempFile::new_in(root)?;
    selection.write_all(name.as_bytes())?;
    selection.as_file().sync_all()?;
    selection.persist(root.join("selected"))?;
    directory.sync_all()?;
    Ok(())
}

pub fn install(release: &Release) -> Result<String> {
    ensure!(
        !matches!(installation()?, Installation::External { .. }),
        "Use your existing installation's package manager to switch versions"
    );
    let root = open_store()?;
    let _lock = lock_store(&root)?;
    let stage = TempDir::new_in(&root)?;
    let name = &release.signed.sha256;
    let bundle = root.join(name);
    let installed = bundle.join("rex");
    let version = if managed_file(&root, &installed) {
        binary_version(&installed)?
    } else {
        let package = stage.path().join("rex.deb");
        let mut download = File::create(&package)?;
        release
            .signed
            .copy(Archive::new().download(&release.artifact)?, &mut download)?;
        let directory = extract(&package, stage.path())?;
        let version = binary_version(&directory.join("rex"))?;
        fs::rename(directory, bundle)?;
        version
    };
    select(&root, name)?;
    Ok(version)
}

pub fn activate(socket: &Path, running: Option<u64>, candidate: &Path) -> Result<()> {
    ensure!(
        rex_api::endpoint::is_personal_server_socket(socket),
        "Choose your personal Rex server"
    );
    let root = private_root().context("Choose a signed Rex server version first")?;
    let _lock = lock_store(&root)?;
    ensure!(
        selected(&root).as_deref() == Some(candidate),
        "The selected Rex server version changed"
    );
    if let Some(pid) = running {
        let stream = std::os::unix::net::UnixStream::connect(socket)?;
        let peer = rustix::net::sockopt::socket_peercred(&stream)?;
        ensure!(
            peer.uid == rustix::process::geteuid()
                && u64::try_from(peer.pid.as_raw_nonzero().get())? == pid,
            "The selected local Rex server has changed"
        );
        let previous = fs::read_link(format!("/proc/{pid}/exe"))?;
        ensure!(
            managed_file(&root, &previous),
            "Restart this server using the service that launched it"
        );
        let restarted = crate::remote::operations::restart_local(socket, pid);
        if restarted.is_err() && previous != candidate {
            let previous = previous
                .parent()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .context("Cannot identify the previous Rex server release")?;
            select(&root, previous)
                .context("Could not restore the previous Rex server selection")?;
        }
        return restarted;
    }
    let mut launch = Command::new(candidate);
    configure_managed_command(&mut launch, candidate)?;
    let origins = super::web_origins::read(socket)?.unwrap_or_default();
    let output = launch
        .args(["--timeout", "10s", "-S"])
        .arg(socket)
        .args(["server", "start"])
        .args(super::web_origins::args(&origins))
        .stdin(Stdio::null())
        .output()
        .context("Start the selected Rex server")?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "downloads an official server package"]
    fn current_preview_bundle_includes_network_helpers() -> Result<()> {
        let archive = Archive::new();
        let release = archive
            .catalog(Channel::Preview)?
            .into_iter()
            .next()
            .context("No preview package")?;
        let stage = TempDir::new()?;
        let package = stage.path().join("test.deb");
        release.signed.copy(
            archive.download(&release.artifact)?,
            File::create(&package)?,
        )?;
        let bundle = extract(&package, stage.path())?;
        let installed = binary_version(&bundle.join("rex"))?;
        for helper in ["rex-net-tailscale", "rex-net-pair"] {
            ensure!(
                fs::metadata(bundle.join(helper))?.permissions().mode() & 0o100 != 0,
                "Missing {helper} in {installed}"
            );
        }
        assert_eq!(fs::read_link(bundle.join("rex-open"))?, Path::new("rex"));
        Ok(())
    }

    #[test]
    fn only_untampered_official_metadata_authenticates() -> Result<()> {
        if Command::new("gpgv").arg("--version").output().is_err() {
            return Ok(());
        }
        let signed = include_str!("../../tests/fixtures/rex-preview.InRelease");
        let stage = TempDir::new()?;
        let path = stage.path().join("InRelease");
        fs::write(&path, signed)?;
        let release = verify_signature(&stage, &path)?;
        let preview = index_digest(&release, Channel::Preview, "main/binary-amd64/Packages")?;
        assert_eq!(preview.size, 13_771);
        assert!(index_digest(&release, Channel::Snapshot, "main/binary-amd64/Packages").is_err());

        let tampered = TempDir::new()?;
        let path = tampered.path().join("InRelease");
        fs::write(
            &path,
            signed.replace("Origin: Superlogical", "Origin: Replaced"),
        )?;
        assert!(verify_signature(&tampered, &path).is_err());
        Ok(())
    }

    #[test]
    fn checksum_requires_exact_signed_length_and_content() -> Result<()> {
        let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let signed = Digest::parse("3", sha, 4)?;
        assert!(signed.copy(&b"abc"[..], std::io::sink()).is_ok());
        for bad in [&b"ab"[..], &b"abcd"[..], &b"xyz"[..]] {
            assert!(signed.copy(bad, std::io::sink()).is_err());
        }
        Ok(())
    }

    #[test]
    fn packages_are_specific_to_rex_architecture_and_sort_numerically() -> Result<()> {
        let paragraph = |version: &str, arch: &str| {
            format!(
                "Package: rex\nArchitecture: {arch}\nVersion: {version}\nFilename: pool/main/r/rex/rex_{version}_{arch}.deb\nSize: 12\nSHA256: {}",
                "a".repeat(64)
            )
        };
        let input = [
            paragraph("0.1.0~preview.2", "amd64"),
            paragraph("0.1.0~preview.10", "amd64"),
            paragraph("0.1.0~preview.12", "arm64"),
        ]
        .join("\n\n");
        let versions = parse_packages(&input, "amd64")?
            .into_iter()
            .map(|release| release.version)
            .collect::<Vec<_>>();
        assert_eq!(versions, ["0.1.0~preview.10", "0.1.0~preview.2"]);
        assert!(parse_packages(&input.replace("pool/main/r/rex", "../bin"), "amd64").is_err());
        Ok(())
    }
}
