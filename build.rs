use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && env::var_os("CARGO_FEATURE_DESKTOP").is_some()
    {
        let resources = "vendor/gpui/resources/windows";
        let resource = format!("{resources}/gpui.rc");
        println!("cargo:rerun-if-changed={resource}");
        println!("cargo:rerun-if-changed={resources}/gpui.manifest.xml");
        embed_resource::compile_for(
            resource,
            ["rexorz"],
            embed_resource::ParamsIncludeDirs(["vendor/gpui"]),
        )
        .manifest_required()?;
    }
    let version = git_version().unwrap_or_else(|| format!("{}-source", env!("CARGO_PKG_VERSION")));
    println!("cargo:rustc-env=REXORZ_BUILD_VERSION={version}");
    Ok(())
}

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("--no-optional-locks")
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn git_version() -> Option<String> {
    if !Path::new(".git").exists() {
        return None;
    }
    let git_dir = git(&["rev-parse", "--absolute-git-dir"])?;
    let common_dir = git(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
    let git_dir = Path::new(git_dir.trim_end());
    let common_dir = Path::new(common_dir.trim_end());
    let mut watched = vec![
        git_dir.join("HEAD"),
        git_dir.join("index"),
        common_dir.join("refs/tags"),
        common_dir.join("packed-refs"),
    ];
    if let Some(branch) = git(&["symbolic-ref", "--quiet", "HEAD"]) {
        watched.push(common_dir.join(branch.trim_end()));
    }
    if let Some(files) = git(&["ls-files", "-z"]) {
        watched.extend(
            files
                .split_terminator('\0')
                .filter(|file| !file.contains(['\n', '\r']))
                .map(PathBuf::from),
        );
    }
    for path in watched.into_iter().filter(|path| path.exists()) {
        println!("cargo:rerun-if-changed={}", path.display());
    }

    let commit = git(&["rev-parse", "--short=12", "HEAD"])?;
    let dirty = !git(&["status", "--porcelain", "--untracked-files=no"])?.is_empty();
    if !dirty && let Some(tag) = git(&["describe", "--tags", "--exact-match", "HEAD"]) {
        return Some(tag.trim_end().into());
    }
    let suffix = if dirty { "-dirty" } else { "" };
    Some(format!("dev-{}{suffix}", commit.trim_end()))
}
