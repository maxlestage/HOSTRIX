//! The buckets (`hostrix_objects`): files kept by name, for the programs
//! that speak S3. Files themselves go through `[objects]`, not through here:
//! a link does what a browser or a script needs.
//!
//! - `GET`, `POST /v1/organizations/:org/buckets`: those of an
//!   organisation, and one more;
//! - `GET`, `PUT`, `DELETE /v1/organizations/:org/buckets/:bucket`: one, what
//!   it does with what it is given, its end, once it is empty;
//! - `GET`, `DELETE …/:bucket/objects`: what is in it, a folder at a time;
//! - `POST …/:bucket/links`: an address that reads or writes one object, for
//!   a while;
//! - `GET`, `POST /v1/organizations/:org/object-keys`,
//!   `DELETE …/object-keys/:key`: the keys of the programs.
//!
//! Without `[objects] enabled`, `503`. Audited.

use hostrix_contracts::cloud::{ResourceId, ResourceKind};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::Organization;
use hostrix_objects::{Bucket, Held, NewBucket, NewKey, ObjectKey, Objects, Settings, Wanted};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{Caller, body};
use crate::openapi::operation;
use crate::organizations::on_org;
use crate::regions::key;
use crate::{ApiError, record, state};

/// How many objects are listed at once, unless said otherwise.
const LISTED: u64 = 100;
/// How long a link is good for, unless said otherwise, in seconds.
const LINK_SECS: u64 = 3600;
/// The longest.
const LONGEST_LINK: u64 = 7 * 24 * 3600;

/// The buckets of this server, and where programs find them.
#[derive(Debug, Clone)]
pub struct Buckets {
    /// Them.
    pub objects: Objects,
    /// `https://s3.example.com`.
    pub url: String,
}

fn buckets(req: &Request) -> Result<Buckets, ApiError> {
    let buckets = state(req).buckets.clone();
    Ok(buckets.ok_or_else(|| {
        HostrixError::Unavailable("this server has no buckets: [objects] enabled is off".into())
    })?)
}

#[derive(Serialize)]
struct BucketView {
    id: ResourceId,
    name: String,
    version: u64,
    /// Where programs find it: the address, then its name.
    url: String,
    /// The most it holds.
    limit_mib: u64,
    settings: Settings,
    held: Held,
    /// The objects found altered on the disk.
    broken: Vec<BrokenView>,
    created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Serialize)]
struct BrokenView {
    key: String,
    version: String,
    why: String,
}

async fn view(buckets: &Buckets, bucket: Bucket) -> HostrixResult<BucketView> {
    let broken = buckets.objects.broken(&bucket).await?;
    Ok(BucketView {
        held: buckets.objects.held(&bucket).await?,
        broken: broken
            .into_iter()
            .map(|object| BrokenView {
                key: object.key,
                version: object.version,
                why: object.broken.unwrap_or_default(),
            })
            .collect(),
        url: format!("{}/{}", buckets.url, bucket.name()),
        id: bucket.resource.id,
        version: bucket.resource.version,
        limit_mib: bucket.resource.capacity.disk_mib,
        settings: bucket.settings,
        created_at: bucket.resource.audit.created_at,
        name: bucket.resource.name,
    })
}

/// Who asks, their organisation, and the bucket of the path.
async fn bucket_of(
    req: &Request,
    permission: Permission,
) -> Result<(Caller, Organization, Buckets, Bucket), ApiError> {
    let (caller, organization) = on_org(req, permission).await?;
    let buckets = buckets(req)?;
    let wanted = req.param("bucket").unwrap_or_default();
    let all = buckets.objects.buckets(Some(organization.id)).await?;
    let bucket = all
        .into_iter()
        .find(|b| b.name() == wanted || b.resource.id.to_string() == wanted)
        .ok_or_else(|| HostrixError::not_found(ResourceKind::Bucket.text(), wanted))?;
    Ok((caller, organization, buckets, bucket))
}

