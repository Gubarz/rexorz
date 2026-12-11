use crate::{
    config::preferences::{Change, Preferences},
    settings::options::general::AGENT_SKILL_ENABLED,
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

const START: &str = "<!-- rexorz:start -->";
const END: &str = "<!-- rexorz:end -->";
const REX_SKILL_REQUIRED: &str =
    "Run rex skill setup before setting up the Rexorz companion skill.";
const FRONTMATTER: &str = "---\nname: rexorz\ndescription: Control Rexorz app settings, themes, shortcuts, plugins, layouts, and custom actions through the connected Rex app.\n---\n\n";
const GUIDE: &str = r#"<!-- rexorz:start -->
# Rexorz app control

Find the app with `rex client ls --json`. Select `info.kind == "app"` and `info.name == "rexorz"`, using its full `client_id`. Ask the user to choose if several Rexorz apps match. Discover the actions relevant to the task once with `rex -C CLIENT actions --json`, then follow their advertised schemas and examples.

## Settings

Read current values with `rex -C CLIENT do client.settings.get --args '{"names":["client.setting.interface.window.sidebar_state"]}'`. Omit `names` to read all app settings. The reply includes `values` and display capabilities. Add `"include_choices":true` when selecting an installed font or an existing theme; the reply then includes font families and theme IDs.

Apply related changes in one call with `rex -C CLIENT do client.settings.set --args '{"values":{"client.setting.interface.window.sidebar_state":"lastState"}}'`. Use the setting action IDs and typed values from the catalog. The reply confirms saved values after persistence. Individual setting actions also accept `--args '{"value":VALUE}'`; omitting `value` opens the human Settings control.

For shortcuts, plugins, toolbar/status bars, layouts, or custom actions, use the relevant advertised `client.shortcuts.*`, `client.plugins.*`, `client.bars.*`, `client.layout.*`, or `client.custom_action.*` actions. Read the current configuration when needed and use the advertised mutation examples. A settings request applies to the connected Rexorz app; keep unrelated settings unchanged.

## Themes

For a named theme, read the `client.theme.import` schema and its complete appearance example. Choose a coherent palette for an inspired look. Fetch a brand's colors when the request calls for its actual colors. For a whole-app theme, coordinate terminal colors with `interface.colors` for backgrounds, sidebar and toolbar panels, tabs and fields, text, muted text, separators, selection, hover and accent. Set `interface.active_pane_border` to `accent` so the focus ring follows the chosen UI accent. Match glass/classic style, blur and window/pane background opacity to the requested look.

Adapt the advertised example and send the whole named theme with `rex -C CLIENT do client.theme.import --args 'JSON'`. Include its application colors and materials in that same request. To edit one color, use `client.theme.set_color` with the advertised slot and color.

The saved named theme includes its application palette and materials. The import reply confirms terminal and application colors, the resolved focus-ring color, effective background opacity, appearance mode, active status and previous theme. Use it to report the result. Classic uses flat, opaque backgrounds. Glass applies the selected opacity and optional blur. Check `interface.blur_supported` before reporting blur as applied; `blur_requested` records the preference and `blur` reports the effective result. Native blur strength is controlled by the desktop. Opacity values are percentages for backgrounds while text stays opaque. Auto follows the desktop appearance, so an imported dark theme can be saved while the light theme is active. Omitted interface settings retain their current values. Follow the connected client's advertised schema and any error it returns.
<!-- rexorz:end -->"#;

#[derive(Clone, Copy, PartialEq, Eq, clap::Subcommand)]
pub(crate) enum Operation {
    /// Report Rexorz companion skills and automatic updates.
    Status,
    /// Install the Rexorz companion skill beside installed Rex skills.
    Setup,
    /// Remove Rexorz guidance and turn off automatic updates.
    Remove,
}

pub(crate) const ACTIONS: &[(&str, &str, Operation)] = &[
    (
        "client.skills.status",
        "Rexorz Skill Status",
        Operation::Status,
    ),
    (
        "client.skills.setup",
        "Set Up Rexorz Skill",
        Operation::Setup,
    ),
    (
        "client.skills.remove",
        "Remove Rexorz Skill",
        Operation::Remove,
    ),
];

pub(crate) fn run(operation: Operation) -> Result<Value> {
    if operation == Operation::Remove {
        Preferences::save_changes_sync(vec![Change::Option(AGENT_SKILL_ENABLED, false.into())])?;
    }
    let paths = installed_destinations()?;
    if operation == Operation::Setup {
        ensure!(!paths.is_empty(), REX_SKILL_REQUIRED);
    }
    for path in &paths {
        match operation {
            Operation::Status => (),
            Operation::Setup => update(path)?,
            Operation::Remove => remove(path)?,
        }
    }
    status(&paths, Preferences::load()?.flag(AGENT_SKILL_ENABLED))
}

pub(crate) fn run_background(
    operation: Operation,
    cx: &mut gpui::App,
) -> gpui::Task<Result<Value>> {
    cx.spawn(async move |cx| {
        let (result, preferences) = cx
            .background_executor()
            .spawn(async move {
                let result = run(operation);
                let preferences = if operation == Operation::Status {
                    Ok(None)
                } else {
                    Preferences::load().map(Some)
                };
                (result, preferences)
            })
            .await;
        if let Some(preferences) = preferences? {
            cx.update(|cx| cx.set_global(preferences))?;
        }
        result
    })
}

pub(crate) fn refresh() -> Result<()> {
    if !Preferences::load()?.flag(AGENT_SKILL_ENABLED) {
        return Ok(());
    }
    for path in installed_destinations()? {
        let Some(text) = read_skill(&path)? else {
            continue;
        };
        if managed_range(&text)?.is_none() {
            continue;
        }
        if let Err(error) = update(&path) {
            eprintln!("rexorz skill {}: {error:#}", path.display());
        }
    }
    Ok(())
}

fn installed_destinations() -> Result<BTreeSet<PathBuf>> {
    let report = match rex_client::server_install::command()?
        .args(["skill", "status", "--json"])
        .output()
    {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeSet::new()),
        result => result.context("Inspect installed Rex skills")?,
    };
    ensure!(
        report.status.success(),
        "Could not inspect installed Rex skills"
    );
    destinations(&report.stdout)
}

