//! In the browser: the page's `fetch`, its WebSocket and the storage of
//! the tab, and the start of the application on the canvas `#hostrix`.

use std::sync::Arc;

use wasm_bindgen::JsCast as _;
use wasm_bindgen::prelude::*;

use crate::i18n::t;
use crate::notify::{Here, OnHere};
use crate::{Answer, Arrival, Call, Dashboard, Done, Failure, Live, OnLive, Platform};

/// Where the session's token is kept for the tab (gone when it closes).
const TOKEN_KEY: &str = "hostrix-session";
/// Where the ticket of a sign-in with the provider waits for its way back.
const TICKET_KEY: &str = "hostrix-ticket";
const DOOR_KEY: &str = "hostrix-door";
const DEVICE_KEY: &str = "hostrix-device";

/// The browser.
struct Browser {
    ctx: egui::Context,
}

/// The browser's own button that chooses files, over the one that is drawn.
const FILES: &str = "hostrix-files";

fn chooser() -> Option<web_sys::HtmlInputElement> {
    let document = web_sys::window()?.document()?;
    document.get_element_by_id(FILES)?.dyn_into().ok()
}

/// The same, made the first time; the page is drawn again once it is used.
fn made_chooser(ctx: &egui::Context) -> Result<web_sys::HtmlInputElement, JsValue> {
    if let Some(there) = chooser() {
        return Ok(there);
    }
    let document = web_sys::window().and_then(|w| w.document());
    let document = document.ok_or(JsValue::NULL)?;
    let input: web_sys::HtmlInputElement = document.create_element("input")?.dyn_into()?;
    input.set_id(FILES);
    input.set_type("file");
    input.set_multiple(true);
    let style = input.style();
    for (name, value) in [
        ("position", "fixed"),
        ("opacity", "0"),
        ("cursor", "pointer"),
        ("z-index", "1"),
        ("margin", "0"),
        // Its text too opens the choice.
        ("font-size", "0"),
    ] {
        style.set_property(name, value)?;
    }
    let ctx = ctx.clone();
    let changed = Closure::<dyn FnMut()>::new(move || ctx.request_repaint());
    input.add_event_listener_with_callback("change", changed.as_ref().unchecked_ref())?;
    // It lives as long as the page.
    changed.forget();
    let root = document.document_element().ok_or(JsValue::NULL)?;
    root.append_child(&input)?;
    Ok(input)
}

fn place_chooser(ctx: &egui::Context, place: Option<(egui::Rect, &str)>) -> Result<(), JsValue> {
    let Some((place, says)) = place else {
        if let Some(input) = chooser() {
            input.style().set_property("display", "none")?;
        }
        return Ok(());
    };
    let input = made_chooser(ctx)?;
    // From the points of the drawing to those of the page.
    let zoom = ctx.zoom_factor();
    let style = input.style();
    for (name, value) in [
        ("left", place.left()),
        ("top", place.top()),
        ("width", place.width()),
        ("height", place.height()),
    ] {
        style.set_property(name, &format!("{:.1}px", value * zoom))?;
    }
    style.set_property("display", "block")?;
    input.set_attribute("aria-label", says)
}

/// The files chosen, as a form.
fn chosen_form() -> Option<web_sys::FormData> {
    let files = chooser()?.files()?;
    let form = web_sys::FormData::new().ok()?;
    for index in 0..files.length() {
        let file = files.get(index)?;
        form.append_with_blob_and_filename("file", &file, &file.name())
            .ok()?;
    }
    Some(form)
}

async fn fetch(call: Call) -> Answer {
    fetch_with(call, None).await
}

async fn fetch_with(call: Call, form: Option<web_sys::FormData>) -> Answer {
    let window = web_sys::window().ok_or_else(|| Failure::network(t("no window")))?;
    let init = web_sys::RequestInit::new();
    init.set_method(call.method);
    init.set_credentials(web_sys::RequestCredentials::SameOrigin);
    if let Some(body) = &call.body {
        init.set_body(&JsValue::from_str(body));
    }
    // The browser says what kind it is, and where each file ends.
    if let Some(form) = &form {
        init.set_body(form);
    }
    let request = web_sys::Request::new_with_str_and_init(&call.path, &init)
        .map_err(|_| Failure::network(t("the request cannot be made")))?;
    let headers = request.headers();
    let _ = headers.set("accept", "application/json");
    if call.body.is_some() {
        let _ = headers.set("content-type", "application/json");
    }
    if let Some(token) = &call.token {
        let _ = headers.set("authorization", &format!("Bearer {token}"));
    }
    let response: web_sys::Response =
        wasm_bindgen_futures::JsFuture::from(window.fetch_with_request(&request))
            .await
            .map_err(|_| Failure::network(t("the network failed")))?
            .dyn_into()
            .map_err(|_| Failure::network(t("not a response")))?;
    let text = match response.text() {
        Ok(promise) => wasm_bindgen_futures::JsFuture::from(promise)
            .await
            .ok()
            .and_then(|v| v.as_string())
            .unwrap_or_default(),
        Err(_) => String::new(),
    };
    if response.ok() {
        Ok(text)
    } else {
        Err(Failure {
            status: response.status(),
            message: if text.is_empty() {
                format!("{} {}", response.status(), response.status_text())
            } else {
                text
            },
        })
    }
}

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.session_storage().ok()?
}

