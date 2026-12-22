use super::*;
use gpui::{AnyElement, AppContext};

pub(crate) fn summary(detail: &str) -> String {
    let line = detail
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or(detail)
        .trim();
    if line.starts_with("ssh: connect to host ") && line.ends_with(": Connection refused") {
        return "SSH connection refused. Check the port and that the SSH server is running.".into();
    }
    let mut text: String = line.chars().take(180).collect();
    if line.chars().count() > 180 {
        text.push('…');
    }
    text
}

pub(crate) fn render(id: &'static str, detail: &str, c: Chrome) -> AnyElement {
    let link = web_link(detail);
    let message = summary(detail);
    if link.is_none() && message == detail {
        return div().child(message).into_any_element();
    }
    let full = detail.to_owned();
    let copy = full.clone();
    let button = |id: &'static str, title: &'static str| {
        div()
            .id(id)
            .cursor_pointer()
            .flex_shrink_0()
            .px_1()
            .rounded(px(3.))
            .text_size(px(11.))
            .text_color(rgb(c.muted))
            .hover(|button| button.bg(rgb(c.hover)).text_color(rgb(c.text)))
            .child(title)
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .min_w_0()
        .max_w_full()
        .child(
            div()
                .id("summary")
                .flex_1()
                .min_w_0()
                .truncate()
                .tooltip(move |_, cx| cx.new(|_| Details(full.clone())).into())
                .child(message),
        )
        .child(button("copy", "Copy Details").on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
        }))
        .when_some(link, |row, link| {
            row.child(button("open", "Open Link").on_click(move |_, _, cx| {
                cx.open_url(link.as_str());
            }))
        })
        .into_any_element()
}

fn web_link(detail: &str) -> Option<url::Url> {
    crate::terminal::preview::screen_tokens(detail)
        .filter_map(|token| url::Url::parse(&token).ok())
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
        .last()
}

struct Details(String);

impl Render for Details {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Chrome::appearance(window, cx);
        div()
            .id("connection-details")
            .max_w(px(520.))
            .max_h(px(220.))
            .overflow_y_scroll()
            .bg(rgb(c.panel))
            .text_color(rgb(c.text))
            .text_size(px(11.))
            .rounded(px(4.))
            .px_2()
            .py_1()
            .child(self.0.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_refusal_keeps_the_approval_link_and_explains_what_to_check() {
        let refusal = "ssh: connect to host lab port 2222: Connection refused";
        let detail = format!("Approve at https://login.example.test/auth\n{refusal}");
        assert_eq!(summary(&detail), summary(refusal));
        assert_eq!(
            summary(refusal),
            "SSH connection refused. Check the port and that the SSH server is running."
        );
        assert_eq!(
            web_link(&detail).unwrap().as_str(),
            "https://login.example.test/auth"
        );
        assert_eq!(
            summary("Database: Connection refused"),
            "Database: Connection refused"
        );
    }

    #[test]
    fn approval_links_select_latest_web_address_and_exclude_other_schemes() {
        assert!(web_link("javascript:alert(1) file:///tmp/code rex://pair?t=secret").is_none());
        let detail = "First https://login.example.test/old\nApprove at <https://login.example.test/new?code=123>";
        assert_eq!(
            web_link(detail).unwrap().as_str(),
            "https://login.example.test/new?code=123"
        );
    }

    #[test]
    fn latest_status_stays_bounded_at_unicode_boundaries() {
        let detail = format!("Earlier status\n{}\n\n", "é".repeat(200));
        assert_eq!(summary(&detail), format!("{}…", "é".repeat(180)));
        assert_eq!(
            summary("Earlier\nWaiting for approval\n"),
            "Waiting for approval"
        );
    }
}
