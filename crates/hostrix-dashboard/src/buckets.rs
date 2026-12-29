//! The buckets of an organisation: made, looked into, removed, and the keys
//! programs reach them with. Files themselves go by a link.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t};
use crate::machines::{Organization, gib, mib};
use crate::ui::{accent, amber, loading, muted, red, said};
use crate::ui_pages::title;
use crate::{Answer, Dashboard, Failure, Key, Load, Screen, model, parse, problem};
use crate::{copies, supply};

/// What a bucket does with what it is given.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Settings {
    /// Whether anyone reads it.
    pub public: bool,
    /// Whether it keeps the older versions.
    pub versions: bool,
    /// For how many days a version cannot be removed.
    pub keep_days: Option<u32>,
}

/// What it holds.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Held {
    /// Its objects.
    pub objects: u64,
    /// Their bytes.
    pub bytes: u64,
}

/// An object altered on the disk.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Broken {
    /// Its key.
    pub key: String,
    /// What is wrong with it.
    pub why: String,
}

/// A bucket.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Bucket {
    /// Its name.
    pub name: String,
    /// Where programs find it.
    pub url: String,
    /// The most it holds.
    pub limit_mib: u64,
    /// What it does.
    pub settings: Settings,
    /// What it holds.
    pub held: Held,
    /// Its objects altered on the disk.
    pub broken: Vec<Broken>,
}

/// An object.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Object {
    /// Its key.
    pub key: String,
    /// Its size.
    pub size: u64,
    /// When it was written.
    pub written_at: String,
}

/// What a folder of a bucket holds.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Listing {
    /// The objects.
    pub objects: Vec<Object>,
    /// The folders.
    pub folders: Vec<String>,
    /// Where the rest begins.
    pub next: Option<String>,
}

/// The bucket looked into.
#[derive(Debug, Clone)]
pub struct Open {
    /// Its name.
    pub bucket: String,
    /// The folder, `photos/`; empty at the top.
    pub folder: String,
    /// What is there.
    pub listing: Load<Listing>,
    /// Where each page read began, the first apart.
    pub pages: Vec<String>,
    /// The object about to be deleted.
    pub deleting: Option<String>,
    /// The link asked for: its object, and the address.
    pub link: Option<(String, String)>,
}

/// A key of a program.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProgramKey {
    /// Its identifier.
    pub id: String,
    /// What it is for.
    pub name: String,
    /// The bucket it reaches; none: all.
    pub bucket: Option<String>,
    /// Whether it writes.
    pub write: bool,
}

/// A key just made.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct MadeKey {
    /// Its identifier.
    pub id: String,
    /// Shown this once.
    pub secret: String,
    /// Where the programs go.
    pub endpoint: String,
}

impl std::fmt::Debug for MadeKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MadeKey")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct Link {
    url: String,
}

/// What is typed on the page.
#[derive(Debug, Clone)]
pub struct BucketForm {
    /// The name of a new bucket.
    pub name: String,
    /// The most it holds, in GiB.
    pub limit: String,
    /// Whether it keeps the older versions.
    pub versions: bool,
    /// Whether anyone reads it.
    pub public: bool,
    /// The bucket about to be removed.
    pub removing: Option<String>,
    /// What a new key is for.
    pub key: String,
    /// Whether it writes.
    pub writes: bool,
    /// The bucket it reaches; none: all.
    pub reaches: Option<String>,
    /// The key about to be revoked.
    pub revoking: Option<String>,
    /// Something was sent, and is not answered.
    pub sending: bool,
}

impl Default for BucketForm {
    fn default() -> Self {
        Self {
            name: String::new(),
            limit: "10".into(),
            versions: true,
            public: false,
            removing: None,
            key: String::new(),
            writes: true,
            reaches: None,
            revoking: None,
            sending: false,
        }
    }
}

/// What the page shows.
#[derive(Debug, Clone)]
pub struct Buckets {
    /// The organisations.
    pub organizations: Load<Vec<Organization>>,
    /// The one shown.
    pub organization: String,
    /// Its buckets.
    pub all: Load<Vec<Bucket>>,
    /// Whether this server has buckets.
    pub off: bool,
    /// The one looked into.
    pub open: Option<Open>,
    /// The keys, for who may see them.
    pub keys: Vec<ProgramKey>,
    /// Whether they were answered.
    pub sees_keys: bool,
    /// The key just made.
    pub made: Option<MadeKey>,
    /// What is typed.
    pub form: BucketForm,
}

