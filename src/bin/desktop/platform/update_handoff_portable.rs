pub(crate) struct Handoff;

impl Handoff {
    pub(crate) fn connect() -> anyhow::Result<Option<Self>> {
        Ok(None)
    }
    pub(crate) fn ready(self) -> anyhow::Result<()> {
        Ok(())
    }
}
