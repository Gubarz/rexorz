pub(super) struct Handoff;

impl Handoff {
    pub(super) fn connect() -> anyhow::Result<Option<Self>> {
        Ok(None)
    }
    pub(super) fn ready(self) -> anyhow::Result<()> {
        Ok(())
    }
}