impl Default for Buckets {
    fn default() -> Self {
        Self {
            organizations: Load::NotAsked,
            organization: String::new(),
            all: Load::NotAsked,
            off: false,
            open: None,
            keys: Vec::new(),
            sees_keys: false,
            made: None,
            form: BucketForm::default(),
        }
    }
}

impl Buckets {
    pub(crate) fn waiting(&self) -> bool {
        self.form.sending
            || matches!(self.organizations, Load::Loading)
            || matches!(self.all, Load::Loading)
            || matches!(&self.open, Some(open) if matches!(open.listing, Load::Loading))
    }
}

impl Dashboard {
    /// Asks for the organisations, then for the buckets of one.
    pub(crate) fn ask_buckets(&mut self) {
        self.buckets.off = false;
        self.buckets.made = None;
        self.buckets.organizations = Load::Loading;
        let organizations = "/v1/organizations".to_owned();
        self.ask(Key::BucketOrganizations, "GET", organizations, None);
    }

    fn of_buckets(&self, what: &str) -> String {
        let organization = model::encode(&self.buckets.organization);
        format!("/v1/organizations/{organization}/{what}")
    }

    /// Shows the buckets of `organization`.
    pub fn show_buckets(&mut self, organization: &str) {
        organization.clone_into(&mut self.buckets.organization);
        self.buckets.all = Load::Loading;
        self.buckets.open = None;
        self.buckets.sees_keys = false;
        self.buckets.keys.clear();
        self.read_buckets();
    }

    fn read_buckets(&mut self) {
        let of = self.buckets.organization.clone();
        let (all, keys) = (self.of_buckets("buckets"), self.of_buckets("object-keys"));
        self.ask_copies(&of);
        self.ask(Key::Buckets(of.clone()), "GET", all, None);
        self.ask(Key::BucketKeys(of), "GET", keys, None);
    }

    fn change_bucket(
        &mut self,
        key: Key,
        method: &'static str,
        path: String,
        body: Option<String>,
    ) {
        if std::mem::replace(&mut self.buckets.form.sending, true) {
            return;
        }
        self.said = None;
        self.ask(key, method, path, body);
    }

    /// Makes the bucket typed.
    pub fn create_bucket(&mut self) {
        let form = &self.buckets.form;
        let Some(limit) = mib(&form.limit) else {
            return;
        };
        let body = serde_json::json!({
            "name": form.name.trim(), "limit_mib": limit,
            "settings": { "public": form.public, "versions": form.versions },
        });
        let path = self.of_buckets("buckets");
        self.change_bucket(Key::BucketChanged, "POST", path, Some(body.to_string()));
    }

    /// Removes the bucket chosen.
    pub fn remove_bucket(&mut self) {
        if let Some(bucket) = &self.buckets.form.removing {
            let path = self.of_buckets(&format!("buckets/{}", model::encode(bucket)));
            self.change_bucket(Key::BucketChanged, "DELETE", path, None);
        }
    }

    /// Looks into `folder` of `bucket`.
    pub fn open_bucket(&mut self, bucket: &str, folder: &str) {
        self.buckets.open = Some(Open {
            bucket: bucket.to_owned(),
            folder: folder.to_owned(),
            listing: Load::Loading,
            pages: Vec::new(),
            deleting: None,
            link: None,
        });
        self.read_folder();
    }

    fn read_folder(&mut self) {
        let Some(open) = &self.buckets.open else {
            return;
        };
        let (bucket, prefix) = (model::encode(&open.bucket), model::encode(&open.folder));
        let mut what = format!("buckets/{bucket}/objects?prefix={prefix}");
        if let Some(after) = open.pages.last() {
            what += &format!("&after={}", model::encode(after));
        }
        let key = Key::BucketObjects(open.bucket.clone(), open.folder.clone());
        let path = self.of_buckets(&what);
        self.ask(key, "GET", path, None);
    }

    /// Goes to the next page of the folder, or back to the one before.
    pub fn turn_folder(&mut self, next: Option<String>) {
        if let Some(open) = &mut self.buckets.open {
            match next {
                Some(next) => open.pages.push(next),
                None => drop(open.pages.pop()),
            }
            open.listing = Load::Loading;
        }
        self.read_folder();
    }

    /// Asks for an address that reads `object` for an hour.
    pub fn link_object(&mut self, object: &str) {
        let Some(open) = &self.buckets.open else {
            return;
        };
        let path = self.of_buckets(&format!("buckets/{}/links", model::encode(&open.bucket)));
        let body = serde_json::json!({ "key": object, "does": "read" }).to_string();
        let key = Key::BucketLink(object.to_owned());
        self.change_bucket(key, "POST", path, Some(body));
    }