fn status(paths: &BTreeSet<PathBuf>, automatic_update: bool) -> Result<Value> {
    let mut skills = Vec::new();
    for path in paths {
        let text = read_skill(path)?;
        let absent = if automatic_update {
            "missing"
        } else {
            "disabled"
        };
        let state = match text.as_deref() {
            None => absent,
            Some(text) if matches!(managed_range(text), Ok(None)) => absent,
            Some(text) if managed_text(text).is_ok_and(|current| current == text) => "current",
            Some(_) => "modified",
        };
        skills.push(json!({"path":path,"state":state}));
    }
    let mut report = json!({"automatic_update":automatic_update,"rex_skill_installed":!paths.is_empty(),"skills":skills});
    if paths.is_empty() {
        report["message"] = REX_SKILL_REQUIRED.into();
    }
    Ok(report)
}

fn destinations(report: &[u8]) -> Result<BTreeSet<PathBuf>> {
    #[derive(Deserialize)]
    struct Report {
        harnesses: Vec<Harness>,
    }
    #[derive(Deserialize)]
    struct Harness {
        items: Vec<Item>,
    }
    #[derive(Deserialize)]
    struct Item {
        kind: String,
        state: String,
        path: Option<PathBuf>,
    }

    let report: Report = serde_json::from_slice(report)?;
    let mut paths = BTreeSet::new();
    for item in report.harnesses.into_iter().flat_map(|h| h.items) {
        if item.kind == "skill" && matches!(item.state.as_str(), "current" | "outdated") {
            let path = item.path.context("Installed Rex skill has no path")?;
            if path.join("SKILL.md").is_file() {
                let parent = path.parent().context("Rex skill has no parent directory")?;
                paths.insert(parent.join("rexorz/SKILL.md"));
            }
        }
    }
    Ok(paths)
}

