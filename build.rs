use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

const SOURCE: &str = "src/bin/desktop/config/themes.json";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed={SOURCE}");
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
    let output = PathBuf::from(env::var("OUT_DIR")?).join("themes.rs");
    let mut output = fs::File::create(output)?;
    let themes: Vec<serde_json::Value> = serde_json::from_slice(&fs::read(SOURCE)?)?;
    writeln!(output, "const THEMES: &[BundledTheme] = &[")?;
    for theme in themes {
        let id = theme["id"].as_str().ok_or("missing theme id")?;
        let name = theme["name"].as_str().ok_or("missing theme name")?;
        let dark = theme["dark"].as_bool().ok_or("missing theme appearance")?;
        let mut colors = Vec::new();
        for field in [
            "background",
            "foreground",
            "cursor",
            "cursorText",
            "selectionForeground",
            "selectionBackground",
        ] {
            colors.push(color(theme[field].as_str().ok_or(field)?)?);
        }
        let palette = theme["palette"]
            .as_str()
            .ok_or("missing palette")?
            .split_ascii_whitespace()
            .map(color)
            .collect::<Result<Vec<_>, _>>()?;
        if palette.len() != 256 {
            return Err(format!("theme {id} has {} colors", palette.len()).into());
        }
        writeln!(
            output,
            "    ({id:?}, {name:?}, {dark}, {colors:?}, {palette:?}),"
        )?;
    }
    writeln!(output, "];")?;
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

fn color(value: &str) -> Result<u32, Box<dyn std::error::Error>> {
    let value = value.strip_prefix('#').unwrap_or(value);
    if value.len() != 6 {
        return Err(format!("invalid RGB color {value}").into());
    }
    Ok(u32::from_str_radix(value, 16)?)
}