/// What outlives the tab.
fn lasting() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

/// Whether `what` has `name`: an older browser, or a page that is not in
/// HTTPS, does not.
fn has(what: &JsValue, name: &str) -> bool {
    web_sys::js_sys::Reflect::has(what, &name.into()).unwrap_or(false)
}

/// What a promise gives.
async fn given(promise: Result<web_sys::js_sys::Promise, JsValue>) -> Result<JsValue, JsValue> {
    wasm_bindgen_futures::JsFuture::from(promise?).await
}

/// Why something was refused, as the browser says it.
fn why(error: &JsValue) -> String {
    let said = error.dyn_ref::<web_sys::js_sys::Error>();
    let said = said.map(|error| String::from(error.message()));
    said.filter(|said| !said.is_empty())
        .unwrap_or_else(|| t("the browser refused").to_owned())
}

/// The subscription, as the page reads it.
fn read(subscription: &JsValue) -> Here {
    web_sys::js_sys::JSON::stringify(subscription)
        .ok()
        .and_then(|text| serde_json::from_str(&String::from(text)).ok())
        .map_or(Here::Off, Here::On)
}

/// The service worker that shows the notifications, or why there is none.
fn worker() -> Result<web_sys::ServiceWorkerContainer, Here> {
    let window = web_sys::window().ok_or(Here::Cannot)?;
    let navigator = window.navigator();
    let here: &JsValue = window.as_ref();
    if has(here, "PushManager")
        && has(here, "Notification")
        && has(navigator.as_ref(), "serviceWorker")
    {
        return Ok(navigator.service_worker());
    }
    // Safari on an iPhone alone has this, and it is false in a tab.
    let standalone = web_sys::js_sys::Reflect::get(navigator.as_ref(), &"standalone".into());
    Err(match standalone.ok().and_then(|value| value.as_bool()) {
        Some(false) => Here::ToInstall,
        _ => Here::Cannot,
    })
}

/// How the browser stands with notifications.
async fn stands() -> Here {
    let worker = match worker() {
        Ok(worker) => worker,
        Err(here) => return here,
    };
    if web_sys::Notification::permission() == web_sys::NotificationPermission::Denied {
        return Here::Refused;
    }
    let look = async || {
        let found = given(Ok(worker.get_registration())).await?;
        let Ok(found) = found.dyn_into::<web_sys::ServiceWorkerRegistration>() else {
            return Ok(Here::Off);
        };
        let kept = given(found.push_manager()?.get_subscription()).await?;
        Ok::<_, JsValue>(if kept.is_null() || kept.is_undefined() {
            Here::Off
        } else {
            read(&kept)
        })
    };
    look().await.unwrap_or(Here::Off)
}

/// Asks the person, then the browser, to show those signed with `key`.
async fn subscribe(key: &str) -> Here {
    let worker = match worker() {
        Ok(worker) => worker,
        Err(here) => return here,
    };
    // Asked first, while the touch still counts as one.
    match given(web_sys::Notification::request_permission()).await {
        Ok(answer) if answer.as_string().as_deref() == Some("granted") => {}
        Ok(answer) if answer.as_string().as_deref() == Some("denied") => return Here::Refused,
        Ok(_) => return Here::Off,
        Err(error) => return Here::Failed(why(&error)),
    }
    let ask = async || {
        // Without one, nothing would ever be ready.
        let found = given(Ok(worker.get_registration())).await?;
        if found.is_undefined() {
            return Ok(Here::Cannot);
        }
        let ready: web_sys::ServiceWorkerRegistration = given(worker.ready()).await?.dyn_into()?;
        let manager = ready.push_manager()?;
        let options = web_sys::PushSubscriptionOptionsInit::new();
        options.set_user_visible_only(true);
        options.set_application_server_key(&key.into());
        let first = given(manager.subscribe_with_options(&options)).await;
        let made = match first {
            Ok(made) => made,
            // It shows those of another key: of this server before, or of
            // what was at this address.
            Err(error) => {
                let kept = given(manager.get_subscription()).await?;
                let Ok(kept) = kept.dyn_into::<web_sys::PushSubscription>() else {
                    return Err(error);
                };
                given(kept.unsubscribe()).await?;
                given(manager.subscribe_with_options(&options)).await?
            }
        };
        Ok::<_, JsValue>(read(&made))
    };
    ask()
        .await
        .unwrap_or_else(|error| Here::Failed(why(&error)))
}