fn update(destination: &Path) -> Result<()> {
    let path = match fs::symlink_metadata(destination) {
        Ok(metadata) if metadata.is_symlink() => destination.canonicalize()?,
        Ok(_) => destination.to_owned(),
        Err(error) if error.kind() == ErrorKind::NotFound => destination.to_owned(),
        Err(error) => return Err(error.into()),
    };
    let original = read_skill(&path)?;
    let next = managed_text(
        original
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(FRONTMATTER),
    )?;
    if original.as_deref() == Some(next.as_str()) {
        return Ok(());
    }
    let directory = path.parent().context("Companion skill has no directory")?;
    fs::create_dir_all(directory)?;
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    if original.is_some() {
        staged
            .as_file()
            .set_permissions(fs::metadata(&path)?.permissions())?;
    }
    staged.write_all(next.as_bytes())?;
    staged.as_file().sync_all()?;
    let current = read_skill(&path)?;
    ensure!(current == original, "Skill changed during refresh");
    staged.persist(path)?;
    Ok(())
}

fn read_skill(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn remove(path: &Path) -> Result<()> {
    let Some(original) = read_skill(path)? else {
        return Ok(());
    };
    let Some(range) = managed_range(&original)? else {
        return Ok(());
    };
    let remaining = format!("{}{}", &original[..range.start], &original[range.end..]);
    ensure!(
        read_skill(path)?.as_deref() == Some(original.as_str()),
        "Skill changed during removal"
    );
    if remaining.replace("\r\n", "\n").trim() == FRONTMATTER.trim() {
        fs::remove_file(path)?;
    } else {
        fs::write(path, remaining)?;
    }
    Ok(())
}

fn managed_range(text: &str) -> Result<Option<std::ops::Range<usize>>> {
    let mut markers = Vec::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let marker = line.trim_end_matches(['\r', '\n']);
        if matches!(marker, START | END) {
            markers.push((offset, marker));
        }
        offset += line.len();
    }
    match markers.as_slice() {
        [] => Ok(None),
        [(start, START), (end, END)] => Ok(Some(*start..end + END.len())),
        _ => bail!("Incomplete or repeated Rexorz skill markers"),
    }
}

