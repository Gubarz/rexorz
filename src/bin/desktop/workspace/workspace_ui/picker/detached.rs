use super::*;

fn detached_panes(reply: Value) -> serde_json::Result<Vec<Choice>> {
    #[derive(serde::Deserialize)]
    struct ListedBlock {
        placement: String,
        #[serde(flatten)]
        block: WorkspaceBlock,
    }
    #[derive(serde::Deserialize)]
    struct Listing {
        blocks: Option<Vec<ListedBlock>>,
    }

    let listing: Listing = serde_json::from_value(reply)?;
    Ok(listing
        .blocks
        .into_iter()
        .flatten()
        .filter(|entry| {
            entry.placement != "placed"
                && (entry.block.is_terminal()
                    || entry.block.flavor == super::super::browser::FLAVOR)
        })
        .map(|entry| {
            let block = entry.block;
            let title = label(&block.label, &block.flavor);
            let suffix = block.block_id.rsplit('-').next().unwrap_or_default();
            Choice {
                title: format!("{title} · {suffix}"),
                action: String::new(),
                args: json!({"block_id":block.block_id}),
            }
        })
        .collect())
}

impl WorkspaceUi {
    pub(super) fn load_detached_panes(&self, cx: &mut Context<Self>) {
        let Some(picker) = &self.picker else { return };
        let Some(session) = picker.target_session.clone() else {
            return;
        };
        let request = picker.id;
        let socket = self.connection.identity.socket.clone();
        let load = cx.background_spawn(async move {
            run_file_task(async {
                let reply = rex_api::raw::call_api(
                    &socket,
                    "rexorz",
                    "session.list_blocks",
                    Some(&session),
                    json!({}),
                )
                .await?;
                Ok::<_, anyhow::Error>(detached_panes(reply)?)
            })
        });
        cx.spawn(async move |view, cx| {
            let result = load.await;
            let _ = view.update(cx, |ui, cx| {
                if let Some(picker) = ui.picker.as_mut().filter(|p| p.id == request) {
                    picker.detached = Some(match result {
                        Ok(rows) => rows,
                        Err(error) => {
                            picker.key_error = Some(error.to_string());
                            Vec::new()
                        }
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[test]
fn detached_panes_exclude_placed_blocks_and_devices() {
    let rows = detached_panes(json!({"blocks":[
        {"block_id":"a","placement":"placed","ui":["terminal"]},
        {"block_id":"b","placement":"detached","flavor":"com.superlogical.audio.speaker"},
        {"block_id":"c","placement":"detached","creator_name":"com.superlogical.terminal","label":"logs"},
        {"block_id":"d","placement":"other","ui":["terminal"],"label":"logs"},
        {"block_id":"e","placement":"detached","flavor":super::super::browser::FLAVOR}
    ]})).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].title, "logs · c");
    assert_eq!(rows[0].args["block_id"], "c");
    assert_eq!(rows[1].title, "logs · d");
    assert_eq!(rows[2].args["block_id"], "e");
    assert!(detached_panes(json!({"blocks":null})).unwrap().is_empty());
}