async fn unsubscribe() -> Result<(), JsValue> {
    let Ok(worker) = worker() else { return Ok(()) };
    let found = given(Ok(worker.get_registration())).await?;
    if let Ok(found) = found.dyn_into::<web_sys::ServiceWorkerRegistration>() {
        let kept = given(found.push_manager()?.get_subscription()).await?;
        if let Ok(kept) = kept.dyn_into::<web_sys::PushSubscription>() {
            given(kept.unsubscribe()).await?;
        }
    }
    Ok(())
}

impl Platform for Browser {
    fn notices(&self, on: OnHere) {
        let ctx = self.ctx.clone();
        wasm_bindgen_futures::spawn_local(async move {
            on(stands().await);
            ctx.request_repaint();
        });
    }

    fn show_notices(&self, key: &str, on: OnHere) {
        let (ctx, key) = (self.ctx.clone(), key.to_owned());
        wasm_bindgen_futures::spawn_local(async move {
            on(subscribe(&key).await);
            ctx.request_repaint();
        });
    }

    fn hide_notices(&self) {
        wasm_bindgen_futures::spawn_local(async {
            // At worst it stays, and the server writes to it no more.
            let _ = unsubscribe().await;
        });
    }

    fn opened(&self) -> Option<String> {
        let window = web_sys::window()?;
        let location = window.location();
        let hash = location.hash().ok()?;
        let page = hash.strip_prefix("#open=")?.to_owned();
        let path = location.pathname().ok()?;
        let history = window.history().ok()?;
        let _ = history.replace_state_with_url(&JsValue::NULL, "", Some(&path));
        Some(page)
    }

    fn call(&self, call: Call, done: Done) {
        let ctx = self.ctx.clone();
        wasm_bindgen_futures::spawn_local(async move {
            done(fetch(call).await);
            ctx.request_repaint();
        });
    }

