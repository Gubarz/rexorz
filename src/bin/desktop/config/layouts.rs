use crate::config::config_file;
use anyhow::{Context, Result, ensure};
use gpui::Global;
use rex_api::workspace::{
    LayoutNodeTemplate, SessionLayoutSpec, SessionLayoutTemplate, TabTemplate,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

pub(crate) const LOCAL_HOST: &str = "local";

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct LayoutCatalog {
    pub(crate) default_session_layout: Option<String>,
    pub(crate) host_defaults: BTreeMap<String, String>,
    pub(crate) templates: Vec<SessionLayoutTemplate>,
}
impl Global for LayoutCatalog {}

impl LayoutCatalog {
    pub(crate) fn load() -> Result<Self> {
        let catalog: Self = config_file::read(&config_file::path("layouts.json")?)?;
        catalog.validate()?;
        Ok(catalog)
    }

    pub(crate) fn update(change: impl FnOnce(&mut Self) -> Result<()>) -> Result<Self> {
        let (catalog, ()) = config_file::edit(&config_file::path("layouts.json")?, |catalog| {
            change(catalog)?;
            catalog.validate()?;
            Ok(config_file::Edit::Write(()))
        })?;
        Ok(catalog)
    }

    fn validate(&self) -> Result<()> {
        let mut ids = HashSet::new();
        for template in &self.templates {
            template
                .validate()
                .with_context(|| format!("Layout {}", template.name))?;
            ensure!(
                ids.insert(template.id.as_str()),
                "Duplicate layout ID {}",
                template.id
            );
        }
        for id in self
            .host_defaults
            .values()
            .chain(self.default_session_layout.iter())
        {
            ensure!(ids.contains(id.as_str()), "Unknown default layout {id}");
        }
        Ok(())
    }

    pub(crate) fn find(&self, id: &str) -> Option<&SessionLayoutTemplate> {
        self.templates.iter().find(|template| template.id == id)
    }

    pub(crate) fn resolve(
        &self,
        explicit: Option<&str>,
        label: &str,
        address: &str,
        inherited_cwd: Option<String>,
        default_folder: &str,
    ) -> Result<Option<SessionLayoutSpec>> {
        let id = explicit
            .or_else(|| {
                self.host_defaults
                    .get(address)
                    .or_else(|| {
                        if address == LOCAL_HOST {
                            return None;
                        }
                        let canonical = rex_client::remote::hosts::desktop_address(address).ok();
                        canonical
                            .and_then(|canonical| {
                                self.host_defaults.iter().find_map(|(key, value)| {
                                    (key != LOCAL_HOST
                                        && rex_client::remote::hosts::desktop_address(key)
                                            .is_ok_and(|key| key == canonical))
                                    .then_some(value)
                                })
                            })
                            .or_else(|| self.host_defaults.get(label))
                    })
                    .map(String::as_str)
            })
            .or(self.default_session_layout.as_deref());
        let template = match id {
            Some(id) => self
                .find(id)
                .with_context(|| format!("Unknown session layout {id}"))?
                .clone(),
            None if default_folder.is_empty() => return Ok(None),
            None => {
                let mut template = blank();
                if let LayoutNodeTemplate::Pane(pane) = &mut template.tabs[0].root {
                    pane.cwd = Some(default_folder.to_owned());
                }
                template
            }
        };
        Ok(Some(SessionLayoutSpec {
            template,
            inherited_cwd,
        }))
    }

    pub(crate) fn assign(&mut self, host: Option<&str>, id: Option<String>) {
        if let Some(host) = host {
            match id {
                Some(id) => {
                    self.host_defaults.insert(host.to_owned(), id);
                }
                None => {
                    self.host_defaults.remove(host);
                }
            }
        } else {
            self.default_session_layout = id;
        }
    }

    pub(crate) fn store(
        &mut self,
        template: SessionLayoutTemplate,
        original: Option<&str>,
    ) -> Result<()> {
        if let Some(original) = original {
            let row = self
                .templates
                .iter_mut()
                .find(|template| template.id == original)
                .context("Layout was deleted")?;
            ensure!(
                template.id == original,
                "A layout's ID cannot change while editing"
            );
            *row = template;
        } else {
            ensure!(
                self.find(&template.id).is_none(),
                "Layout ID {} already exists",
                template.id
            );
            self.templates.push(template);
        }
        Ok(())
    }

    pub(crate) fn delete(&mut self, id: &str) {
        self.templates.retain(|template| template.id != id);
        self.host_defaults.retain(|_, template| template != id);
        if self.default_session_layout.as_deref() == Some(id) {
            self.default_session_layout = None;
        }
    }
}

pub(crate) fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub(crate) fn blank() -> SessionLayoutTemplate {
    SessionLayoutTemplate {
        id: id(),
        name: "New layout".into(),
        session_label: None,
        active_tab: None,
        tabs: vec![TabTemplate {
            label: None,
            root: LayoutNodeTemplate::Pane(Default::default()),
            floats: Vec::new(),
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_folder_applies_to_plain_new_sessions_and_preserves_saved_layouts() -> Result<()> {
        let mut catalog = LayoutCatalog::default();
        let cwd = |spec: SessionLayoutSpec| {
            let LayoutNodeTemplate::Pane(pane) = &spec.template.tabs[0].root else {
                panic!("expected a single pane")
            };
            pane.cwd.clone()
        };
        let resolved = catalog
            .resolve(
                None,
                "Local",
                LOCAL_HOST,
                Some("/previous".into()),
                "/project space",
            )?
            .unwrap();
        assert_eq!(cwd(resolved).as_deref(), Some("/project space"));
        let template = blank();
        let id = template.id.clone();
        catalog.store(template, None)?;
        catalog.assign(None, Some(id));
        assert_eq!(
            cwd(catalog
                .resolve(None, "Local", LOCAL_HOST, None, "/project space")?
                .unwrap()),
            None
        );
        Ok(())
    }

    #[test]
    fn explicit_then_endpoint_then_label_then_global_default() -> Result<()> {
        let mut layouts = LayoutCatalog::default();
        for id in ["global", "endpoint", "label", "explicit"] {
            let mut template = blank();
            template.id = id.into();
            layouts.store(template, None)?;
        }
        layouts.assign(None, Some("global".into()));
        layouts.assign(Some("Office"), Some("label".into()));
        layouts.assign(Some("ssh://office"), Some("endpoint".into()));
        let resolved = |explicit, label, address| {
            layouts
                .resolve(explicit, label, address, Some("/tmp".into()), "")
                .map(|spec| spec.map(|spec| (spec.template.id, spec.inherited_cwd)))
        };
        for (explicit, label, address, expected) in [
            (Some("explicit"), "Office", "ssh://office", "explicit"),
            (None, "Office", "ssh://office", "endpoint"),
            (None, "Office", "office", "endpoint"),
            (None, "Office", "ssh://alias", "label"),
            (None, "Local", LOCAL_HOST, "global"),
            (None, "Office", LOCAL_HOST, "global"),
        ] {
            assert_eq!(
                resolved(explicit, label, address)?,
                Some((expected.to_owned(), Some("/tmp".into())))
            );
        }
        assert!(resolved(Some("missing"), "Office", "ssh://office").is_err());
        layouts.delete("global");
        assert!(
            layouts
                .resolve(None, "Local", LOCAL_HOST, None, "")?
                .is_none()
        );
        Ok(())
    }
}