async fn note(
    req: &Request,
    caller: &Caller,
    action: &'static str,
    target: String,
    details: serde_json::Value,
) {
    let entry = NewEntry::new(Actor::User(caller.who.user.id), action)
        .target(target)
        .details(details);
    record(req, entry).await;
}

async fn list_buckets(req: Request) -> Result<Json<Vec<BucketView>>, ApiError> {
    let (_, organization) = on_org(&req, Permission::ViewApps).await?;
    let buckets = buckets(&req)?;
    let mut views = Vec::new();
    for bucket in buckets.objects.buckets(Some(organization.id)).await? {
        views.push(view(&buckets, bucket).await?);
    }
    Ok(Json(views))
}

async fn show_bucket(req: Request) -> Result<Json<BucketView>, ApiError> {
    let (_, _, buckets, bucket) = bucket_of(&req, Permission::ViewApps).await?;
    Ok(Json(view(&buckets, bucket).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewBucketInput {
    name: String,
    #[serde(default = "default_mib")]
    limit_mib: u64,
    #[serde(default)]
    settings: Settings,
}

fn default_mib() -> u64 {
    hostrix_objects::s3::DEFAULT_MIB
}

async fn create_bucket(req: Request) -> Result<Response, ApiError> {
    let (caller, organization) = on_org(&req, Permission::ManageApps).await?;
    let input: NewBucketInput = body(&req).await?;
    let buckets = buckets(&req)?;
    let new = NewBucket {
        organization: organization.id,
        name: input.name.clone(),
        limit_mib: input.limit_mib,
        settings: input.settings.clone(),
    };
    let who = &caller.who;
    let made = buckets
        .objects
        .create(key(&req, who)?, Some(who.user.id), new)
        .await?;
    let details = serde_json::json!({ "limit_mib": input.limit_mib, "settings": input.settings });
    let target = format!("{}/{}", organization.name, input.name);
    note(&req, &caller, "bucket.create", target, details).await;
    let bucket = buckets.objects.bucket(&made.resource.name).await?;
    Ok((201, Json(view(&buckets, bucket).await?)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangedBucket {
    settings: Settings,
    limit_mib: Option<u64>,
    version: Option<u64>,
}

async fn change_bucket(req: Request) -> Result<Json<BucketView>, ApiError> {
    let (caller, organization, buckets, bucket) = bucket_of(&req, Permission::ManageApps).await?;
    let input: ChangedBucket = body(&req).await?;
    let who = &caller.who;
    let details = serde_json::json!({ "limit_mib": input.limit_mib, "settings": input.settings });
    buckets
        .objects
        .change(
            key(&req, who)?,
            Some(who.user.id),
            &bucket,
            input.version,
            input.settings,
            input.limit_mib,
        )
        .await?;
    let target = format!("{}/{}", organization.name, bucket.name());
    note(&req, &caller, "bucket.change", target, details).await;
    let bucket = buckets.objects.bucket(bucket.name()).await?;
    Ok(Json(view(&buckets, bucket).await?))
}

async fn delete_bucket(req: Request) -> Result<Response, ApiError> {
    let (caller, organization, buckets, bucket) = bucket_of(&req, Permission::DeleteApps).await?;
    let who = &caller.who;
    let gone = buckets
        .objects
        .remove(key(&req, who)?, Some(who.user.id), &bucket);
    gone.await?;
    let target = format!("{}/{}", organization.name, bucket.name());
    let details = serde_json::json!({});
    note(&req, &caller, "bucket.delete", target, details).await;
    Ok(Response::new().status(204))
}

// ----- the objects --------------------------------------------------------

#[derive(Serialize)]
struct ObjectView {
    key: String,
    version: String,
    latest: bool,
    /// Whether this version says that it was deleted.
    deleted: bool,
    size: i64,
    etag: String,
    content_type: Option<String>,
    written_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Serialize)]
struct ListingView {
    objects: Vec<ObjectView>,
    folders: Vec<String>,
    /// To give as `after` the next time; null at the end.
    next: Option<String>,
    /// To give as `after_version` too.
    next_version: Option<String>,
}

async fn list_objects(req: Request) -> Result<Json<ListingView>, ApiError> {
    let (_, _, buckets, bucket) = bucket_of(&req, Permission::ViewApps).await?;
    let said = |name: &str| {
        let value = req.query(name).map(|v| v.into_owned());
        value.filter(|v| !v.is_empty())
    };
    let limit = match said("limit") {
        Some(limit) => limit
            .parse()
            .ok()
            .filter(|n| (1..=hostrix_objects::MAX_LISTED).contains(n))
            .ok_or_else(|| HostrixError::invalid("limit is between 1 and 1000"))?,
        None => LISTED,
    };
    let wanted = Wanted {
        prefix: said("prefix").unwrap_or_default(),
        delimiter: match said("all").as_deref() {
            Some("true") => String::new(),
            _ => "/".into(),
        },
        after: said("after"),
        after_version: said("after_version"),
        versions: said("versions").as_deref() == Some("true"),
        limit,
    };
    let found = buckets.objects.list(&bucket, &wanted).await?;
    let (next, next_version) = found.next.map_or((None, None), |(k, v)| (Some(k), v));
    Ok(Json(ListingView {
        objects: found
            .objects
            .into_iter()
            .map(|object| ObjectView {
                key: object.key,
                version: object.version,
                latest: object.latest,
                deleted: object.deleted,
                size: object.size,
                etag: object.etag,
                content_type: object.content_type,
                written_at: object.written_at,
            })
            .collect(),
        folders: found.folders,
        next,
        next_version,
    }))
}

async fn delete_object(req: Request) -> Result<Response, ApiError> {
    let (caller, organization, buckets, bucket) = bucket_of(&req, Permission::ManageApps).await?;
    let said = |name: &str| req.query(name).map(|v| v.into_owned());
    let object = said("key").ok_or_else(|| HostrixError::invalid("say its key: ?key="))?;
    let version = said("version").filter(|version| !version.is_empty());
    let done = buckets
        .objects
        .delete(&bucket, &object, version.as_deref())
        .await?;
    if done.is_none() {
        return Err(HostrixError::not_found("object", object).into());
    }
    let target = format!("{}/{}/{object}", organization.name, bucket.name());
    let details = serde_json::json!({ "version": version });
    note(&req, &caller, "object.delete", target, details).await;
    Ok(Response::new().status(204))
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Does {
    Read,
    Write,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewLink {
    key: String,
    does: Does,
    seconds: Option<u64>,
}

#[derive(Serialize)]
struct LinkView {
    /// `GET` it, or `PUT` the file there.
    url: String,
    expires_at: chrono::DateTime<chrono::Utc>,
}

async fn create_link(req: Request) -> Result<Response, ApiError> {
    let (caller, organization, buckets, bucket) = bucket_of(&req, Permission::ManageApps).await?;
    let input: NewLink = body(&req).await?;
    let seconds = input.seconds.unwrap_or(LINK_SECS);
    if !(1..=LONGEST_LINK).contains(&seconds) {
        return Err(HostrixError::invalid("a link is good for 1 second to 7 days").into());
    }
    let method = match input.does {
        Does::Read => "GET",
        Does::Write => "PUT",
    };
    let (_, host) = buckets.url.split_once("://").unwrap_or(("", ""));
    let signed = buckets
        .objects
        .sign(&bucket, method, &input.key, host, seconds)
        .await?;
    let now = state(&req).stores.now();
    let target = format!("{}/{}/{}", organization.name, bucket.name(), input.key);
    let details = serde_json::json!({ "does": input.does, "seconds": seconds });
    note(&req, &caller, "object.link", target, details).await;
    let link = LinkView {
        url: format!("{}{}", buckets.url, signed.path),
        expires_at: now + chrono::Duration::seconds(signed.seconds.cast_signed()),
    };
    Ok((201, Json(link)).into_response())
}

// ----- the keys -----------------------------------------------------------

#[derive(Serialize)]
struct KeyView {
    id: String,
    name: String,
    bucket: Option<String>,
    write: bool,
    created_at: chrono::DateTime<chrono::Utc>,
}

impl From<ObjectKey> for KeyView {
    fn from(key: ObjectKey) -> Self {
        Self {
            id: key.id,
            name: key.name,
            bucket: key.bucket,
            write: key.write,
            created_at: key.created_at,
        }
    }
}

#[derive(Serialize)]
struct MadeKey {
    #[serde(flatten)]
    key: KeyView,
    /// Shown this once.
    secret: String,
    /// The address of the server, for the programs.
    endpoint: String,
}

async fn list_keys(req: Request) -> Result<Json<Vec<KeyView>>, ApiError> {
    let (_, organization) = on_org(&req, Permission::ManageSecrets).await?;
    let keys = buckets(&req)?.objects.keys(organization.id).await?;
    Ok(Json(keys.into_iter().map(KeyView::from).collect()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewKeyInput {
    name: String,
    bucket: Option<String>,
    #[serde(default)]
    write: bool,
}

async fn create_key(req: Request) -> Result<Response, ApiError> {
    let (caller, organization) = on_org(&req, Permission::ManageSecrets).await?;
    let input: NewKeyInput = body(&req).await?;
    let buckets = buckets(&req)?;
    let new = NewKey {
        organization: organization.id,
        name: input.name,
        bucket: input.bucket,
        write: input.write,
    };
    let by = Some(caller.who.user.id);
    let (key, secret) = buckets.objects.add_key(by, new).await?;
    let target = format!("{}/{}", organization.name, key.id);
    let details = serde_json::json!({ "name": key.name, "bucket": key.bucket, "write": key.write });
    note(&req, &caller, "object_key.create", target, details).await;
    let made = MadeKey {
        key: key.into(),
        secret: secret.expose().clone(),
        endpoint: buckets.url,
    };
    Ok((201, Json(made)).into_response())
}

async fn revoke_key(req: Request) -> Result<Response, ApiError> {
    let (caller, organization) = on_org(&req, Permission::ManageSecrets).await?;
    let id = req.param("key").unwrap_or_default().to_owned();
    let buckets = buckets(&req)?;
    buckets.objects.revoke_key(organization.id, &id).await?;
    let target = format!("{}/{id}", organization.name);
    let details = serde_json::json!({});
    note(&req, &caller, "object_key.revoke", target, details).await;
    Ok(Response::new().status(204))
}

pub(crate) fn routes(app: &mut App) {
    macro_rules! route {
        ($verb:ident, $method:literal, $path:literal, $handler:ident) => {
            app.$verb($path, $handler).doc(operation($method, $path));
        };
    }
    route!(get, "GET", "/v1/organizations/:org/buckets", list_buckets);
    route!(
        post,
        "POST",
        "/v1/organizations/:org/buckets",
        create_bucket
    );
    route!(
        get,
        "GET",
        "/v1/organizations/:org/buckets/:bucket",
        show_bucket
    );
    route!(
        put,
        "PUT",
        "/v1/organizations/:org/buckets/:bucket",
        change_bucket
    );
    route!(
        delete,
        "DELETE",
        "/v1/organizations/:org/buckets/:bucket",
        delete_bucket
    );
    route!(
        get,
        "GET",
        "/v1/organizations/:org/buckets/:bucket/objects",
        list_objects
    );
    route!(
        delete,
        "DELETE",
        "/v1/organizations/:org/buckets/:bucket/objects",
        delete_object
    );
    route!(
        post,
        "POST",
        "/v1/organizations/:org/buckets/:bucket/links",
        create_link
    );
    route!(get, "GET", "/v1/organizations/:org/object-keys", list_keys);
    route!(
        post,
        "POST",
        "/v1/organizations/:org/object-keys",
        create_key
    );
    route!(
        delete,
        "DELETE",
        "/v1/organizations/:org/object-keys/:key",
        revoke_key
    );
}
