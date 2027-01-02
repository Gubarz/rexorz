//! File arguments distinguish paths on the terminal host from local uploads.

use crate::Builtin;
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileOperation {
    InsertPath,
    ChangeDirectory,
    Download,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FileCommand {
    QuickLook,
    ComposerOpen,
    Path {
        operation: FileOperation,
        path: Option<String>,
    },
    Upload {
        photos: bool,
        paths: Option<Vec<PathBuf>>,
    },
    Invalid(&'static str),
}

impl FileCommand {
    /// An omitted path opens a chooser. Explicit malformed arguments report an error.
    pub fn decode(action: Builtin, args: &Value) -> Option<Self> {
        let operation = match action {
            Builtin::QuickLook => return Some(Self::QuickLook),
            Builtin::ComposerOpen => return Some(Self::ComposerOpen),
            Builtin::PaneInsertFile | Builtin::PaneInsertPhoto => {
                return Some(match args.get("paths").map(explicit_paths).transpose() {
                    Ok(paths) => Self::Upload {
                        photos: action == Builtin::PaneInsertPhoto,
                        paths,
                    },
                    Err(message) => Self::Invalid(message),
                });
            }
            Builtin::PaneInsertPath => FileOperation::InsertPath,
            Builtin::PaneGoToDirectory => FileOperation::ChangeDirectory,
            Builtin::PaneDownload => FileOperation::Download,
            _ => return None,
        };
        let path = match args.get("path") {
            None => None,
            Some(Value::String(path)) if !path.is_empty() => Some(path.clone()),
            Some(_) => return Some(Self::Invalid("Expected a nonempty path")),
        };
        Some(Self::Path { operation, path })
    }
}

fn explicit_paths(value: &Value) -> Result<Vec<PathBuf>, &'static str> {
    let list = value
        .as_array()
        .ok_or("paths must be a list of local file paths")?;
    if list.is_empty() {
        return Err("Choose at least one file");
    }
    list.iter()
        .map(|item| {
            item.as_str()
                .filter(|path| Path::new(path).is_absolute())
                .map(PathBuf::from)
                .ok_or("Expected an absolute local file path")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Builtin, FileCommand, FileOperation};
    use serde_json::{Value, json};
    use std::path::PathBuf;

    #[test]
    fn terminal_paths_can_be_relative_but_must_be_nonempty() {
        for (action, operation) in [
            (Builtin::PaneInsertPath, FileOperation::InsertPath),
            (Builtin::PaneGoToDirectory, FileOperation::ChangeDirectory),
            (Builtin::PaneDownload, FileOperation::Download),
        ] {
            let decode = |args| FileCommand::decode(action, &args);
            for args in [Value::Null, json!({})] {
                assert_eq!(
                    decode(args),
                    Some(FileCommand::Path {
                        operation,
                        path: None
                    })
                );
            }
            assert_eq!(
                decode(json!({"path":"../file name"})),
                Some(FileCommand::Path {
                    operation,
                    path: Some("../file name".into())
                })
            );
            for path in [Value::Null, json!(""), json!(3)] {
                assert_eq!(
                    decode(json!({"path":path})),
                    Some(FileCommand::Invalid("Expected a nonempty path"))
                );
            }
        }
    }

    #[test]
    fn uploads_prompt_only_when_paths_are_missing() {
        let first = PathBuf::from(if cfg!(windows) { r"C:\a b" } else { "/a b" });
        let second = first.join("file");
        for (action, photos) in [
            (Builtin::PaneInsertPhoto, true),
            (Builtin::PaneInsertFile, false),
        ] {
            let decode = |args| FileCommand::decode(action, &args);
            assert_eq!(
                decode(Value::Null),
                Some(FileCommand::Upload {
                    photos,
                    paths: None
                })
            );
            assert_eq!(
                decode(json!({"paths":[first, second]})),
                Some(FileCommand::Upload {
                    photos,
                    paths: Some(vec![first.clone(), second.clone()])
                })
            );
            for (paths, error) in [
                (Value::Null, "paths must be a list of local file paths"),
                (json!([]), "Choose at least one file"),
                (
                    json!([first, "relative"]),
                    "Expected an absolute local file path",
                ),
                (json!([false]), "Expected an absolute local file path"),
            ] {
                assert_eq!(
                    decode(json!({"paths":paths})),
                    Some(FileCommand::Invalid(error))
                );
            }
        }
    }

    #[test]
    fn file_commands_ignore_unrelated_arguments_and_leave_other_actions_alone() {
        let args = json!({"path":null, "paths":[]});
        assert_eq!(
            FileCommand::decode(Builtin::QuickLook, &args),
            Some(FileCommand::QuickLook)
        );
        assert_eq!(
            FileCommand::decode(Builtin::ComposerOpen, &args),
            Some(FileCommand::ComposerOpen)
        );
        assert_eq!(FileCommand::decode(Builtin::ConfigCopyPath, &args), None);
    }
}