    /// Deletes the object chosen.
    pub fn delete_object(&mut self) {
        if let Some(open) = &self.buckets.open
            && let Some(object) = &open.deleting
        {
            let (bucket, object) = (model::encode(&open.bucket), model::encode(object));
            let path = self.of_buckets(&format!("buckets/{bucket}/objects?key={object}"));
            self.change_bucket(Key::BucketChanged, "DELETE", path, None);
        }
    }

    /// Makes the key typed.
    pub fn create_bucket_key(&mut self) {
        let form = &self.buckets.form;
        let body = serde_json::json!({
            "name": form.key.trim(), "bucket": form.reaches, "write": form.writes,
        });
        let path = self.of_buckets("object-keys");
        self.change_bucket(Key::BucketKeyMade, "POST", path, Some(body.to_string()));
    }

    /// Revokes the key chosen.
    pub fn revoke_bucket_key(&mut self) {
        if let Some(id) = &self.buckets.form.revoking {
            let path = self.of_buckets(&format!("object-keys/{}", model::encode(id)));
            self.change_bucket(Key::BucketChanged, "DELETE", path, None);
        }
    }

    /// The answers of this page.
    pub(crate) fn buckets_data(&mut self, key: &Key, answer: &Answer) {
        match key {
            Key::BucketOrganizations => {
                self.buckets.organizations = parse(answer);
                let Load::Loaded(all) = &self.buckets.organizations else {
                    return;
                };
                let shown = &self.buckets.organization;
                let shown = all.iter().find(|o| o.name == *shown).or(all.first());
                if let Some(name) = shown.map(|o| o.name.clone()) {
                    self.show_buckets(&name);
                }
            }
            Key::Buckets(of) if *of == self.buckets.organization => {
                self.buckets.off = matches!(answer, Err(Failure { status: 503, .. }));
                self.buckets.all = parse(answer);
            }
            // Not everyone sees them: then nothing is said of keys.
            Key::BucketKeys(of) if *of == self.buckets.organization => {
                if let Load::Loaded(keys) = parse(answer) {
                    self.buckets.keys = keys;
                    self.buckets.sees_keys = true;
                }
            }
            Key::BucketObjects(bucket, folder) => {
                if let Some(open) = &mut self.buckets.open
                    && (&open.bucket, &open.folder) == (bucket, folder)
                {
                    open.listing = parse(answer);
                }
            }
            Key::BucketLink(object) => {
                self.buckets.form.sending = false;
                match parse::<Link>(answer) {
                    Load::Loaded(link) => {
                        if let Some(open) = &mut self.buckets.open {
                            open.link = Some((object.clone(), link.url));
                        }
                    }
                    Load::Failed(why) => self.said = Some((false, why)),
                    _ => {}
                }
            }
            Key::BucketKeyMade => {
                self.buckets.form.sending = false;
                match parse::<MadeKey>(answer) {
                    Load::Loaded(made) => {
                        self.buckets.made = Some(made);
                        self.buckets.form.key.clear();
                        self.read_buckets();
                    }
                    Load::Failed(why) => self.said = Some((false, why)),
                    _ => {}
                }
            }
            Key::BucketChanged => {
                self.buckets.form.sending = false;
                match answer {
                    Ok(_) => {
                        let form = &mut self.buckets.form;
                        form.name.clear();
                        // Open to anyone is chosen each time.
                        form.public = false;
                        form.revoking = None;
                        let gone = form.removing.take();
                        let open = &mut self.buckets.open;
                        open.take_if(|open| Some(&open.bucket) == gone.as_ref());
                        if let Some(open) = open {
                            open.deleting = None;
                            open.link = None;
                        }
                        self.read_folder();
                        self.read_buckets();
                    }
                    Err(failure) => self.said = Some((false, problem(failure))),
                }
            }
            _ => {}
        }
    }
}

/// `1.5 MiB`.
#[allow(clippy::cast_precision_loss)]
fn weight(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.1} KiB", bytes as f64 / 1024.0),
        1_048_576..1_073_741_824 => format!("{:.1} MiB", bytes as f64 / 1_048_576.0),
        _ => format!("{} GiB", gib(bytes >> 20)),
    }
}

