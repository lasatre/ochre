//! The window's side of the reverse channel (ADR-033): the window claims the browser and HTML
//! roles on the host, then runs every job the host pushes against the web views it owns
//! (`WindowHost`, `WindowHtmlHost`) and answers it. A page's protocol events travel back with
//! `host_event`, in order after the answers before them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ochre_client::{Client, ClientUpdate};
use ochre_page::html_render::HtmlHost;
use ochre_page::link::{PageLink, PreviewHost};
use ochre_wire::host_jobs::{CAPTURE_LINK, Call, Role};
use serde_json::Value;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;

type Links = Mutex<HashMap<String, (Arc<dyn PageLink>, JoinHandle<()>)>>;

pub(crate) struct HostRunner {
    client: Client,
    preview: Arc<dyn PreviewHost>,
    html: Arc<dyn HtmlHost>,
    /// The pages the host sends commands to, and the task that forwards each one's events.
    links: Links,
}

impl HostRunner {
    /// Claims both roles and serves the host's jobs until the client's connection ends.
    pub(crate) fn start(
        client: Client,
        preview: Arc<dyn PreviewHost>,
        html: Arc<dyn HtmlHost>,
        platform: &dyn crate::platform::Platform,
    ) {
        let runner = Arc::new(Self {
            client,
            preview,
            html,
            links: Mutex::default(),
        });
        // Listening starts before the claim, so no job can come in unheard.
        let mut updates = runner.client.listen();
        platform.spawn(Box::pin(async move {
            for role in [Role::Preview, Role::Html] {
                if let Err(error) = runner.client.host_claim(role).await {
                    eprintln!("the window could not claim {role:?}: {}", error.message());
                }
            }
            loop {
                match updates.recv().await {
                    Ok(ClientUpdate::HostJob { id, call }) => {
                        let runner = runner.clone();
                        tokio::spawn(async move {
                            let capture =
                                matches!(&*call, Call::Cdp { link, .. } if link == CAPTURE_LINK);
                            let result = runner.run(*call).await;
                            if capture {
                                // The engine reads the proxy's notes once the capture is done.
                                for (host, address) in runner.html.take_proxy_notes() {
                                    runner.client.host_proxy_note(host, address);
                                }
                            }
                            runner.client.host_answer(id, result);
                        });
                    }
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                }
            }
        }));
    }

    fn keep(&self, key: &str, link: Arc<dyn PageLink>) {
        let (client, name) = (self.client.clone(), key.to_owned());
        let mut events = link.events();
        let forward = tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) => client.host_event(&name, event.method, event.params),
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                }
            }
        });
        if let Some((_, old)) = self
            .links
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.to_owned(), (link, forward))
        {
            old.abort();
        }
    }

    fn forget(&self, key: &str) {
        if let Some((_, forward)) = self
            .links
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key)
        {
            forward.abort();
        }
    }

    async fn run(&self, call: Call) -> Result<Value, String> {
        match call {
            Call::Open {
                thread,
                url,
                show,
                profile,
            } => self
                .preview
                .open_tab(&thread, url.as_deref(), show, &profile)
                .await
                .map(Value::String),
            Call::Attach { thread, tab } => {
                let link = self.preview.attach(&thread, &tab).await?;
                self.keep(&tab, link);
                Ok(Value::Null)
            }
            Call::Navigate { thread, tab, url } => self
                .preview
                .navigate(&thread, &tab, &url)
                .await
                .map(|()| Value::Null),
            Call::Close { thread, tab } => {
                self.preview.close_tab(&thread, &tab).await;
                self.forget(&tab);
                Ok(Value::Null)
            }
            Call::Appearance {
                thread,
                tab,
                appearance,
            } => {
                self.preview
                    .set_appearance(&thread, &tab, &appearance)
                    .await;
                Ok(Value::Null)
            }
            Call::SetViewport {
                thread,
                tab,
                viewport,
            } => {
                self.preview.set_viewport(&thread, &tab, viewport).await;
                Ok(Value::Null)
            }
            Call::Reveal { thread, tab } => {
                self.preview.reveal(&thread, &tab).await;
                Ok(Value::Null)
            }
            Call::CaptureLink => {
                let link = self.html.capture_link().await?;
                self.keep(CAPTURE_LINK, link);
                Ok(Value::Null)
            }
            Call::CloseCapture => {
                self.html.close_capture().await;
                self.forget(CAPTURE_LINK);
                Ok(Value::Null)
            }
            Call::Theme { dark } => {
                serde_json::to_value(self.html.theme(dark).await).map_err(|e| e.to_string())
            }
            Call::Cdp {
                link,
                method,
                params,
            } => {
                let found = self
                    .links
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&link)
                    .map(|(link, _)| link.clone());
                match found {
                    Some(link) => link.send(&method, params).await,
                    None => Err("The page is closed.".to_owned()),
                }
            }
        }
    }
}
