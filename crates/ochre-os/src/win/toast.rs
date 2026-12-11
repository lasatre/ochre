//! A toast with a tag and group, which the Windows Runtime replaces a stale toast by. The
//! `tauri-winrt-notification` wrapper offers neither, so the XML and the notifier are driven
//! here (T3's `threadNotificationTag`).

use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::core::{HSTRING, IInspectable};

use crate::Toast;

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// The toast's XML: a generic binding with a title and a line, and no sound of its own.
pub(crate) fn xml(toast: &Toast) -> String {
    format!(
        "<toast duration=\"{}\"><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual><audio silent=\"true\"/></toast>",
        if toast.long { "long" } else { "short" },
        escape(&toast.title),
        escape(&toast.body),
    )
}

pub(crate) fn show(
    toast: &Toast,
    on_activated: impl Fn() + Send + Sync + 'static,
) -> Result<(), String> {
    let fail = |e: windows::core::Error| e.message();
    let document = XmlDocument::new().map_err(fail)?;
    document.LoadXml(&HSTRING::from(xml(toast))).map_err(fail)?;
    let notification = ToastNotification::CreateToastNotification(&document).map_err(fail)?;
    if !toast.tag.is_empty() {
        notification
            .SetTag(&HSTRING::from(toast.tag.as_str()))
            .map_err(fail)?;
    }
    if !toast.group.is_empty() {
        notification
            .SetGroup(&HSTRING::from(toast.group.as_str()))
            .map_err(fail)?;
    }
    notification
        .Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
            move |_, _| {
                on_activated();
                Ok(())
            },
        ))
        .map_err(fail)?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(toast.app_id.as_str()))
        .map_err(fail)?
        .Show(&notification)
        .map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_is_escaped_and_the_length_follows_the_flag() {
        let toast = Toast {
            app_id: String::new(),
            title: "a <b> & \"c\"".into(),
            body: "it's".into(),
            tag: String::new(),
            group: String::new(),
            long: true,
        };
        let xml = xml(&toast);
        assert!(xml.contains("<text>a &lt;b&gt; &amp; &quot;c&quot;</text>"));
        assert!(xml.contains("it&apos;s"));
        assert!(xml.starts_with("<toast duration=\"long\">"));
    }
}
