use super::*;

impl Settings {
    pub(super) fn refresh_agent_status(&mut self, _: &mut Context<Self>) {}

    pub(super) fn agent_status_row(&self, c: Colors, _: &mut Context<Self>) -> Div {
        Self::value_row(
            "SSH",
            div()
                .text_color(rgb(c.muted))
                .child("Use an HTTPS endpoint on Windows"),
        )
    }
}