fn managed_text(text: &str) -> Result<String> {
    let guide = if text.contains("\r\n") {
        GUIDE.replace('\n', "\r\n")
    } else {
        GUIDE.to_owned()
    };
    match managed_range(text)? {
        None => {
            let separator = if text.ends_with("\n\n") {
                ""
            } else if text.ends_with('\n') {
                "\n"
            } else {
                "\n\n"
            };
            Ok(format!("{text}{separator}{guide}\n"))
        }
        Some(range) => Ok(format!(
            "{}{}{}",
            &text[..range.start],
            guide,
            &text[range.end..]
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::json;

    #[test]
    fn skill_commands_accept_json_without_desktop_arguments() -> Result<()> {
        for (command, expected) in [
            ("status", Operation::Status),
            ("setup", Operation::Setup),
            ("remove", Operation::Remove),
        ] {
            let args = crate::Args::try_parse_from(["rexorz", "skill", command, "--json"])?;
            assert!(
                matches!(args.command, Some(crate::DesktopCommand::Skill { command, json: true }) if command == expected)
            );
        }
        assert!(crate::Args::try_parse_from(["rexorz", "skill", "unknown"]).is_err());
        Ok(())
    }

    #[test]
    fn discovery_skips_absent_skills_and_deduplicates_shared_installations() -> Result<()> {
        let private = tempfile::tempdir()?;
        let rex = private.path().join("skills/rex");
        fs::create_dir_all(&rex)?;
        fs::write(rex.join("SKILL.md"), "Rex")?;
        let item = json!({"kind":"skill","state":"current","path":rex});
        let report = json!({"harnesses":[{"items":[item.clone(),item,{"kind":"hook","state":"unsupported"},{"kind":"skill","state":"missing","path":private.path().join("missing")},{"kind":"skill","state":"foreign","path":rex}]}]});
        assert_eq!(
            destinations(&serde_json::to_vec(&report)?)?,
            BTreeSet::from([private.path().join("skills/rexorz/SKILL.md")])
        );
        fs::remove_file(rex.join("SKILL.md"))?;
        assert!(destinations(&serde_json::to_vec(&report)?)?.is_empty());
        assert!(!private.path().join("skills/rexorz").exists());
        Ok(())
    }

    #[test]
    fn updates_preserve_surrounding_text_and_ignore_inline_marker_mentions() -> Result<()> {
        let before = "---\nname: rexorz\ndescription: My custom instructions\nmetadata:\n  owner: user\n---\nUser introduction\nSee `<!-- rexorz:start -->` here.\n\n";
        let text = format!("{before}{START}\nOld guidance\n{END}\nUser notes\n");
        let updated = managed_text(&text)?;
        assert_eq!(updated, format!("{before}{GUIDE}\nUser notes\n"));
        assert_eq!(managed_text(&updated)?, updated);
        let appended = managed_text(before)?;
        assert!(appended.starts_with(before));
        assert_eq!(managed_text(&appended)?, appended);
        for malformed in [
            format!("{START}\nunfinished"),
            format!("{END}\n"),
            format!("{START}\n{START}\n{END}"),
        ] {
            assert!(managed_text(&malformed).is_err());
        }
        Ok(())
    }

    #[test]
    fn persisted_updates_are_idempotent_and_keep_existing_notes() -> Result<()> {
        let private = tempfile::tempdir()?;
        let path = private.path().join("rexorz/SKILL.md");
        update(&path)?;
        let created = fs::read_to_string(&path)?;
        assert!(created.starts_with(FRONTMATTER));
        let modified = fs::metadata(&path)?.modified()?;
        update(&path)?;
        assert_eq!(fs::metadata(&path)?.modified()?, modified);
        fs::write(&path, format!("{created}\nUser notes\n"))?;
        update(&path)?;
        assert_eq!(
            fs::read_to_string(&path)?,
            format!("{created}\nUser notes\n")
        );
        Ok(())
    }

    #[test]
    fn companion_status_and_removal_follow_file_ownership() -> Result<()> {
        let private = tempfile::tempdir()?;
        let path = private.path().join("rexorz/SKILL.md");
        let paths = BTreeSet::from([path.clone()]);
        assert_eq!(status(&paths, true)?["skills"][0]["state"], "missing");
        assert_eq!(status(&paths, false)?["skills"][0]["state"], "disabled");
        update(&path)?;
        assert_eq!(status(&paths, true)?["skills"][0]["state"], "current");
        assert_eq!(status(&paths, false)?["skills"][0]["state"], "current");
        remove(&path)?;
        assert!(!path.exists());
        remove(&path)?;

        let header = "---\nname: rexorz\ndescription: User instructions\nmetadata:\n  owner: user\n---\nUser introduction\n";
        let notes = "\nUser notes\n";
        fs::write(
            &path,
            format!("{header}{START}\nOutdated guide\n{END}{notes}"),
        )?;
        assert_eq!(status(&paths, true)?["skills"][0]["state"], "modified");
        update(&path)?;
        assert_eq!(status(&paths, false)?["skills"][0]["state"], "current");
        remove(&path)?;
        assert_eq!(fs::read_to_string(&path)?, format!("{header}{notes}"));
        assert_eq!(status(&paths, false)?["skills"][0]["state"], "disabled");
        assert_eq!(status(&paths, true)?["skills"][0]["state"], "missing");
        remove(&path)?;
        assert_eq!(fs::read_to_string(&path)?, format!("{header}{notes}"));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn refresh_keeps_skill_symlinks_and_file_permissions() -> Result<()> {
        use std::os::unix::{fs::PermissionsExt, fs::symlink};
        let private = tempfile::tempdir()?;
        let target = private.path().join("source.md");
        fs::write(&target, FRONTMATTER)?;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640))?;
        let link = private.path().join("SKILL.md");
        symlink(&target, &link)?;
        update(&link)?;
        assert!(fs::symlink_metadata(&link)?.is_symlink());
        assert!(fs::read_to_string(&target)?.contains(GUIDE));
        assert_eq!(fs::metadata(&target)?.permissions().mode() & 0o777, 0o640);
        let generated = fs::read_to_string(&target)?;
        remove(&link)?;
        assert!(fs::symlink_metadata(&link).is_err());
        assert_eq!(fs::read_to_string(&target)?, generated);

        fs::write(&target, format!("{generated}\nUser notes\n"))?;
        symlink(&target, &link)?;
        remove(&link)?;
        assert!(fs::symlink_metadata(&link)?.is_symlink());
        assert!(fs::read_to_string(&target)?.ends_with("User notes\n"));
        assert!(!fs::read_to_string(&target)?.contains(START));
        assert_eq!(fs::metadata(&target)?.permissions().mode() & 0o777, 0o640);
        Ok(())
    }
}