    fn live(&self, path: &str, on: OnLive) {
        let Some(location) = web_sys::window().map(|w| w.location()) else {
            on(Live::Closed);
            return;
        };
        let scheme = if location.protocol().ok().as_deref() == Some("https:") {
            "wss"
        } else {
            "ws"
        };
        let host = location.host().unwrap_or_default();
        let Ok(socket) = web_sys::WebSocket::new(&format!("{scheme}://{host}{path}")) else {
            on(Live::Closed);
            return;
        };
        let on: Arc<OnLive> = Arc::new(on);
        let (opened, messaged, closed) = (Arc::clone(&on), Arc::clone(&on), on);
        let (c1, c2, c3) = (self.ctx.clone(), self.ctx.clone(), self.ctx.clone());
        let on_open = Closure::<dyn FnMut()>::new(move || {
            opened(Live::Opened);
            c1.request_repaint();
        });
        let on_message =
            Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |e: web_sys::MessageEvent| {
                if let Some(text) = e.data().as_string() {
                    messaged(Live::Message(text));
                    c2.request_repaint();
                }
            });
        let on_close = Closure::<dyn FnMut()>::new(move || {
            closed(Live::Closed);
            c3.request_repaint();
        });
        socket.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        socket.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        socket.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        // They live as long as the socket, which lives as long as the page.
        on_open.forget();
        on_message.forget();
        on_close.forget();
    }

    fn remember(&self, token: Option<&str>) {
        if let Some(storage) = storage() {
            let _ = match token {
                Some(token) => storage.set_item(TOKEN_KEY, token),
                None => storage.remove_item(TOKEN_KEY),
            };
        }
    }

    fn recall(&self) -> Option<String> {
        storage()?.get_item(TOKEN_KEY).ok()?
    }

    fn keep_device(&self, token: &str) {
        if let Some(storage) = lasting() {
            let _ = storage.set_item(DEVICE_KEY, token);
        }
    }

    fn device(&self) -> Option<String> {
        lasting()?.get_item(DEVICE_KEY).ok()?
    }

    fn now(&self) -> f64 {
        web_sys::window()
            .and_then(|w| w.performance())
            .map_or(0.0, |p| p.now() / 1000.0)
    }

    fn clock(&self) -> i64 {
        #[expect(clippy::cast_possible_truncation)]
        let seconds = (web_sys::js_sys::Date::now() / 1000.0) as i64;
        seconds
    }

    fn address(&self) -> Option<String> {
        web_sys::window()?.location().origin().ok()
    }

    fn keep(&self, key: &str, value: Option<&str>) {
        if let Some(storage) = lasting() {
            let _ = match value {
                Some(value) => storage.set_item(key, value),
                None => storage.remove_item(key),
            };
        }
    }

    fn kept(&self, key: &str) -> Option<String> {
        lasting()?.get_item(key).ok()?
    }

    fn language(&self) -> Option<String> {
        web_sys::window()?.navigator().language()
    }

    fn save(&self, name: &str, text: &str) {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        let give = || -> Result<(), JsValue> {
            let link: web_sys::HtmlElement = document.create_element("a")?.dyn_into()?;
            let text = crate::model::encode(text);
            link.set_attribute("href", &format!("data:application/octet-stream,{text}"))?;
            link.set_attribute("download", name)?;
            link.click();
            Ok(())
        };
        let _ = give();
    }

    fn choosing(&self) -> crate::files::Choosing {
        crate::files::Choosing::Touch
    }

    fn choose_at(&self, place: Option<(egui::Rect, &'static str)>) {
        let _ = place_chooser(&self.ctx, place);
    }

    fn chosen(&self) -> Option<crate::files::Chosen> {
        let files = chooser()?.files()?;
        let all = (0..files.length()).filter_map(|index| files.get(index));
        let mut chosen = crate::files::Chosen::default();
        for file in all {
            chosen.names.push(file.name());
            #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let bytes = file.size() as u64;
            chosen.bytes += bytes;
        }
        (!chosen.names.is_empty()).then_some(chosen)
    }

    fn forget_chosen(&self) {
        if let Some(input) = chooser() {
            input.set_value("");
        }
    }

    fn send_chosen(&self, call: Call, done: Done) {
        let ctx = self.ctx.clone();
        let form = chosen_form();
        wasm_bindgen_futures::spawn_local(async move {
            let answer = match form {
                Some(form) => fetch_with(call, Some(form)).await,
                None => Err(Failure::network(t("the request cannot be made"))),
            };
            done(answer);
            ctx.request_repaint();
        });
    }

    fn leave(&self, url: &str, ticket: &str) {
        if let (Some(window), Some(storage)) = (web_sys::window(), storage()) {
            let _ = storage.set_item(TICKET_KEY, ticket);
            let _ = window.location().assign(url);
        }
    }

    fn post_away(&self, url: &str, name: &str, value: &str, ticket: &str) {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        let send = || -> Result<(), JsValue> {
            let form: web_sys::HtmlFormElement = document.create_element("form")?.dyn_into()?;
            form.set_attribute("method", "post")?;
            form.set_attribute("action", url)?;
            form.set_attribute("hidden", "")?;
            let field = document.create_element("input")?;
            field.set_attribute("type", "hidden")?;
            field.set_attribute("name", name)?;
            field.set_attribute("value", value)?;
            form.append_child(&field)?;
            if let Some(root) = document.document_element() {
                root.append_child(&form)?;
            }
            if let Some(storage) = storage() {
                storage.set_item(TICKET_KEY, ticket)?;
            }
            form.submit()
        };
        let _ = send();
    }

    fn arrival(&self) -> Option<Arrival> {
        let window = web_sys::window()?;
        let location = window.location();
        let query = web_sys::UrlSearchParams::new_with_str(&location.search().ok()?).ok()?;
        // Back from the choice of repositories: GitHub says no more.
        let chosen = query.get("setup_action").is_some();
        let state = query.get("state").or(chosen.then(String::new))?;
        // Neither the address nor the history keep the answer.
        let path = location.pathname().ok()?;
        let history = window.history().ok()?;
        let _ = history.replace_state_with_url(&JsValue::NULL, "", Some(&path));
        if chosen {
            return Some(Arrival {
                ticket: crate::github::TICKET.to_owned(),
                state,
                code: None,
            });
        }
        let storage = storage()?;
        let ticket = storage.get_item(TICKET_KEY).ok()??;
        let _ = storage.remove_item(TICKET_KEY);
        Some(Arrival {
            ticket,
            state,
            code: query.get("code"),
        })
    }

    fn link(&self) -> Option<crate::welcome::Link> {
        let window = web_sys::window()?;
        let location = window.location();
        let link = crate::welcome::Link::read(&location.hash().ok()?)?;
        // Neither the address nor the history keep it.
        let path = location.pathname().ok()?;
        let history = window.history().ok()?;
        let _ = history.replace_state_with_url(&JsValue::NULL, "", Some(&path));
        Some(link)
    }

    fn door(&self) -> Option<crate::Door> {
        let window = web_sys::window()?;
        let location = window.location();
        let query = web_sys::UrlSearchParams::new_with_str(&location.search().ok()?).ok()?;
        let storage = storage()?;
        if let (Some(url), Some(ask)) = (query.get("open"), query.get("ask")) {
            let door = serde_json::to_string(&crate::Door { url, ask }).ok()?;
            let _ = storage.set_item(DOOR_KEY, &door);
            let path = location.pathname().ok()?;
            let history = window.history().ok()?;
            let _ = history.replace_state_with_url(&JsValue::NULL, "", Some(&path));
        }
        serde_json::from_str(&storage.get_item(DOOR_KEY).ok()??).ok()
    }

    fn door_open(&self, url: Option<&str>) {
        if let Some(storage) = storage() {
            let _ = storage.remove_item(DOOR_KEY);
        }
        // An address of the web, never a script.
        if let Some(url) =
            url.filter(|url| url.starts_with("https://") || url.starts_with("http://"))
            && let Some(window) = web_sys::window()
        {
            let _ = window.location().assign(url);
        }
    }

    fn page(&self, light: bool, lang: crate::Lang) {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        if let Some(root) = document.document_element() {
            let _ = root.set_attribute("lang", lang.code());
            let _ = root.set_attribute("data-theme", if light { "light" } else { "dark" });
        }
        // The bar of the phone, above the page.
        if let Ok(Some(bar)) = document.query_selector("meta[name=theme-color]") {
            let _ = bar.set_attribute("content", if light { "#f8fafc" } else { "#0b1120" });
        }
    }
}

