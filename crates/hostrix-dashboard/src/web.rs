//! In the browser: the page's `fetch`, and the start of the application
//! on the canvas `#hostrix`.

use std::sync::Arc;

use wasm_bindgen::JsCast as _;
use wasm_bindgen::prelude::*;

use crate::{Answer, Dashboard, Fetch};

/// The `fetch` of the page, to the same origin, with its cookies.
struct BrowserFetch {
    ctx: egui::Context,
}

async fn fetch(path: String) -> Answer {
    let window = web_sys::window().ok_or("no window")?;
    let init = web_sys::RequestInit::new();
    init.set_method("GET");
    init.set_credentials(web_sys::RequestCredentials::SameOrigin);
    let request = web_sys::Request::new_with_str_and_init(&path, &init)
        .map_err(|_| "the request cannot be made".to_owned())?;
    let _ = request.headers().set("accept", "application/json");
    let response: web_sys::Response =
        wasm_bindgen_futures::JsFuture::from(window.fetch_with_request(&request))
            .await
            .map_err(|_| "the network failed".to_owned())?
            .dyn_into()
            .map_err(|_| "not a response".to_owned())?;
    let text =
        wasm_bindgen_futures::JsFuture::from(response.text().map_err(|_| "no body".to_owned())?)
            .await
            .map_err(|_| "the body cannot be read".to_owned())?
            .as_string()
            .unwrap_or_default();
    if response.ok() {
        Ok(text)
    } else {
        Err(format!("{} {}", response.status(), response.status_text()))
    }
}

impl Fetch for BrowserFetch {
    fn get(&self, path: &str, done: crate::Done) {
        let ctx = self.ctx.clone();
        let path = path.to_owned();
        wasm_bindgen_futures::spawn_local(async move {
            done(fetch(path).await);
            ctx.request_repaint();
        });
    }
}

struct WebApp {
    dashboard: Dashboard,
}

impl eframe::App for WebApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.dashboard.show(ui);
    }
}

/// Starts the dashboard on the canvas `#hostrix` of the page.
#[wasm_bindgen(start)]
pub fn start() {
    wasm_bindgen_futures::spawn_local(async {
        let Some(canvas) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id("hostrix"))
            .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok())
        else {
            return;
        };
        let started = eframe::WebRunner::new()
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(|cc| {
                    Dashboard::style(&cc.egui_ctx);
                    let fetch = Arc::new(BrowserFetch {
                        ctx: cc.egui_ctx.clone(),
                    });
                    Ok(Box::new(WebApp {
                        dashboard: Dashboard::new(fetch),
                    }))
                }),
            )
            .await;
        if started.is_err()
            && let Some(loading) = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.get_element_by_id("loading"))
        {
            loading.set_text_content(Some("The dashboard cannot start in this browser."));
        }
    });
}