/// The page.
pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Buckets")) {
        d.open(Screen::Buckets);
        return;
    }
    said(d, ui);
    if d.buckets.off || d.goes_without("objects") {
        ui.label(t("This server has no buckets."));
        let how = t("Set enabled = true in [objects] of hostrix.toml, then restart hostrixd.");
        supply::part(d, ui, "objects", how);
        return;
    }
    if loading(ui, &d.buckets.organizations) {
        return;
    }
    let Load::Loaded(organizations) = d.buckets.organizations.clone() else {
        return;
    };
    if organizations.is_empty() {
        ui.label(t(
            "Buckets belong to an organisation. Make the first one from the page Machines.",
        ));
        return;
    }
    if organizations.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            for one in &organizations {
                let shown = one.name == d.buckets.organization;
                if ui.selectable_label(shown, &one.name).clicked() && !shown {
                    d.show_buckets(&one.name);
                }
            }
        });
    }
    if loading(ui, &d.buckets.all) {
        return;
    }
    let Load::Loaded(buckets) = d.buckets.all.clone() else {
        return;
    };
    if buckets.is_empty() {
        ui.label(RichText::new(t("No bucket yet.")).color(muted()));
    }
    for bucket in &buckets {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            one(d, ui, bucket);
        });
    }
    ui.add_space(12.0);
    new_bucket(d, ui);
    copies::part(d, ui, &["bucket"]);
    if d.buckets.sees_keys {
        ui.add_space(12.0);
        keys(d, ui, &buckets);
    }
    ui.add_space(12.0);
    ui.collapsing(t("What this server gives them"), |ui| {
        supply::part(d, ui, "objects", "");
    });
}

fn one(d: &mut Dashboard, ui: &mut egui::Ui, bucket: &Bucket) {
    let settings = &bucket.settings;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&bucket.name).strong());
        if settings.public {
            ui.label(RichText::new(t("read by anyone")).color(amber()));
        }
        if settings.versions {
            ui.label(RichText::new(t("versions kept")).color(accent()));
        }
        if let Some(days) = settings.keep_days {
            let text = fill(t("nothing removed before {} days"), &[&days.to_string()]);
            ui.label(RichText::new(text).color(accent()));
        }
    });
    let (count, held) = (bucket.held.objects.to_string(), weight(bucket.held.bytes));
    let most = gib(bucket.limit_mib);
    let text = fill(t("{} object(s), {} of {} GiB"), &[&count, &held, &most]);
    ui.label(RichText::new(text).color(muted()));
    ui.label(RichText::new(&bucket.url).monospace());
    for broken in &bucket.broken {
        let text = fill(t("{} is damaged: {}"), &[&broken.key, &broken.why]);
        ui.label(RichText::new(text).color(red()));
    }
    if d.buckets.form.removing.as_ref() == Some(&bucket.name) {
        ui.label(RichText::new(t("It goes away once it is empty.")).color(red()));
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("Confirm")).clicked() {
                d.remove_bucket();
            }
            if ui.button(t("Cancel")).clicked() {
                d.buckets.form.removing = None;
            }
        });
        return;
    }
    let open = d.buckets.open.clone().filter(|o| o.bucket == bucket.name);
    ui.horizontal_wrapped(|ui| match &open {
        Some(_) => {
            if ui.button(t("Close")).clicked() {
                d.buckets.open = None;
            }
        }
        None => {
            if ui.button(t("Look inside")).clicked() {
                d.open_bucket(&bucket.name, "");
            }
            if ui.button(t("Delete")).clicked() {
                d.buckets.form.removing = Some(bucket.name.clone());
            }
        }
    });
    if let Some(open) = &open {
        inside(d, ui, open);
    }
}