/// A notification that is touched changes the address: the page follows.
fn repaint_on_notice(ctx: &egui::Context) {
    let ctx = ctx.clone();
    let changed = Closure::<dyn FnMut()>::new(move || ctx.request_repaint());
    if let Some(window) = web_sys::window() {
        let on = changed.as_ref().unchecked_ref();
        let _ = window.add_event_listener_with_callback("hashchange", on);
    }
    // It lives as long as the page.
    changed.forget();
}

struct WebApp {
    dashboard: Dashboard,
}

impl eframe::App for WebApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.dashboard.show(ui);
        say_what_is_drawn(ui.ctx());
    }
}

/// The page is one drawing: a trial in a browser cannot find a button in it.
/// When it sets `hostrixSay`, each frame leaves in `hostrixDrawn` the texts on
/// the screen and the middle of each, in points
/// (`scripts/demonstrate-phone.cjs`). Nothing is there otherwise.
fn say_what_is_drawn(ctx: &egui::Context) {
    use web_sys::js_sys::Reflect;
    let Some(window) = web_sys::window() else {
        return;
    };
    let asked = Reflect::get(&window, &"hostrixSay".into());
    if !asked.is_ok_and(|asked| asked.is_truthy()) {
        return;
    }
    let layers: Vec<egui::LayerId> = ctx.memory(|memory| memory.layer_ids().collect());
    let mut drawn = Vec::new();
    ctx.graphics(|graphics| {
        for shape in layers
            .iter()
            .filter_map(|layer| graphics.get(*layer))
            .flat_map(|list| list.all_entries())
        {
            let egui::Shape::Text(text) = &shape.shape else {
                continue;
            };
            let place = text.visual_bounding_rect();
            let middle = place.center();
            if place.is_positive() && shape.clip_rect.contains(middle) {
                drawn.push(serde_json::json!({
                    "text": text.galley.text(), "x": middle.x, "y": middle.y,
                }));
            }
        }
    });
    let drawn = serde_json::Value::Array(drawn).to_string();
    let _ = Reflect::set(&window, &"hostrixDrawn".into(), &drawn.into());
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
                    repaint_on_notice(&cc.egui_ctx);
                    let platform = Arc::new(Browser {
                        ctx: cc.egui_ctx.clone(),
                    });
                    Ok(Box::new(WebApp {
                        dashboard: Dashboard::new(platform),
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