fn inside(d: &mut Dashboard, ui: &mut egui::Ui, open: &Open) {
    ui.separator();
    if !open.folder.is_empty() {
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("Up")).clicked() {
                let folder = open.folder.trim_end_matches('/');
                let above = folder.rfind('/').map_or("", |at| &folder[..=at]);
                d.open_bucket(&open.bucket, above);
            }
            ui.label(RichText::new(&open.folder).monospace());
        });
    }
    if loading(ui, &open.listing) {
        return;
    }
    let Load::Loaded(listing) = &open.listing else {
        return;
    };
    if listing.objects.is_empty() && listing.folders.is_empty() {
        ui.label(RichText::new(t("Nothing there.")).color(muted()));
    }
    let name = |key: &str| key.strip_prefix(&open.folder).unwrap_or(key).to_owned();
    for folder in &listing.folders {
        if ui.link(name(folder)).clicked() {
            d.open_bucket(&open.bucket, folder);
        }
    }
    let sending = d.buckets.form.sending;
    for object in &listing.objects {
        ui.horizontal_wrapped(|ui| {
            ui.label(name(&object.key));
            let at = object.written_at.get(..10).unwrap_or(&object.written_at);
            let about = format!("{} · {at}", weight(object.size));
            ui.label(RichText::new(about).color(muted()));
            ui.add_enabled_ui(!sending, |ui| {
                if ui.button(t("Link")).clicked() {
                    d.link_object(&object.key);
                }
                let sure = open.deleting.as_ref() == Some(&object.key);
                if sure && ui.button(t("Confirm")).clicked() {
                    d.delete_object();
                }
                if !sure
                    && ui.button(t("Delete")).clicked()
                    && let Some(open) = &mut d.buckets.open
                {
                    open.deleting = Some(object.key.clone());
                }
            });
        });
        if let Some((_, url)) = open.link.as_ref().filter(|l| l.0 == object.key) {
            let text = t("Whoever has this address reads the object, for an hour.");
            ui.label(RichText::new(text).color(muted()));
            ui.horizontal_wrapped(|ui| {
                if ui.button(t("Copy")).clicked() {
                    ui.ctx().copy_text(url.clone());
                }
                ui.hyperlink_to(t("Open"), url);
            });
        }
    }
    ui.horizontal_wrapped(|ui| {
        if !open.pages.is_empty() && ui.button(t("Before")).clicked() {
            d.turn_folder(None);
        }
        if let Some(next) = &listing.next
            && ui.button(t("More")).clicked()
        {
            d.turn_folder(Some(next.clone()));
        }
    });
}

fn new_bucket(d: &mut Dashboard, ui: &mut egui::Ui) {
    let width = ui.available_width();
    ui.label(RichText::new(t("New bucket")).strong());
    let form = &mut d.buckets.form;
    ui.label(t("Name, in lowercase letters"));
    ui.add(egui::TextEdit::singleline(&mut form.name).desired_width(width));
    ui.horizontal_wrapped(|ui| {
        ui.label(t("The most it holds, in GiB"));
        ui.add(egui::TextEdit::singleline(&mut form.limit).desired_width(48.0));
    });
    let text = t("Keep what is replaced or deleted, as an older version");
    ui.checkbox(&mut form.versions, text);
    ui.checkbox(
        &mut form.public,
        t("Anyone reads its objects, without a key"),
    );
    ui.add_space(6.0);
    let ready = !form.sending && !form.name.trim().is_empty() && mib(&form.limit).is_some();
    let button = egui::Button::new(t("Create the bucket")).min_size(egui::vec2(width, 40.0));
    if ui.add_enabled(ready, button).clicked() {
        d.create_bucket();
    }
}

fn keys(d: &mut Dashboard, ui: &mut egui::Ui, buckets: &[Bucket]) {
    let width = ui.available_width();
    ui.label(RichText::new(t("The keys of the programs")).strong());
    if let Some(made) = d.buckets.made.clone() {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let text = t("Its secret is shown this once: copy it now.");
            ui.label(RichText::new(text).color(amber()));
            for value in [&made.endpoint, &made.id, &made.secret] {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(value).monospace());
                    if ui.button(t("Copy")).clicked() {
                        ui.ctx().copy_text(value.clone());
                    }
                });
            }
            if ui.button(t("Close")).clicked() {
                d.buckets.made = None;
            }
        });
    }
    for key in d.buckets.keys.clone() {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&key.name).strong());
            let reaches = key.bucket.as_deref().unwrap_or(t("every bucket"));
            let may = if key.write {
                t("reads and writes")
            } else {
                t("reads")
            };
            let about = format!("{} · {may} · {reaches}", key.id);
            ui.label(RichText::new(about).color(muted()));
            let sure = d.buckets.form.revoking.as_ref() == Some(&key.id);
            if sure && ui.button(t("Confirm")).clicked() {
                d.revoke_bucket_key();
            }
            if !sure && ui.button(t("Revoke")).clicked() {
                d.buckets.form.revoking = Some(key.id.clone());
            }
        });
    }
    let form = &mut d.buckets.form;
    ui.label(t("What a new key is for"));
    ui.add(egui::TextEdit::singleline(&mut form.key).desired_width(width));
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(&mut form.reaches, None, t("every bucket"));
        for bucket in buckets {
            let one = Some(bucket.name.clone());
            ui.selectable_value(&mut form.reaches, one, &bucket.name);
        }
    });
    ui.checkbox(&mut form.writes, t("It writes and deletes too"));
    let ready = !form.sending && !form.key.trim().is_empty();
    let button = egui::Button::new(t("Create the key")).min_size(egui::vec2(width, 40.0));
    if ui.add_enabled(ready, button).clicked() {
        d.create_bucket_key();
    }
}
