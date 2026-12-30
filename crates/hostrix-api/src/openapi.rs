//! The OpenAPI 3.1 document of the API, served at `GET /v1/openapi.json`.
//!
//! Every route of [`ROUTES`] is described here, in one place:
//! who may call it comes from that table (public, signed, or a permission,
//! written as `x-hostrix-permission` and `x-hostrix-minimum-role`), so the
//! document cannot say otherwise than the code. The tests check that every
//! route is documented, that real answers match their schemas, and that
//! `docs/openapi.json` in the repository is up to date.

use hostrix_permissions::Permission;
use paquets::vitesse::openapi::{OpenApi, Operation};
use paquets::vitesse::{App, Json, Request};
use serde_json::{Value, json};

use crate::{API_VERSION, Access, ROUTES};

/// Where the document is served.
pub const PATH: &str = "/v1/openapi.json";

/// Where the document of the version 2 is served.
pub const PATH_V2: &str = "/api/v2/openapi.json";

fn schema(name: &str) -> Value {
    json!({ "$ref": format!("#/components/schemas/{name}") })
}

fn list_of(name: &str) -> Value {
    json!({ "type": "array", "items": schema(name) })
}

fn id(prefix: &str) -> Value {
    json!({ "type": "string", "description": format!("An identifier starting with `{prefix}_`.") })
}

fn nullable(kind: &str) -> Value {
    json!({ "type": [kind, "null"] })
}

const DATE: &str = "date-time";

/// How much was used, beside `more`.
fn quantities(mut more: Value) -> Value {
    let whole = |text: &str| json!({ "type": "integer", "description": text });
    let hours = |text: &str| json!({ "type": "number", "description": text });
    let all = [
        (
            "cpu_milli_secs",
            whole("Thousandths of a core, times seconds."),
        ),
        ("memory_mib_secs", whole("MiB of memory, times seconds.")),
        ("disk_mib_secs", whole("MiB of disk, times seconds.")),
        ("cpu_hours", hours("Hours of a core.")),
        ("memory_gib_hours", hours("Hours of a GiB of memory.")),
        ("disk_gib_hours", hours("Hours of a GiB of disk.")),
        ("rx_bytes", whole("The bytes received.")),
        ("tx_bytes", whole("The bytes sent.")),
        ("requests", whole("The requests answered.")),
    ];
    if let Some(map) = more.as_object_mut() {
        map.extend(all.map(|(name, value)| (name.to_owned(), value)));
    }
    more
}

/// What each measure costs.
fn rates() -> Value {
    let price = |text: &str| json!({ "type": "integer", "minimum": 0, "description": text });
    json!({
        "cpu_hour": price("A core for an hour, in millionths of the currency."),
        "memory_gib_hour": price("A GiB of memory for an hour."),
        "disk_gib_month": price("A GiB of disk for a month of 730 hours."),
        "traffic_gib": price("A GiB sent."),
        "million_requests": price("A million requests.")
    })
}

/// `more`, and what there is to pay: whole numbers, millionths of the
/// currency.
fn amounts(mut more: Value) -> Value {
    let all = [
        ("usage", "What was used, in millionths of the currency."),
        ("included", "Of it, what the plan comes with."),
        ("subscription", "What the plan costs."),
        ("discount", "What the discount takes off."),
        ("credit", "What the credits pay."),
        ("net", "What is left, before the taxes."),
        ("tax", "The taxes."),
        ("total", "What there is to pay."),
    ];
    if let Some(map) = more.as_object_mut() {
        map.extend(all.map(|(name, text)| {
            let value = json!({ "type": "integer", "description": text });
            (name.to_owned(), value)
        }));
    }
    more
}

fn date() -> Value {
    json!({ "type": "string", "format": DATE })
}

/// Why a site is closed; null: it is open.
fn closed_or_not() -> Value {
    json!({ "oneOf": [schema("ClosedSite"), { "type": "null" }] })
}

fn nullable_date() -> Value {
    json!({ "type": ["string", "null"], "format": DATE })
}

fn object(required: &[&str], properties: Value) -> Value {
    json!({ "type": "object", "required": required, "properties": properties })
}

/// The shared schemas.
/// What a rule of access says.
fn access_rule() -> Value {
    json!({
        "description": { "type": "string", "maxLength": 200 },
        "enabled": { "type": "boolean", "default": true },
        "roles": { "type": "array", "items": { "type": "string", "enum": ["guest", "viewer", "billing", "developer", "operator", "security", "admin", "owner"] }, "description": "Those who have one of these roles on the installation." },
        "users": { "type": "array", "items": { "type": "string" }, "description": "These users, by their address." },
        "kinds": { "type": "array", "items": { "type": "string", "enum": ["session", "token", "service"] }, "description": "Requests of a person signed in, of an API token of theirs, of a service account." },
        "permissions": { "type": "array", "items": { "type": "string" }, "description": "What is asked for." },
        "on": { "oneOf": [schema("Thing"), { "type": "null" }], "description": "On what, and what is in it." },
        "never": { "type": "boolean", "description": "Refused, whatever the request brings." },
        "networks": { "type": "array", "items": { "type": "string" }, "description": "From one of these (`203.0.113.0/24`)." },
        "hours": {
            "type": ["object", "null"],
            "description": "At these hours; `to` before `from` is of the next day.",
            "required": ["from", "to"],
            "properties": {
                "days": { "type": "array", "items": { "type": "string", "enum": ["mon", "tue", "wed", "thu", "fri", "sat", "sun"] } },
                "from": { "type": "string", "examples": ["08:00"] },
                "to": { "type": "string", "examples": ["19:00"] },
                "zone": { "type": "string", "default": "UTC", "examples": ["Europe/Paris"] }
            }
        },
        "two_factor": { "type": "boolean", "description": "By an account whose two-factor authentication is on." },
        "session_minutes": { "type": ["integer", "null"], "minimum": 1, "description": "From a session opened less than so many minutes ago." }
    })
}

fn schemas(spec: OpenApi) -> OpenApi {
    let roles = json!({ "type": "string", "enum": ["guest", "viewer", "billing", "developer", "operator", "security", "admin", "owner"] });
    spec.schema(
        "Problem",
        json!({
            "type": "object",
            "description": "An error, as Problem Details (RFC 9457).",
            "required": ["title", "status", "code"],
            "properties": {
                "type": { "type": "string" },
                "title": { "type": "string" },
                "status": { "type": "integer" },
                "detail": { "type": "string" },
                "instance": { "type": "string" },
                "code": { "type": "string", "description": "A stable name of the error (`not_found`, `totp_required`…)." },
                "retryable": { "type": "boolean", "description": "Whether the same request may succeed later." }
            }
        }),
    )
    .schema(
        "Health",
        object(
            &["status", "database"],
            json!({
                "status": { "type": "string", "enum": ["ok", "degraded"] },
                "database": { "type": "string" }
            }),
        ),
    )
    .schema(
        "Info",
        object(
            &["name", "version", "api", "started_at", "uptime_secs", "public_url", "sign_in_with"],
            json!({
                "name": { "const": "HOSTRIX" },
                "version": { "type": "string" },
                "api": object(&["version", "supported"], json!({
                    "version": { "type": "string" },
                    "supported": { "type": "array", "items": { "type": "string" } }
                })),
                "started_at": date(),
                "uptime_secs": { "type": "integer" },
                "public_url": nullable("string"),
                "sign_in_with": { "type": ["string", "null"], "description": "The provider people may sign in with, by its name (`POST /v1/auth/oidc/start`)." }
            }),
        ),
    )
    .schema(
        "User",
        object(
            &["id", "email", "name", "role", "two_factor", "disabled", "service", "created_at"],
            json!({
                "id": id("usr"),
                "email": { "type": "string" },
                "name": { "type": "string" },
                "role": roles,
                "two_factor": { "type": "boolean", "description": "Whether two-factor authentication is on." },
                "disabled": { "type": "boolean", "description": "Whether the user is locked out: they sign in no more." },
                "service": { "type": "boolean", "description": "Whether it is a program: a service account." },
                "created_at": date()
            }),
        ),
    )
    .schema(
        "SignedIn",
        object(
            &["token", "session", "user", "new_device"],
            json!({
                "token": { "type": "string", "description": "The session token, shown only now." },
                "session": object(&["id", "expires_at"], json!({ "id": id("ses"), "expires_at": date() })),
                "user": schema("User"),
                "new_device": { "type": "boolean", "description": "Another device than those the user already had." },
                "device_token": { "type": "string", "description": "For a device not known yet: to keep, and to send as `device` at the next sign-ins." }
            }),
        ),
    )
    .schema(
        "Session",
        object(
            &["id", "current", "device", "name", "ip", "created_at", "last_seen_at", "expires_at"],
            json!({
                "id": id("ses"),
                "current": { "type": "boolean", "description": "Whether it signs this very request." },
                "device": { "type": ["string", "null"] },
                "name": { "type": "string", "description": "What it was opened with (`Safari on iPhone`)." },
                "ip": { "type": ["string", "null"] },
                "created_at": date(),
                "last_seen_at": date(),
                "expires_at": date()
            }),
        ),
    )
    .schema(
        "Device",
        object(
            &["id", "name", "created_at", "last_seen_at", "last_ip"],
            json!({
                "id": id("dev"),
                "name": { "type": "string" },
                "created_at": date(),
                "last_seen_at": date(),
                "last_ip": { "type": ["string", "null"] }
            }),
        ),
    )
    .schema(
        "PushDevice",
        object(
            &["id", "current", "name", "lang", "level", "created_at", "sent_at", "trouble"],
            json!({
                "id": { "type": "integer" },
                "current": { "type": "boolean", "description": "Whether it was turned on in this session." },
                "name": { "type": "string" },
                "lang": { "type": "string", "enum": ["en", "fr", "es"] },
                "level": { "type": "string", "enum": ["info", "warning", "critical"], "description": "From which severity it is told." },
                "created_at": date(),
                "sent_at": { "type": ["string", "null"], "format": "date-time", "description": "When a message was taken for it last." },
                "trouble": { "type": ["string", "null"], "description": "Why the last one was not, if it was not." }
            }),
        ),
    )
    .schema(
        "Push",
        object(
            &["key", "devices"],
            json!({
                "key": { "type": ["string", "null"], "description": "What a browser is given to show them (`applicationServerKey`); none: this server sends none." },
                "devices": list_of("PushDevice")
            }),
        ),
    )
    .schema(
        "PushTested",
        object(
            &["id", "name", "error"],
            json!({
                "id": { "type": "integer" },
                "name": { "type": "string" },
                "error": { "type": ["string", "null"], "description": "Why it did not go, if it did not." }
            }),
        ),
    )
    .schema(
        "SessionsEnded",
        object(&["sessions"], json!({ "sessions": { "type": "integer" } })),
    )
    .schema(
        "Me",
        object(
            &["user", "via", "permissions", "access"],
            json!({
                "user": schema("User"),
                "via": { "type": "string", "enum": ["session", "token"] },
                "permissions": { "type": "array", "items": { "type": "string" }, "description": "What the role allows on the whole installation." },
                "access": { "type": "array", "items": schema("Given"), "description": "The roles given on one application or environment, beside it." }
            }),
        ),
    )
    .schema(
        "Given",
        object(
            &["role", "organization", "project", "app", "app_name", "environment"],
            json!({
                "role": { "type": "string", "enum": ["guest", "viewer", "billing", "developer", "operator", "security", "admin", "owner"] },
                "organization": { "type": ["string", "null"], "description": "The organisation it is given on, or of the project it is given on." },
                "project": { "type": ["string", "null"], "description": "The project it is given on." },
                "app": { "type": ["string", "null"], "description": "The application it is given on, or of the environment." },
                "app_name": { "type": ["string", "null"] },
                "environment": { "type": ["string", "null"], "description": "The environment it is given on alone." }
            }),
        ),
    )
    .schema(
        "Organization",
        object(
            &["id", "name", "title", "quotas", "created_at"],
            json!({
                "id": id("org"),
                "name": { "type": "string", "pattern": "^[a-z0-9]([a-z0-9-]{0,38}[a-z0-9])?$" },
                "title": { "type": "string" },
                "quotas": schema("Quotas"),
                "created_at": date()
            }),
        ),
    )
    .schema(
        "Quotas",
        object(
            &["max_apps", "max_projects", "max_members", "max_instances"],
            json!({
                "max_apps": { "type": ["integer", "null"], "description": "The most applications; null: no limit." },
                "max_projects": { "type": ["integer", "null"] },
                "max_members": { "type": ["integer", "null"], "description": "The most people with a role on it or on one of its projects." },
                "max_instances": { "type": ["integer", "null"], "description": "The most instances one environment of its applications may run." }
            }),
        ),
    )
    .schema(
        "OrganizationDetail",
        json!({ "allOf": [
            schema("Organization"),
            object(&["usage", "projects"], json!({
                "usage": object(&["apps", "projects", "members"], json!({
                    "apps": { "type": "integer" },
                    "projects": { "type": "integer" },
                    "members": { "type": "integer" }
                })),
                "projects": list_of("Project")
            }))
        ] }),
    )
    .schema(
        "Project",
        object(
            &["id", "name", "organization", "created_at"],
            json!({
                "id": id("prj"),
                "name": { "type": "string" },
                "organization": { "type": "string", "description": "The name of its organisation." },
                "created_at": date()
            }),
        ),
    )
    .schema(
        "ProjectDetail",
        json!({ "allOf": [
            schema("Project"),
            object(&["apps"], json!({
                "apps": { "type": "array", "items": object(&["id", "name"], json!({
                    "id": id("app"),
                    "name": { "type": "string" }
                })) }
            }))
        ] }),
    )
    .schema(
        "Member",
        object(
            &["user", "email", "name", "role", "given_at", "given_by"],
            json!({
                "user": id("usr"),
                "email": { "type": "string" },
                "name": { "type": "string" },
                "role": { "type": "string", "enum": ["guest", "viewer", "billing", "developer", "operator", "security", "admin", "owner"] },
                "given_at": date(),
                "given_by": { "type": ["string", "null"] }
            }),
        ),
    )
    .schema(
        "Invitation",
        object(
            &["id", "email", "role", "created_at", "created_by", "expires_at"],
            json!({
                "id": { "type": "integer" },
                "email": { "type": "string" },
                "role": { "type": "string", "enum": ["guest", "viewer", "billing", "developer", "operator", "security", "admin", "owner"] },
                "created_at": date(),
                "created_by": { "type": ["string", "null"] },
                "expires_at": date()
            }),
        ),
    )
    .schema(
        "InvitationMade",
        json!({ "allOf": [
            schema("Invitation"),
            object(&["token"], json!({
                "token": { "type": "string", "description": "To pass on to who is invited; shown only now." }
            }))
        ] }),
    )
    .schema(
        "InvitationLook",
        object(
            &["organization", "title", "email", "role", "expires_at", "has_account"],
            json!({
                "organization": { "type": "string" },
                "title": { "type": "string" },
                "email": { "type": "string" },
                "role": { "type": "string", "enum": ["guest", "viewer", "billing", "developer", "operator", "security", "admin", "owner"] },
                "expires_at": date(),
                "has_account": { "type": "boolean", "description": "Whether the address has an account: sign in to accept, or make it." }
            }),
        ),
    )
    .schema(
        "Joined",
        object(
            &["organization", "role", "user"],
            json!({
                "organization": { "type": "string" },
                "role": { "type": "string", "enum": ["guest", "viewer", "billing", "developer", "operator", "security", "admin", "owner"] },
                "user": schema("User")
            }),
        ),
    )
    .schema(
        "Placed",
        object(
            &["app", "organization", "project"],
            json!({
                "app": id("app"),
                "organization": { "type": "string" },
                "project": { "type": "string" }
            }),
        ),
    )
    .schema(
        "UserAccess",
        object(
            &["user", "permissions", "access"],
            json!({
                "user": schema("User"),
                "permissions": { "type": "array", "items": { "type": "string" } },
                "access": { "type": "array", "items": schema("Given") }
            }),
        ),
    )
    .schema(
        "AppAccess",
        object(
            &["user", "email", "name", "role", "environment", "given_at", "given_by"],
            json!({
                "user": id("usr"),
                "email": { "type": "string" },
                "name": { "type": "string" },
                "role": { "type": "string", "enum": ["guest", "viewer", "billing", "developer", "operator", "security", "admin", "owner"] },
                "environment": { "type": ["string", "null"] },
                "given_at": date(),
                "given_by": { "type": ["string", "null"] }
            }),
        ),
    )
    .schema(
        "AppLink",
        object(
            &["app", "name", "since"],
            json!({
                "app": id("app"),
                "name": { "type": "string" },
                "since": date()
            }),
        ),
    )
    .schema(
        "AppNetwork",
        object(
            &["app", "between_apps", "enforced", "service_port", "variable", "reaches", "reached_by", "pending"],
            json!({
                "app": id("app"),
                "between_apps": { "type": "string", "enum": ["open", "restricted"], "description": "`open`: every application reaches every other, the links change nothing. `restricted`: an application reaches only what it was given." },
                "enforced": { "type": "boolean", "description": "Whether the kernel of the server refuses what was not given (hostrix-agent keeps the applications apart); when false, only what each application learns differs." },
                "service_port": { "type": ["integer", "null"], "description": "Where the others reach it, once it has a release." },
                "variable": { "type": "string", "description": "The variable the applications that reach it find it by." },
                "reaches": { "type": "array", "items": schema("AppLink") },
                "reached_by": { "type": "array", "items": schema("AppLink") },
                "pending": { "type": ["string", "null"], "description": "Why the rules of the server do not follow yet, when they do not: the link is kept, and told again at the next change." }
            }),
        ),
    )
    .schema(
        "Roles",
        object(
            &["roles", "permissions"],
            json!({
                "roles": { "type": "array", "items": object(&["role", "permissions"], json!({
                    "role": { "type": "string", "enum": ["guest", "viewer", "billing", "developer", "operator", "security", "admin", "owner"] },
                    "permissions": { "type": "array", "items": { "type": "string" } }
                })) },
                "permissions": { "type": "array", "items": object(&["permission", "resource", "action", "reach", "roles"], json!({
                    "permission": { "type": "string" },
                    "resource": { "type": "string" },
                    "action": { "type": "string", "enum": ["view", "manage", "run", "delete", "lock"] },
                    "reach": { "type": "string", "enum": ["installation", "scoped", "personal"], "description": "Whether a role given on one thing carries it." },
                    "roles": { "type": "array", "items": { "type": "string" } }
                })) }
            }),
        ),
    )
    .schema(
        "Thing",
        json!({
            "type": "object",
            "description": "One thing, by its names: an organisation, a project with its organisation, an application, or an environment with its application.",
            "properties": {
                "organization": { "type": "string" },
                "project": { "type": "string" },
                "app": { "type": "string" },
                "environment": { "type": "string" },
                "gone": { "type": "boolean", "readOnly": true, "description": "It is not there any more." }
            }
        }),
    )
    .schema(
        "ServiceAccount",
        object(
            &["id", "name", "email", "description", "role", "disabled", "created_at", "created_by", "last_used_at", "keys", "trusts"],
            json!({
                "id": id("usr"),
                "name": { "type": "string" },
                "email": { "type": "string", "description": "What roles are given to, as to a person." },
                "description": { "type": "string" },
                "role": { "type": "string", "enum": ["guest", "viewer", "billing", "developer", "operator", "security", "admin", "owner"] },
                "disabled": { "type": "boolean" },
                "created_at": date(),
                "created_by": { "type": ["string", "null"] },
                "last_used_at": { "type": ["string", "null"], "format": "date-time" },
                "keys": { "type": "array", "items": schema("Token"), "description": "Those still valid." },
                "trusts": { "type": "array", "items": schema("Trust") }
            }),
        ),
    )
    .schema(
        "Trust",
        object(
            &["id", "issuer", "subject", "audience", "created_at"],
            json!({
                "id": { "type": "integer" },
                "issuer": { "type": "string", "description": "Who signs the tokens of the program." },
                "subject": { "type": "string", "description": "The program, there; `*` stands for anything." },
                "audience": { "type": "string", "description": "For whom its token is made." },
                "created_at": date()
            }),
        ),
    )
    .schema(
        "AccessRule",
        object(
            &["name", "description", "enabled", "roles", "users", "kinds", "permissions", "on", "never", "networks", "hours", "two_factor", "session_minutes", "created_at", "created_by", "updated_at"],
            {
                let mut fields = access_rule();
                fields["name"] = json!({ "type": "string" });
                fields["created_at"] = date();
                fields["created_by"] = json!({ "type": ["string", "null"] });
                fields["updated_at"] = date();
                fields
            },
        ),
    )
    .schema(
        "Token",
        object(
            &["id", "name", "prefix", "created_at", "last_used_at", "expires_at", "role", "on"],
            json!({
                "role": { "type": ["string", "null"], "description": "The role it does not go beyond." },
                "on": { "oneOf": [schema("Thing"), { "type": "null" }], "description": "The one thing it works on." },
                "id": id("tok"),
                "name": { "type": "string" },
                "prefix": { "type": "string" },
                "created_at": date(),
                "last_used_at": nullable_date(),
                "expires_at": nullable_date()
            }),
        ),
    )
    .schema(
        "CreatedToken",
        json!({ "allOf": [
            schema("Token"),
            object(&["token"], json!({ "token": { "type": "string", "description": "The token, shown only now." } }))
        ]}),
    )
    .schema(
        "ServerKey",
        object(
            &["key", "id", "state", "since", "wraps", "rotates", "ends", "awaited"],
            json!({
                "key": { "type": "string", "enum": ["secrets", "identities", "nodes", "database", "backups"], "description": "What it protects." },
                "id": { "type": "string", "description": "The start of its SHA-256." },
                "state": { "type": "string", "enum": ["active", "next", "retired"], "description": "`next`: it takes the place of the one in use." },
                "since": { "type": ["string", "null"], "format": "date-time", "description": "Since when it is in use, or was replaced." },
                "wraps": { "type": ["integer", "null"], "description": "How many keys it protects." },
                "rotates": { "type": "boolean", "description": "Whether it can be replaced here." },
                "ends": { "type": ["string", "null"], "format": "date-time", "description": "When the authority of the nodes ends; it is replaced by itself a year before." },
                "awaited": { "type": "array", "items": { "type": "string" }, "description": "The nodes and the regions that do not have a certificate of the next authority yet." }
            }),
        ),
    )
    .schema(
        "Vulnerability",
        object(
            &["part", "advisory", "fixed", "since", "waived"],
            json!({
                "part": { "type": "object", "required": ["from", "name", "version"], "properties": {
                    "from": { "type": "string", "enum": ["npm", "cargo", "golang", "pypi"] },
                    "name": { "type": "string" },
                    "version": { "type": "string" }
                } },
                "advisory": { "type": "object", "required": ["id", "aliases", "summary", "rating", "url"], "properties": {
                    "id": { "type": "string", "description": "Like `GHSA-…`, `RUSTSEC-…`." },
                    "aliases": { "type": "array", "items": { "type": "string" }, "description": "Its other names, like `CVE-…`." },
                    "summary": { "type": "string" },
                    "rating": { "type": "string", "enum": ["unknown", "low", "medium", "high", "critical"] },
                    "url": { "type": "string" }
                } },
                "fixed": { "type": ["string", "null"], "description": "The first version after this one without it." },
                "since": { "type": "string", "format": "date-time", "description": "When it was first seen here." },
                "waived": { "oneOf": [schema("VulnerabilityWaiver"), { "type": "null" }] }
            }),
        ),
    )
    .schema(
        "Anomaly",
        object(
            &["id", "kind", "level", "message", "user", "ip", "entries", "at", "state", "incident", "decided_by", "decided_at"],
            json!({
                "id": { "type": "integer" },
                "kind": { "type": "string", "enum": ["guessing", "guessed", "new_place", "odd_hour", "takeover", "many_removed", "new_action"] },
                "level": { "type": "string", "enum": ["info", "warning", "critical"] },
                "message": { "type": "string", "description": "What was seen, and what is usual." },
                "user": { "type": ["string", "null"] },
                "ip": { "type": ["string", "null"] },
                "entries": { "type": "array", "items": { "type": "integer" }, "description": "The entries of the audit log it was read from." },
                "at": { "type": "string", "format": DATE },
                "state": { "type": "string", "enum": ["open", "expected", "incident"] },
                "incident": { "type": ["integer", "null"], "description": "The security incident it is part of." },
                "decided_by": { "type": ["string", "null"] },
                "decided_at": { "type": ["string", "null"], "format": DATE }
            }),
        ),
    )
    .schema(
        "SecurityMeasure",
        object(
            &["id", "measure", "why", "costs", "undone", "state", "asked_at", "expires_at", "decided_by", "decided_at", "outcome"],
            json!({
                "id": { "type": "integer" },
                "measure": { "type": "string", "enum": ["close_sessions", "revoke_tokens", "lock_account"] },
                "why": { "type": "string" },
                "costs": { "type": "string", "description": "What it interrupts." },
                "undone": { "type": "string", "description": "How to come back from it." },
                "state": { "type": "string", "enum": ["asked", "done", "refused", "expired", "obsolete", "undone"] },
                "asked_at": { "type": "string", "format": DATE },
                "expires_at": { "type": "string", "format": DATE, "description": "Until when an answer counts." },
                "decided_by": { "type": ["string", "null"] },
                "decided_at": { "type": ["string", "null"], "format": DATE },
                "outcome": { "type": ["string", "null"] }
            }),
        ),
    )
    .schema(
        "SecurityIncident",
        object(
            &["id", "title", "user", "account", "state", "confidence", "timeline", "measures", "opened_at", "opened_by", "closed_at", "closed_by", "cause"],
            json!({
                "id": { "type": "integer" },
                "title": { "type": "string" },
                "user": { "type": ["string", "null"], "description": "The account it is about." },
                "account": { "type": ["string", "null"], "description": "Its e-mail address." },
                "state": { "type": "string", "enum": ["open", "closed"] },
                "confidence": { "type": ["integer", "null"], "description": "How sure one is that it is an attack, in percent; null: someone opened it." },
                "timeline": { "type": "array", "items": {
                    "type": "object", "required": ["at", "by", "what"],
                    "properties": {
                        "at": { "type": "string", "format": DATE },
                        "by": { "type": ["string", "null"] },
                        "what": { "type": "string" }
                    }
                } },
                "measures": list_of("SecurityMeasure"),
                "opened_at": { "type": "string", "format": DATE },
                "opened_by": { "type": ["string", "null"], "description": "Null: HOSTRIX." },
                "closed_at": { "type": ["string", "null"], "format": DATE },
                "closed_by": { "type": ["string", "null"] },
                "cause": { "type": ["string", "null"], "description": "What it was." }
            }),
        ),
    )
    .schema(
        "ComplianceRule",
        object(
            &["rule", "wanted", "state", "since", "findings"],
            json!({
                "rule": { "type": "string", "enum": ["second_factor", "tokens", "backups", "vulnerabilities", "audit"] },
                "wanted": { "type": "string", "description": "What is asked, for people." },
                "state": { "type": "string", "enum": ["ok", "unknown", "failing"] },
                "since": { "type": ["string", "null"], "format": DATE, "description": "Since when it stands so, as last written; null: it changed since." },
                "findings": { "type": "array", "items": {
                    "type": "object", "required": ["subject", "why", "sure"],
                    "properties": {
                        "subject": { "type": "string" },
                        "why": { "type": "string" },
                        "sure": { "type": "boolean", "description": "False: it is not known." }
                    }
                } }
            }),
        ),
    )
    .schema(
        "VulnerabilityWaiver",
        object(
            &["advisory", "reason", "until", "created_by"],
            json!({
                "advisory": { "type": "string" },
                "reason": { "type": "string" },
                "until": { "type": "string", "format": "date-time" },
                "created_by": nullable("string")
            }),
        ),
    )
    .schema(
        "AppVulnerabilities",
        object(
            &["source", "environments", "waivers"],
            json!({
                "source": { "type": ["string", "null"], "description": "Who is asked; null: nobody (`[security] vulnerabilities`)." },
                "environments": { "type": "array", "items": {
                    "type": "object",
                    "required": ["environment", "build", "parts", "files", "looked_at", "vulnerabilities"],
                    "properties": {
                        "environment": { "type": "string" },
                        "build": { "type": "string" },
                        "parts": { "type": ["integer", "null"], "description": "How many libraries; null: built before they were read." },
                        "files": { "type": "array", "items": { "type": "string" }, "description": "The lock files they were read in." },
                        "looked_at": nullable_date(),
                        "vulnerabilities": { "type": "array", "items": schema("Vulnerability"), "description": "The worst first." }
                    }
                } },
                "waivers": { "type": "array", "items": schema("VulnerabilityWaiver"), "description": "Those over included." }
            }),
        ),
    )
    .schema(
        "VulnerabilityCount",
        object(
            &["app", "name", "looked_at", "counts", "waived"],
            json!({
                "app": { "type": "string" },
                "name": { "type": "string" },
                "looked_at": nullable_date(),
                "counts": { "type": "object", "additionalProperties": { "type": "integer" }, "description": "How many of each rating." },
                "waived": { "type": "integer", "description": "How many it lives with." }
            }),
        ),
    )
    .schema(
        "RotatedKey",
        object(
            &["key", "id", "before", "wrapped", "awaited"],
            json!({
                "key": { "type": "string", "enum": ["secrets", "identities", "nodes"] },
                "id": { "type": "string" },
                "before": { "type": "string" },
                "wrapped": { "type": "integer", "description": "How many keys were wrapped again." },
                "awaited": { "type": "array", "items": { "type": "string" }, "description": "The nodes and the regions still awaited, or left." }
            }),
        ),
    )
    .schema(
        "Pass",
        object(&["url"], json!({ "url": { "type": "string" } })),
    )
    .schema(
        "Exchanged",
        object(
            &["token", "expires_at"],
            json!({
                "token": { "type": "string", "description": "The key, shown only now." },
                "expires_at": nullable_date()
            }),
        ),
    )
    .schema(
        "TotpSetup",
        object(
            &["secret", "uri"],
            json!({
                "secret": { "type": "string", "description": "In base32." },
                "uri": { "type": "string", "description": "An `otpauth://` address, for a QR code." }
            }),
        ),
    )
    .schema(
        "RecoveryCodes",
        object(
            &["recovery_codes"],
            json!({ "recovery_codes": { "type": "array", "items": { "type": "string" } } }),
        ),
    )
    .schema(
        "AuditEntry",
        object(
            &["seq", "at", "actor", "action", "target", "app", "details", "ip", "hash"],
            json!({
                "seq": { "type": "integer" },
                "at": date(),
                "actor": { "type": "object", "description": "`{\"user\": id}`, `{\"system\": name}` or `{\"webhook\": name}`." },
                "action": { "type": "string" },
                "target": nullable("string"),
                "app": nullable("string"),
                "details": {},
                "ip": nullable("string"),
                "hash": { "type": "string", "description": "SHA-256 chained to the previous entry." }
            }),
        ),
    )
    .schema(
        "CollectedEntry",
        object(
            &["id", "cluster", "series", "entry"],
            json!({
                "id": { "type": "integer", "description": "Its number here: `before` pages back with it." },
                "cluster": { "type": "string", "description": "The server of the region." },
                "series": { "type": "integer", "description": "Which log of it: another one starts once it no longer goes on from what was collected." },
                "entry": schema("AuditEntry")
            }),
        ),
    )
    .schema(
        "AuditCollection",
        object(
            &["forward", "key", "regions"],
            json!({
                "forward": { "type": ["object", "null"], "description": "Where the logs are sent; null: they stay here.",
                    "required": ["to", "upto", "waiting", "sent_at", "failing"],
                    "properties": {
                        "to": { "type": "string" },
                        "upto": { "type": "integer", "description": "The last entry of this server that is there." },
                        "waiting": { "type": "integer", "description": "How many of its entries are not yet." },
                        "sent_at": nullable_date(),
                        "failing": { "type": ["array", "null"], "items": { "type": "string" }, "description": "Since when it does not go, and why." }
                    } },
                "key": { "type": ["object", "null"], "description": "The Ed25519 key that signs what is sent.",
                    "required": ["id", "pem"],
                    "properties": { "id": { "type": "string" }, "pem": { "type": "string" } } },
                "regions": { "type": "array", "items": object(
                    &["cluster", "series", "upto", "at"],
                    json!({
                        "cluster": { "type": "string" },
                        "series": { "type": "integer" },
                        "upto": { "type": "integer", "description": "The last entry collected." },
                        "at": date()
                    }),
                ) }
            }),
        ),
    )
    .schema(
        "AuditHead",
        object(
            &["seq", "hash"],
            json!({
                "seq": { "type": "integer", "description": "The number of the last entry (0 when there is none)." },
                "hash": { "type": "string", "description": "Its hash." }
            }),
        ),
    )
    .schema(
        "AuditIntegrity",
        object(
            &["intact", "entries", "head", "copy", "problems"],
            json!({
                "intact": { "type": "boolean", "description": "The log is whole, and still the one that was copied." },
                "entries": { "type": "integer" },
                "head": schema("AuditHead"),
                "copy": {
                    "description": "The copy kept apart from the database; `null` when there is none, or when it could not be checked (`problems` says why).",
                    "oneOf": [
                        { "type": "null" },
                        object(
                            &["entries", "head", "started"],
                            json!({
                                "entries": { "type": "integer" },
                                "head": schema("AuditHead"),
                                "started": { "type": ["string", "null"], "description": "When this copy was started: a copy the log no longer continued is kept aside, and a new one starts." }
                            }),
                        )
                    ]
                },
                "problems": { "type": "array", "items": { "type": "string" } }
            }),
        ),
    )
    .schema(
        "App",
        object(
            &["id", "name", "repository", "branch", "stack", "mode", "auto_deploy", "created_by", "created_at", "updated_at"],
            json!({
                "id": id("app"),
                "name": { "type": "string", "pattern": "^[a-z0-9]([a-z0-9-]{0,38}[a-z0-9])?$" },
                "repository": nullable("string"),
                "branch": { "type": "string" },
                "stack": nullable("string"),
                "mode": { "enum": ["native", "container", null] },
                "auto_deploy": { "type": "boolean" },
                "created_by": nullable("string"),
                "created_at": date(),
                "updated_at": date()
            }),
        ),
    )
    .schema(
        "Environment",
        object(
            &["id", "name", "current_release"],
            json!({ "id": id("env"), "name": { "type": "string" }, "current_release": nullable("string"), "closed": closed_or_not(), "locked_since": nullable_date() }),
        ),
    )
    .schema(
        "Domain",
        object(
            &["id", "hostname", "environment", "verified", "tls", "tls_expires_at", "forwards_to"],
            json!({
                "id": id("dom"),
                "hostname": { "type": "string" },
                "environment": { "type": "string" },
                "verified": { "type": "boolean" },
                "tls": { "type": "string" },
                "tls_expires_at": nullable_date(),
                "forwards_to": { "type": ["string", "null"], "description": "The domain its visitors are sent to; null: it shows the site." }
            }),
        ),
    )
    .schema(
        "AppDetail",
        json!({ "allOf": [
            schema("App"),
            object(&["organization", "project", "image", "files", "environments", "domains"], json!({
                "organization": { "type": ["string", "null"], "description": "Its organisation, when it is in a project." },
                "project": { "type": ["string", "null"] },
                "image": { "oneOf": [schema("AppImage"), { "type": "null" }] },
                "files": { "oneOf": [schema("AppFiles"), { "type": "null" }] },
                "environments": list_of("Environment"),
                "domains": list_of("Domain")
            }))
        ]}),
    )
    .schema(
        "ReleaseSummary",
        object(
            &["id", "version", "build", "created_at", "current", "config", "digest", "reversible", "blocked"],
            json!({
                "id": { "type": "string" },
                "version": { "type": "integer" },
                "build": { "type": "string" },
                "created_at": { "type": "string", "format": "date-time" },
                "current": { "type": "boolean", "description": "Whether it is the release running." },
                "config": { "type": ["object", "null"], "description": "The configuration frozen with it; null for releases made before configurations were frozen." },
                "digest": { "type": ["string", "null"], "description": "The SHA-256 of the configuration." },
                "reversible": { "type": "boolean", "description": "Whether the release before it can still be gone back to: false once it made a destructive migration." },
                "blocked": { "type": ["string", "null"], "description": "Why it can no longer be gone back to from the release running (the destructive migrations it does not know); null when it can." }
            }),
        ),
    )
    .schema(
        "DomainVerification",
        object(
            &["hostname", "verified", "expected", "found", "hint"],
            json!({
                "hostname": { "type": "string" },
                "verified": { "type": "boolean", "description": "Whether every address it resolves to is the server's." },
                "expected": { "type": "array", "items": { "type": "string" }, "description": "The addresses of the server." },
                "found": { "type": "array", "items": { "type": "string" }, "description": "The addresses it resolves to." },
                "hint": { "type": ["string", "null"], "description": "The record to set, when it is not verified." }
            }),
        ),
    )
    .schema(
        "DomainChecked",
        object(
            &["domain", "verification"],
            json!({
                "domain": schema("Domain"),
                "verification": { "oneOf": [schema("DomainVerification"), { "type": "null" }], "description": "Null when the addresses of the server are unknown." }
            }),
        ),
    )
    .schema(
        "Delivery",
        object(
            &["at", "channel", "notification", "error"],
            json!({
                "at": { "type": "string", "format": "date-time" },
                "channel": { "type": "string" },
                "notification": object(&["at", "severity", "title", "message", "app", "app_name", "server"], json!({
                    "at": { "type": "string", "format": "date-time" },
                    "severity": { "type": "string", "enum": ["info", "warning", "critical"] },
                    "title": { "type": "string" },
                    "message": { "type": "string" },
                    "app": { "type": ["string", "null"] },
                    "app_name": { "type": ["string", "null"] },
                    "server": { "type": "string" }
                })),
                "error": { "type": ["string", "null"], "description": "Why it failed, after three tries." }
            }),
        ),
    )
    .schema(
        "Status",
        object(
            &["at", "level", "checks"],
            json!({
                "at": { "type": "string", "format": "date-time" },
                "level": { "type": "string", "enum": ["ok", "warning", "critical"], "description": "The worst of the checks." },
                "checks": { "type": "array", "items": object(&["subject", "fault", "symptom", "app", "level", "message", "since"], json!({
                    "subject": { "type": "string", "description": "app <name>, requests <name>, memory <name>, artifact <name>, certificate <domain>, node <name>, plugin <name>, proxy, backups, disk, memory, processors, integrity" },
                    "fault": { "type": "string", "enum": ["process", "http", "tcp", "memory", "cpu", "disk", "proxy", "certificate", "backup", "corruption", "node"], "description": "What kind of trouble it looks for, or found." },
                    "symptom": { "type": ["string", "null"], "description": "What exactly is seen (crash_loop, stopped, no_connection, not_routed…); null when it is fine." },
                    "since": { "type": "string", "format": "date-time", "description": "Since when it is at this level, as far as the server saw." },
                    "app": { "type": ["string", "null"] },
                    "level": { "type": "string", "enum": ["ok", "warning", "critical"] },
                    "message": { "type": "string" }
                })) }
            }),
        ),
    )
    .schema(
        "Incident",
        object(
            &["id", "subject", "app", "node", "fault", "symptom", "level", "message", "confidence", "times", "started_at", "ended_at", "lasted_secs", "how", "outcome", "taken_by", "taken_by_name", "taken_at"],
            json!({
                "id": { "type": "integer" },
                "subject": { "type": "string", "description": "What was wrong, as in the status (app <name>…)." },
                "app": { "type": ["string", "null"] },
                "node": { "type": "string" },
                "fault": { "type": "string" },
                "symptom": { "type": "string", "description": "What was seen first." },
                "level": { "type": "string", "enum": ["warning", "critical"], "description": "As bad as it got." },
                "message": { "type": "string" },
                "confidence": { "type": "integer", "description": "How sure the diagnosis was, in percent." },
                "times": { "type": "integer", "description": "How many times it came back before it was over." },
                "started_at": { "type": "string", "format": "date-time" },
                "ended_at": { "type": ["string", "null"], "format": "date-time" },
                "lasted_secs": { "type": ["integer", "null"], "description": "How long it took to end." },
                "how": { "type": ["string", "null"], "enum": ["repair", "deployment", "by_itself", "gone", null], "description": "How it ended." },
                "outcome": { "type": ["string", "null"], "description": "What ended it, in words." },
                "taken_by": { "type": ["string", "null"], "description": "Who sees to it." },
                "taken_by_name": { "type": ["string", "null"] },
                "taken_at": nullable_date()
            }),
        ),
    )
    .schema(
        "Approval",
        object(
            &["kind", "id", "action", "order", "subject", "app", "why", "evidence", "confidence", "risk", "monthly_cost", "currency", "rollback", "asked_at", "expires_at", "answer", "conditions"],
            json!({
                "kind": { "type": "string", "enum": ["repair", "recommendation", "measure"] },
                "id": { "type": "integer" },
                "action": { "type": "string", "description": "What approving does: `restart`, `scale`, `lock_account`…" },
                "order": { "type": ["object", "null"], "description": "Of a recommendation: its `action`." },
                "subject": { "type": "string" },
                "app": { "type": ["string", "null"] },
                "why": { "type": "string" },
                "evidence": { "type": "array", "items": { "type": "string" } },
                "confidence": { "type": ["integer", "null"], "description": "How sure it is, in percent." },
                "risk": { "type": "string", "enum": ["safe", "interrupts", "discards", "destroys"] },
                "monthly_cost": { "type": ["integer", "null"], "description": "What it changes to what is paid a month, in millionths of the currency, at most." },
                "currency": { "type": ["string", "null"] },
                "rollback": { "type": ["string", "null"], "description": "How to go back." },
                "asked_at": date(),
                "expires_at": date(),
                "answer": { "type": "string", "description": "Where to answer: a `POST` with `decision` (`approve` or `refuse`), and `conditions` as they are here when there are some." },
                "conditions": { "type": ["string", "null"] }
            }),
        ),
    )
    .schema(
        "IncidentDetail",
        json!({ "allOf": [
            schema("Incident"),
            object(&["suggested", "timeline", "metrics", "logs", "repairs", "notes"], json!({
                "suggested": { "type": "array", "items": { "type": "string" }, "description": "The repairs the diagnosis suggested." },
                "timeline": { "type": "array", "items": object(&["at", "level", "message"], json!({
                    "at": { "type": "string", "format": "date-time" },
                    "level": { "type": "string" },
                    "message": { "type": "string" }
                })) },
                "metrics": { "type": ["object", "null"], "description": "The server when it began, and the application over the quarter of an hour before." },
                "logs": { "type": "array", "items": { "type": "string" }, "description": "The last lines of the application when it began." },
                "repairs": list_of("Repair"),
                "notes": { "type": "array", "description": "What was done and said of it, the oldest first.", "items": object(&["at", "by", "by_name", "kind", "text"], json!({
                    "at": date(),
                    "by": { "type": "string" },
                    "by_name": { "type": ["string", "null"], "description": "Null: the account is gone." },
                    "kind": { "type": "string", "enum": ["take", "release", "note"] },
                    "text": { "type": "string" }
                })) }
            }))
        ]}),
    )
    .schema(
        "Repair",
        object(
            &["id", "subject", "app", "fault", "symptom", "since", "confidence", "evidence", "action", "risk", "needs", "state", "created_at", "decided_by", "started_at", "ended_at", "outcome"],
            json!({
                "id": { "type": "integer" },
                "subject": { "type": "string", "description": "What was wrong, as in the status (app <name>…)." },
                "app": { "type": ["string", "null"] },
                "fault": { "type": "string" },
                "symptom": { "type": "string" },
                "since": { "type": "string", "format": "date-time" },
                "confidence": { "type": "integer", "description": "How sure the diagnosis was, in percent." },
                "evidence": { "type": "array", "items": { "type": "string" } },
                "action": { "type": "string", "enum": ["restore_routes", "renew", "back_up", "restart", "roll_back", "rebuild", "quarantine", "clean_up", "restore_database"] },
                "risk": { "type": ["string", "null"], "enum": ["safe", "interrupts", "discards", "destroys", null], "description": "What it may cost; destroys: data, never without a person." },
                "needs": { "type": ["string", "null"], "description": "The permission to answer it." },
                "state": { "type": "string", "enum": ["asked", "running", "done", "failed", "impossible", "refused", "expired", "obsolete"] },
                "created_at": { "type": "string", "format": "date-time" },
                "decided_by": { "type": ["string", "null"], "description": "Who answered; null: HOSTRIX by itself, or nobody yet." },
                "started_at": { "type": ["string", "null"], "format": "date-time" },
                "ended_at": { "type": ["string", "null"], "format": "date-time" },
                "outcome": { "type": ["string", "null"], "description": "What it did, or why it could not." }
            }),
        ),
    )
    .schema(
        "Execution",
        object(
            &["id", "source", "name", "path", "state", "attempts", "max_attempts", "timeout_secs", "created_at", "due_at", "started_at", "finished_at", "status", "error"],
            json!({
                "id": id("exe"),
                "source": { "type": "string", "enum": ["asked", "queue", "event", "schedule", "workflow", "step"], "description": "What started it." },
                "name": { "type": "string", "description": "The queue, the event, the schedule or the workflow; the path of one asked for." },
                "step": { "type": "string", "description": "Of a workflow." },
                "path": { "type": "string", "description": "What is called; nothing for a workflow." },
                "state": { "type": "string", "enum": ["waiting", "running", "succeeded", "failed", "cancelled"] },
                "attempts": { "type": "integer" },
                "max_attempts": { "type": "integer" },
                "timeout_secs": { "type": "integer" },
                "created_at": date(),
                "due_at": nullable_date(),
                "started_at": nullable_date(),
                "finished_at": nullable_date(),
                "status": { "type": ["integer", "null"], "description": "Of the last answer." },
                "error": { "type": ["string", "null"], "description": "Why the last attempt failed." }
            }),
        ),
    )
    .schema(
        "ExecutionStep",
        object(
            &["id", "source", "name", "path", "state", "attempts", "max_attempts", "timeout_secs", "created_at", "due_at", "started_at", "finished_at", "status", "error", "content_type", "payload", "answer"],
            json!({
                "id": id("exe"),
                "source": { "type": "string", "enum": ["asked", "queue", "event", "schedule", "workflow", "step"], "description": "What started it." },
                "name": { "type": "string", "description": "The queue, the event, the schedule or the workflow; the path of one asked for." },
                "step": { "type": "string", "description": "Of a workflow." },
                "path": { "type": "string", "description": "What is called; nothing for a workflow." },
                "state": { "type": "string", "enum": ["waiting", "running", "succeeded", "failed", "cancelled"] },
                "attempts": { "type": "integer" },
                "max_attempts": { "type": "integer" },
                "timeout_secs": { "type": "integer" },
                "created_at": date(),
                "due_at": nullable_date(),
                "started_at": nullable_date(),
                "finished_at": nullable_date(),
                "status": { "type": ["integer", "null"], "description": "Of the last answer." },
                "error": { "type": ["string", "null"], "description": "Why the last attempt failed." },
                "content_type": { "type": "string" },
                "payload": { "type": "string", "description": "What was sent." },
                "answer": { "type": ["string", "null"], "description": "The last answer, 256 KiB at most." }
            }),
        ),
    )
    .schema(
        "WholeExecution",
        object(
            &["id", "source", "name", "path", "state", "attempts", "max_attempts", "timeout_secs", "created_at", "due_at", "started_at", "finished_at", "status", "error", "content_type", "payload", "answer", "steps"],
            json!({
                "id": id("exe"),
                "source": { "type": "string", "enum": ["asked", "queue", "event", "schedule", "workflow", "step"], "description": "What started it." },
                "name": { "type": "string", "description": "The queue, the event, the schedule or the workflow; the path of one asked for." },
                "step": { "type": "string", "description": "Of a workflow." },
                "path": { "type": "string", "description": "What is called; nothing for a workflow." },
                "state": { "type": "string", "enum": ["waiting", "running", "succeeded", "failed", "cancelled"] },
                "attempts": { "type": "integer" },
                "max_attempts": { "type": "integer" },
                "timeout_secs": { "type": "integer" },
                "created_at": date(),
                "due_at": nullable_date(),
                "started_at": nullable_date(),
                "finished_at": nullable_date(),
                "status": { "type": ["integer", "null"], "description": "Of the last answer." },
                "error": { "type": ["string", "null"], "description": "Why the last attempt failed." },
                "content_type": { "type": "string" },
                "payload": { "type": "string", "description": "What was sent." },
                "answer": { "type": ["string", "null"], "description": "The last answer, 256 KiB at most." },
                "steps": list_of("ExecutionStep")
            }),
        ),
    )
    .schema(
        "Triggers",
        object(
            &["queues", "triggers", "workflows"],
            json!({
                "queues": { "type": "object", "description": "By name.", "additionalProperties": object(&["path", "waiting", "running"], json!({
                    "path": { "type": "string" },
                    "concurrency": { "type": "integer" },
                    "attempts": { "type": "integer" },
                    "timeout_secs": { "type": "integer" },
                    "backoff_secs": { "type": "integer" },
                    "waiting": { "type": "integer", "description": "The messages that wait, those to be tried again too." },
                    "running": { "type": "integer" }
                })) },
                "triggers": { "type": "array", "items": object(&["path"], json!({
                    "event": { "type": "string" },
                    "schedule": { "type": "string", "description": "A cron expression, in UTC." },
                    "path": { "type": "string", "description": "Empty when a command is run instead." },
                    "command": { "type": "string", "description": "The command run in an instance of its own, with what is in production." },
                    "attempts": { "type": "integer" },
                    "timeout_secs": { "type": "integer" },
                    "backoff_secs": { "type": "integer" }
                })) },
                "workflows": { "type": "object", "description": "By name.", "additionalProperties": object(&["steps"], json!({
                    "steps": { "type": "array", "items": object(&["name", "path"], json!({
                        "name": { "type": "string" },
                        "path": { "type": "string" },
                        "after": { "type": "array", "items": { "type": "string" } },
                        "attempts": { "type": "integer" },
                    "timeout_secs": { "type": "integer" },
                    "backoff_secs": { "type": "integer" }
                    })) }
                })) }
            }),
        ),
    )
    .schema(
        "HostMetrics",
        object(
            &["latest", "points"],
            json!({
                "latest": { "description": "The last sample; null before the first.", "oneOf": [schema("HostSample"), { "type": "null" }] },
                "points": list_of("HostSample")
            }),
        ),
    )
    .schema(
        "HostSample",
        object(
            &["at", "cpu_percent", "load", "memory_used", "memory_total", "swap_used", "swap_total", "disk_used", "disk_total", "net_rx_per_sec", "net_tx_per_sec"],
            json!({
                "at": { "type": "string", "format": "date-time" },
                "cpu_percent": { "type": "number", "description": "Of all the CPUs." },
                "load": { "type": "array", "items": { "type": "number" }, "description": "Over 1, 5 and 15 minutes." },
                "memory_used": { "type": "integer" },
                "memory_total": { "type": "integer" },
                "swap_used": { "type": "integer" },
                "swap_total": { "type": "integer" },
                "disk_used": { "type": "integer", "description": "The disk of the data." },
                "disk_total": { "type": "integer" },
                "net_rx_per_sec": { "type": "integer" },
                "net_tx_per_sec": { "type": "integer" }
            }),
        ),
    )
    .schema(
        "AppMetrics",
        object(
            &["latest", "points"],
            json!({
                "latest": { "description": "The last sample; null while nothing runs.", "oneOf": [schema("AppSample"), { "type": "null" }] },
                "points": list_of("AppSample")
            }),
        ),
    )
    .schema(
        "AppSample",
        object(
            &["at", "instances", "cpu_percent", "memory_bytes", "disk_bytes", "net_rx_per_sec", "net_tx_per_sec"],
            json!({
                "at": { "type": "string", "format": "date-time" },
                "instances": { "type": "integer", "description": "Its live instances." },
                "cpu_percent": { "type": "number", "description": "Of one CPU (200: two busy)." },
                "memory_bytes": { "type": "integer" },
                "disk_bytes": { "type": "integer", "description": "Its volumes." },
                "net_rx_per_sec": { "type": ["integer", "null"], "description": "Its containers; null for processes." },
                "net_tx_per_sec": { "type": ["integer", "null"] }
            }),
        ),
    )
    .schema(
        "AppTraffic",
        object(
            &["latest", "window", "points"],
            json!({
                "latest": { "description": "The last sample; null until the proxy has had a request for the application.", "oneOf": [schema("TrafficPoint"), { "type": "null" }] },
                "window": { "description": "The whole window as one; null when nothing was sampled in it.", "oneOf": [schema("TrafficPoint"), { "type": "null" }] },
                "points": list_of("TrafficPoint")
            }),
        ),
    )
    .schema(
        "AppUsage",
        object(
            &["by", "since", "until", "total", "points"],
            json!({
                "by": { "type": "string", "enum": ["hour", "day"] },
                "since": { "type": "string", "format": "date-time", "description": "From when (included)." },
                "until": { "type": "string", "format": "date-time", "description": "Until when (excluded): the end of the hour under way." },
                "total": { "description": "Everything as one; null when nothing was kept.", "oneOf": [schema("UsagePoint"), { "type": "null" }] },
                "points": { "type": "array", "items": schema("UsagePoint"), "description": "The hours or the days something was kept of, the oldest first." }
            }),
        ),
    )
    .schema(
        "Report",
        object(
            &["days", "since", "until", "usage_kept", "recovery", "apps", "incidents"],
            json!({
                "days": { "type": "integer" },
                "since": { "type": "string", "format": "date-time" },
                "until": { "type": "string", "format": "date-time" },
                "usage_kept": { "type": "boolean", "description": "Whether the hours of use are kept on this server." },
                "apps": { "type": "array", "items": object(
                    &["app", "usage", "incidents", "critical", "incident_secs", "recovery"],
                    json!({
                        "app": { "type": "string" },
                        "usage": { "description": "Everything it used, as one; null when nothing was kept.", "oneOf": [schema("UsagePoint"), { "type": "null" }] },
                        "incidents": { "type": "integer", "description": "Its incidents going on in the period." },
                        "critical": { "type": "integer" },
                        "incident_secs": { "type": "integer", "description": "How long they lasted within the period." },
                        "recovery": { "description": "What would be lost, and how long it would take to be back; null without a backup destination.", "oneOf": [schema("Recovery"), { "type": "null" }] }
                    }),
                ) },
                "recovery": { "description": "The same of the server, for who sees the whole installation.", "oneOf": [schema("Recovery"), { "type": "null" }] },
                "incidents": { "type": "array", "items": object(
                    &["id", "subject", "app", "level", "fault", "message", "started_at", "ended_at", "secs", "how"],
                    json!({
                        "id": { "type": "integer" },
                        "subject": { "type": "string" },
                        "app": { "type": ["string", "null"], "description": "The application it was about; null: the server." },
                        "level": { "type": "string" },
                        "fault": { "type": "string" },
                        "message": { "type": "string" },
                        "started_at": { "type": "string", "format": "date-time" },
                        "ended_at": { "type": ["string", "null"], "format": "date-time" },
                        "secs": { "type": "integer", "description": "How long it lasted within the period." },
                        "how": { "type": ["string", "null"], "description": "How it ended." }
                    }),
                ) }
            }),
        ),
    )
    .schema(
        "Allocation",
        object(
            &["instances", "memory_mib", "cpu_millis"],
            json!({
                "instances": { "type": "integer", "description": "How many instances." },
                "memory_mib": { "type": ["integer", "null"], "description": "The memory of an instance, in MiB; null: no limit." },
                "cpu_millis": { "type": ["integer", "null"], "description": "Thousandths of a CPU for an instance; null: no limit." }
            }),
        ),
    )
    .schema(
        "AdviceChange",
        object(
            &["setting", "finding", "current", "proposed", "why"],
            json!({
                "setting": { "type": "string", "enum": ["memory_mib", "cpu_millis", "instances"] },
                "finding": { "type": "string", "enum": ["over_allocated", "tight"], "description": "Given much more than it took (lowering is proposed), or nearly reached (raising is proposed)." },
                "current": { "type": "integer" },
                "proposed": { "type": "integer" },
                "why": { "type": "string", "description": "The reason, for people to read." }
            }),
        ),
    )
    .schema(
        "EnvironmentAdvice",
        object(
            &[
                "app", "environment", "days", "since", "until", "autoscaled", "id", "enough", "note", "over_allocated",
                "observed", "current", "proposed", "changes", "saving",
            ],
            json!({
                "app": { "type": "string" },
                "environment": { "type": "string" },
                "days": { "type": "integer" },
                "since": { "type": "string", "format": "date-time" },
                "until": { "type": "string", "format": "date-time" },
                "autoscaled": { "type": "boolean", "description": "Whether it scales by itself: its instances are then left to that." },
                "id": { "type": "string", "description": "What names this advice when it is applied: what the environment is given and what is proposed, as `3x1024m/1000c>3x192m/350c` (`-`: no limit)." },
                "enough": { "type": "boolean", "description": "Whether enough hours were measured to advise anything." },
                "note": { "type": ["string", "null"], "description": "Why nothing is advised, when nothing is." },
                "over_allocated": { "type": "boolean", "description": "Whether it is given more than it needs somewhere." },
                "observed": object(
                    &["hours", "samples", "instances_max", "memory_peak_mib", "memory_avg_mib", "cpu_peak_millis", "cpu_avg_millis"],
                    json!({
                        "hours": { "type": "integer", "description": "The hours something was measured in." },
                        "samples": { "type": "integer" },
                        "instances_max": { "type": "integer" },
                        "memory_peak_mib": { "type": "integer", "description": "The highest memory of one instance, rounded up." },
                        "memory_avg_mib": { "type": "integer", "description": "The memory of an instance, on average." },
                        "cpu_peak_millis": { "type": "integer", "description": "The highest CPU of one instance, in thousandths of a CPU." },
                        "cpu_avg_millis": { "type": "integer" }
                    }),
                ),
                "current": schema("Allocation"),
                "proposed": schema("Allocation"),
                "changes": { "type": "array", "items": schema("AdviceChange"), "description": "None when it fits." },
                "saving": object(
                    &["memory_mib", "cpu_millis"],
                    json!({
                        "memory_mib": { "type": "integer", "description": "What the changes free on the server, every instance counted; negative: what they take." },
                        "cpu_millis": { "type": "integer" }
                    }),
                )
            }),
        ),
    )
    .schema(
        "Recommendation",
        object(
            &[
                "id", "kind", "subject", "app", "environment", "organization", "cause", "evidence", "confidence", "action",
                "conditions", "risk", "monthly_cost", "currency", "rollback", "needs", "answerable", "state", "created_at",
                "updated_at", "expires_at", "decided_by", "decided_at", "note", "ended_at", "outcome", "result",
                "result_note", "judged_at",
            ],
            json!({
                "id": { "type": "integer" },
                "kind": { "type": "string", "description": "`oversized` (given more than it takes), `tight` (it nearly reached its limit), `growth` (it will), `placement` (its instances are not where they should be), `cost` (a day that cost far more than usual), `recurring` (what goes wrong again and again), `unused` (kept, and used by nobody), `capacity` (this server will be full)." },
                "subject": { "type": "string", "description": "What it is about: `shop, production`." },
                "app": { "type": ["string", "null"] },
                "environment": { "type": ["string", "null"] },
                "organization": { "type": ["string", "null"] },
                "cause": { "type": "string", "description": "Why it is recommended." },
                "evidence": { "type": "array", "items": { "type": "string" }, "description": "What was measured." },
                "confidence": { "type": "integer", "description": "How sure it is, in percent." },
                "action": { "type": ["object", "null"], "description": "What approving does: `{do: \"scale\", instances, memory_mib, cpu_millis}` (null: unchanged), `{do: \"restart\"}` (placed again), or `{do: \"look\"}`: nothing, a person takes it up." },
                "conditions": { "type": "string", "description": "What it holds for: sent back to approve it." },
                "risk": { "type": "string", "description": "`safe` or `interrupts`." },
                "monthly_cost": { "type": ["integer", "null"], "description": "What it changes to what is paid a month, in millionths of the currency, at most; negative: less. For a day that cost too much, what it comes to over a month. Null: there is no price." },
                "currency": { "type": ["string", "null"] },
                "rollback": { "type": "string", "description": "How to go back." },
                "needs": { "type": "string", "description": "The permission it takes to answer." },
                "answerable": { "type": "boolean", "description": "Whether the caller may answer it now." },
                "state": { "type": "string", "enum": ["open", "applying", "done", "failed", "refused", "expired", "obsolete"] },
                "created_at": date(),
                "updated_at": date(),
                "expires_at": date(),
                "decided_by": { "type": ["string", "null"] },
                "decided_at": nullable_date(),
                "note": { "type": ["string", "null"], "description": "What who answered said." },
                "ended_at": nullable_date(),
                "outcome": { "type": ["string", "null"], "description": "How it ended." },
                "result": { "type": ["string", "null"], "description": "What it gave, looked at a day later or more: `held`, `not_held`, `unknown`; null: not yet, or it was not applied." },
                "result_note": { "type": ["string", "null"] },
                "judged_at": nullable_date()
            }),
        ),
    )
    .schema(
        "Outlook",
        object(
            &["setting", "limit", "days", "trend", "grows", "in_30_days", "reaches_limit_on"],
            json!({
                "setting": { "type": "string", "enum": ["memory_mib", "cpu_millis"], "description": "Of one instance." },
                "limit": { "type": ["integer", "null"], "description": "What an instance may take; null: no limit." },
                "days": { "type": "array", "description": "The highest of each whole day, the oldest first, 30 at most.", "items": object(&["day", "peak"], json!({
                    "day": date(),
                    "peak": { "type": "integer" }
                })) },
                "trend": { "type": ["object", "null"], "description": "The median of what it gains between two days, all of them compared; null under 7 days.", "properties": {
                    "days": { "type": "integer" },
                    "level": { "type": "integer", "description": "Where it is." },
                    "per_day_micros": { "type": "integer", "description": "What it takes more each day, in millionths." },
                    "spread": { "type": "integer", "description": "How far the days are from it." },
                    "rising": { "type": "integer", "description": "Of the days compared two by two, how many went up, in percent." },
                    "span": { "type": "integer", "description": "From the first to the last, in days." }
                } },
                "grows": { "type": "boolean", "description": "Whether it really goes up, more than the days differ." },
                "in_30_days": { "type": ["integer", "null"] },
                "reaches_limit_on": nullable_date()
            }),
        ),
    )
    .schema(
        "Fits",
        object(
            &["fits", "nodes", "refused", "more"],
            json!({
                "fits": { "type": "boolean" },
                "nodes": { "type": "object", "additionalProperties": { "type": "integer" }, "description": "Where they would go; `this-server` without a cluster." },
                "refused": { "type": "array", "items": { "type": "string" }, "description": "Why they could not." },
                "more": { "type": "integer", "description": "How many more like these would go in after, 1000 at most." }
            }),
        ),
    )
    .schema(
        "Estimate",
        object(
            &["given", "wanted", "currency", "measured", "now", "then", "room"],
            json!({
                "given": { "oneOf": [schema("Allocation"), { "type": "null" }], "description": "Null: nothing runs." },
                "wanted": schema("Allocation"),
                "currency": { "type": ["string", "null"], "description": "Null: there is no price." },
                "measured": { "type": "boolean", "description": "Whether what it takes was measured for a day or more." },
                "now": { "type": ["object", "null"], "properties": {
                    "usual": { "type": ["integer", "null"] },
                    "most": { "type": ["integer", "null"] }
                } },
                "then": object(&["usual", "most"], json!({
                    "usual": { "type": ["integer", "null"], "description": "A month, in millionths of the currency, if it goes on taking what it takes; null: not measured." },
                    "most": { "type": ["integer", "null"], "description": "If it takes all it may, all month; null: it has no limit." }
                })),
                "room": { "oneOf": [schema("Fits"), { "type": "null" }] }
            }),
        ),
    )
    .schema(
        "Simulated",
        object(
            &["moved", "placed", "left"],
            json!({
                "moved": { "type": "array", "description": "What ran on what is lost, the ones with no place first.", "items": object(&["name", "instances", "kept", "to", "refused"], json!({
                    "name": { "type": "string" },
                    "instances": { "type": "integer", "description": "How many were there." },
                    "kept": { "type": "integer", "description": "How many go on running elsewhere." },
                    "to": { "type": "object", "additionalProperties": { "type": "integer" } },
                    "refused": { "type": "array", "items": { "type": "string" } }
                })) },
                "placed": { "oneOf": [schema("Fits"), { "type": "null" }] },
                "left": { "type": "array", "description": "What is left then, by node.", "items": object(&["name", "takes", "memory_mib", "cpu_millis"], json!({
                    "name": { "type": "string" },
                    "takes": { "type": "boolean", "description": "Whether it takes anything new." },
                    "memory_mib": { "type": "integer" },
                    "cpu_millis": { "type": "integer" }
                })) }
            }),
        ),
    )
    .schema(
        "AdviceOverview",
        object(
            &["days", "advised", "memory_mib", "cpu_millis"],
            json!({
                "days": { "type": "integer" },
                "advised": { "type": "array", "items": schema("EnvironmentAdvice") },
                "memory_mib": { "type": "integer", "description": "What lowering frees over the environments given too much, in MiB." },
                "cpu_millis": { "type": "integer", "description": "The same, in thousandths of a CPU." }
            }),
        ),
    )
    .schema(
        "AdviceApplied",
        object(
            &["advice", "scale"],
            json!({
                "advice": { "type": "string", "description": "The advice applied." },
                "scale": schema("Scale")
            }),
        ),
    )
    .schema(
        "UsagePoint",
        object(
            &[
                "at", "hours", "samples", "instances_avg", "instances_max", "cpu_percent_avg", "cpu_percent_max",
                "memory_bytes_avg", "memory_bytes_max", "disk_bytes", "net_rx_bytes", "net_tx_bytes", "requests",
                "errors", "unanswered", "availability_percent", "p50_ms", "p95_ms", "p99_ms",
            ],
            json!({
                "at": { "type": "string", "format": "date-time", "description": "When it starts." },
                "hours": { "type": "integer", "description": "The hours of it something was kept of." },
                "samples": { "type": "integer", "description": "How many times its instances were measured (every 15 seconds while some run)." },
                "instances_avg": { "type": "number", "description": "Its live instances, on average over the measures." },
                "instances_max": { "type": "integer" },
                "cpu_percent_avg": { "type": "number", "description": "Of one CPU (200: two busy), on average over the measures." },
                "cpu_percent_max": { "type": "number", "description": "The highest measured." },
                "memory_bytes_avg": { "type": "integer" },
                "memory_bytes_max": { "type": "integer" },
                "disk_bytes": { "type": "integer", "description": "Its volumes, at the last measure." },
                "net_rx_bytes": { "type": "integer", "description": "The bytes its containers received; 0 for processes." },
                "net_tx_bytes": { "type": "integer", "description": "The bytes its containers sent." },
                "requests": { "type": "integer", "description": "The requests the proxy counted for it." },
                "errors": { "type": "integer", "description": "Those answered 5xx, or not answered." },
                "unanswered": { "type": "integer", "description": "Among the errors, those no instance answered." },
                "availability_percent": { "type": ["number", "null"], "description": "The share of requests that did not fail; null without requests." },
                "p50_ms": { "type": ["integer", "null"], "description": "As in TrafficPoint; null without requests." },
                "p95_ms": { "type": ["integer", "null"] },
                "p99_ms": { "type": ["integer", "null"] }
            }),
        ),
    )
    .schema(
        "TrafficPoint",
        object(
            &[
                "at", "seconds", "requests", "requests_per_sec", "by_class", "errors", "unanswered",
                "error_percent", "availability_percent", "p50_ms", "p95_ms", "p99_ms", "under_way", "upgraded",
            ],
            json!({
                "at": { "type": "string", "format": "date-time", "description": "When it ends." },
                "seconds": { "type": "number", "description": "The seconds it covers." },
                "requests": { "type": "integer", "description": "The requests answered, or failed." },
                "requests_per_sec": { "type": "number" },
                "by_class": { "type": "array", "items": { "type": "integer" }, "minItems": 5, "maxItems": 5, "description": "Those answered 1xx, 2xx, 3xx, 4xx and 5xx, in that order." },
                "errors": { "type": "integer", "description": "Those answered 5xx, or not answered." },
                "unanswered": { "type": "integer", "description": "Among the errors, those no instance answered: none running, none reached, none in time." },
                "error_percent": { "type": ["number", "null"], "description": "The share of errors; null without requests." },
                "availability_percent": { "type": ["number", "null"], "description": "The share of requests that did not fail; null without requests." },
                "p50_ms": { "type": ["integer", "null"], "description": "Half the requests had the headers of their answer within this many milliseconds: the upper bound of the bucket it falls in (5, 10, 25, 50, 100, 200, 300, 500, 750, 1000, 1500, 2000, 3000, 5000, 7500, 10000), 10001 past the last; null without requests." },
                "p95_ms": { "type": ["integer", "null"], "description": "The same for 95 requests in 100." },
                "p99_ms": { "type": ["integer", "null"], "description": "The same for 99 requests in 100." },
                "under_way": { "type": "integer", "description": "The requests under way at its end (the most at once, over several samples)." },
                "upgraded": { "type": "integer", "description": "The upgraded connections (WebSockets) open at its end (the most at once, over several samples)." }
            }),
        ),
    )
    .schema(
        "Span",
        object(
            &[
                "trace_id", "span_id", "parent_span_id", "method", "host", "path", "status", "unanswered",
                "started_at", "took_ms", "upstream", "request_id",
            ],
            json!({
                "trace_id": { "type": "string", "description": "The trace: 32 hexadecimal digits." },
                "span_id": { "type": "string", "description": "The span of the proxy: what the application received as its parent." },
                "parent_span_id": { "type": ["string", "null"], "description": "The span of who sent the request, when it came with a trace." },
                "method": { "type": "string" },
                "host": { "type": "string" },
                "path": { "type": "string", "description": "Without what follows `?`." },
                "status": { "type": "integer" },
                "unanswered": { "type": "boolean", "description": "No instance answered: the proxy made the answer." },
                "started_at": { "type": "string", "format": "date-time" },
                "took_ms": { "type": "number", "description": "Until the answer started." },
                "upstream": { "type": ["string", "null"], "description": "The instance that answered." },
                "request_id": { "type": ["string", "null"], "description": "Its `X-Request-Id`." }
            }),
        ),
    )
    .schema(
        "Trace",
        object(
            &["trace_id", "spans", "logs"],
            json!({
                "trace_id": { "type": "string" },
                "spans": { "type": "array", "items": schema("Span"), "description": "The oldest first." },
                "logs": { "type": "array", "items": schema("LogLine"), "description": "The lines that name the trace or one of its requests, in order." }
            }),
        ),
    )
    .schema(
        "LogLine",
        object(
            &["seq", "at", "instance", "line"],
            json!({
                "seq": { "type": "integer", "description": "Its number in the log of the application, from 1." },
                "at": { "type": "string", "format": "date-time" },
                "instance": { "type": ["string", "null"], "description": "The instance that wrote it; null for what HOSTRIX writes." },
                "line": { "type": "string" }
            }),
        ),
    )
    .schema(
        "RuntimeInfo",
        object(
            &["runtime", "installs", "versions", "tools"],
            json!({
                "runtime": { "type": "string", "description": "Its name: node, bun, deno, python, rust, go, ruby, php, java, dotnet, rythme, facile." },
                "installs": { "type": "boolean", "description": "Whether HOSTRIX installs it itself, version by version." },
                "versions": { "type": "array", "items": { "type": "string" }, "description": "The versions ready, the newest first." },
                "tools": { "type": "array", "items": { "type": "string" }, "description": "The programs it brings." }
            }),
        ),
    )
    .schema(
        "DatabaseInfo",
        object(
            &["nuage", "memoire", "capabilities", "encrypted", "tables", "size_mib", "backup"],
            json!({
                "nuage": { "type": "string", "description": "The version of NUAGE, the engine." },
                "memoire": { "type": "string", "description": "The version of MEMOIRE, the models." },
                "capabilities": { "type": "array", "items": { "type": "string", "enum": ["encryption", "durability", "transactions", "integrity", "snapshots"] }, "description": "What was checked of them at start; empty when nothing was." },
                "encrypted": { "type": "boolean" },
                "tables": { "type": "integer" },
                "size_mib": { "type": "integer", "description": "What its folder weighs, in MiB." },
                "backup": object(
                    &["configured", "last_at", "last_snapshot_at", "last_error", "restored"],
                    json!({
                        "configured": { "type": "boolean", "description": "Whether a destination is configured." },
                        "last_at": { "type": ["string", "null"], "format": "date-time", "description": "The last time everything reached it." },
                        "last_snapshot_at": { "type": ["string", "null"], "format": "date-time" },
                        "last_error": { "type": ["string", "null"], "description": "Why the last round failed, if it did." },
                        "restored": { "type": "boolean", "description": "The database was restored from it at this start." }
                    }),
                )
            }),
        ),
    )
    .schema(
        "LiveMeasure",
        object(
            &["type", "sample"],
            json!({
                "type": { "type": "string", "enum": ["host", "app", "traffic"], "description": "What was measured: the server, an application, its requests." },
                "sample": { "description": "The measure, by `type`.", "oneOf": [schema("HostSample"), schema("AppSample"), schema("TrafficPoint")] }
            }),
        ),
    )
    .schema(
        "Volumes",
        object(
            &["quota", "volumes"],
            json!({
                "quota": object(&["used", "quota", "level"], json!({
                    "used": { "type": "integer", "description": "The bytes of all its volumes." },
                    "quota": { "type": "integer", "description": "Its quota, in bytes." },
                    "level": { "type": "string", "enum": ["fine", "near", "over"], "description": "Near from 90 %." }
                })),
                "volumes": { "type": "array", "items": object(&["name", "path", "bytes", "files"], json!({
                    "name": { "type": "string" },
                    "path": { "type": ["string", "null"], "description": "Where the running release mounts it; null when it no longer does." },
                    "bytes": { "type": "integer" },
                    "files": { "type": "integer" }
                })) }
            }),
        ),
    )
    .schema(
        "DeletedVolumes",
        object(
            &["id", "app", "name", "deleted_at", "until", "volumes"],
            json!({
                "id": { "type": "string" },
                "app": { "type": "string", "description": "The application they were of: its id." },
                "name": { "type": "string", "description": "Its name." },
                "deleted_at": { "type": "string", "format": "date-time" },
                "until": { "type": ["string", "null"], "format": "date-time", "description": "When they are deleted; null: when somebody asks." },
                "volumes": { "type": "array", "items": object(&["name", "bytes", "files"], json!({
                    "name": { "type": "string" },
                    "bytes": { "type": "integer" },
                    "files": { "type": "integer" }
                })) }
            }),
        ),
    )
    .schema("BackupPolicy", backup_policy())
    .schema(
        "AppBackups",
        object(
            &["health", "policy", "destinations", "next_at", "running", "error", "backups", "restores", "checks"],
            json!({
                "health": { "type": "string", "enum": ["off", "empty", "waiting", "fine", "partial", "late", "broken", "failed"], "description": "`off`: no policy of its own, the backups of the server hold it; `empty`: no volume yet; `waiting`: the first one is to come; `partial`: the last one did not reach every destination; `late`: older than twice what the policy says; `broken`: one that is kept was found not to restore." },
                "policy": schema("BackupPolicy"),
                "destinations": { "type": "array", "items": { "type": "string" }, "description": "Those of the server, which a policy may name." },
                "next_at": { "type": ["string", "null"], "format": "date-time", "description": "When the next one is due; null when none is." },
                "running": { "type": "boolean", "description": "Whether one is being made, or restored." },
                "error": { "type": ["string", "null"], "description": "Why the last attempt failed, or the destinations it did not reach." },
                "backups": { "type": "array", "description": "The newest first.", "items": object(&["name", "taken_at", "took_secs", "bytes", "destinations"], json!({
                    "name": { "type": "string" },
                    "taken_at": { "type": "string", "format": "date-time" },
                    "took_secs": { "type": "integer", "description": "How long it took." },
                    "bytes": { "type": "integer", "description": "Encrypted." },
                    "destinations": { "type": "array", "items": { "type": "string" }, "description": "Those that hold it." }
                })) },
                "checks": { "type": "array", "description": "Its backups restored aside, to know that they can be: the last ten, the newest first.", "items": object(&["backup", "destination", "checked_at", "took_secs", "volumes", "files", "outcome", "error", "held"], json!({
                    "backup": { "type": "string" },
                    "destination": { "type": "string", "description": "Where it was fetched from." },
                    "checked_at": { "type": "string", "format": "date-time" },
                    "took_secs": { "type": "integer", "description": "Fetched, opened, unpacked." },
                    "volumes": { "type": "integer" },
                    "files": { "type": "integer" },
                    "outcome": { "type": "string", "enum": ["passed", "failed", "skipped"], "description": "`skipped`: nothing is known, the destination did not answer or there was not enough room." },
                    "error": { "type": ["string", "null"] },
                    "held": { "type": "boolean", "description": "Whether the destination still holds it." }
                })) },
                "restores": { "type": "array", "description": "The last ten, the newest first.", "items": object(&["backup", "volumes", "before", "started_at", "took_secs", "error"], json!({
                    "backup": { "type": "string", "description": "Where the volumes came from." },
                    "volumes": { "type": "array", "items": { "type": "string" } },
                    "before": { "type": ["string", "null"], "description": "The backup made just before, of what they replaced: restore it to go back." },
                    "started_at": { "type": "string", "format": "date-time" },
                    "took_secs": { "type": "integer" },
                    "error": { "type": ["string", "null"], "description": "Why it failed." }
                })) }
            }),
        ),
    )
    .schema(
        "Recovery",
        object(
            &["app", "days", "last", "rpo", "rto"],
            json!({
                "app": { "type": ["string", "null"], "description": "The application; null: the server." },
                "days": { "type": "integer", "description": "The days `worst_secs` are taken over." },
                "last": { "description": "The newest backup that holds its data; null when none is known.", "oneOf": [object(&["backup", "taken_at", "server"], json!({
                    "backup": { "type": "string" },
                    "taken_at": { "type": "string", "format": "date-time", "description": "The data would come back as it was then." },
                    "server": { "type": "boolean", "description": "Whether it is one of the whole server." }
                })), { "type": "null" }] },
                "rpo": object(&["objective_hours", "own", "every_hours", "now_secs", "worst_secs", "met"], json!({
                    "objective_hours": { "type": ["integer", "null"], "description": "The hours that may be lost; null: no objective." },
                    "own": { "type": "boolean", "description": "Whether the objective is its own, not the server's." },
                    "every_hours": { "type": "integer", "description": "How often a backup holding its data is made." },
                    "now_secs": { "type": ["integer", "null"], "description": "What would be lost now." },
                    "worst_secs": { "type": ["integer", "null"], "description": "The most that could have been lost at any moment of the period." },
                    "met": { "type": ["boolean", "null"], "description": "Now; null without an objective or a measure." }
                })),
                "rto": object(&["objective_minutes", "own", "last_secs", "measured_at", "by", "worst_secs", "met"], json!({
                    "objective_minutes": { "type": ["integer", "null"], "description": "The minutes a restore may take; null: no objective." },
                    "own": { "type": "boolean" },
                    "last_secs": { "type": ["integer", "null"], "description": "How long the last restore took; null when there was none." },
                    "measured_at": { "type": ["string", "null"], "format": "date-time" },
                    "by": { "type": ["string", "null"], "enum": ["restore", "check", "server_check", null], "description": "Volumes brought back, a control restore of one of its backups, or one of the whole server." },
                    "worst_secs": { "type": ["integer", "null"] },
                    "met": { "type": ["boolean", "null"] }
                }))
            }),
        ),
    )
    .schema(
        "Restorable",
        object(
            &["name", "taken_at", "bytes", "server", "destinations"],
            json!({
                "name": { "type": "string" },
                "taken_at": { "type": "string", "format": "date-time" },
                "bytes": { "type": "integer", "description": "Encrypted." },
                "server": { "type": "boolean", "description": "Whether it is a backup of the whole server: only the volumes of the application are taken from it." },
                "destinations": { "type": "array", "items": { "type": "string" }, "description": "Those that hold it." }
            }),
        ),
    )
    .schema(
        "Node",
        object(
            &["name", "state", "capacity", "instances", "software", "protocol", "registered_at", "last_seen_at", "labels", "held"],
            json!({
                "name": { "type": "string" },
                "state": { "type": "string", "enum": ["registered", "online", "lost", "revoked"] },
                "capacity": { "type": "object", "description": "What it said it has free: `cpu_millis`, `memory_mib`, `disk_mib`, `ports`." },
                "instances": { "type": "integer" },
                "software": nullable("string"),
                "protocol": { "type": ["integer", "null"], "description": "The version of the protocol agreed." },
                "registered_at": date(),
                "last_seen_at": nullable_date(),
                "labels": { "type": "object", "additionalProperties": { "type": "string" } },
                "held": { "type": ["string", "null"], "description": "Why it takes no new instance (`drained`, `back after an incident`); null when it does." }
            }),
        ),
    )
    .schema(
        "Enrollment",
        object(
            &["node", "ca_pem", "cert_pem", "key_pem", "protocol_key", "control_name"],
            json!({
                "node": { "type": "string" },
                "ca_pem": { "type": "string" },
                "cert_pem": { "type": "string" },
                "key_pem": { "type": "string", "writeOnly": true, "description": "Given once." },
                "protocol_key": { "type": "string", "description": "64 hexadecimal digits, given once." },
                "control_name": { "type": "string", "description": "The name of the Control Plane in its certificate." },
                "release_keys": { "type": "array", "items": { "type": "string" }, "description": "The public keys the releases of HOSTRIX are signed with (`[updates] public_keys`), when there are." }
            }),
        ),
    )
    .schema(
        "ServerService",
        object(
            &["name", "enabled", "why_not", "room"],
            json!({
                "name": { "type": "string", "enum": ["databases", "objects"] },
                "enabled": { "type": "boolean" },
                "why_not": { "type": ["string", "null"], "description": "Why it cannot be turned on, or decided here." },
                "room": { "oneOf": [{ "type": "null" }, object(
                    &["memory_mib", "disk_mib", "server_memory_mib", "free_disk_mib"],
                    json!({
                        "memory_mib": { "type": "integer", "description": "What it has; while it is off, what is proposed." },
                        "disk_mib": { "type": "integer" },
                        "server_memory_mib": { "type": "integer", "description": "What the server has." },
                        "free_disk_mib": { "type": "integer" }
                    }),
                )] }
            }),
        ),
    )
    .schema(
        "AlertChannel",
        object(
            &["name", "kind", "to"],
            json!({
                "name": { "type": "string" },
                "kind": { "type": "string" },
                "to": { "type": "string", "description": "The host of its address, or the addresses of its e-mails: never a secret." }
            }),
        ),
    )
    .schema(
        "ServerAddress",
        object(
            &["at", "also", "ip", "why_not", "applications", "applications_why_not"],
            json!({
                "at": { "type": ["string", "null"], "description": "Where its dashboard, its API and its webhooks are." },
                "also": { "type": ["string", "null"], "description": "The address of its configuration, where it is too when `at` was chosen from the dashboard." },
                "ip": { "type": ["string", "null"], "description": "The address of the server on the Internet, for the DNS of a name." },
                "why_not": { "type": ["string", "null"], "description": "Why it is not decided here." },
                "applications": { "type": ["string", "null"], "description": "The domain the applications have a name under: `<application>.<domain>`." },
                "applications_why_not": { "type": ["string", "null"], "description": "Why that one is not decided here." }
            }),
        ),
    )
    .schema(
        "ServerBackups",
        object(
            &["why_not", "bucket", "places", "every_hours", "sealed", "running", "last_error"],
            json!({
                "why_not": { "type": ["string", "null"], "description": "Why where they go is not decided here." },
                "bucket": { "oneOf": [{ "type": "null" }, object(
                    &["endpoint", "bucket", "prefix", "region", "access_key_id"],
                    json!({
                        "endpoint": { "type": "string" },
                        "bucket": { "type": "string" },
                        "prefix": { "type": "string", "description": "The folder in it; empty: none." },
                        "region": { "type": "string" },
                        "access_key_id": { "type": "string" }
                    }),
                )], "description": "The bucket chosen from the dashboard. Its key is never answered." },
                "places": { "type": "array", "items": object(
                    &["name", "at", "kept", "newest_at", "error"],
                    json!({
                        "name": { "type": "string" },
                        "at": { "type": "string" },
                        "kept": { "type": "integer", "description": "How many backups it holds." },
                        "newest_at": { "type": ["string", "null"], "format": "date-time" },
                        "error": { "type": ["string", "null"], "description": "Why it does not answer." }
                    }),
                ) },
                "every_hours": { "type": "integer" },
                "sealed": { "type": "boolean", "description": "Whether the keys of the server go with them, sealed under the passphrase: a new server restores nothing without." },
                "running": { "type": "boolean" },
                "last_error": { "type": ["string", "null"] }
            }),
        ),
    )
    .schema(
        "Updates",
        object(
            &["version", "signed", "preparation"],
            json!({
                "version": { "type": "string", "description": "The version that runs." },
                "signed": { "type": "boolean", "description": "Whether a release must be signed by a key known here (`[updates] public_keys`)." },
                "preparation": { "oneOf": [{ "type": "null" }, object(
                    &["version", "phase", "signed", "backup", "nodes", "error", "started_at", "ended_at"],
                    json!({
                        "version": { "type": "string", "description": "The version it goes to." },
                        "phase": { "type": "string", "enum": ["checking", "backing_up", "nodes", "ready", "failed"] },
                        "signed": { "type": "boolean", "description": "Whether its signature was checked." },
                        "backup": { "type": ["string", "null"], "description": "The backup made first." },
                        "nodes": { "type": "array", "items": object(&["node", "from", "state", "note"], json!({
                            "node": { "type": "string" },
                            "from": { "type": ["string", "null"], "description": "The version it ran." },
                            "state": { "type": "string", "enum": ["waiting", "updating", "updated", "left", "failed"] },
                            "note": { "type": ["string", "null"], "description": "Why it is left, or failed." }
                        })) },
                        "error": { "type": ["string", "null"], "description": "Why it stopped: the server stays as it is." },
                        "started_at": { "type": "string", "format": "date-time" },
                        "ended_at": { "type": ["string", "null"], "format": "date-time" }
                    }),
                )] }
            }),
        ),
    )
    .schema(
        "Plugins",
        object(
            &["enabled", "ready", "why_not", "adapters", "plugins", "packages", "revocations"],
            json!({
                "enabled": { "type": "boolean", "description": "Whether the configuration lets external plugins run (`[plugins] enabled`)." },
                "ready": { "type": "boolean", "description": "Whether they can run on this server." },
                "why_not": { "type": ["string", "null"], "description": "Why not, and what to do." },
                "adapters": { "type": "array", "description": "What is built in, by kind.", "items": object(&["kind", "name", "about"], json!({
                    "kind": { "type": "string", "description": "`channel`, `destination`, `issuer of certificates`." },
                    "name": { "type": "string" },
                    "about": { "type": "string" }
                })) },
                "plugins": { "type": "array", "items": schema("Plugin"), "description": "Those installed, by name." },
                "packages": { "type": "array", "description": "The packages of `<data_dir>/plugins/incoming`, by file: the first 50.", "items": object(
                    &["file", "name", "version", "digest", "summary", "key", "publisher", "permissions", "new_permissions", "installed", "problem"],
                    json!({
                        "file": { "type": "string" },
                        "name": { "type": ["string", "null"], "description": "Null, as all that follows, when no known key signed it: nothing it says is repeated." },
                        "version": nullable("string"),
                        "digest": { "type": ["string", "null"], "description": "What identifies it: 64 hexadecimal digits, to approve it." },
                        "summary": nullable("string"),
                        "key": { "type": ["string", "null"], "description": "The public key it is signed with." },
                        "publisher": { "type": ["string", "null"], "description": "Whose key that is, when it is trusted for this plugin." },
                        "permissions": { "type": "array", "items": { "type": "string" }, "description": "All it asks for, like `https:POST:api.pushover.net`." },
                        "new_permissions": { "type": "array", "items": { "type": "string" }, "description": "Those the version installed does not have." },
                        "installed": { "type": "boolean", "description": "Whether it is the one installed." },
                        "problem": { "type": ["string", "null"], "description": "Why it cannot be installed as it is." }
                    }),
                ) },
                "revocations": { "type": "array", "items": schema("PluginRevocation") }
            }),
        ),
    )
    .schema(
        "Plugin",
        object(
            &["name", "version", "kind", "summary", "publisher", "key", "digest", "permissions", "status", "problem", "approved_by", "approved_at", "last_run_at", "last_error"],
            json!({
                "name": { "type": "string" },
                "version": { "type": "string" },
                "kind": { "type": "string", "enum": ["channel"], "description": "What it does: a channel of the alerts." },
                "summary": { "type": "string", "description": "Empty when its package does not read." },
                "publisher": { "type": "string", "description": "Who signed it (`[[plugins.publishers]]`)." },
                "key": { "type": "string", "description": "With which public key." },
                "digest": { "type": "string", "description": "What identifies its package." },
                "permissions": { "type": "array", "items": { "type": "string" }, "description": "What was approved: `alerts:read`, `https:<method>:<host>`, `secret:<name>:<host>:<place>`, `system:read`." },
                "status": { "type": "string", "enum": ["enabled", "disabled", "incomplete", "changed", "damaged", "revoked"], "description": "Only an `enabled` one runs. `incomplete`: the configuration lacks something it needs; `changed`: what it may do is no longer what was approved; `damaged`: its package is not what was signed." },
                "problem": { "type": ["string", "null"], "description": "Why it does not run, when it does not." },
                "approved_by": id("usr"),
                "approved_at": date(),
                "last_run_at": { "type": ["string", "null"], "format": DATE, "description": "Since hostrixd started." },
                "last_error": { "type": ["string", "null"], "description": "Why that run failed, when it did." }
            }),
        ),
    )
    .schema(
        "PluginRevocation",
        object(
            &["what", "reason", "by", "at"],
            json!({
                "what": { "type": "string", "description": "`key:<64 hexadecimal digits>`, `plugin:<name>` or `version:<name>@<N.N.N>`." },
                "reason": { "type": "string" },
                "by": id("usr"),
                "at": date()
            }),
        ),
    )
    .schema(
        "TemplateSummary",
        object(
            &["name", "title", "stack", "files"],
            json!({
                "name": { "type": "string" },
                "title": { "type": "string" },
                "stack": { "type": "string" },
                "files": { "type": "array", "items": { "type": "string" } }
            }),
        ),
    )
    .schema(
        "Template",
        object(
            &["name", "title", "stack", "files"],
            json!({
                "name": { "type": "string" },
                "title": { "type": "string" },
                "stack": { "type": "string" },
                "files": { "type": "array", "items": object(&["path", "content"], json!({
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                })) }
            }),
        ),
    )
    .schema(
        "Preview",
        object(
            &["number", "environment", "head_branch", "head_commit", "url", "health", "error", "updated_at", "expires_at"],
            json!({
                "number": { "type": "integer", "description": "The number of the pull request." },
                "environment": { "type": "string", "description": "`preview-<number>`." },
                "head_branch": { "type": "string" },
                "head_commit": { "type": "string" },
                "url": { "type": ["string", "null"], "description": "Null without a base domain." },
                "health": { "type": "string", "enum": ["live", "deploying", "failed", "waiting"] },
                "error": { "type": ["string", "null"], "description": "Why its last deployment failed." },
                "updated_at": date(),
                "expires_at": date()
            }),
        ),
    )
    .schema(
        "EnvironmentSettings",
        object(
            &[],
            json!({
                "branch": { "type": ["string", "null"], "description": "The branch it follows; null: that of the application." },
                "auto_deploy": { "type": "boolean", "description": "Whether a push to its branch deploys it." },
                "instances": { "type": ["integer", "null"], "description": "1 to 64; null: as hostrix.toml says." },
                "memory_mib": { "type": ["integer", "null"] },
                "cpu_millis": { "type": ["integer", "null"] },
                "env": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Plain variables, over those of hostrix.toml." }
            }),
        ),
    )
    .schema(
        "DeployAsked",
        object(
            &["environment", "commit", "rebuild"],
            json!({
                "environment": { "type": "string" },
                "commit": { "type": ["string", "null"] },
                "rebuild": { "type": "boolean" }
            }),
        ),
    )
    .schema(
        "EnvironmentDetail",
        object(
            &["id", "name", "current_release", "created_at", "settings", "bounds"],
            json!({
                "id": id("env"),
                "name": { "type": "string" },
                "current_release": { "type": ["string", "null"] },
                "created_at": date(),
                "settings": schema("EnvironmentSettings"),
                "bounds": schema("ScaleBounds"),
                "closed": closed_or_not(),
                "locked_since": nullable_date(),
                "hook": { "oneOf": [
                    object(&["since", "used_at"], json!({ "since": date(), "used_at": nullable_date() })),
                    { "type": "null" }
                ] }
            }),
        ),
    )
    .schema(
        "ClosedSite",
        object(
            &["message", "since"],
            json!({
                "message": { "type": "string", "description": "What its visitors read; empty: what HOSTRIX says by itself, in their language." },
                "since": date()
            }),
        ),
    )
    .schema(
        "ScaleBounds",
        object(
            &["min_instances", "max_instances"],
            json!({
                "min_instances": { "type": "integer", "minimum": 1, "maximum": 64 },
                "max_instances": { "type": "integer", "minimum": 1, "maximum": 64 }
            }),
        ),
    )
    .schema(
        "AutoscalePolicy",
        object(
            &["enabled", "cpu_high_percent", "cpu_low_percent", "out_after_secs", "in_after_secs", "cooldown_secs", "bounds", "last_change_at", "note"],
            json!({
                "enabled": { "type": "boolean" },
                "cpu_high_percent": { "type": "integer", "minimum": 10, "maximum": 100, "description": "Out above this CPU, in percent of what each instance may use." },
                "cpu_low_percent": { "type": "integer", "minimum": 0, "description": "In below this CPU." },
                "out_after_secs": { "type": "integer", "minimum": 30, "maximum": 3600 },
                "in_after_secs": { "type": "integer", "minimum": 60, "maximum": 86400 },
                "cooldown_secs": { "type": "integer", "minimum": 30, "maximum": 86400 },
                "bounds": schema("ScaleBounds"),
                "last_change_at": { "type": ["string", "null"], "format": "date-time" },
                "note": { "type": "string", "description": "What more instances on one server do, and do not." }
            }),
        ),
    )
    .schema(
        "Canary",
        object(
            &["canary"],
            json!({
                "canary": {
                    "type": ["object", "null"],
                    "description": "The canary under way; null when there is none.",
                    "required": ["version", "percent", "requests", "errors", "p95_ms"],
                    "properties": {
                        "version": { "type": "integer" },
                        "percent": { "type": "integer", "description": "Its share of the traffic." },
                        "requests": { "type": "integer", "description": "Those it got at this share." },
                        "errors": { "type": "integer" },
                        "p95_ms": { "type": ["integer", "null"] }
                    }
                }
            }),
        ),
    )
    .schema(
        "DeployStrategy",
        object(
            &["override", "running"],
            json!({
                "override": { "type": ["string", "null"], "enum": ["standard", "zero_downtime", "blue_green", "canary", null], "description": "Chosen over hostrix.toml; null: as it says." },
                "running": { "type": ["string", "null"], "enum": ["standard", "zero_downtime", "blue_green", "canary", null], "description": "What the release running in production was deployed with." }
            }),
        ),
    )
    .schema(
        "Scale",
        object(
            &[],
            json!({
                "instances": { "type": ["integer", "null"], "minimum": 1, "maximum": 64 },
                "memory_mib": { "type": ["integer", "null"], "minimum": 16, "maximum": 1048576 },
                "cpu_millis": { "type": ["integer", "null"], "minimum": 10, "maximum": 1024000 }
            }),
        ),
    )
    .schema(
        "Need",
        object(
            &["key", "area", "value", "required", "reason", "decision"],
            json!({
                "key": { "type": "string", "description": "`env.NAME`, `storage.NAME`, `service.NAME`, `resources.memory_mib`, `resources.cpu_millis`, `deploy.command`, `workers.NAME`, `hours.NAME` or `app.root`." },
                "area": { "type": "string", "enum": ["env", "secret", "storage", "service", "memory", "cpu", "release", "worker", "hour", "folder"] },
                "value": { "type": "string", "description": "What is proposed: an example value (empty when none), a path, a variable name, a number." },
                "database": object(&["engine", "name", "ready"], json!({
                    "engine": { "type": "string", "enum": ["postgresql", "mariadb", "mysql", "valkey", "redis"] },
                    "name": { "type": ["string", "null"], "description": "The one given to it; null while it can be made." },
                    "ready": { "type": "boolean", "description": "Whether the application has its address." },
                    "off": { "type": "boolean", "description": "Whether this server runs no databases, until it is told to (`PUT /v1/server/services/databases`)." },
                    "organizations": { "type": "array", "items": { "type": "string" }, "description": "For an application of no organisation, those it may be put in to have one." }
                })),
                "own": { "type": "boolean", "description": "Whether it is a key that only the application uses, that HOSTRIX can make." },
                "choices": { "type": "array", "items": { "type": "string" }, "description": "The values that are likely, when they are known: the folders of the applications of the repository." },
                "required": { "type": "boolean", "description": "Whether the application fails without it (variables)." },
                "reason": { "type": "string" },
                "decision": {
                    "oneOf": [
                        object(&["choice", "value", "decided_at", "decided_by"], json!({
                            "choice": { "type": "string", "enum": ["accepted", "modified", "refused"] },
                            "value": nullable("string"),
                            "decided_at": date(),
                            "decided_by": { "type": ["string", "null"] }
                        })),
                        { "type": "null" }
                    ],
                    "description": "Null while nobody decided."
                }
            }),
        ),
    )
    .schema(
        "Needs",
        object(
            &["commit", "proposed_at", "items", "unused"],
            json!({
                "commit": { "type": ["string", "null"], "description": "Read from this commit; null before the first deployment." },
                "proposed_at": nullable_date(),
                "items": list_of("Need"),
                "unused": { "type": "array", "items": { "type": "string" }, "description": "Decisions whose item is no longer proposed." }
            }),
        ),
    )
    .schema(
        "SecretInfo",
        object(
            &["name", "version", "updated_at", "updated_by", "versions", "replaced", "at", "revoked"],
            json!({
                "name": { "type": "string", "description": "Given to the application as an environment variable of this name." },
                "version": { "type": "integer", "description": "The newest version." },
                "updated_at": { "type": "string", "format": "date-time" },
                "updated_by": { "type": ["string", "null"] },
                "versions": { "type": "integer", "description": "How many versions are kept (5 at most)." },
                "replaced": { "type": "integer", "description": "How many of those that were replaced can still be restored: not revoked." },
                "at": schema("SecretStages"),
                "revoked": { "type": "boolean", "description": "Its newest version was revoked: it is given to nothing until it is set again." }
            }),
        ),
    )
    .schema(
        "Variables",
        object(
            &["environment", "variables", "pending"],
            json!({
                "environment": { "type": "string" },
                "variables": { "type": "array", "items": object(
                    &["name", "value", "secret", "inherited", "shared", "revoked"],
                    json!({
                        "name": { "type": "string" },
                        "value": { "type": ["string", "null"], "description": "Null for a secret: it never comes back." },
                        "secret": { "type": "boolean" },
                        "inherited": { "type": "boolean", "description": "A secret of the application, which this environment has not its own of." },
                        "shared": { "type": "boolean", "description": "Given by its project to all its applications." },
                        "revoked": { "type": "boolean", "description": "It is given to nothing until it is set again." }
                    }),
                ) },
                "pending": { "type": "boolean", "description": "Something changed since the release that runs was made: `apply` to use it." }
            }),
        ),
    )
    .schema(
        "ProjectVariables",
        object(
            &["project", "variables", "apps", "pending"],
            json!({
                "project": { "type": "string" },
                "variables": { "type": "array", "items": object(
                    &["name", "value", "secret", "inherited", "shared", "revoked"],
                    json!({
                        "name": { "type": "string" },
                        "value": { "type": ["string", "null"], "description": "Null for a secret: it never comes back." },
                        "secret": { "type": "boolean" },
                        "inherited": { "type": "boolean" },
                        "shared": { "type": "boolean" },
                        "revoked": { "type": "boolean" }
                    }),
                ) },
                "apps": { "type": "array", "items": { "type": "string" }, "description": "The applications they are given to, those shown to who asks." },
                "pending": { "type": "boolean", "description": "Something changed since what runs in one of them was made: `apply` to use it." }
            }),
        ),
    )
    .schema(
        "ProjectVariablesChanged",
        json!({ "allOf": [schema("ProjectVariables"), object(
            &["set", "unset", "ignored", "applied"],
            json!({
                "set": { "type": "array", "items": { "type": "string" } },
                "unset": { "type": "array", "items": { "type": "string" } },
                "ignored": { "type": "array", "items": { "type": "string" }, "description": "Of `dotenv`, left aside: set by HOSTRIX itself (`PORT`), or a secret without a value." },
                "applied": { "type": "boolean", "description": "Deployments were asked for." }
            }),
        )] }),
    )
    .schema(
        "VariablesChanged",
        json!({ "allOf": [schema("Variables"), object(
            &["set", "unset", "ignored", "applied"],
            json!({
                "set": { "type": "array", "items": { "type": "string" } },
                "unset": { "type": "array", "items": { "type": "string" } },
                "ignored": { "type": "array", "items": { "type": "string" }, "description": "Of `dotenv`, left aside: set by HOSTRIX itself (`PORT`), or a secret without a value." },
                "applied": { "type": "boolean", "description": "A deployment was asked for." }
            }),
        )] }),
    )
    .schema(
        "SecretStages",
        json!({
            "type": "array",
            "description": "When the secret is given: to the commands that build the application, to its instances, or both.",
            "items": { "type": "string", "enum": ["build", "run"] },
            "minItems": 1,
            "uniqueItems": true
        }),
    )
    .schema(
        "SecretSet",
        object(
            &["name", "version", "at"],
            json!({
                "name": { "type": "string" },
                "version": { "type": "integer" },
                "at": schema("SecretStages")
            }),
        ),
    )
    .schema(
        "SecretHistory",
        object(
            &["name", "at", "versions", "held", "history"],
            json!({
                "name": { "type": "string" },
                "at": schema("SecretStages"),
                "versions": {
                    "type": "array",
                    "description": "The versions kept, newest first.",
                    "items": object(
                        &["version", "set_at", "set_by", "revoked"],
                        json!({
                            "version": { "type": "integer" },
                            "set_at": { "type": "string", "format": "date-time" },
                            "set_by": { "type": ["string", "null"] },
                            "revoked": { "type": "boolean", "description": "Its value is erased." }
                        }),
                    )
                },
                "held": {
                    "type": "array",
                    "description": "The environments whose instances were last started with it.",
                    "items": object(
                        &["environment", "version", "since", "revoked"],
                        json!({
                            "environment": { "type": "string" },
                            "version": { "type": "integer" },
                            "since": { "type": "string", "format": "date-time" },
                            "revoked": { "type": "boolean", "description": "That version was revoked since: the instances hold it until they are started again." }
                        }),
                    )
                },
                "history": {
                    "type": "array",
                    "description": "What happened to it, newest first (the last 200).",
                    "items": object(
                        &["action", "version", "note", "at", "by"],
                        json!({
                            "action": { "type": "string", "enum": ["set", "restore", "revoke", "delete", "use"] },
                            "version": { "type": ["integer", "null"] },
                            "note": { "type": "string" },
                            "at": { "type": "string", "format": "date-time" },
                            "by": { "type": ["string", "null"] }
                        }),
                    )
                }
            }),
        ),
    )
    .schema(
        "SecretRevoked",
        object(
            &["name", "versions", "held_by"],
            json!({
                "name": { "type": "string" },
                "versions": { "type": "array", "items": { "type": "integer" }, "description": "The versions revoked now." },
                "held_by": { "type": "array", "items": { "type": "string" }, "description": "The environments whose instances still hold a revoked version: start them again." }
            }),
        ),
    )
    .schema(
        "Deployment",
        object(
            &["id", "environment", "commit", "trigger", "status", "step", "release", "error", "created_at", "finished_at"],
            json!({
                "id": { "type": "string" },
                "environment": { "type": ["string", "null"], "description": "The name of its environment; null: it was deleted." },
                "commit": { "type": "string" },
                "trigger": { "type": "string", "enum": ["push", "manual", "rollback", "recovery", "hook"] },
                "status": { "type": "string", "enum": ["queued", "running", "succeeded", "failed", "cancelled"] },
                "step": { "type": "integer", "description": "The step reached, 1 to 19." },
                "release": { "type": ["string", "null"] },
                "error": { "type": ["string", "null"] },
                "created_at": { "type": "string", "format": "date-time" },
                "finished_at": { "type": ["string", "null"], "format": "date-time" }
            }),
        ),
    )
    .schema(
        "RollingBack",
        object(
            &["to_version", "release", "commit"],
            json!({
                "to_version": { "type": "integer" },
                "release": { "type": "string" },
                "commit": { "type": "string" }
            }),
        ),
    )
    .schema(
        "ModeSwitch",
        object(
            &["override", "redeploying", "warnings"],
            json!({
                "override": { "type": ["string", "null"], "enum": ["native", "container", null] },
                "redeploying": { "type": "boolean", "description": "Whether the running commit is being deployed again." },
                "warnings": { "type": "array", "items": { "type": "string" }, "description": "What does not follow the change." }
            }),
        ),
    )
    .schema(
        "AppMode",
        object(
            &["override", "current"],
            json!({
                "override": { "type": ["string", "null"], "enum": ["native", "container", null], "description": "The mode chosen in the dashboard." },
                "current": {
                    "type": ["object", "null"],
                    "required": ["release", "version", "mode", "decided_by", "reasons"],
                    "properties": {
                        "release": { "type": "string" },
                        "version": { "type": "integer" },
                        "mode": { "type": ["string", "null"], "enum": ["native", "container", null] },
                        "decided_by": { "type": ["string", "null"], "enum": ["dashboard", "manifest", "project", "server", null] },
                        "reasons": { "type": "array", "items": { "type": "string" } }
                    }
                }
            }),
        ),
    )
    .schema(
        "Zone",
        object(
            &["id", "name", "title", "state", "version", "server", "free", "nodes"],
            json!({
                "id": id("zon"),
                "name": { "type": "string" },
                "title": { "type": "string" },
                "state": schema("ResourceState"),
                "version": { "type": "integer", "minimum": 1 },
                "server": { "type": "boolean", "description": "Whether the server of the control plane is in it." },
                "free": schema("Room"),
                "nodes": list_of("Machine")
            }),
        ),
    )
    .schema(
        "Room",
        object(
            &["cpu_millis", "memory_mib", "disk_mib", "ports"],
            json!({
                "cpu_millis": { "type": "integer", "minimum": 0 },
                "memory_mib": { "type": "integer", "minimum": 0 },
                "disk_mib": { "type": "integer", "minimum": 0 },
                "ports": { "type": "integer", "minimum": 0 }
            }),
        ),
    )
    .schema(
        "Machine",
        object(
            &["name", "state", "held", "instances", "capacity", "machine"],
            json!({
                "name": { "type": "string" },
                "state": { "type": "string", "enum": ["registered", "online", "lost"] },
                "held": { "type": ["string", "null"], "description": "Why it takes no new instance, when it does not." },
                "instances": { "type": "integer" },
                "capacity": schema("Room"),
                "machine": {
                    "type": ["object", "null"],
                    "description": "What it is made of, all of it; null until it says so.",
                    "required": ["cpu", "cores", "memory_mib", "disk_mib", "system", "kernel"],
                    "properties": {
                        "cpu": { "type": "string" },
                        "cores": { "type": "integer" },
                        "memory_mib": { "type": "integer" },
                        "disk_mib": { "type": "integer" },
                        "system": { "type": "string" },
                        "kernel": { "type": "string" }
                    }
                }
            }),
        ),
    )
    .schema(
        "EdgeHour",
        object(
            &["requests", "errors", "p50_ms", "p95_ms", "cache"],
            json!({
                "requests": { "type": "integer", "minimum": 0 },
                "errors": { "type": "integer", "minimum": 0, "description": "Those answered 5xx." },
                "p50_ms": { "type": ["integer", "null"], "description": "Half of them were answered within this." },
                "p95_ms": { "type": ["integer", "null"], "description": "95% of them were." },
                "cache": schema("CacheCounts")
            }),
        ),
    )
    .schema(
        "CacheCounts",
        object(
            &["hits", "stale", "misses", "passed", "refused", "bytes"],
            json!({
                "hits": { "type": "integer", "minimum": 0, "description": "Given from the cache, within their time." },
                "stale": { "type": "integer", "minimum": 0, "description": "Given past their time: while asked again, or because the application did not answer." },
                "misses": { "type": "integer", "minimum": 0, "description": "Asked of the application." },
                "passed": { "type": "integer", "minimum": 0, "description": "Requests the cache has nothing to do with." },
                "refused": { "type": "integer", "minimum": 0, "description": "Too many, or from a network refused." },
                "bytes": { "type": "integer", "minimum": 0, "description": "Given from the cache." }
            }),
        ),
    )
    .schema(
        "Edge",
        object(
            &["node", "region", "country", "connected", "synchronized", "synchronized_at", "problems", "hour"],
            json!({
                "node": { "type": "string" },
                "region": { "type": "string" },
                "country": { "type": ["string", "null"], "description": "Two capital letters, as `FR`." },
                "connected": { "type": "boolean" },
                "synchronized": { "type": "boolean", "description": "Whether what it answers for is what it should." },
                "synchronized_at": { "type": ["string", "null"], "format": "date-time" },
                "problems": { "type": "array", "items": { "type": "string" } },
                "hour": schema("EdgeHour")
            }),
        ),
    )
    .schema(
        "AppEdge",
        object(
            &["policy", "here", "regions"],
            json!({
                "policy": { "type": "object", "description": "`[edge]` of its release in production: `cache`, `rules`, `limit`, `block`, `nodes`, `regions`, `countries`; what is not asked for is not there." },
                "here": schema("CacheCounts"),
                "regions": { "type": "array", "items": object(&["region", "edges", "hour"], json!({
                    "region": { "type": "string" },
                    "edges": { "type": "array", "items": { "type": "string" } },
                    "hour": schema("EdgeHour")
                })) }
            }),
        ),
    )
    .schema(
        "Region",
        object(
            &["id", "name", "title", "country", "state", "version", "free", "zones", "elsewhere"],
            json!({
                "id": id("reg"),
                "name": { "type": "string" },
                "title": { "type": "string" },
                "country": { "type": ["string", "null"], "description": "Two capital letters, as `FR`." },
                "state": schema("ResourceState"),
                "version": { "type": "integer", "minimum": 1, "description": "One more at each change." },
                "free": schema("Room"),
                "zones": list_of("Zone"),
                "elsewhere": { "type": "array", "items": schema("Machine"), "description": "The nodes in none of its zones." }
            }),
        ),
    )
    .schema(
        "Cluster",
        object(
            &["name", "region", "state", "connected", "software", "protocol", "orders", "capacity", "apps", "nodes", "registered_at", "last_seen_at", "reported_at"],
            json!({
                "name": { "type": "string" },
                "region": { "type": "string" },
                "state": { "type": "string", "enum": ["registered", "online", "lost"] },
                "connected": { "type": "boolean", "description": "Whether it is connected at this moment." },
                "software": nullable("string"),
                "protocol": { "type": ["integer", "null"], "description": "The version of the protocol agreed." },
                "orders": { "type": "boolean", "description": "Whether it takes orders, as it said last." },
                "capacity": schema("Room"),
                "apps": { "type": "integer", "minimum": 0, "description": "How many applications it has, in all their environments." },
                "nodes": { "type": "array", "items": object(&["name", "state"], json!({
                    "name": { "type": "string" },
                    "state": { "type": "string" }
                })) },
                "registered_at": date(),
                "last_seen_at": nullable_date(),
                "reported_at": nullable_date()
            }),
        ),
    )
    .schema(
        "ClusterDetail",
        object(
            &["cluster", "apps", "events", "orders"],
            json!({
                "cluster": schema("Cluster"),
                "apps": { "type": "array", "description": "What it runs, as it said it last.", "items": object(
                    &["id", "name", "environment", "commit", "version"],
                    json!({
                        "id": id("app"),
                        "name": { "type": "string" },
                        "environment": { "type": "string" },
                        "commit": { "type": ["string", "null"], "description": "The commit that serves there; null when nothing was deployed." },
                        "version": nullable("integer")
                    }),
                ) },
                "events": { "type": "array", "description": "What happened there, the newest first.", "items": object(
                    &["seq", "at", "kind", "app", "event"],
                    json!({
                        "seq": { "type": "integer", "description": "Its number there." },
                        "at": date(),
                        "kind": { "type": "string", "description": "What it is, like `deployment_failed`." },
                        "app": { "type": ["string", "null"], "description": "Its application, when the cluster still has it." },
                        "event": { "type": "object" }
                    }),
                ) },
                "orders": { "type": "array", "description": "What was asked of it, the newest first.", "items": schema("ClusterOrder") }
            }),
        ),
    )
    .schema(
        "ClusterOrder",
        object(
            &["id", "work", "state", "said", "expect", "asked_by", "asked_at", "until", "sent_at", "ended_at"],
            json!({
                "id": id("tsk"),
                "work": object(&["do", "app"], json!({
                    "do": { "type": "string", "enum": ["deploy", "restart", "scale"] },
                    "app": { "type": "string" },
                    "environment": { "type": "string" },
                    "commit": nullable("string"),
                    "instances": { "type": "integer" }
                })),
                "state": { "type": "string", "enum": ["waiting", "done", "conflict", "expired", "failed", "cancelled"], "description": "`conflict`: another commit serves there than the one it was decided on." },
                "said": { "type": ["string", "null"], "description": "What the cluster said of it." },
                "expect": { "type": ["string", "null"], "description": "The commit that had to serve there still." },
                "asked_by": nullable("string"),
                "asked_at": date(),
                "until": { "type": "string", "format": "date-time", "description": "Not done past this." },
                "sent_at": nullable_date(),
                "ended_at": nullable_date()
            }),
        ),
    )
    .schema(
        "ClusterEnrollment",
        object(
            &["cluster", "region", "ca_pem", "cert_pem", "key_pem", "protocol_key"],
            json!({
                "cluster": { "type": "string" },
                "region": { "type": "string" },
                "ca_pem": { "type": "string" },
                "cert_pem": { "type": "string" },
                "key_pem": { "type": "string", "writeOnly": true, "description": "Given once." },
                "protocol_key": { "type": "string", "description": "64 hexadecimal digits, given once." }
            }),
        ),
    )
    .schema(
        "Uplink",
        object(
            &["link"],
            json!({
                "link": {
                    "type": ["object", "null"],
                    "description": "Null: this server is not in a region of another.",
                    "required": ["cluster", "region", "control", "state", "since", "why", "waiting", "orders"],
                    "properties": {
                        "cluster": { "type": "string", "description": "The name of this server there." },
                        "region": { "type": "string" },
                        "control": { "type": "string", "description": "Where the global Control Plane is." },
                        "state": { "type": "string", "enum": ["connected", "alone", "refused"] },
                        "since": date(),
                        "why": { "type": ["string", "null"], "description": "Why it is not connected." },
                        "waiting": { "type": "integer", "minimum": 0, "description": "How many events wait to be said." },
                        "orders": { "type": "boolean", "description": "Whether this server takes orders." }
                    }
                }
            }),
        ),
    )
    .schema(
        "DatabaseEngine",
        object(
            &["engine", "title", "series", "secret", "min_memory_mib", "min_disk_mib"],
            json!({
                "engine": { "type": "string", "enum": ["postgresql", "mariadb", "mysql", "valkey", "redis"] },
                "title": { "type": "string" },
                "series": {
                    "type": "array",
                    "description": "The first is the one advised.",
                    "items": object(&["name", "newest"], json!({
                        "name": { "type": "string", "description": "`18`: the versions that read the same files." },
                        "newest": { "type": "string", "description": "`18.7`: what the series stands for." }
                    }))
                },
                "secret": { "type": "string", "description": "The secret an application reads its address in, unless said otherwise." },
                "min_memory_mib": { "type": "integer" },
                "min_disk_mib": { "type": "integer" }
            }),
        ),
    )
    .schema(
        "Words",
        object(
            &["en", "fr", "es"],
            json!({
                "en": { "type": "string" },
                "fr": { "type": "string" },
                "es": { "type": "string" }
            }),
        ),
    )
    .schema("CatalogService", catalog_service(&["publisher", "versions"], json!({})))
    .schema(
        "CatalogEdition",
        catalog_service(
            &["publisher", "versions", "digest", "report", "files"],
            json!({
                "digest": { "type": "string", "description": "What to give back to install this and nothing else." },
                "report": object(&["refused", "points"], json!({
                    "refused": { "type": "array", "items": { "type": "string" }, "description": "Why it is not installed; empty: it may be." },
                    "points": { "type": "array", "description": "What to know of it: its image, what is run to make it, what it keeps, its databases, its memory.", "items": object(&["kind"], json!({
                        "kind": { "type": "string", "enum": ["image", "runs", "keeps", "database", "memory", "called"] },
                        "image": { "type": "string" },
                        "command": { "type": "string" },
                        "volume": { "type": "string" },
                        "path": { "type": "string" },
                        "engine": { "type": "string" },
                        "mib": { "type": "integer" }
                    })) }
                })),
                "files": { "type": "object", "description": "Its files, by path.", "additionalProperties": { "type": "string" } }
            }),
        ),
    )
    .schema(
        "Infrastructure",
        object(
            &["format", "name", "title", "about", "parts"],
            json!({
                "format": { "type": "integer" },
                "name": { "type": "string" },
                "title": schema("Words"),
                "about": schema("Words"),
                "parts": { "type": "array", "items": object(&["name"], json!({
                    "name": { "type": "string", "description": "What its name ends with." },
                    "service": { "type": "string", "description": "The service it is." },
                    "project": { "type": "string", "description": "Or the project it starts from, to be replaced by a repository." },
                    "databases": list_of("NeededDatabase")
                })) }
            }),
        ),
    )
    .schema(
        "NeededDatabase",
        object(
            &["engine", "secret"],
            json!({
                "engine": { "type": "string", "enum": ["postgresql", "mariadb", "mysql", "valkey", "redis"] },
                "secret": { "type": "string", "description": "The secret its address is given in." }
            }),
        ),
    )
    .schema(
        "Catalog",
        object(
            &["services", "infrastructures", "troubles"],
            json!({
                "services": list_of("CatalogService"),
                "infrastructures": list_of("Infrastructure"),
                "troubles": { "type": "object", "description": "The publishers whose offers could not be read, and why.", "additionalProperties": { "type": "string" } }
            }),
        ),
    )
    .schema("Installation", installation(&[], json!({})))
    .schema(
        "Installed",
        installation(
            &["told"],
            json!({
                "told": { "type": "object", "additionalProperties": { "type": "string" }, "description": "What HOSTRIX made to sign in with, by setting: answered this once, and never again." }
            }),
        ),
    )
    .schema(
        "WholeInstallation",
        installation(
            &["removal"],
            json!({
                "removal": object(&["domains", "volumes", "databases", "shared"], json!({
                    "domains": { "type": "array", "items": { "type": "string" } },
                    "volumes": { "type": "array", "items": object(&["name", "bytes"], json!({
                        "name": { "type": "string" },
                        "bytes": { "type": "integer" }
                    })) },
                    "databases": { "type": "array", "items": installed_database() },
                    "shared": { "type": "array", "items": { "type": "string" }, "description": "The databases another application uses too: they stay." }
                }))
            }),
        ),
    )
    .schema(
        "PluginOffer",
        object(
            &["name", "version", "about", "publisher"],
            json!({
                "name": { "type": "string" },
                "version": { "type": "string" },
                "about": { "type": "string" },
                "publisher": { "type": "string" }
            }),
        ),
    )
    .schema(
        "DatabaseSize",
        object(
            &["cpu_millis", "memory_mib", "disk_mib"],
            json!({
                "cpu_millis": { "type": "integer", "minimum": 100, "description": "Thousandths of a processor." },
                "memory_mib": { "type": "integer", "minimum": 64 },
                "disk_mib": { "type": "integer", "minimum": 256, "description": "What it is to take at most: beyond 90 %, it is said." }
            }),
        ),
    )
    .schema(
        "ManagedDatabase",
        object(
            &["id", "name", "engine", "engine_version", "running_version", "state", "version", "capacity", "power", "ready", "host", "port", "note", "apps", "unsaved", "restored", "importing", "imported", "exported", "newer", "updated", "standbys", "following", "switched", "created_at"],
            json!({
                "id": { "type": "string" },
                "name": { "type": "string", "description": "That of its user and of what it opens too, dashes made underscores." },
                "engine": { "type": "string", "enum": ["postgresql", "mariadb", "mysql", "valkey", "redis"] },
                "engine_version": { "type": "string", "description": "The one asked for." },
                "running_version": { "type": ["string", "null"], "description": "The one that runs." },
                "state": { "type": "string", "enum": ["pending", "active", "degraded", "unreachable", "draining", "failed", "deleting"] },
                "version": { "type": "integer" },
                "capacity": schema("CloudSize"),
                "power": { "type": "string", "enum": ["on", "off"], "description": "Whether it is to run." },
                "ready": { "type": "boolean", "description": "Whether it answers." },
                "host": { "type": ["string", "null"], "description": "Where it is." },
                "port": { "type": ["integer", "null"], "description": "Where it answers on the server, on its loopback." },
                "note": { "type": ["string", "null"], "description": "What it waits for, or why it is not as it should be." },
                "apps": {
                    "type": "array",
                    "description": "The applications it is given to.",
                    "items": object(&["app", "name", "secret", "given"], json!({
                        "app": { "type": "string" },
                        "name": { "type": ["string", "null"], "description": "Null once it is deleted." },
                        "secret": { "type": "string", "description": "The secret it reads the address in." },
                        "given": { "type": "boolean", "description": "Whether the secret is there: its instances have it from their next start." }
                    }))
                },
                "unsaved": { "type": ["string", "null"], "description": "Why its last backup was not made." },
                "restored": {
                    "description": "The last time it was put back, or was to be.",
                    "oneOf": [
                        object(&["to", "at", "error"], json!({
                            "to": { "type": ["string", "null"], "format": "date-time", "description": "As it was then; null: as it was last kept." },
                            "at": { "type": "string", "format": "date-time" },
                            "error": { "type": ["string", "null"], "description": "Why it was not: it is as it was before." }
                        })),
                        { "type": "null" }
                    ]
                },
                "importing": { "type": ["string", "null"], "description": "Where the one is whose data is arriving." },
                "imported": {
                    "description": "The last time it took what another one holds, or was to.",
                    "oneOf": [
                        object(&["from", "at", "tables", "left_out", "error"], json!({
                            "from": { "type": "string", "description": "Where it is: neither its user nor its password." },
                            "at": { "type": "string", "format": "date-time" },
                            "tables": { "type": "integer" },
                            "left_out": { "type": "array", "items": { "type": "string" }, "description": "The extensions the other one has, that this one does not know." },
                            "error": { "type": ["string", "null"], "description": "Why nothing arrived." }
                        })),
                        { "type": "null" }
                    ]
                },
                "exported": {
                    "description": "All it held then, in one file to be taken away.",
                    "oneOf": [
                        object(&["at", "bytes", "error", "until"], json!({
                            "at": { "type": "string", "format": "date-time" },
                            "bytes": { "type": ["integer", "null"], "description": "The size of the file, once it is there." },
                            "error": { "type": ["string", "null"], "description": "Why it is not there." },
                            "until": { "type": "string", "format": "date-time", "description": "Until when it is kept." }
                        })),
                        { "type": "null" }
                    ]
                },
                "newer": { "type": "array", "items": { "type": "string" }, "description": "The later versions this server knows, the nearest first." },
                "updated": {
                    "description": "The last time it went to another version, or was to.",
                    "oneOf": [
                        object(&["from", "to", "at", "error"], json!({
                            "from": { "type": "string" },
                            "to": { "type": "string" },
                            "at": { "type": "string", "format": "date-time" },
                            "error": { "type": ["string", "null"], "description": "Why it did not: it is as it was before." }
                        })),
                        { "type": "null" }
                    ]
                },
                "standbys": { "type": "integer", "minimum": 0, "maximum": 2, "description": "On how many other servers a copy is to follow it." },
                "following": {
                    "type": "array",
                    "description": "The copies that follow it.",
                    "items": object(&["server", "whole", "behind_secs", "at", "note"], json!({
                        "server": { "type": "string" },
                        "whole": { "type": "boolean", "description": "Whether it has all of it, and could take its place." },
                        "behind_secs": { "type": ["integer", "null"], "minimum": 0, "description": "How far behind it is; null: it does not follow for now." },
                        "at": { "type": ["string", "null"], "format": "date-time", "description": "When that was seen." },
                        "note": { "type": ["string", "null"], "description": "Why it is not as it should be." }
                    }))
                },
                "switched": {
                    "description": "The last time a copy took its place, or was to.",
                    "oneOf": [
                        object(&["from", "to", "at", "asked", "error"], json!({
                            "from": { "type": "string" },
                            "to": { "type": ["string", "null"], "description": "The server it is on since; null: it stayed." },
                            "at": { "type": "string", "format": "date-time" },
                            "asked": { "type": "boolean", "description": "Whether it was asked; else it was lost with its server." },
                            "error": { "type": ["string", "null"], "description": "Why it stayed." }
                        })),
                        { "type": "null" }
                    ]
                },
                "created_at": { "type": "string", "format": "date-time" }
            }),
        ),
    )
    .schema(
        "DatabaseUse",
        object(
            &["cpu_percent", "memory_bytes", "disk_bytes", "connections", "max_connections", "queries", "up_secs", "at"],
            json!({
                "cpu_percent": { "type": "number", "description": "Of one processor." },
                "memory_bytes": { "type": "integer" },
                "disk_bytes": { "type": "integer", "description": "Its data." },
                "connections": { "type": ["integer", "null"] },
                "max_connections": { "type": ["integer", "null"] },
                "queries": { "type": ["integer", "null"], "description": "Since it started: transactions of PostgreSQL, queries of MariaDB and MySQL, commands of Valkey and Redis." },
                "up_secs": { "type": ["integer", "null"] },
                "at": { "type": "string", "format": "date-time" }
            }),
        ),
    )
    .schema(
        "DatabaseBackups",
        object(
            &["spans", "bases", "bytes"],
            json!({
                "spans": {
                    "type": "array",
                    "description": "When it can go back to, the oldest first: any second of each.",
                    "items": object(&["from", "to"], json!({
                        "from": { "type": "string", "format": "date-time" },
                        "to": { "type": ["string", "null"], "format": "date-time", "description": "Null: until now." }
                    }))
                },
                "bases": {
                    "type": "array",
                    "description": "Its whole copies, the oldest first.",
                    "items": object(&["at", "version", "bytes"], json!({
                        "at": { "type": "string", "format": "date-time" },
                        "version": { "type": "string", "description": "The version that made it." },
                        "bytes": { "type": "integer" }
                    }))
                },
                "bytes": { "type": "integer", "description": "What all of it takes on the disk." }
            }),
        ),
    )
    .schema(
        "DatabaseUsage",
        object(
            &["now", "history"],
            json!({
                "now": schema("DatabaseUse"),
                "history": { "type": "array", "items": schema("DatabaseUse"), "description": "Each minute of the last day, the oldest first; forgotten when HOSTRIX starts again." }
            }),
        ),
    )
    .schema(
        "MachineSize",
        object(
            &["cpus", "memory_mib", "disk_mib"],
            json!({
                "cpus": { "type": "integer", "minimum": 1 },
                "memory_mib": { "type": "integer", "minimum": 1 },
                "disk_mib": { "type": "integer", "minimum": 1, "description": "It only grows." }
            }),
        ),
    )
    .schema(
        "CloudSize",
        json!({
            "type": "object",
            "properties": {
                "cpu_millis": { "type": "integer", "description": "Thousandths of a processor." },
                "memory_mib": { "type": "integer" },
                "disk_mib": { "type": "integer" },
                "gpus": { "type": "integer" }
            }
        }),
    )
    .schema(
        "VirtualMachine",
        object(
            &["id", "name", "image", "user", "state", "version", "capacity", "power", "running", "ssh", "host", "note", "keys", "created_at"],
            json!({
                "id": { "type": "string" },
                "name": { "type": "string", "description": "Its host name too." },
                "image": { "type": "string" },
                "user": { "type": ["string", "null"], "description": "The user its keys open." },
                "state": { "type": "string", "enum": ["pending", "active", "degraded", "unreachable", "draining", "failed", "deleting"] },
                "version": { "type": "integer" },
                "capacity": schema("CloudSize"),
                "power": { "type": "string", "enum": ["on", "off"], "description": "Whether it is to run." },
                "running": { "type": "boolean", "description": "Whether it runs." },
                "ssh": { "type": ["string", "null"], "description": "Where its SSH answers, `host:port`." },
                "host": { "type": ["string", "null"], "description": "What runs it." },
                "note": { "type": ["string", "null"], "description": "What it waits for, or why it is not as it should be." },
                "keys": { "type": "array", "items": { "type": "string" }, "description": "The public SSH keys it was made with." },
                "created_at": { "type": "string", "format": "date-time" }
            }),
        ),
    )
    .schema(
        "MachineImage",
        object(
            &["name", "title", "arch", "url", "checksum", "user", "min_memory_mib", "min_disk_mib"],
            json!({
                "name": { "type": "string" },
                "title": { "type": "string" },
                "arch": { "type": "string", "enum": ["x86_64", "aarch64"] },
                "url": { "type": "string" },
                "checksum": { "type": "object", "description": "`sha256`, `sha512`, or `listed`: the address of the list its publisher keeps." },
                "user": { "type": "string", "description": "The user the keys of a machine open." },
                "min_memory_mib": { "type": "integer" },
                "min_disk_mib": { "type": "integer" }
            }),
        ),
    )
    .schema(
        "BucketSettings",
        object(
            &["public", "versions"],
            json!({
                "public": { "type": "boolean", "description": "Whether anyone may read its objects, without a key." },
                "versions": { "type": "boolean", "description": "Whether what is replaced or deleted is kept, as an older version." },
                "keep_days": { "type": ["integer", "null"], "description": "For how many days a version cannot be removed, by anyone. It only grows. Needs `versions`." },
                "expire_days": { "type": ["integer", "null"], "description": "After how many days an object is deleted." },
                "old_days": { "type": ["integer", "null"], "description": "For how many days a version is kept once another one took its place. Needs `versions`." }
            }),
        ),
    )
    .schema(
        "Bucket",
        object(
            &["id", "name", "version", "url", "limit_mib", "settings", "held", "broken", "created_at"],
            json!({
                "id": { "type": "string" },
                "name": { "type": "string", "description": "Unique on the whole installation." },
                "version": { "type": "integer" },
                "url": { "type": "string", "description": "The address programs speak S3 to, then its name." },
                "limit_mib": { "type": "integer", "description": "The most it holds." },
                "settings": schema("BucketSettings"),
                "held": object(&["objects", "bytes", "arriving"], json!({
                    "objects": { "type": "integer", "description": "Every version counted." },
                    "bytes": { "type": "integer" },
                    "arriving": { "type": "integer", "description": "The bytes of what is being sent." }
                })),
                "broken": { "type": "array", "description": "The objects found altered on the disk.", "items": object(&["key", "version", "why"], json!({
                    "key": { "type": "string" },
                    "version": { "type": "string" },
                    "why": { "type": "string" }
                })) },
                "created_at": { "type": "string", "format": "date-time" }
            }),
        ),
    )
    .schema(
        "BucketListing",
        object(
            &["objects", "folders", "next", "next_version"],
            json!({
                "objects": { "type": "array", "items": object(&["key", "version", "latest", "deleted", "size", "etag", "content_type", "written_at"], json!({
                    "key": { "type": "string" },
                    "version": { "type": "string", "description": "`null` when it was written while the bucket kept no versions." },
                    "latest": { "type": "boolean" },
                    "deleted": { "type": "boolean", "description": "Whether this version says that the object was deleted." },
                    "size": { "type": "integer" },
                    "etag": { "type": "string" },
                    "content_type": { "type": ["string", "null"] },
                    "written_at": { "type": "string", "format": "date-time" }
                })) },
                "folders": { "type": "array", "items": { "type": "string" } },
                "next": { "type": ["string", "null"], "description": "To give as `after` the next time; null at the end." },
                "next_version": { "type": ["string", "null"], "description": "To give as `after_version` too." }
            }),
        ),
    )
    .schema(
        "ObjectLink",
        object(
            &["url", "expires_at"],
            json!({
                "url": { "type": "string", "description": "`GET` it, or `PUT` the file there." },
                "expires_at": { "type": "string", "format": "date-time" }
            }),
        ),
    )
    .schema(
        "ObjectKey",
        object(
            &["id", "name", "bucket", "write", "created_at"],
            json!({
                "id": { "type": "string", "description": "What S3 calls the access key ID." },
                "name": { "type": "string" },
                "bucket": { "type": ["string", "null"], "description": "The one bucket it reaches; null: all those of the organisation." },
                "write": { "type": "boolean", "description": "Whether it may write and delete." },
                "created_at": { "type": "string", "format": "date-time" }
            }),
        ),
    )
    .schema(
        "NewObjectKey",
        object(
            &["id", "name", "bucket", "write", "created_at", "secret", "endpoint"],
            json!({
                "id": { "type": "string", "description": "What S3 calls the access key ID." },
                "name": { "type": "string" },
                "bucket": { "type": ["string", "null"] },
                "write": { "type": "boolean" },
                "created_at": { "type": "string", "format": "date-time" },
                "secret": { "type": "string", "description": "What S3 calls the secret access key. Shown this once." },
                "endpoint": { "type": "string", "description": "The address programs speak S3 to, the bucket in the path." }
            }),
        ),
    )
    .schema(
        "MachineUsage",
        object(
            &["cpu_percent", "cpu_secs", "memory_bytes", "disk_bytes"],
            json!({
                "cpu_percent": { "type": "number", "description": "Of one processor: 200 for two that are busy." },
                "cpu_secs": { "type": "number", "description": "Of processor, since it started." },
                "memory_bytes": { "type": "integer", "description": "What it touched, freed since or not." },
                "disk_bytes": { "type": "integer", "description": "What its disk takes beside the image it was made from, which is shared; its snapshots too." }
            }),
        ),
    )
    .schema(
        "MachineConsole",
        object(
            &["text", "next"],
            json!({
                "text": { "type": "string" },
                "next": { "type": "integer", "description": "To give as `after` the next time." }
            }),
        ),
    )
    .schema(
        "MachineSnapshot",
        object(
            &["name", "taken_at"],
            json!({
                "name": { "type": "string" },
                "taken_at": { "type": "string", "format": "date-time" }
            }),
        ),
    )
    .schema(
        "PrivateNetwork",
        object(
            &["id", "name", "state", "version", "range", "subnets", "groups", "routes", "entrances", "names", "members", "peers", "vpn", "created_at"],
            json!({
                "id": { "type": "string" },
                "name": { "type": "string" },
                "state": { "type": "string", "enum": ["pending", "active", "degraded", "unreachable", "draining", "failed", "deleting"] },
                "version": { "type": "integer" },
                "range": { "type": "string", "description": "All of its addresses, chosen once (`10.1.0.0/16`)." },
                "subnets": { "type": "array", "items": object(&["name", "range", "router"], json!({
                    "name": { "type": "string" },
                    "range": { "type": "string" },
                    "router": { "type": "string", "description": "Its first address: it routes, gives the addresses and answers the names." }
                })) },
                "groups": { "type": "array", "items": schema("SecurityGroup") },
                "routes": { "type": "array", "items": schema("NetworkRoute") },
                "entrances": { "type": "array", "items": object(&["name", "listen", "protocol", "to", "port", "from", "open", "note", "machines"], json!({
                    "name": { "type": "string" },
                    "listen": { "type": "string", "description": "The address of the server and the port." },
                    "protocol": { "type": "string", "enum": ["tcp", "udp"] },
                    "to": { "type": "string", "description": "A machine, or a group (`group:web`)." },
                    "port": { "type": "integer", "description": "That of the machines." },
                    "from": { "type": "array", "items": { "type": "string" }, "description": "Who may come in, by address; empty: everyone." },
                    "open": { "type": "boolean" },
                    "note": { "type": ["string", "null"], "description": "Why it is not open." },
                    "machines": { "type": "array", "items": object(&["machine", "answers"], json!({
                        "machine": { "type": "string" },
                        "answers": { "type": ["boolean", "null"], "description": "Whether it answers; nobody knows in UDP." }
                    })) }
                })) },
                "names": { "type": "array", "items": schema("NetworkName") },
                "members": { "type": "array", "items": object(&["machine", "address", "subnet", "groups", "name", "plugged", "note"], json!({
                    "machine": { "type": "string" },
                    "address": { "type": "string", "description": "Its own for as long as it is in the network." },
                    "subnet": { "type": ["string", "null"] },
                    "groups": { "type": "array", "items": { "type": "string" } },
                    "name": { "type": "string", "description": "Its name for the others (`web.internal`)." },
                    "plugged": { "type": "boolean", "description": "Whether its card is plugged in the network." },
                    "note": { "type": ["string", "null"], "description": "Why it is not." }
                })) },
                "peers": { "type": "array", "description": "Who comes in by WireGuard: devices, and other networks.", "items": object(&["name", "address", "groups", "key", "endpoint", "heard_secs", "from"], json!({
                    "name": { "type": "string" },
                    "address": { "type": "string" },
                    "groups": { "type": "array", "items": { "type": "string" } },
                    "key": { "type": "string", "description": "What it is known by; no secret." },
                    "endpoint": { "type": ["string", "null"], "description": "Where it is, when it is another network." },
                    "heard_secs": { "type": ["integer", "null"], "description": "How long ago it said it was there; at most about two minutes while it speaks." },
                    "from": { "type": ["string", "null"], "description": "From where." }
                })) },
                "vpn": { "oneOf": [{ "type": "null" }, object(&["link", "open", "note"], json!({
                    "link": { "type": "string", "description": "What the network says of itself to another one, to be linked; no secret." },
                    "open": { "type": "boolean" },
                    "note": { "type": ["string", "null"], "description": "Why it is not." }
                }))], "description": "How it is reached by WireGuard; null without `[compute] vpn`." },
                "created_at": { "type": "string", "format": "date-time" }
            }),
        ),
    )
    .schema(
        "SecurityGroup",
        object(
            &["name"],
            json!({
                "name": { "type": "string" },
                "inbound": { "type": "array", "items": schema("SecurityRule"), "description": "What comes in; nothing else does, but the answers. None by default." },
                "outbound": { "type": "array", "items": schema("SecurityRule"), "description": "What goes out. Everything by default." }
            }),
        ),
    )
    .schema(
        "SecurityRule",
        object(
            &[],
            json!({
                "protocol": { "type": "string", "enum": ["any", "tcp", "udp", "icmp"], "description": "`any` by default." },
                "ports": { "type": "string", "description": "`443`, or `8000-8100`; all by default. For tcp and udp." },
                "with": { "type": "string", "description": "`any` (by default), addresses (`10.1.2.0/24`), or the members of a group (`group:web`)." }
            }),
        ),
    )
    .schema(
        "NetworkName",
        object(
            &["name", "to"],
            json!({
                "name": { "type": "string", "description": "`api`: `api.internal`; or a whole one (`api.example.com`), which is then this one for the machines of the network." },
                "to": { "type": "string", "description": "A machine, a group (`group:web`) or an address." }
            }),
        ),
    )
    .schema(
        "NetworkRoute",
        object(
            &["to", "via"],
            json!({
                "to": { "type": "string", "description": "Addresses out of the network (`192.168.7.0/24`)." },
                "via": { "type": "string", "description": "The machine of the network, or who comes in by WireGuard, that passes them on." }
            }),
        ),
    )
    .schema(
        "Disk",
        object(
            &["id", "name", "state", "version", "size_mib", "machine", "attached", "device", "host", "note", "created_at"],
            json!({
                "id": { "type": "string" },
                "name": { "type": "string" },
                "state": { "type": "string", "enum": ["pending", "active", "degraded", "unreachable", "draining", "failed", "deleting"] },
                "version": { "type": "integer" },
                "size_mib": { "type": "integer" },
                "machine": { "type": ["string", "null"], "description": "The machine that is to have it." },
                "attached": { "type": "boolean", "description": "Whether that machine has it." },
                "device": { "type": "string", "description": "Where its machine finds it." },
                "host": { "type": ["string", "null"], "description": "What keeps it." },
                "note": { "type": ["string", "null"], "description": "What it waits for, or why it is not as it should be." },
                "created_at": { "type": "string", "format": "date-time" }
            }),
        ),
    )
    .schema(
        "Copy",
        object(
            &["id", "kind", "name", "bytes", "copies", "same_at", "doing", "error", "proved_at", "proof_error", "restored_at", "restore_error"],
            json!({
                "id": { "type": "string" },
                "kind": { "type": "string", "enum": ["machine", "disk", "bucket", "database"] },
                "name": { "type": "string" },
                "bytes": { "type": "integer", "description": "What it held at its last copy." },
                "copies": {
                    "type": "array",
                    "description": "The newest first.",
                    "items": object(&["at", "places"], json!({
                        "at": { "type": "string", "format": "date-time" },
                        "places": { "type": "array", "items": { "type": "string" }, "description": "The destinations that have it." }
                    }))
                },
                "same_at": { "type": ["string", "null"], "format": "date-time", "description": "When it was last as its newest copy says." },
                "doing": { "type": ["string", "null"], "enum": ["waiting", "copying", "checking", "restoring", null] },
                "error": { "type": ["string", "null"], "description": "Why the last copy failed, or did not reach every destination." },
                "proved_at": { "type": ["string", "null"], "format": "date-time", "description": "When its newest copy was last read again, whole." },
                "proof_error": { "type": ["string", "null"], "description": "What was wrong then." },
                "restored_at": { "type": ["string", "null"], "format": "date-time", "description": "When one was last put back." },
                "restore_error": { "type": ["string", "null"], "description": "Why the last one asked for was not." }
            }),
        ),
    )
    .schema(
        "MachineHost",
        object(
            &["name", "about", "paid", "offers", "trouble", "used", "machines"],
            json!({
                "name": { "type": "string" },
                "about": { "type": "string", "description": "What it is, like `QEMU 10.0.2, KVM`." },
                "paid": { "type": "boolean", "description": "Whether its machines are paid for, to a provider: none goes there without being asked to by name." },
                "offers": { "anyOf": [schema("CloudSize"), { "type": "null" }], "description": "What it gives, all together; null when it does not say." },
                "trouble": { "type": ["string", "null"], "description": "Why it gives nothing." },
                "used": schema("CloudSize"),
                "machines": { "type": "integer" }
            }),
        ),
    )
    .schema(
        "Quorum",
        object(
            &["quorum"],
            json!({
                "quorum": {
                    "type": ["object", "null"],
                    "description": "Null: this server is alone.",
                    "required": ["id", "role", "term", "leader", "applied", "members", "fence", "spare"],
                    "properties": {
                        "id": { "type": "integer", "description": "The number of the server that answers." },
                        "role": { "type": "string", "enum": ["leader", "standby", "candidate", "learner"] },
                        "term": { "type": "integer", "description": "The number of the last election." },
                        "leader": nullable("integer"),
                        "applied": { "type": "integer", "description": "The last entry it holds." },
                        "fence": { "type": "integer", "description": "The number the orders of this leader carry, greater than the one of every leader before." },
                        "spare": { "type": "integer", "description": "How many more servers may be lost without stopping." },
                        "members": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "required": ["id", "name", "address", "votes", "behind", "reached"],
                                "properties": {
                                    "id": { "type": "integer" },
                                    "name": { "type": "string" },
                                    "address": { "type": "string" },
                                    "votes": { "type": "boolean" },
                                    "behind": { "type": ["integer", "null"], "description": "How many entries it lacks; null: it never answered." },
                                    "reached": { "type": ["boolean", "null"], "description": "Whether it answers; null: not known." }
                                }
                            }
                        }
                    }
                }
            }),
        ),
    )
    .schema(
        "QuorumTicket",
        object(
            &["id", "me", "identity", "authority", "revoked"],
            json!({
                "id": { "type": "integer" },
                "me": { "type": "object", "description": "Its name and its address." },
                "identity": { "type": "object", "description": "Its certificate and its private key, given once." },
                "authority": { "type": "string" },
                "revoked": { "type": "string" }
            }),
        ),
    )
    .schema(
        "ResourceState",
        json!({ "type": "string", "enum": ["pending", "active", "degraded", "unreachable", "draining", "failed", "deleting"] }),
    )
    .schema(
        "Meters",
        json!({
            "type": "object",
            "description": "`cpu_millis`, `memory_mib`, `disk_mib`, `gpus`, `clusters`, `nodes`, `instances`, `volumes`, `databases`, `networks`, `snapshots`.",
            "additionalProperties": { "type": "integer", "minimum": 0 }
        }),
    )
    .schema(
        "CloudCapacity",
        object(
            &["limits", "used", "version"],
            json!({
                "limits": schema("Meters"),
                "used": schema("Meters"),
                "version": { "type": "integer", "minimum": 0, "description": "Of the limits; 0 when none was ever set." }
            }),
        ),
    )
    .schema(
        "Quantities",
        object(
            &[
                "cpu_milli_secs", "memory_mib_secs", "disk_mib_secs", "cpu_hours",
                "memory_gib_hours", "disk_gib_hours", "rx_bytes", "tx_bytes", "requests",
            ],
            quantities(json!({})),
        ),
    )
    .schema(
        "UsedResource",
        object(
            &[
                "resource", "kind", "name", "organization", "project", "counted_secs",
                "cpu_milli_secs", "memory_mib_secs", "disk_mib_secs", "cpu_hours",
                "memory_gib_hours", "disk_gib_hours", "rx_bytes", "tx_bytes", "requests",
            ],
            quantities(json!({
                "resource": { "type": "string", "description": "Its identifier." },
                "kind": { "type": "string", "enum": ["application", "machine", "database", "volume", "bucket", "backups"], "description": "`backups`: what is kept to put it back." },
                "name": { "type": "string", "description": "Its last name." },
                "organization": { "type": ["string", "null"], "description": "Null: the installation." },
                "project": { "type": ["string", "null"] },
                "counted_secs": { "type": "integer", "description": "The seconds it was seen for." }
            })),
        ),
    )
    .schema(
        "UsedDay",
        object(
            &[
                "day", "cpu_milli_secs", "memory_mib_secs", "disk_mib_secs", "cpu_hours",
                "memory_gib_hours", "disk_gib_hours", "rx_bytes", "tx_bytes", "requests",
            ],
            quantities(json!({ "day": date() })),
        ),
    )
    .schema(
        "Consumption",
        object(
            &["from", "to", "total", "resources", "days"],
            json!({
                "from": date(),
                "to": date(),
                "total": schema("Quantities"),
                "resources": { "type": "array", "items": schema("UsedResource") },
                "days": { "type": "array", "items": schema("UsedDay"), "description": "Those without anything are left out." }
            }),
        ),
    )
    .schema(
        "BillingSettings",
        object(
            &["currency", "seller", "address", "tax_number", "tax_bps", "terms", "automatic", "updated_at"],
            json!({
                "currency": { "type": "string", "description": "Three capital letters (`EUR`)." },
                "seller": { "type": "string", "description": "Who bills." },
                "address": { "type": "string", "description": "On several lines." },
                "tax_number": { "type": "string" },
                "tax_bps": { "type": "integer", "description": "The taxes, in hundredths of a percent (2000: 20 %)." },
                "terms": { "type": "string", "description": "What is written at the end of the invoices." },
                "automatic": { "type": "boolean", "description": "Whether a month is closed by itself, a day after its end." },
                "updated_at": date()
            }),
        ),
    )
    .schema(
        "Rates",
        object(
            &["cpu_hour", "memory_gib_hour", "disk_gib_month", "traffic_gib", "million_requests"],
            rates(),
        ),
    )
    .schema(
        "Tariff",
        object(
            &["id", "since", "rates", "kinds"],
            json!({
                "id": { "type": "integer" },
                "since": date(),
                "rates": schema("Rates"),
                "kinds": { "type": "object", "additionalProperties": schema("Rates"), "description": "What has its own prices, all of them, by kind." }
            }),
        ),
    )
    .schema(
        "Plan",
        object(
            &["name", "description", "monthly", "included"],
            json!({
                "name": { "type": "string" },
                "description": { "type": "string" },
                "monthly": { "type": "integer", "description": "What it costs a month, in millionths of the currency." },
                "included": { "type": "integer", "description": "The consumption it comes with, in millionths of the currency." }
            }),
        ),
    )
    .schema(
        "BillLine",
        object(
            &["resource", "kind", "name", "project", "cpu", "memory", "disk", "traffic", "requests", "amount"],
            json!({
                "resource": { "type": "string", "description": "Its identifier." },
                "kind": { "type": "string" },
                "name": { "type": "string", "description": "Its last name." },
                "project": { "type": ["string", "null"] },
                "cpu": { "type": "integer" },
                "memory": { "type": "integer" },
                "disk": { "type": "integer" },
                "traffic": { "type": "integer" },
                "requests": { "type": "integer" },
                "amount": { "type": "integer", "description": "All together." }
            }),
        ),
    )
    .schema(
        "Bill",
        object(
            &[
                "seller", "month", "organization", "currency", "priced", "plan", "discount_percent",
                "tax_bps", "usage", "included", "subscription", "discount", "credit", "net",
                "tax", "total", "lines", "number", "issued_at", "forecast",
            ],
            amounts(json!({
                "seller": object(&["name", "address", "tax_number", "terms"], json!({
                    "name": { "type": "string" },
                    "address": { "type": "string" },
                    "tax_number": { "type": "string" },
                    "terms": { "type": "string" }
                })),
                "month": { "type": "string", "description": "`2026-11`, UTC." },
                "organization": { "type": "string" },
                "currency": { "type": "string" },
                "priced": { "type": "boolean", "description": "Whether there were prices." },
                "plan": { "oneOf": [object(&["name", "monthly", "included"], json!({
                    "name": { "type": "string" },
                    "monthly": { "type": "integer" },
                    "included": { "type": "integer" }
                })), { "type": "null" }] },
                "discount_percent": { "type": "integer" },
                "tax_bps": { "type": "integer" },
                "lines": { "type": "array", "items": schema("BillLine"), "description": "Thing by thing, the dearest first." },
                "number": { "type": ["string", "null"], "description": "That of its invoice; null: the month is not closed." },
                "issued_at": { "type": ["string", "null"], "format": DATE },
                "forecast": { "oneOf": [object(&["days", "total", "net", "low", "high"], json!({
                    "days": { "type": "integer", "description": "The whole days it is worked out from." },
                    "total": { "type": "integer", "description": "What there would be to pay, if the days left cost what these did on average." },
                    "net": { "type": "integer", "description": "The same, before the taxes." },
                    "low": { "type": "integer", "description": "If each cost what the cheapest did." },
                    "high": { "type": "integer", "description": "If each cost what the dearest did." }
                })), { "type": "null" }], "description": "Null for a month that is over, and before one whole day." }
            })),
        ),
    )
    .schema(
        "BillMonth",
        object(
            &[
                "month", "currency", "usage", "included", "subscription", "discount", "credit",
                "net", "tax", "total", "number",
            ],
            amounts(json!({
                "month": { "type": "string" },
                "currency": { "type": "string" },
                "number": { "type": ["string", "null"], "description": "That of its invoice; null: not closed." }
            })),
        ),
    )
    .schema(
        "Invoice",
        object(
            &["number", "month", "organization", "organization_id", "currency", "total", "issued_at"],
            json!({
                "number": { "type": "string" },
                "month": { "type": "string" },
                "organization": { "type": "string", "description": "By its name then." },
                "organization_id": id("org"),
                "currency": { "type": "string" },
                "total": { "type": "integer", "description": "What there is to pay, in millionths of the currency." },
                "issued_at": date()
            }),
        ),
    )
    .schema(
        "Credit",
        object(
            &["id", "amount", "left", "reason", "expires", "created_at"],
            json!({
                "id": { "type": "integer" },
                "amount": { "type": "integer" },
                "left": { "type": "integer" },
                "reason": { "type": "string" },
                "expires": { "type": ["string", "null"], "format": DATE, "description": "When it is worth nothing any more; null: never." },
                "created_at": date()
            }),
        ),
    )
    .schema(
        "Billing",
        object(
            &["currency", "subscriptions", "discounts", "credits", "budget", "reached", "foretold"],
            json!({
                "currency": { "type": "string" },
                "subscriptions": { "type": "array", "items": object(&["plan", "monthly", "included", "since", "until"], json!({
                    "plan": { "type": "string" },
                    "monthly": { "type": "integer" },
                    "included": { "type": "integer" },
                    "since": date(),
                    "until": { "type": ["string", "null"], "format": DATE, "description": "The first month without it; null: it goes on." }
                })) },
                "discounts": { "type": "array", "items": object(&["percent", "reason", "since", "until"], json!({
                    "percent": { "type": "integer" },
                    "reason": { "type": "string" },
                    "since": date(),
                    "until": { "type": ["string", "null"], "format": DATE }
                })) },
                "credits": { "type": "array", "items": schema("Credit") },
                "budget": { "type": ["integer", "null"], "description": "What it means to spend a month at most." },
                "reached": { "type": ["integer", "null"], "description": "How much of it was told to be spent this month, of a hundred: 80 or 100; null: less." },
                "foretold": { "type": "boolean", "description": "Whether it was told that this month would pass it." }
            }),
        ),
    )
    .schema(
        "Reconciliation",
        object(
            &["month", "compared", "gaps"],
            json!({
                "month": { "type": "string" },
                "compared": { "type": "integer", "description": "How many comparisons were made." },
                "gaps": { "type": "array", "items": object(&["what", "of", "name", "expected", "found"], json!({
                    "what": { "type": "string", "enum": ["invoice", "measure", "twice", "unseen"], "description": "An invoice and what is counted now (an amount); an application and its measures (thousandths of a core, times seconds); a thing counted for longer than there was; one that was not seen for a while (both in seconds)." },
                    "of": { "type": "string" },
                    "name": { "type": "string" },
                    "expected": { "type": "integer" },
                    "found": { "type": "integer" }
                })) }
            }),
        ),
    )
    .schema(
        "Github",
        object(
            &["connected", "from", "app", "install_url", "obstacle", "sends_to"],
            json!({
                "connected": { "type": "boolean" },
                "from": { "type": ["string", "null"], "enum": ["dashboard", "configuration", null], "description": "Made from the dashboard, or given in `hostrix.toml`." },
                "app": { "anyOf": [schema("GithubApp"), { "type": "null" }], "description": "Null too when GitHub did not say." },
                "install_url": { "type": ["string", "null"], "description": "Where one chooses the repositories it reaches." },
                "obstacle": { "type": ["string", "null"], "description": "Why none can be connected from the dashboard." },
                "sends_to": { "type": ["string", "null"], "description": "Where GitHub sends the pushes, when it is not to this HOSTRIX: they deploy nothing here." }
            }),
        ),
    )
    .schema(
        "GithubApp",
        object(
            &["id", "slug", "name", "html_url", "owner"],
            json!({
                "id": { "type": "integer" },
                "slug": { "type": "string" },
                "name": { "type": "string" },
                "html_url": { "type": "string" },
                "owner": { "type": "string", "description": "The account it belongs to." }
            }),
        ),
    )
    .schema(
        "Repository",
        object(
            &["installation", "full_name", "default_branch", "private", "archived", "apps"],
            json!({
                "installation": { "type": "integer" },
                "full_name": { "type": "string" },
                "default_branch": { "type": "string" },
                "private": { "type": "boolean" },
                "archived": { "type": "boolean" },
                "apps": { "type": "array", "items": { "type": "string" }, "description": "The applications deployed from it." }
            }),
        ),
    )
    .schema(
        "StatusPages",
        object(
            &["pages", "apps"],
            json!({
                "pages": { "type": "array", "items": object(
                    &["name", "title", "path", "apps", "notice", "noticed_at"],
                    json!({
                        "name": { "type": "string" },
                        "title": { "type": "string" },
                        "path": { "type": "string", "description": "Where everybody reads it, at the address of this HOSTRIX." },
                        "apps": { "type": "array", "items": status_app() },
                        "notice": { "type": ["string", "null"] },
                        "noticed_at": nullable_date()
                    }),
                ) },
                "apps": { "type": "array", "items": { "type": "string" }, "description": "The applications of the organisation, by name." }
            }),
        ),
    )
    .schema("AppImage", object(&["image", "port", "folders"], app_image()))
    .schema(
        "AppFiles",
        object(&["name", "commit", "files", "bytes", "sent_at"], app_files()),
    )
    .schema(
        "FilesReceived",
        json!({ "allOf": [
            schema("AppFiles"),
            object(&["left_out"], json!({
                "left_out": { "type": "array", "items": { "type": "string" }, "description": "The names that were not kept: the tools of a computer (`node_modules`, `.git`) and the files of secrets (`.env`)." }
            }))
        ]}),
    )
    .schema(
        "RegistryAccount",
        object(
            &["registry", "user"],
            json!({
                "registry": { "type": "string", "description": "Like `ghcr.io`; `docker.io` for Docker Hub." },
                "user": { "type": "string", "description": "Who the account is." }
            }),
        ),
    )
    .schema(
        "RepositoryServer",
        object(
            &["server", "apps"],
            json!({
                "server": { "type": "string", "description": "Like `gitlab.com`." },
                "apps": { "type": "array", "items": { "type": "string" }, "description": "The applications deployed from it." }
            }),
        ),
    )
    .schema(
        "Download",
        object(
            &["path", "url", "name", "until"],
            json!({
                "path": { "type": "string", "description": "On this server." },
                "url": { "type": ["string", "null"], "description": "Whole, when this HOSTRIX knows its own address." },
                "name": { "type": "string", "description": "The name of the file." },
                "until": { "type": "string", "format": "date-time" }
            }),
        ),
    )
    .schema(
        "LogPlace",
        object(
            &["address", "headers", "sent", "lost", "last_at", "failing_since", "error"],
            json!({
                "address": { "type": "string", "description": "Its address, without what follows `?`." },
                "headers": { "type": "array", "items": { "type": "string" }, "description": "The names of the headers that open it." },
                "sent": { "type": "integer", "description": "Lines that went since the server started." },
                "lost": { "type": "integer", "description": "Lines the place never took." },
                "last_at": { "type": ["string", "null"], "format": "date-time", "description": "When some went for the last time." },
                "failing_since": { "type": ["string", "null"], "format": "date-time", "description": "Since when nothing goes." },
                "error": { "type": ["string", "null"], "description": "Why the last ones did not go." }
            }),
        ),
    )
    .schema(
        "LogDestination",
        object(
            &["to", "all_to"],
            json!({
                "to": {
                    "description": "Where they go; null: nowhere.",
                    "oneOf": [schema("LogPlace"), { "type": "null" }]
                },
                "all_to": { "type": ["string", "null"], "description": "The server that the logs of all the applications go to." }
            }),
        ),
    )
    .schema(
        "Received",
        object(
            &["status", "delivery", "event", "published"],
            json!({
                "status": { "type": "string", "enum": ["accepted", "pong", "duplicate"] },
                "delivery": { "type": "string" },
                "event": { "type": "string" },
                "published": { "type": "integer", "description": "How many HOSTRIX events it became." }
            }),
        ),
    )
    .schema(
        "Ticket",
        object(
            &["ticket", "expires_in"],
            json!({ "ticket": { "type": "string" }, "expires_in": { "type": "integer" } }),
        ),
    )
    .schema(
        "Event",
        json!({
            "type": "object",
            "description": "A message of the WebSocket. The other fields depend on `type`.",
            "required": ["type"],
            "properties": {
                "id": id("evt"),
                "at": date(),
                "app": nullable("string"),
                "type": { "type": "string", "enum": hostrix_contracts::prelude::EventKind::NAMES.iter().copied().chain(["missed"]).collect::<Vec<_>>() }
            }
        }),
    )
}

/// The description of the API.
pub fn spec() -> OpenApi {
    schemas(
        OpenApi::new("HOSTRIX API", API_VERSION)
            .description(
                "The API of HOSTRIX, the self-hosted deployment platform. Requests are signed \
                 with `Authorization: Bearer <token>`: a session (`hxs_…`) or an API token \
                 (`hxt_…`). Errors are Problem Details (RFC 9457) with a stable `code`.",
            )
            .tag("system", "The state of the installation")
            .tag("auth", "Sessions, two-factor authentication and API tokens")
            .tag("users", "Users and the audit log")
            .tag("keys", "The keys of the server, and their replacement")
            .tag("security", "What the builds are made of, and the vulnerabilities known in it")
            .tag("billing", "What was used, and what it costs")
            .tag("identities", "Service accounts, the programs they trust, and the rules of access")
            .tag("access", "Roles given on one application or environment")
            .tag("network", "What applications reach of each other on the internal network")
            .tag("organizations", "Organisations, their members, invitations, projects and quotas")
            .tag("apps", "Applications")
            .tag("domains", "Domains, DNS verification and sub-domains")
            .tag("secrets", "Encrypted secrets of the applications")
            .tag("events", "Live events")
            .tag("webhooks", "Deliveries of GitHub")
            .tag("github", "Repositories of the GitHub App")
            .tag("templates", "Projects ready to deploy")
            .tag("nodes", "The nodes of the cluster")
            .tag("machines", "Virtual machines, opened by SSH")
            .tag("networks", "Private networks of the virtual machines")
            .tag("databases", "The databases of the applications")
            .tag("catalog", "The services installed in one click")
            .tag("quorum", "The servers the Control Plane goes on with")
            .tag("regions", "The regions and their availability zones")
            .tag("plugins", "The external plugins: approved, run apart, stopped")
            .security_scheme(
                "bearer",
                json!({ "type": "http", "scheme": "bearer", "description": "A session or an API token." }),
            )
            .security("bearer"),
    )
}

/// `more` with what `of` says too.
fn with(of: Value, more: Value) -> Value {
    let mut of = of;
    if let (Some(all), Value::Object(more)) = (of.as_object_mut(), more) {
        all.extend(more);
    }
    of
}

/// A service of the catalogue, and `more` of it.
fn catalog_service(required: &[&str], more: Value) -> Value {
    let mut all = vec![
        "format",
        "name",
        "version",
        "title",
        "category",
        "about",
        "site",
        "licence",
        "databases",
        "settings",
        "first",
    ];
    all.extend(required);
    let its = json!({
        "format": { "type": "integer" },
        "name": { "type": "string" },
        "version": { "type": "string", "description": "The newest there is." },
        "title": { "type": "string" },
        "category": { "type": "string" },
        "about": schema("Words"),
        "site": { "type": "string" },
        "licence": { "type": "string" },
        "databases": list_of("NeededDatabase"),
        "settings": { "type": "array", "items": object(&["name", "about"], json!({
            "name": { "type": "string" },
            "about": schema("Words"),
            "default": { "type": "string" },
            "fill": { "type": "string", "enum": ["url"], "description": "HOSTRIX gives it: the address it answers at." },
            "generate": { "type": "integer", "description": "HOSTRIX makes it, of so many characters." },
            "secret": { "type": "boolean" },
            "told": { "type": "boolean", "description": "What HOSTRIX makes is answered once, when it is installed." }
        })) },
        "first": schema("Words"),
        "publisher": { "type": ["string", "null"], "description": "Who signed it; null: it comes with HOSTRIX." },
        "versions": { "type": "array", "items": { "type": "string" }, "description": "The newest first." }
    });
    object(&all, with(its, more))
}

fn installed_database() -> Value {
    object(
        &["engine", "secret", "id", "name"],
        json!({
            "engine": { "type": "string", "enum": ["postgresql", "mariadb", "mysql", "valkey", "redis"] },
            "secret": { "type": "string" },
            "id": { "type": "string" },
            "name": { "type": "string" }
        }),
    )
}

/// Something installed, and `more` of it.
fn installation(required: &[&str], more: Value) -> Value {
    let mut all = vec![
        "id",
        "name",
        "app",
        "service",
        "title",
        "infrastructure",
        "publisher",
        "version",
        "newer",
        "state",
        "error",
        "databases",
        "before",
        "url",
        "created_at",
    ];
    all.extend(required);
    let its = json!({
        "id": id("inl"),
        "name": { "type": "string" },
        "app": id("app"),
        "service": { "type": ["string", "null"], "description": "Null for a project to replace by a repository." },
        "title": { "type": "string" },
        "infrastructure": { "type": ["string", "null"], "description": "What it came with, and its name: `team/office`." },
        "publisher": { "type": ["string", "null"], "description": "Who signed it; null: it comes with HOSTRIX." },
        "version": { "type": "string" },
        "newer": { "type": ["string", "null"], "description": "A later version there is." },
        "state": { "type": "string", "enum": ["preparing", "deploying", "running", "failed", "saving", "updating", "restoring", "going_back", "removing"] },
        "error": { "type": ["string", "null"], "description": "Why the last thing asked was not done." },
        "databases": { "type": "array", "items": installed_database() },
        "before": { "type": ["object", "null"], "description": "What it may go back to.", "required": ["version", "at"], "properties": {
            "version": { "type": "string" },
            "at": date()
        } },
        "url": { "type": ["string", "null"] },
        "created_at": date()
    });
    object(&all, with(its, more))
}

/// How an application is backed up, as asked and answered.
fn backup_policy() -> Value {
    body(
        &[
            "enabled",
            "every_hours",
            "keep_last",
            "keep_daily",
            "keep_weekly",
            "keep_monthly",
        ],
        json!({
            "enabled": { "type": "boolean" },
            "every_hours": { "type": "integer", "minimum": 1, "maximum": 720 },
            "keep_last": { "type": "integer", "minimum": 1, "maximum": 500, "description": "The newest kept, whatever their age." },
            "keep_daily": { "type": "integer", "minimum": 0, "maximum": 366 },
            "keep_weekly": { "type": "integer", "minimum": 0, "maximum": 260 },
            "keep_monthly": { "type": "integer", "minimum": 0, "maximum": 120 },
            "destinations": { "type": "array", "items": { "type": "string" }, "description": "None: every destination." }
        }),
    )
}

fn body(required: &[&str], properties: Value) -> Value {
    let mut value = object(required, properties);
    value["additionalProperties"] = Value::Bool(false);
    value
}

/// The description of one route, with who may call it from [`ROUTES`].
///
/// # Panics
///
/// When the route is not in [`ROUTES`]: every route says who may call it.
pub fn operation(method: &str, path: &str) -> Operation {
    let Some(spec) = ROUTES.iter().find(|r| r.method == method && r.path == path) else {
        panic!("{method} {path} is not in ROUTES");
    };
    let op = describe(method, path).response_json(
        429,
        "Too many requests: wait for `Retry-After`",
        schema("Problem"),
    );
    // What it leaves in the audit log.
    let op = match spec.audit {
        crate::Audit::Reads => op,
        crate::Audit::Writes => op.extend(json!({ "x-hostrix-audit": "always" })),
        crate::Audit::Sometimes(which) => {
            op.extend(json!({ "x-hostrix-audit": "sometimes", "x-hostrix-audit-note": which }))
        }
        crate::Audit::Nothing(why) => {
            op.extend(json!({ "x-hostrix-audit": "never", "x-hostrix-audit-note": why }))
        }
    };
    match spec.access {
        Access::Public => op.public(),
        Access::Signed => op.response_json(
            401,
            "Not signed, or the credential is no longer valid",
            schema("Problem"),
        ),
        Access::Needs(permission) => with_permission(op, permission),
    }
}

fn with_permission(op: Operation, permission: Permission) -> Operation {
    op.response_json(
        401,
        "Not signed, or the credential is no longer valid",
        schema("Problem"),
    )
    .response_json(403, "No role held allows it", schema("Problem"))
    .extend(json!({
        "x-hostrix-permission": permission.name(),
        "x-hostrix-roles": permission.roles(),
        "x-hostrix-reach": permission.reach(),
    }))
}

fn describe(method: &str, path: &str) -> Operation {
    let op = Operation::new();
    let created = |op: Operation, what: &str, name: &str| op.response_json(201, what, schema(name));
    let ok = |op: Operation, what: &str, value: Value| op.response_json(200, what, value);
    let invalid = |op: Operation| {
        op.response_json(400, "The body or the query is not valid", schema("Problem"))
    };
    let missing = |op: Operation| op.response_json(404, "Not found", schema("Problem"));
    let hostname = |op: Operation| {
        op.path_param(
            "hostname",
            "The domain, like `shop.com`",
            json!({ "type": "string" }),
        )
    };
    let volume_name = |op: Operation| {
        op.path_param(
            "name",
            "The name of the volume",
            json!({ "type": "string" }),
        )
    };
    let env_name = |op: Operation| {
        op.path_param(
            "env",
            "The environment, like `staging`",
            json!({ "type": "string" }),
        )
    };
    let need_key = |op: Operation| {
        op.path_param(
            "key",
            "The item, like `env.DATABASE_URL` or `resources.memory_mib`",
            json!({ "type": "string" }),
        )
    };
    let secret_name = |op: Operation| {
        op.path_param(
            "name",
            "The name of the secret",
            json!({ "type": "string" }),
        )
    };
    let app_id = |op: Operation| {
        op.path_param(
            "id",
            "The application: its id or its name",
            json!({ "type": "string" }),
        )
    };
    let org = |op: Operation| {
        op.path_param(
            "org",
            "The organisation: its id or its name",
            json!({ "type": "string" }),
        )
    };
    let of_machine = |op: Operation| {
        missing(org(op))
            .path_param(
                "machine",
                "Its name or its identifier",
                json!({ "type": "string" }),
            )
            .response_json(
                409,
                "It is not there yet, does not run, or something is being done to it",
                schema("Problem"),
            )
            .response_json(
                501,
                "Its host does not do this: a provider of servers",
                schema("Problem"),
            )
            .response_json(503, "This server makes no machines", schema("Problem"))
    };
    let of_snapshot = |op: Operation| {
        of_machine(op).path_param(
            "snapshot",
            "The name of the snapshot",
            json!({ "type": "string" }),
        )
    };
    let disks_off = |op: Operation| {
        missing(org(op)).response_json(503, "This server makes no machines", schema("Problem"))
    };
    let of_disk = |op: Operation| {
        disks_off(op).path_param(
            "disk",
            "Its name or its identifier",
            json!({ "type": "string" }),
        )
    };
    let of_disk_snapshot = |op: Operation| {
        of_disk(op)
            .path_param(
                "snapshot",
                "The name of the snapshot",
                json!({ "type": "string" }),
            )
            .response_json(
                409,
                "A machine that runs has it, or something is being done to it",
                schema("Problem"),
            )
    };
    let networks_off = |op: Operation| {
        missing(org(op.tag("networks"))).response_json(
            503,
            "This server makes no machines",
            schema("Problem"),
        )
    };
    let of_network = |op: Operation| {
        networks_off(op).path_param(
            "network",
            "Its name or its identifier",
            json!({ "type": "string" }),
        )
    };
    let of_member = |op: Operation| {
        of_network(op).path_param(
            "machine",
            "Its name or its identifier",
            json!({ "type": "string" }),
        )
    };
    let network_changed = |op: Operation| {
        op.response_json(200, "The network, as it is now", schema("PrivateNetwork"))
            .response_json(
                409,
                "It changed in the meantime, or what is in it does not allow it",
                schema("Problem"),
            )
    };
    let copies_off = |op: Operation| {
        missing(org(op)).response_json(503, "Nothing is copied elsewhere", schema("Problem"))
    };
    let of_copy = |op: Operation| {
        copies_off(op)
            .path_param(
                "copy",
                "What it is of: its name or its identifier",
                json!({ "type": "string" }),
            )
            .response_json(202, "What is known of its copies now", schema("Copy"))
            .response_json(409, "Several things have this name", schema("Problem"))
    };
    let databases_off = |op: Operation| {
        missing(org(op)).response_json(503, "This server runs no databases", schema("Problem"))
    };
    let of_database = |op: Operation| {
        databases_off(op.tag("databases")).path_param(
            "database",
            "Its name or its identifier",
            json!({ "type": "string" }),
        )
    };
    let database_asked = |op: Operation| {
        of_database(op)
            .response_json(202, "The database, as it is now", schema("ManagedDatabase"))
            .response_json(
                409,
                "It changed in the meantime, or cannot",
                schema("Problem"),
            )
    };
    let marketplace_off = |op: Operation| {
        op.tag("catalog").response_json(
            503,
            "This server installs nothing from the catalogue, or a publisher does not answer",
            schema("Problem"),
        )
    };
    let of_installation = |op: Operation| {
        missing(org(marketplace_off(op))).path_param(
            "installation",
            "Its name or its identifier",
            json!({ "type": "string" }),
        )
    };
    let installation_asked = |op: Operation| {
        of_installation(op)
            .response_json(202, "It, as it is now", schema("Installation"))
            .response_json(
                409,
                "Something else is being done to it, or it cannot",
                schema("Problem"),
            )
    };
    let disk_asked = |op: Operation| {
        op.response_json(202, "The disk, as it is now", schema("Disk"))
            .response_json(
                409,
                "It changed in the meantime, a machine has it, its name is taken, or it cannot",
                schema("Problem"),
            )
    };
    let objects_off = |op: Operation| {
        missing(org(op)).response_json(503, "This server has no buckets", schema("Problem"))
    };
    let of_bucket = |op: Operation| {
        objects_off(op).path_param(
            "bucket",
            "Its name or its identifier",
            json!({ "type": "string" }),
        )
    };
    let machine_asked = |op: Operation| {
        missing(org(op))
            .path_param(
                "machine",
                "Its name or its identifier",
                json!({ "type": "string" }),
            )
            .response_json(202, "The machine, as it is now", schema("VirtualMachine"))
            .response_json(
                409,
                "It changed in the meantime, or cannot",
                schema("Problem"),
            )
            .response_json(503, "This server makes no machines", schema("Problem"))
    };
    let project = |op: Operation| {
        op.path_param(
            "project",
            "The project: its id or its name",
            json!({ "type": "string" }),
        )
    };
    // The secrets of an application, or those a project gives to all its own.
    let shared = path.starts_with("/v1/organizations");
    let of_holder = |op: Operation| if shared { project(org(op)) } else { app_id(op) };
    let of_what = |id: &str| match shared {
        true => id.replacen("Secret", "ProjectSecret", 1),
        false => id.to_owned(),
    };
    let user = |op: Operation| {
        op.path_param(
            "user",
            "The user: an id or an e-mail address",
            json!({ "type": "string" }),
        )
    };
    match (method, path) {
        ("GET", "/health") => ok(
            op.summary("Whether HOSTRIX answers").tag("system").operation_id("health"),
            "It answers",
            schema("Health"),
        )
        .response_json(503, "The database does not answer", schema("Health")),
        ("GET", "/v1/info") => ok(
            op.summary("The version and the uptime").tag("system").operation_id("info"),
            "The installation",
            schema("Info"),
        ),
        ("POST", "/v1/auth/sign-in") => invalid(created(
            op.summary("Opens a session")
                .description(
                    "With two-factor authentication and no `code`, the answer is a `401` whose \
                     `code` is `totp_required`. Repeated failures lock the account or the \
                     address for a while (`429` with `Retry-After`).",
                )
                .tag("auth")
                .operation_id("signIn")
                .body(body(&["email", "password"], json!({
                    "email": { "type": "string" },
                    "password": { "type": "string" },
                    "code": { "type": "string", "description": "A TOTP code or a recovery code." },
                    "device": { "type": "string", "description": "The `device_token` this device was given, if it kept one." }
                }))),
            "The session",
            "SignedIn",
        ))
        .response_json(401, "Wrong credentials, or a code is needed", schema("Problem")),
        ("POST", "/v1/setup/look") => missing(invalid(ok(
            op.summary("Until when the link of the first account works")
                .description("The link of `hostrixd --setup-link`. 404 once it is used, replaced or expired.")
                .tag("auth")
                .operation_id("lookSetup")
                .body(body(&["token"], json!({ "token": { "type": "string" } }))),
            "Until when",
            object(&["expires_at"], json!({ "expires_at": date() })),
        ))),
        ("POST", "/v1/setup") => missing(invalid(created(
            op.summary("Makes the first account, and opens its session")
                .description(
                    "With the token of the link `hostrixd --setup-link` gives on the server: the \
                     account made is the owner. It works once, while there is no account. Audited.",
                )
                .tag("auth")
                .operation_id("setup")
                .body(body(&["token", "email", "name", "password"], json!({
                    "token": { "type": "string" },
                    "email": { "type": "string" },
                    "name": { "type": "string" },
                    "password": { "type": "string", "minLength": 12 }
                }))),
            "The session",
            "SignedIn",
        ))),
        ("POST", "/v1/auth/oidc/start") => ok(
            op.summary("Begins a sign-in with the provider")
                .description(
                    "Keep the ticket and send the browser to the address. The provider sends \
                     it back to the dashboard, with `state` and `code` in the address.",
                )
                .tag("auth")
                .operation_id("startOidc"),
            "Where to sign in",
            object(&["url", "ticket"], json!({
                "url": { "type": "string" },
                "ticket": { "type": "string", "description": "For this browser alone, for ten minutes." }
            })),
        ),
        ("POST", "/v1/auth/oidc/finish") => invalid(created(
            op.summary("Opens a session for whoever the provider recognised")
                .description(
                    "The account must exist. With two-factor authentication and no `code`, the \
                     answer is a `401` whose `code` is `totp_required`: send the ticket again \
                     with it.",
                )
                .tag("auth")
                .operation_id("finishOidc")
                .body(body(&["ticket"], json!({
                    "ticket": { "type": "string" },
                    "state": { "type": "string", "description": "The one the provider sent back." },
                    "authorization_code": { "type": "string", "description": "The `code` the provider sent back." },
                    "code": { "type": "string", "description": "A TOTP code or a recovery code." },
                    "device": { "type": "string", "description": "The `device_token` this device was given, if it kept one." }
                }))),
            "The session",
            "SignedIn",
        ))
        .response_json(401, "Nobody was signed in, or a code is needed", schema("Problem")),
        ("POST", "/v1/auth/sign-out") => op
            .summary("Ends the session that signs the request")
            .tag("auth")
            .operation_id("signOut")
            .response(204, "Ended")
            .response_json(400, "Signed with an API token: revoke it instead", schema("Problem")),
        ("GET", "/v1/me") => ok(
            op.summary("Who signs the request").tag("auth").operation_id("me"),
            "The user and the credential",
            schema("Me"),
        ),
        ("POST", "/v1/me/totp/setup") => ok(
            op.summary("Starts two-factor authentication: a new secret")
                .tag("auth")
                .operation_id("totpSetup"),
            "The secret, to enter in an authenticator app",
            schema("TotpSetup"),
        ),
        ("POST", "/v1/me/totp/enable") => invalid(ok(
            op.summary("Turns two-factor authentication on; the other sessions end")
                .tag("auth")
                .operation_id("totpEnable")
                .body(body(&["password", "secret", "code"], json!({
                    "password": { "type": "string" },
                    "secret": { "type": "string" },
                    "code": { "type": "string" }
                }))),
            "On: the recovery codes, shown only now",
            schema("RecoveryCodes"),
        )),
        ("POST", "/v1/me/totp/disable") => invalid(
            op.summary("Turns two-factor authentication off")
                .tag("auth")
                .operation_id("totpDisable")
                .body(body(&["password"], json!({
                    "password": { "type": "string" },
                    "code": { "type": "string", "description": "A TOTP code or a recovery code." }
                })))
                .response(204, "Off"),
        ),
        ("POST", "/v1/me/recovery-codes") => invalid(ok(
            op.summary("New recovery codes; the old ones stop working")
                .tag("auth")
                .operation_id("recoveryCodes")
                .body(body(&["password"], json!({
                    "password": { "type": "string" },
                    "code": { "type": "string", "description": "A TOTP code or a recovery code." }
                }))),
            "The codes, shown only now",
            schema("RecoveryCodes"),
        )),
        ("POST", "/v1/me/password") => invalid(
            op.summary("Changes one's password; the other sessions end")
                .tag("auth")
                .operation_id("changePassword")
                .body(body(&["password", "new"], json!({
                    "password": { "type": "string", "description": "The current one." },
                    "code": { "type": "string", "description": "A TOTP code or a recovery code." },
                    "new": { "type": "string", "minLength": 12 }
                })))
                .response(204, "Changed"),
        ),
        ("GET", "/v1/me/sessions") => ok(
            op.summary("One's open sessions").tag("auth").operation_id("listSessions"),
            "The sessions, newest first",
            list_of("Session"),
        ),
        ("POST", "/v1/me/sessions/end-others") => ok(
            op.summary("Ends one's sessions but this one")
                .tag("auth")
                .operation_id("endOtherSessions"),
            "How many ended",
            schema("SessionsEnded"),
        ),
        ("DELETE", "/v1/me/sessions/:id") => missing(
            op.summary("Ends one of one's sessions")
                .tag("auth")
                .operation_id("endSession")
                .path_param("id", "The session", id("ses"))
                .response(204, "Ended"),
        ),
        ("GET", "/v1/me/devices") => ok(
            op.summary("The devices one signed in from").tag("auth").operation_id("listDevices"),
            "The devices, the last used first",
            list_of("Device"),
        ),
        ("DELETE", "/v1/me/devices/:id") => missing(ok(
            op.summary("Forgets a device and ends its sessions")
                .tag("auth")
                .operation_id("revokeDevice")
                .path_param("id", "The device", id("dev")),
            "How many sessions ended",
            schema("SessionsEnded"),
        )),
        ("GET", "/v1/me/push") => ok(
            op.summary("One's devices that show notifications")
                .tag("auth")
                .operation_id("listPushDevices"),
            "The key for a browser, and the devices, the first turned on first",
            schema("Push"),
        ),
        ("POST", "/v1/me/push") => invalid(created(
            op.summary("Shows notifications on this device")
                .tag("auth")
                .operation_id("addPushDevice")
                .description(
                    "What the browser answered to `PushManager.subscribe` (Web Push, RFC 8030). \
                     Its address must be at a push service known here. The device is told what \
                     its owner may see, until the session that asks is ended.",
                )
                .body(body(&["endpoint", "p256dh", "auth"], json!({
                    "endpoint": { "type": "string", "format": "uri" },
                    "p256dh": { "type": "string" },
                    "auth": { "type": "string" },
                    "level": { "type": "string", "enum": ["info", "warning", "critical"], "description": "From which severity it is told." },
                    "lang": { "type": "string", "enum": ["en", "fr", "es"] }
                }))),
            "The device",
            "PushDevice",
        )),
        ("POST", "/v1/me/push/test") => ok(
            op.summary("Sends a test to one's devices")
                .tag("auth")
                .operation_id("testPush"),
            "How each went",
            list_of("PushTested"),
        ),
        ("DELETE", "/v1/me/push/:id") => missing(
            op.summary("Shows no more notifications on a device")
                .tag("auth")
                .operation_id("removePushDevice")
                .path_param("id", "The device", json!({ "type": "integer" }))
                .response(204, "Forgotten"),
        ),
        ("GET", "/v1/tokens") => ok(
            op.summary("One's API tokens").tag("auth").operation_id("listTokens"),
            "The tokens still valid, newest first",
            list_of("Token"),
        ),
        ("POST", "/v1/tokens") => invalid(created(
            op.summary("Makes an API token")
                .tag("auth")
                .operation_id("createToken")
                .description(
                    "It does what its user may, unless it is limited: to what a `role` may do, \
                     to one thing (`on`), or both. One with limits makes no other.",
                )
                .body(body(&["name"], json!({
                    "name": { "type": "string", "maxLength": 80 },
                    "valid_for_days": { "type": "integer", "minimum": 1 },
                    "role": { "type": "string", "enum": ["guest", "viewer", "billing", "developer", "operator", "security", "admin", "owner"] },
                    "on": schema("Thing")
                }))),
            "The token, shown only now",
            "CreatedToken",
        ))
        .response_json(409, "A token of this name already exists", schema("Problem")),
        ("DELETE", "/v1/tokens/:id") => missing(
            op.summary("Revokes an API token")
                .tag("auth")
                .operation_id("revokeToken")
                .path_param("id", "The token", id("tok"))
                .response(204, "Revoked"),
        ),
        ("POST", "/v1/auth/workload") => invalid(created(
            op.summary("A key of an hour, for a program that proves who it is")
                .description(
                    "The program sends the token its CI or its cloud signed (OpenID Connect), and \
                     names the service account that trusts it. The answer is the same whether the \
                     account does not exist or trusts someone else.",
                )
                .tag("identities")
                .operation_id("exchangeWorkload")
                .body(body(&["service_account", "token"], json!({
                    "service_account": { "type": "string" },
                    "token": { "type": "string" }
                }))),
            "The key, shown only now",
            "Exchanged",
        ))
        .response_json(401, "Not a program this account trusts", schema("Problem")),
        ("POST", "/v1/doors") => missing(invalid(created(
            op.summary("The way in to an application that asks who comes")
                .description(
                    "For the dashboard, where the proxy sends a browser it does not know: the \
                     address answered brings it back to the application, signed in there. Good for \
                     a minute, for the browser that asked. A program shows its key to the \
                     application instead, in `x-hostrix-token`.",
                )
                .tag("identities")
                .operation_id("openDoor")
                .body(body(&["url", "ask"], json!({
                    "url": { "type": "string", "description": "The address asked for." },
                    "ask": { "type": "string", "pattern": "^[0-9a-f]{32}$", "description": "The number of the browser that asks." }
                }))),
            "Where to go",
            "Pass",
        ))),
        ("GET", "/.well-known/jwks.json") => ok(
            op.summary("What checks who an application is told comes in")
                .description(
                    "The public key of the tokens in `x-hostrix-identity` (Ed25519), as any \
                     OpenID Connect provider gives it.",
                )
                .tag("identities")
                .operation_id("getSigningKeys"),
            "The keys",
            json!({ "type": "object", "required": ["keys"], "properties": { "keys": { "type": "array", "items": { "type": "object" } } } }),
        )
        .response_json(503, "No address of its own", schema("Problem")),
        ("GET", "/.well-known/openid-configuration") => ok(
            op.summary("Who signs them, and where its key is")
                .tag("identities")
                .operation_id("getIssuer"),
            "The issuer",
            json!({ "type": "object", "required": ["issuer", "jwks_uri"], "properties": { "issuer": { "type": "string" }, "jwks_uri": { "type": "string" } } }),
        )
        .response_json(503, "No address of its own", schema("Problem")),
        ("GET", "/v1/service-accounts") => ok(
            op.summary("The service accounts").tag("identities").operation_id("listServiceAccounts"),
            "The accounts, by name, with their keys and whom they trust",
            list_of("ServiceAccount"),
        ),
        ("POST", "/v1/service-accounts") => invalid(created(
            op.summary("Makes a service account")
                .description(
                    "A program that acts by itself: no password, no sign-in. Without a `role`, it \
                     may do nothing until roles are given to it on an application, a project or an \
                     organisation.",
                )
                .tag("identities")
                .operation_id("createServiceAccount")
                .body(body(&["name"], json!({
                    "name": { "type": "string", "pattern": "^[a-z][a-z0-9-]*$", "maxLength": 40 },
                    "description": { "type": "string", "maxLength": 200 },
                    "role": { "type": "string", "enum": ["guest", "viewer", "billing", "developer", "operator", "security", "admin", "owner"] }
                }))),
            "The account",
            "ServiceAccount",
        ))
        .response_json(409, "This name is taken", schema("Problem")),
        ("GET", "/v1/service-accounts/:name") => missing(ok(
            op.summary("A service account")
                .tag("identities")
                .operation_id("getServiceAccount")
                .path_param("name", "The account", json!({ "type": "string" })),
            "The account",
            schema("ServiceAccount"),
        )),
        ("PATCH", "/v1/service-accounts/:name") => missing(invalid(ok(
            op.summary("Changes a service account")
                .description("Disabled, its keys sign nothing until it is enabled again.")
                .tag("identities")
                .operation_id("changeServiceAccount")
                .path_param("name", "The account", json!({ "type": "string" }))
                .body(body(&[], json!({
                    "description": { "type": "string", "maxLength": 200 },
                    "role": { "type": "string", "enum": ["guest", "viewer", "billing", "developer", "operator", "security", "admin", "owner"] },
                    "disabled": { "type": "boolean" }
                }))),
            "The account",
            schema("ServiceAccount"),
        ))),
        ("DELETE", "/v1/service-accounts/:name") => missing(
            op.summary("Deletes a service account")
                .description("With its keys, whom it trusts and the roles it was given.")
                .tag("identities")
                .operation_id("deleteServiceAccount")
                .path_param("name", "The account", json!({ "type": "string" }))
                .response(204, "Deleted"),
        ),
        ("POST", "/v1/service-accounts/:name/keys") => missing(invalid(created(
            op.summary("Makes a key of a service account")
                .description(
                    "It always ends: after 90 days unless told, 365 at most. To replace one, make \
                     the next before revoking it: both work meanwhile.",
                )
                .tag("identities")
                .operation_id("createServiceKey")
                .path_param("name", "The account", json!({ "type": "string" }))
                .body(body(&["name"], json!({
                    "name": { "type": "string", "maxLength": 80 },
                    "valid_for_days": { "type": "integer", "minimum": 1, "maximum": 365 },
                    "role": { "type": "string", "enum": ["guest", "viewer", "billing", "developer", "operator", "security", "admin", "owner"] },
                    "on": schema("Thing")
                }))),
            "The key, shown only now",
            "CreatedToken",
        )))
        .response_json(409, "It has a key of this name", schema("Problem")),
        ("DELETE", "/v1/service-accounts/:name/keys/:id") => missing(
            op.summary("Revokes a key of a service account")
                .tag("identities")
                .operation_id("revokeServiceKey")
                .path_param("name", "The account", json!({ "type": "string" }))
                .path_param("id", "The key", id("tok"))
                .response(204, "Revoked"),
        ),
        ("POST", "/v1/service-accounts/:name/trusts") => missing(invalid(created(
            op.summary("Lets a program act as a service account without a key")
                .description(
                    "Whoever `issuer` says is `subject`, in a token made for `audience` (`hostrix` \
                     unless told). For GitHub Actions: `https://token.actions.githubusercontent.com` \
                     and `repo:acme/shop:ref:refs/heads/main`.",
                )
                .tag("identities")
                .operation_id("createTrust")
                .path_param("name", "The account", json!({ "type": "string" }))
                .body(body(&["issuer", "subject"], json!({
                    "issuer": { "type": "string" },
                    "subject": { "type": "string" },
                    "audience": { "type": "string" }
                }))),
            "Whom it trusts",
            "Trust",
        )))
        .response_json(409, "It trusts them already", schema("Problem")),
        ("DELETE", "/v1/service-accounts/:name/trusts/:id") => missing(
            op.summary("No longer trusts a program")
                .description("The keys it was given in exchange end within the hour.")
                .tag("identities")
                .operation_id("deleteTrust")
                .path_param("name", "The account", json!({ "type": "string" }))
                .path_param("id", "The trust", json!({ "type": "integer" }))
                .response(204, "Done"),
        ),
        ("GET", "/v1/vulnerabilities") => ok(
            op.summary("How many vulnerabilities each application has")
                .tag("security")
                .operation_id("countVulnerabilities"),
            "The applications, by name",
            list_of("VulnerabilityCount"),
        ),
        ("GET", "/v1/apps/:id/vulnerabilities") => missing(ok(
            app_id(
                op.summary("The vulnerabilities known in what an application runs")
                    .description(
                        "For each environment, those of the libraries its lock files name, as \
                         last looked up: each night, and after each deployment.",
                    )
                    .tag("security")
                    .operation_id("getVulnerabilities"),
            ),
            "Its environments",
            schema("AppVulnerabilities"),
        )),
        ("POST", "/v1/apps/:id/vulnerabilities/look") => missing(ok(
            app_id(
                op.summary("Looks the vulnerabilities of an application up now")
                    .tag("security")
                    .operation_id("lookVulnerabilitiesUp"),
            )
            .response_json(503, "Nobody is asked, or nobody answers", schema("Problem")),
            "Its environments",
            schema("AppVulnerabilities"),
        )),
        ("PUT", "/v1/apps/:id/vulnerabilities/waivers/:advisory") => missing(invalid(ok(
            app_id(
                op.summary("Lets an application live with a vulnerability")
                    .description(
                        "It is no longer told nor counted, until it is over. One is known by its \
                         identifier or by one of its other names.",
                    )
                    .tag("security")
                    .operation_id("waiveVulnerability"),
            )
            .path_param("advisory", "The vulnerability, like `CVE-2021-44906`", json!({ "type": "string" }))
            .body(body(&["reason", "days"], json!({
                "reason": { "type": "string", "maxLength": 500 },
                "days": { "type": "integer", "minimum": 1, "maximum": 365 }
            }))),
            "It does",
            schema("VulnerabilityWaiver"),
        ))),
        ("DELETE", "/v1/apps/:id/vulnerabilities/waivers/:advisory") => missing(ok(
            app_id(
                op.summary("No longer lets it")
                    .tag("security")
                    .operation_id("unwaiveVulnerability"),
            )
            .path_param("advisory", "The vulnerability", json!({ "type": "string" })),
            "Which one",
            object(&["removed"], json!({ "removed": { "type": "string" } })),
        )),
        ("GET", "/v1/apps/:id/builds/:build/sbom") => missing(ok(
            app_id(
                op.summary("What a build is made of")
                    .description("A CycloneDX 1.6 bill of materials of the libraries its lock files name.")
                    .tag("security")
                    .operation_id("getBuildSbom"),
            )
            .path_param("build", "The build; `current`: the one production runs", json!({ "type": "string" })),
            "The bill of materials",
            json!({ "type": "object" }),
        )),
        ("GET", "/v1/apps/:id/builds/:build/provenance") => missing(ok(
            app_id(
                op.summary("What made a build, signed")
                    .description(
                        "A SLSA 1.0 provenance (an in-toto statement) in a DSSE envelope, signed \
                         with the key of `GET /v1/provenance-key` (Ed25519).",
                    )
                    .tag("security")
                    .operation_id("getBuildProvenance"),
            )
            .path_param("build", "The build; `current`: the one production runs", json!({ "type": "string" }))
            .response_json(503, "This server keeps no key", schema("Problem")),
            "The envelope",
            object(&["payloadType", "payload", "signatures"], json!({
                "payloadType": { "type": "string" },
                "payload": { "type": "string", "description": "The statement, in base64." },
                "signatures": { "type": "array", "items": { "type": "object", "required": ["keyid", "sig"], "properties": {
                    "keyid": { "type": "string" }, "sig": { "type": "string" }
                } } }
            })),
        )),
        ("GET", "/v1/anomalies") => ok(
            op.summary("What was unusual in the audit log")
                .description("The latest first. `open=true`: only what nobody said was expected; `limit`: 50 unless said, 500 at most.")
                .tag("security")
                .operation_id("listAnomalies"),
            "What was unusual",
            list_of("Anomaly"),
        ),
        ("PUT", "/v1/anomalies/:id") => missing(invalid(ok(
            op.summary("Say whether it was expected")
                .tag("security")
                .operation_id("answerAnomaly")
                .body(body(&["expected"], json!({ "expected": { "type": "boolean" } }))),
            "It, as it is now",
            schema("Anomaly"),
        ))),
        ("GET", "/v1/security-incidents") => ok(
            op.summary("The security incidents")
                .description("The latest first, with what could contain them. `open=true`: only those that are not over; `limit`: 50 unless said, 500 at most.")
                .tag("security")
                .operation_id("listSecurityIncidents"),
            "The incidents",
            list_of("SecurityIncident"),
        ),
        ("POST", "/v1/security-incidents") => missing(invalid(created(
            op.summary("Open one by hand")
                .description("`account`: the e-mail address of the account it is about, for what could contain it.")
                .tag("security")
                .operation_id("openSecurityIncident")
                .body(body(&["title"], json!({
                    "title": { "type": "string", "maxLength": 500 },
                    "account": { "type": ["string", "null"] }
                }))),
            "The incident",
            "SecurityIncident",
        ))),
        ("GET", "/v1/security-incidents/:id") => missing(ok(
            op.summary("One security incident")
                .tag("security")
                .operation_id("getSecurityIncident"),
            "The incident",
            schema("SecurityIncident"),
        )),
        ("POST", "/v1/security-incidents/:id/close") => missing(invalid(ok(
            op.summary("Say what it was: it is over")
                .tag("security")
                .operation_id("closeSecurityIncident")
                .body(body(&["cause"], json!({ "cause": { "type": "string", "maxLength": 500 } }))),
            "The incident",
            schema("SecurityIncident"),
        ))),
        ("POST", "/v1/security-incidents/:id/measures/:measure") => missing(invalid(ok(
            op.summary("Answer what could contain it")
                .description("What the situation asks for is checked again: an answer that comes too late, or for something done since, changes nothing (409). `undo` gives a locked account back, for who manages the users.")
                .tag("security")
                .operation_id("answerSecurityMeasure")
                .body(body(&["decision"], json!({
                    "decision": { "type": "string", "enum": ["approve", "refuse", "undo"] }
                }))),
            "The incident",
            schema("SecurityIncident"),
        ))),
        ("GET", "/v1/compliance") => ok(
            op.summary("What the installation asks of itself, and who does not follow it")
                .description("What `[compliance]` says, checked now.")
                .tag("security")
                .operation_id("getCompliance"),
            "The rules asked",
            list_of("ComplianceRule"),
        ),
        ("POST", "/v1/compliance/look") => ok(
            op.summary("The same, and what changed is told and written in the audit log")
                .description("As each night.")
                .tag("security")
                .operation_id("lookAtCompliance"),
            "The rules asked",
            list_of("ComplianceRule"),
        ),
        ("GET", "/v1/provenance-key") => ok(
            op.summary("The public key that checks the provenance of the builds")
                .tag("security")
                .operation_id("getProvenanceKey")
                .response_json(503, "This server keeps no key", schema("Problem")),
            "The key",
            object(&["id", "pem"], json!({ "id": { "type": "string" }, "pem": { "type": "string" } })),
        ),
        ("GET", "/v1/keys") => ok(
            op.summary("The keys of the server")
                .description(
                    "Each one by its fingerprint, never by its value: `secrets` (the master key, \
                     and those it replaced), `identities` (what signs who enters the applications), \
                     `nodes` (the authority of the nodes and of the regions), `database` and `backups` (made once).",
                )
                .tag("keys")
                .operation_id("listKeys"),
            "The keys",
            list_of("ServerKey"),
        ),
        ("POST", "/v1/keys/rotate") => invalid(ok(
            op.summary("Replaces a key")
                .description(
                    "`secrets`: a new master key, every key it protects wrapped again; nothing \
                     stops, no value changes, and the one before is kept for the backups made with \
                     it. `identities`: a new pair of keys; whoever is inside a protected \
                     application signs in to it again. `nodes`: a new authority, trusted beside the \
                     one in use until each node and each region has its next certificate; those \
                     `awaited` get theirs when they come back. `leave` ends it without them: they \
                     are to be revoked and registered again.",
                )
                .tag("keys")
                .operation_id("rotateKey")
                .body(body(&["key"], json!({
                    "key": { "type": "string", "enum": ["secrets", "identities", "nodes"] },
                    "leave": { "type": "boolean", "description": "With `nodes`: ends without those still awaited." }
                }))),
            "It is replaced",
            schema("RotatedKey"),
        ))
        .response_json(409, "The authority of the nodes is being replaced already, or is not", schema("Problem"))
        .response_json(503, "This server keeps none", schema("Problem")),
        ("DELETE", "/v1/keys/retired") => ok(
            op.summary("Forgets the master keys replaced")
                .description(
                    "At once, rather than after `[keys] keep_retired_days`: when one leaked. The \
                     secrets of a backup made with one of them open no more.",
                )
                .tag("keys")
                .operation_id("forgetRetiredKeys"),
            "Those forgotten",
            object(&["forgotten"], json!({ "forgotten": { "type": "array", "items": { "type": "string" } } })),
        )
        .response_json(503, "This server keeps none", schema("Problem")),
        ("GET", "/v1/access-rules") => ok(
            op.summary("The rules of access").tag("identities").operation_id("listAccessRules"),
            "The rules, by name",
            list_of("AccessRule"),
        ),
        ("PUT", "/v1/access-rules/:name") => missing(invalid(ok(
            op.summary("Writes a rule of access")
                .description(
                    "What is asked of a request beside a role: from these networks, at these hours, \
                     with a second factor, from a session opened a short while ago. Each part left \
                     out takes everything. A rule only refuses; every one that is about a request \
                     must be met. One about the owners (one that names no role is) is written by an \
                     owner, and one that would refuse whoever writes it to change it back is not \
                     taken.",
                )
                .tag("identities")
                .operation_id("setAccessRule")
                .path_param("name", "Its name", json!({ "type": "string" }))
                .body(body(&[], access_rule())),
            "The rule",
            schema("AccessRule"),
        ))),
        ("DELETE", "/v1/access-rules/:name") => missing(
            op.summary("Removes a rule of access")
                .tag("identities")
                .operation_id("deleteAccessRule")
                .path_param("name", "Its name", json!({ "type": "string" }))
                .response(204, "Removed"),
        ),
        ("GET", "/v1/users") => ok(
            op.summary("Every user").tag("users").operation_id("listUsers"),
            "The users",
            list_of("User"),
        ),
        ("POST", "/v1/users") => invalid(created(
            op.summary("Makes a user")
                .description("Nobody makes a user above their own role.")
                .tag("users")
                .operation_id("createUser")
                .body(body(&["email", "name", "role", "password"], json!({
                    "email": { "type": "string" },
                    "name": { "type": "string" },
                    "role": { "type": "string", "enum": ["guest", "viewer", "billing", "developer", "operator", "security", "admin", "owner"] },
                    "password": { "type": "string", "minLength": 12 }
                }))),
            "The user",
            "User",
        ))
        .response_json(409, "This e-mail address is taken", schema("Problem")),
        ("PATCH", "/v1/users/:id") => missing(invalid(ok(
            op.summary("Changes a user")
                .description("Disabling a user ends their sessions at once.")
                .tag("users")
                .operation_id("changeUser")
                .path_param("id", "The user", id("usr"))
                .body(body(&[], json!({
                    "name": { "type": "string" },
                    "role": { "type": "string", "enum": ["viewer", "developer", "admin", "owner"] },
                    "disabled": { "type": "boolean" }
                }))),
            "The user",
            schema("User"),
        ))),
        ("POST", "/v1/users/:id/totp/reset") => missing(invalid(
            op.summary("Turns off the two-factor authentication of a user who lost it")
                .description(
                    "For someone who lost both their phone and their recovery codes: their \
                     sessions end, and they sign in with their password. From a session only.",
                )
                .tag("users")
                .operation_id("resetTotp")
                .path_param("id", "The user", id("usr"))
                .response(204, "Off"),
        ))
        .response_json(409, "It is off already", schema("Problem")),
        ("DELETE", "/v1/users/:id/identity") => missing(
            op.summary("Forgets who a user is at the provider people sign in with")
                .description(
                    "For an account linked to the wrong person: their sessions end, and the next \
                     to sign in there with the address of the account is linked to it.",
                )
                .tag("users")
                .operation_id("unlinkIdentity")
                .path_param("id", "The user", id("usr"))
                .response(204, "Forgotten"),
        ),
        ("GET", "/v1/users/:id/access") => missing(ok(
            op.summary("What a user may do")
                .description(
                    "Their role on the installation with its permissions, and the roles given \
                     to them on one application or environment.",
                )
                .tag("users")
                .operation_id("userAccess")
                .path_param("id", "The user", id("usr")),
            "What they may do",
            schema("UserAccess"),
        )),
        ("POST", "/v1/users/:id/lock") => missing(invalid(ok(
            op.summary("Locks a user out")
                .description(
                    "Disables the user and ends their sessions. An owner is locked out only by \
                     an owner. Turning the user back on is `PATCH /v1/users/:id`.",
                )
                .tag("users")
                .operation_id("lockUser")
                .path_param("id", "The user", id("usr")),
            "The user, disabled",
            schema("User"),
        ))),
        ("GET", "/v1/roles") => ok(
            op.summary("Every role and every permission")
                .description(
                    "Each role with its permissions; each permission with the resource and the \
                     action it is about, the roles that have it, and whether a role given on \
                     one application carries it.",
                )
                .tag("auth")
                .operation_id("roles"),
            "The roles and the permissions",
            schema("Roles"),
        ),
        ("GET", "/v1/apps/:id/access") => missing(ok(
            app_id(
                op.summary("The roles given on an application")
                    .description(
                        "On the application and on its environments, beside the roles of the \
                         installation. Whoever manages the access of one environment only is \
                         shown that one.",
                    )
                    .tag("access")
                    .operation_id("listAccess"),
            ),
            "The roles given, the oldest first",
            list_of("AppAccess"),
        )),
        ("PUT", "/v1/apps/:id/access/:user") => missing(invalid(ok(
            app_id(
                op.summary("Gives a user a role on an application")
                    .description(
                        "On the whole application, or on one of its environments alone \
                         (`environment`). It replaces the role the user had there. The roles \
                         `owner` and `guest` are of the installation: they are not given on one \
                         thing. Nobody gives more than they hold there.",
                    )
                    .tag("access")
                    .operation_id("giveAccess")
                    .path_param("user", "The user: an id or an e-mail address", json!({ "type": "string" }))
                    .body(body(&["role"], json!({
                        "role": { "type": "string", "enum": ["viewer", "billing", "developer", "operator", "security", "admin"] },
                        "environment": { "type": "string", "description": "The name of one environment; left out: the whole application." }
                    }))),
            ),
            "The role given",
            schema("AppAccess"),
        ))),
        ("DELETE", "/v1/apps/:id/access/:user") => missing(invalid(
            app_id(
                op.summary("Takes back the role of a user on an application")
                    .tag("access")
                    .operation_id("takeAccess")
                    .path_param("user", "The user: an id or an e-mail address", json!({ "type": "string" }))
                    .query("environment", "The environment it was given on alone", json!({ "type": "string" })),
            )
            .response(204, "Taken back"),
        )),
        ("GET", "/v1/apps/:id/network") => missing(ok(
            app_id(
                op.summary("What an application reaches on the internal network")
                    .description(
                        "Whether applications are kept apart on this server, the service port of \
                         the application, what it was given to reach and what was given it.",
                    )
                    .tag("network")
                    .operation_id("getAppNetwork"),
            ),
            "The internal network of the application",
            schema("AppNetwork"),
        )),
        ("PUT", "/v1/apps/:id/network/reaches/:other") => missing(invalid(ok(
            app_id(
                op.summary("Lets an application reach another")
                    .description(
                        "One way: `:other` does not reach it for that. It takes managing both \
                         applications: nobody opens an application they do not manage. The \
                         rules of the server follow at once; the application learns where the \
                         other is (`HOSTRIX_SERVICE_<NAME>`) when its instances next start.",
                    )
                    .tag("network")
                    .operation_id("allowAppNetwork")
                    .path_param("other", "The application reached: an id or a name", json!({ "type": "string" })),
            ),
            "The internal network of the application",
            schema("AppNetwork"),
        ))),
        ("DELETE", "/v1/apps/:id/network/reaches/:other") => missing(ok(
            app_id(
                op.summary("An application no longer reaches another")
                    .description("From the side that connects. Refused by the server at once, where it keeps the applications apart.")
                    .tag("network")
                    .operation_id("denyAppNetwork")
                    .path_param("other", "The application reached: an id or a name", json!({ "type": "string" })),
            ),
            "The internal network of the application",
            schema("AppNetwork"),
        )),
        ("DELETE", "/v1/apps/:id/network/reached-by/:other") => missing(ok(
            app_id(
                op.summary("An application is no longer reached by another")
                    .description("From the side that is reached: who manages an application closes it to another without managing that other.")
                    .tag("network")
                    .operation_id("closeAppNetwork")
                    .path_param("other", "The application that connects: an id or a name", json!({ "type": "string" })),
            ),
            "The internal network of the application",
            schema("AppNetwork"),
        )),
        ("GET", "/v1/organizations") => ok(
            op.summary("The organisations")
                .description("Those shown to who asks: all of them, or those they have a role in.")
                .tag("organizations")
                .operation_id("listOrganizations"),
            "The organisations, by name",
            list_of("Organization"),
        ),
        ("POST", "/v1/organizations") => invalid(created(
            op.summary("Makes an organisation")
                .tag("organizations")
                .operation_id("createOrganization")
                .body(body(&["name"], json!({
                    "name": { "type": "string", "description": "Its name in addresses: lower case, digits and dashes." },
                    "title": { "type": "string", "description": "Its name for people." }
                }))),
            "The organisation, with no limit",
            "Organization",
        ))
        .response_json(409, "An organisation of this name exists", schema("Problem")),
        ("GET", "/v1/organizations/:org") => missing(ok(
            org(op.summary("One organisation")
                .tag("organizations")
                .operation_id("getOrganization")),
            "The organisation, what it uses of its quotas, and its projects",
            schema("OrganizationDetail"),
        )),
        ("PATCH", "/v1/organizations/:org") => missing(invalid(ok(
            org(op.summary("Changes the name of an organisation for people")
                .tag("organizations")
                .operation_id("changeOrganization")
                .body(body(&["title"], json!({ "title": { "type": "string" } })))),
            "The organisation",
            schema("Organization"),
        ))),
        ("DELETE", "/v1/organizations/:org") => missing(invalid(
            org(op.summary("Deletes an organisation")
                .description(
                    "With its projects, the roles given in it and its invitations. Refused (409) \
                     while it has applications.",
                )
                .tag("organizations")
                .operation_id("deleteOrganization")
                .query("confirm", "The name of the organisation, repeated", json!({ "type": "string" })))
            .response(204, "Deleted")
            .response_json(409, "It still has applications", schema("Problem")),
        )),
        ("PUT", "/v1/organizations/:org/quotas") => missing(invalid(ok(
            org(op.summary("Sets what an organisation may have")
                .description(
                    "Each limit is a number, or left out for none. A limit under what is used \
                     already removes nothing: nothing more is added. `max_instances` bounds \
                     every environment of its applications at once.",
                )
                .tag("organizations")
                .operation_id("setQuotas")
                .body(body(&[], json!({
                    "max_apps": { "type": ["integer", "null"], "minimum": 1 },
                    "max_projects": { "type": ["integer", "null"], "minimum": 1 },
                    "max_members": { "type": ["integer", "null"], "minimum": 1 },
                    "max_instances": { "type": ["integer", "null"], "minimum": 1, "maximum": 64 }
                })))),
            "The organisation",
            schema("Organization"),
        ))),
        ("GET", "/v1/organizations/:org/members") => missing(ok(
            org(op.summary("Who has a role on an organisation")
                .tag("organizations")
                .operation_id("listMembers")),
            "Its members, the oldest first",
            list_of("Member"),
        )),
        ("PUT", "/v1/organizations/:org/members/:user") => missing(invalid(ok(
            user(org(op.summary("Gives a user a role on an organisation")
                .description(
                    "It counts on all its projects and applications, and replaces the role the \
                     user had on it. Refused (409) when the organisation has all its members.",
                )
                .tag("organizations")
                .operation_id("giveMember")
                .body(body(&["role"], json!({ "role": { "type": "string", "enum": ["viewer", "billing", "developer", "operator", "security", "admin"] } }))))),
            "The member",
            schema("Member"),
        )))
        .response_json(409, "The quota of members is reached", schema("Problem")),
        ("DELETE", "/v1/organizations/:org/members/:user") => missing(
            user(org(op.summary("Takes a user out of an organisation")
                .description(
                    "Their role on it, and those they were given on its projects, its \
                     applications and their environments.",
                )
                .tag("organizations")
                .operation_id("takeMember")))
            .response(204, "Taken back"),
        ),
        ("GET", "/v1/organizations/:org/invitations") => missing(ok(
            org(op.summary("The invitations of an organisation still waiting")
                .tag("organizations")
                .operation_id("listInvitations")),
            "The invitations, the oldest first",
            list_of("Invitation"),
        )),
        ("POST", "/v1/organizations/:org/invitations") => missing(invalid(created(
            org(op.summary("Invites someone to an organisation")
                .description(
                    "HOSTRIX sends nothing: the token is shown once, to pass on. It is good for \
                     seven days and used once. Inviting the same address again replaces its \
                     invitation.",
                )
                .tag("organizations")
                .operation_id("invite")
                .body(body(&["email", "role"], json!({
                    "email": { "type": "string" },
                    "role": { "type": "string", "enum": ["viewer", "billing", "developer", "operator", "security", "admin"] }
                })))),
            "The invitation and its token",
            "InvitationMade",
        ))),
        ("DELETE", "/v1/organizations/:org/invitations/:invitation") => missing(
            org(op.summary("Withdraws an invitation")
                .tag("organizations")
                .operation_id("withdrawInvitation")
                .path_param("invitation", "The invitation", json!({ "type": "integer" })))
            .response(204, "Withdrawn"),
        ),
        ("POST", "/v1/invitations/look") => missing(invalid(ok(
            op.summary("What an invitation is, for who holds its token")
                .tag("organizations")
                .operation_id("lookInvitation")
                .body(body(&["token"], json!({ "token": { "type": "string" } }))),
            "The invitation",
            schema("InvitationLook"),
        ))),
        ("POST", "/v1/invitations/accept") => missing(invalid(ok(
            op.summary("Accepts an invitation")
                .description(
                    "Signed in with the address invited: the role is given (200). Not signed in, \
                     with `name` and `password`: the account is made, a `guest` of the \
                     installation, and joins (201). A token for another address is answered as \
                     one that does not exist.",
                )
                .tag("organizations")
                .operation_id("acceptInvitation")
                .body(body(&["token"], json!({
                    "token": { "type": "string" },
                    "name": { "type": "string" },
                    "password": { "type": "string", "minLength": 12 }
                }))),
            "Joined, with the account there was",
            schema("Joined"),
        )))
        .response_json(201, "Joined, with the account just made", schema("Joined"))
        .response_json(401, "The credential sent is not valid", schema("Problem"))
        .response_json(409, "The address has an account (sign in), or the organisation has all its members", schema("Problem")),
        ("GET", "/v1/organizations/:org/projects") => missing(ok(
            org(op.summary("The projects of an organisation")
                .tag("organizations")
                .operation_id("listProjects")),
            "Its projects, those shown to who asks, by name",
            list_of("Project"),
        )),
        ("POST", "/v1/organizations/:org/projects") => missing(invalid(created(
            org(op.summary("Makes a project in an organisation")
                .tag("organizations")
                .operation_id("createProject")
                .body(body(&["name"], json!({ "name": { "type": "string" } })))),
            "The project",
            "Project",
        )))
        .response_json(409, "A project of this name exists, or the quota is reached", schema("Problem")),
        ("GET", "/v1/organizations/:org/projects/:project") => missing(ok(
            project(org(op.summary("One project")
                .tag("organizations")
                .operation_id("getProject"))),
            "The project and its applications, those shown to who asks",
            schema("ProjectDetail"),
        )),
        ("DELETE", "/v1/organizations/:org/projects/:project") => missing(
            project(org(op.summary("Deletes a project")
                .description("With the roles given on it. Refused (409) while it has applications.")
                .tag("organizations")
                .operation_id("deleteProject")))
            .response(204, "Deleted")
            .response_json(409, "It still has applications", schema("Problem")),
        ),
        ("GET", "/v1/organizations/:org/status-pages") => missing(ok(
            org(
                op.summary("The status pages of an organisation")
                    .description("And its applications, that may be on one.")
                    .tag("organizations")
                    .operation_id("listStatusPages"),
            ),
            "Its pages, by name",
            schema("StatusPages"),
        )),
        ("PUT", "/v1/organizations/:org/status-pages/:page") => missing(invalid(ok(
            org(
                op.summary("Writes a status page")
                    .description(
                        "Everybody reads it at `/status/:page`, without an account, in English, \
                         French or Spanish: how these applications go, their last 30 days, and \
                         when their incidents were; never what was seen. Audited.",
                    )
                    .tag("organizations")
                    .operation_id("setStatusPage")
                    .path_param("page", "Its name, in its address", json!({ "type": "string" }))
                    .body(body(&["apps"], json!({
                        "title": { "type": "string", "maxLength": 80, "description": "Its name, unless given." },
                        "apps": { "type": "array", "minItems": 1, "maxItems": 50, "items": status_app() },
                        "notice": { "type": ["string", "null"], "maxLength": 1000, "description": "Said to everybody at the top: works that are coming, what is being repaired." }
                    }))),
            ),
            "The pages of the organisation",
            schema("StatusPages"),
        )))
        .response_json(409, "Another organisation has this name", schema("Problem")),
        ("DELETE", "/v1/organizations/:org/status-pages/:page") => missing(ok(
            org(
                op.summary("Removes a status page")
                    .tag("organizations")
                    .operation_id("deleteStatusPage")
                    .path_param("page", "Its name", json!({ "type": "string" })),
            ),
            "The pages left",
            schema("StatusPages"),
        )),
        ("GET", "/status/:page") => missing(
            op.summary("How applications go, for everybody")
                .description("A page of HTML, in the language of who reads it.")
                .tag("organizations")
                .operation_id("readStatusPage")
                .path_param("page", "Its name", json!({ "type": "string" }))
                .response(200, "The page"),
        ),
        ("GET", "/v1/organizations/:org/projects/:project/variables") => missing(ok(
            project(org(op.summary("The variables a project gives to all its applications")
                .description(
                    "The plain ones with their value, the secrets without it. What an application \
                     has of its own, in its `hostrix.toml` or written in HOSTRIX, is given in \
                     their place.",
                )
                .tag("organizations")
                .operation_id("getProjectVariables"))),
            "The variables, by name",
            schema("ProjectVariables"),
        )),
        ("PATCH", "/v1/organizations/:org/projects/:project/variables") => missing(invalid(ok(
            project(org(op.summary("Writes variables that a project gives to all its applications")
                .description(
                    "As for an environment of an application: those named change, the others stay. \
                     They are used from the next deployment of each application, or at once with \
                     `apply` (all those that run are deployed again, the same commit). Secrets \
                     take `manage_secrets` too. Audited, without the values.",
                )
                .tag("organizations")
                .operation_id("changeProjectVariables")
                .body(body(&[], json!({
                    "set": { "type": "object", "additionalProperties": { "type": "string" } },
                    "dotenv": { "type": "string", "description": "The text of a `.env` file." },
                    "secret": { "type": "array", "items": { "type": "string" }, "description": "Those set that are secrets." },
                    "plain": { "type": "array", "items": { "type": "string" }, "description": "Those set that are not, whatever their name." },
                    "unset": { "type": "array", "items": { "type": "string" } },
                    "apply": { "type": "boolean" }
                }))))),
            "What changed, and the variables now",
            schema("ProjectVariablesChanged"),
        )))
        .response_json(409, "A secret is not made plain: unset it first", schema("Problem"))
        .response_json(503, "The server keeps no secrets", schema("Problem")),
        ("GET", "/v1/organizations/:org/projects/:project/access") => missing(ok(
            project(org(op.summary("Who has a role on a project")
                .tag("organizations")
                .operation_id("listProjectAccess"))),
            "The roles given on it, the oldest first",
            list_of("Member"),
        )),
        ("PUT", "/v1/organizations/:org/projects/:project/access/:user") => missing(invalid(ok(
            user(project(org(op.summary("Gives a user a role on a project")
                .description("It counts on the applications of the project, and replaces the role the user had on it.")
                .tag("organizations")
                .operation_id("giveProjectAccess")
                .body(body(&["role"], json!({ "role": { "type": "string", "enum": ["viewer", "billing", "developer", "operator", "security", "admin"] } })))))),
            "The role given",
            schema("Member"),
        )))
        .response_json(409, "The quota of members is reached", schema("Problem")),
        ("DELETE", "/v1/organizations/:org/projects/:project/access/:user") => missing(
            user(project(org(op.summary("Takes back the role of a user on a project")
                .tag("organizations")
                .operation_id("takeProjectAccess"))))
            .response(204, "Taken back"),
        ),
        ("PUT", "/v1/apps/:id/project") => missing(invalid(ok(
            app_id(op.summary("Puts an application in a project")
                .description(
                    "It changes who has access to it: it takes managing the access of the \
                     application, and managing the applications of the project it goes to. \
                     Coming into an organisation counts against its quota. What it runs with that \
                     the project it leaves gave it becomes its own.",
                )
                .tag("organizations")
                .operation_id("putApp")
                .body(body(&["organization", "project"], json!({
                    "organization": { "type": "string" },
                    "project": { "type": "string" }
                })))),
            "Where it is now",
            schema("Placed"),
        )))
        .response_json(409, "The quota of applications is reached", schema("Problem")),
        ("DELETE", "/v1/apps/:id/project") => missing(
            app_id(op.summary("Takes an application out of its project")
                .description("It is of the installation alone again. What it runs with that the project gave it becomes its own.")
                .tag("organizations")
                .operation_id("takeApp"))
            .response(204, "Taken out"),
        ),
        ("GET", "/v1/audit") => invalid(ok(
            op.summary("The audit log, newest first")
                .tag("users")
                .operation_id("listAudit")
                .query("limit", "At most this many entries (1 to 500, 100 by default)", json!({ "type": "integer" }))
                .query("before", "Entries before this sequence number", json!({ "type": "integer" }))
                .query("app", "One application", id("app"))
                .query("action", "Actions starting with this (`app.`)", json!({ "type": "string" }))
                .query("user", "One user", id("usr")),
            "The entries",
            list_of("AuditEntry"),
        )),
        ("GET", "/v1/audit/regions") => invalid(ok(
            op.summary("The audit logs collected from the regions, newest first")
                .tag("users")
                .operation_id("listCollectedAudit")
                .query("limit", "At most this many entries (1 to 500, 100 by default)", json!({ "type": "integer" }))
                .query("before", "Entries before this `id`", json!({ "type": "integer" }))
                .query("cluster", "The server of one region", json!({ "type": "string" }))
                .query("action", "Actions starting with this (`app.`)", json!({ "type": "string" })),
            "The entries",
            list_of("CollectedEntry"),
        )),
        ("GET", "/v1/audit/collection") => ok(
            op.summary("How far the audit logs were collected and sent on")
                .tag("users")
                .operation_id("getAuditCollection"),
            "What was collected, and what was sent",
            schema("AuditCollection"),
        ),
        ("GET", "/v1/audit/integrity") => ok(
            op.summary("Whether the audit log is whole, and still the one that was copied")
                .tag("users")
                .operation_id("checkAudit")
                .description(
                    "The whole chain is read again: every number, every link, every hash. \
                     Then it is checked against its copy, kept apart from the database in \
                     files of its own and sent with the backups: entries removed from the \
                     end, a log rewritten or a database put back from an older backup are \
                     found. A broken log is an answer (`intact` false, `problems` says \
                     what), not an error.",
                ),
            "What was found",
            schema("AuditIntegrity"),
        ),
        ("GET", "/v1/apps") => ok(
            op.summary("Every application, by name").tag("apps").operation_id("listApps"),
            "The applications",
            list_of("App"),
        ),
        ("POST", "/v1/apps") => invalid(created(
            op.summary("Makes an application and its production environment")
                .tag("apps")
                .operation_id("createApp")
                .description(
                    "With `organization` and `project`, it is made in that project, by whoever \
                     manages the applications there, if the quota of the organisation lets it; \
                     with neither, it is of the installation alone.",
                )
                .body(body(&["name"], json!({
                    "name": { "type": "string" },
                    "organization": { "type": "string", "description": "The organisation of the project: its id or its name." },
                    "project": { "type": "string", "description": "The project to make it in: its id or its name." },
                    "repository": { "type": "string", "description": "`owner/name` on GitHub, or the address of one that is elsewhere." },
                    "branch": { "type": "string", "description": "Its default branch, unless given; `main` when it cannot be read." },
                    "auto_deploy": { "type": "boolean", "description": "Whether each push deploys it; for an image, each new one, looked for every hour. Yes unless said, except for an image." },
                    "image": body(&["image"], app_image())
                }))),
            "The application (its address is in `Location`)",
            "App",
        ))
        .response_json(503, "An image, and no container engine on this server", schema("Problem"))
        .response_json(409, "An application of this name exists", schema("Problem")),
        ("GET", "/v1/apps/:id") => missing(ok(
            app_id(op.summary("One application").tag("apps").operation_id("getApp")),
            "The application, its environments and domains",
            schema("AppDetail"),
        )),
        ("GET", "/v1/apps/:id/mode") => missing(ok(
            app_id(
                op.summary("How an application runs, and why")
                    .description(
                        "Native process or container: the mode chosen in the dashboard (`override`), \
                         and the mode of the release running in production with who decided it \
                         (`dashboard`, `manifest`, `project`, `server`) and the reasons. \
                         Set or clear the override with `PATCH /v1/apps/:id` `{mode}`.",
                    )
                    .tag("apps")
                    .operation_id("getAppMode"),
            ),
            "The mode of the application",
            schema("AppMode"),
        )),
        ("GET", "/v1/apps/:id/releases") => missing(ok(
            app_id(
                op.summary("The releases of an application")
                    .description(
                        "Those of an environment, the newest first (`limit`, 50 by default, 500 at most). Each \
                         carries its configuration as it was frozen when it was made (artifact and \
                         digest, mode and why, port, limits, health check, variables, names of the \
                         secrets, volumes, commit) and the SHA-256 of that configuration.",
                    )
                    .tag("apps")
                    .operation_id("listReleases")
                    .query("limit", "How many releases (1 to 500, 50 by default)", json!({ "type": "integer" }))
                    .query("environment", "Its environment (`production` without it)", json!({ "type": "string" })),
            ),
            "The releases, the newest first",
            list_of("ReleaseSummary"),
        )),
        ("GET", "/v1/apps/:id/deployments") => missing(ok(
            app_id(
                op.summary("The last deployments of an application")
                    .description(
                        "The newest first (`limit`, 20 by default, 200 at most), each with the step it \
                         reached and how it ended. Follow the ones running with the `deployment_*` \
                         events.",
                    )
                    .tag("apps")
                    .operation_id("listDeployments")
                    .query("limit", "How many (1 to 200, 20 by default)", json!({ "type": "integer" })),
            ),
            "The deployments, the newest first",
            list_of("Deployment"),
        )),
        ("POST", "/v1/apps/:id/restart") => missing(app_id(
            op.summary("Starts an application again")
                .description(
                    "The release running in an environment, as it was frozen: new instances take the \
                     traffic once healthy, then the old ones stop. Ends its quarantine. Answered at \
                     once (202); follow it with the `deployment_*` events. Audited.",
                )
                .tag("apps")
                .operation_id("restartApp")
                .query("environment", "Its environment (`production` without it)", json!({ "type": "string" }))
                .response_json(202, "Asked for", object(&["release", "version"], json!({
                    "release": { "type": "string" },
                    "version": { "type": "integer" }
                })))
                .response_json(409, "Nothing was deployed yet", schema("Problem")),
        )),
        ("POST", "/v1/apps/:id/rollback") => missing(invalid(
            app_id(
                op.summary("Goes back to an earlier release")
                    .description(
                        "The release before the current one, or `version`. It starts again exactly as \
                         it was frozen, with no build, and takes the traffic once healthy; the current \
                         release stays if it does not. Answers 409 when there is nothing to go back to \
                         or the release cannot be started again, or when a destructive migration was \
                         made since (`force` goes back all the same). Follow it with the \
                         `deployment_*` events.",
                    )
                    .tag("apps")
                    .operation_id("rollbackApp")
                    .query("environment", "Its environment (`production` without it)", json!({ "type": "string" }))
                    .body(body(&[], json!({
                        "version": { "type": "integer", "description": "The version to go back to." },
                        "force": { "type": "boolean", "description": "Even over a destructive migration." }
                    })))
                    .response_json(202, "The rollback started", schema("RollingBack"))
                    .response_json(409, "Nothing to go back to, or the release cannot run again", schema("Problem")),
            ),
        )),
        ("GET", "/v1/apps/:id/domains") => missing(ok(
            app_id(
                op.summary("The domains of an application")
                    .description(
                        "Its custom domains and its automatic sub-domain, each with its DNS \
                         verification and the state of its certificate.",
                    )
                    .tag("domains")
                    .operation_id("listDomains"),
            ),
            "The domains",
            list_of("Domain"),
        )),
        ("POST", "/v1/apps/:id/domains") => missing(invalid(
            app_id(
                op.summary("Adds a custom domain")
                    .description(
                        "To an environment of the application (production when not said). Its DNS \
                         is checked at once: verified \
                         when every address it resolves to is the server's. A domain not pointing here \
                         yet is kept; `verification.hint` says which record to set, then verify it \
                         again. A verified domain is routed and gets its certificate. The names under \
                         the base domain are reserved to the applications they name (409), as is a \
                         domain already used.",
                    )
                    .tag("domains")
                    .operation_id("addDomain")
                    .body(body(&["hostname"], json!({
                        "hostname": { "type": "string", "description": "Like `shop.com` or `www.shop.com`." },
                        "environment": { "type": "string", "description": "The environment it serves; `production` when not said." },
                        "forward_to": { "type": "string", "description": "Another domain of the environment, that its visitors are sent to: `shop.com` for `www.shop.com`." }
                    })))
                    .response_json(201, "Added, with its verification", schema("DomainChecked"))
                    .response_json(409, "Used already, or reserved", schema("Problem"))
                    .response_json(503, "The server manages no domains", schema("Problem")),
            ),
        )),
        ("POST", "/v1/apps/:id/domains/:hostname/verify") => missing(
            hostname(app_id(
                op.summary("Checks the DNS of a domain again")
                    .description(
                        "Verified when every address it resolves to is the server's; a domain that \
                         no longer points here loses its verification and its certificate state.",
                    )
                    .tag("domains")
                    .operation_id("verifyDomain")
                    .response_json(400, "The addresses of the server are unknown", schema("Problem"))
                    .response_json(503, "The server manages no domains", schema("Problem")),
            ))
            .response_json(200, "Its verification", schema("DomainChecked")),
        ),
        ("PUT", "/v1/apps/:id/domains/:hostname/forward") => missing(invalid(
            hostname(app_id(
                op.summary("Sends the visitors of a domain to another one")
                    .description(
                        "At the same path, with a permanent redirection (308) that browsers ask \
                         again after an hour. The other one is of the same environment, and shows \
                         the site itself. Audited.",
                    )
                    .tag("domains")
                    .operation_id("forwardDomain")
                    .body(body(&["to"], json!({
                        "to": { "type": "string", "description": "Like `shop.com`, for `www.shop.com`." }
                    })))
                    .response_json(409, "One of them is already in another redirection", schema("Problem")),
            ))
            .response_json(200, "The domain", schema("Domain")),
        )),
        ("DELETE", "/v1/apps/:id/domains/:hostname/forward") => missing(
            hostname(app_id(
                op.summary("Has a domain show the site again")
                    .description("Instead of sending its visitors to another one. Audited.")
                    .tag("domains")
                    .operation_id("unforwardDomain"),
            ))
            .response(204, "It shows the site"),
        ),
        ("DELETE", "/v1/apps/:id/domains/:hostname") => missing(
            hostname(app_id(
                op.summary("Removes a domain")
                    .description("Its route goes with it.")
                    .tag("domains")
                    .operation_id("removeDomain")
                    .response_json(503, "The server manages no domains", schema("Problem")),
            ))
            .response(204, "Removed"),
        ),
        ("GET", "/v1/alerts") => ok(
            op.summary("The channels of the alerts and the last deliveries")
                .description(
                    "The newest first (200 kept), each with why it failed if it did. `added`: the \
                     channels added from the dashboard.",
                )
                .tag("system")
                .operation_id("listAlerts")
                .response_json(503, "No alert channel is configured", schema("Problem")),
            "The channels and the deliveries",
            object(&["channels", "added", "deliveries"], json!({
                "channels": { "type": "array", "items": { "type": "string" } },
                "added": { "oneOf": [{ "type": "null" }, list_of("AlertChannel")], "description": "`null` when none can be added from here." },
                "deliveries": list_of("Delivery")
            })),
        ),
        ("POST", "/v1/alerts/test") => ok(
            op.summary("Sends a test to every alert channel")
                .description("Rules and cooldown aside; answers how each channel took it.")
                .tag("system")
                .operation_id("testAlerts")
                .response_json(503, "No alert channel is configured", schema("Problem")),
            "One delivery per channel",
            list_of("Delivery"),
        ),
        ("PUT", "/v1/alerts/channels/:channel") => invalid(ok(
            op.summary("Adds a channel to the alerts, or changes one added so")
                .description(
                    "Once a test reached it. `slack`, `discord`, `ntfy` and `webhook` have a \
                     `url` in HTTPS that leads to the Internet; `ntfy` may have an access token \
                     and `webhook` a key signing its JSON, in `secret`; `telegram` has the token \
                     of the bot in `secret` and the id of the chat in `to`; `email` has its \
                     addresses in `to`, and `smtp` unless the configuration gives one. What is in \
                     the configuration is changed there: 409. Audited.",
                )
                .tag("system")
                .operation_id("addAlertChannel")
                .body(body(&["kind"], json!({
                    "kind": { "type": "string", "enum": ["email", "slack", "discord", "ntfy", "telegram", "webhook"] },
                    "url": { "type": ["string", "null"] },
                    "secret": { "type": ["string", "null"] },
                    "to": { "type": "array", "items": { "type": "string" } },
                    "smtp": { "oneOf": [{ "type": "null" }, object(
                        &["host", "port", "username", "password", "from"],
                        json!({
                            "host": { "type": "string" },
                            "port": { "type": "integer", "enum": [465, 587, 2525, 25], "description": "465: TLS from the start; else STARTTLS, always." },
                            "username": { "type": "string" },
                            "password": { "type": "string" },
                            "from": { "type": "string" }
                        }),
                    )] }
                })))
                .response_json(409, "It is in the configuration, or there are too many", schema("Problem"))
                .response_json(503, "None is added from here", schema("Problem")),
            "The channel",
            schema("AlertChannel"),
        )),
        ("DELETE", "/v1/alerts/channels/:channel") => op
            .summary("Removes a channel added from the dashboard")
            .description("Audited.")
            .tag("system")
            .operation_id("removeAlertChannel")
            .response(204, "Removed")
            .response_json(404, "No such channel added so", schema("Problem"))
            .response_json(503, "None is added from here", schema("Problem")),
        ("GET", "/v1/status") => ok(
            op.summary("The state of the whole server")
                .description(
                    "Checked now: each application against its release (instances running, \
                     unhealthy, crash loop) and the share of its requests that fail, the proxy and \
                     its routes, each certificate against its end, the backups against their \
                     interval and their last restore drill, the disk, memory and processors, the \
                     nodes, and what is kept (read again every day). `fault` says what kind of \
                     trouble, `since` since when. The worst first; `level` is the worst of all.",
                )
                .tag("system")
                .operation_id("status")
                .response_json(503, "The server has no monitor", schema("Problem")),
            "The report",
            schema("Status"),
        ),
        ("GET", "/v1/incidents") => ok(
            op.summary("What went wrong on the server")
                .description(
                    "The newest first: what was wrong, since when, as bad as it got, how it ended \
                     and how long it took. Kept a year.",
                )
                .tag("system")
                .operation_id("listIncidents")
                .query("app", "Only those of this application (its id or its name)", json!({ "type": "string" }))
                .query("open", "`true`: only those not over", json!({ "type": "boolean" }))
                .query("limit", "How many (1 to 500, 50 by default)", json!({ "type": "integer" })),
            "The incidents",
            list_of("Incident"),
        ),
        ("GET", "/v1/incidents/:id") => missing(invalid(
            op.summary("One incident, whole")
                .description(
                    "With how it changed, what was measured in the quarter of an hour before, the last \
                     lines of the application when it began, and every repair asked or made.",
                )
                .tag("system")
                .operation_id("getIncident")
                .path_param("id", "The incident", json!({ "type": "integer" }))
                .response_json(200, "The incident", schema("IncidentDetail")),
        )),
        ("POST", "/v1/incidents/:id") => missing(invalid(ok(
            op.summary("Sees to an incident, or says something of it")
                .description(
                    "`take`: the caller sees to it, which the others are shown; `release`: nobody \
                     does any more; `note`: only what is said. For whoever may deploy what it is \
                     about; one about the server itself takes the role of the installation. Audited.",
                )
                .tag("system")
                .operation_id("actOnIncident")
                .path_param("id", "The incident", json!({ "type": "integer" }))
                .body(body(&["action"], json!({
                    "action": { "type": "string", "enum": ["take", "release", "note"] },
                    "text": { "type": "string", "maxLength": 2000 }
                }))),
            "The incident",
            schema("IncidentDetail"),
        )))
        .response_json(409, "Someone else sees to it, nobody does, or it is over", schema("Problem")),
        ("GET", "/v1/approvals") => ok(
            op.summary("What waits for the answer of who asks")
                .description(
                    "The repairs HOSTRIX asks to make, what it recommends and the measures of the \
                     security incidents, in one list: only what the caller may answer now, what \
                     expires first coming first. Each is answered by its own route, given in \
                     `answer`, which checks it again.",
                )
                .tag("system")
                .operation_id("listApprovals"),
            "What waits",
            list_of("Approval"),
        ),
        ("GET", "/v1/recommendations") => invalid(ok(
            op.summary("What HOSTRIX recommends")
                .description(
                    "Found every hour from what was measured, spent and broken, about what the \
                     caller may see the metrics of; the newest first. `open` (by default): those to \
                     answer, and those being applied; `all`: those of before too, a year back, with \
                     what they gave. Nothing is ever applied by itself.",
                )
                .tag("system")
                .operation_id("listRecommendations")
                .query("state", "`open` (by default) or `all`", json!({ "type": "string", "enum": ["open", "all"] }))
                .query("limit", "How many (1 to 500, 50 by default)", json!({ "type": "integer" }))
                .query("before", "Those before this one, to read further back", json!({ "type": "integer" })),
            "The recommendations",
            list_of("Recommendation"),
        )),
        ("GET", "/v1/recommendations/:id") => missing(ok(
            op.summary("One recommendation")
                .description("With what it gave, when it was applied.")
                .tag("system")
                .operation_id("getRecommendation")
                .path_param("id", "The recommendation", json!({ "type": "integer" })),
            "The recommendation",
            schema("Recommendation"),
        )),
        ("POST", "/v1/recommendations/:id") => missing(invalid(
            op.summary("Answers a recommendation")
                .description(
                    "`approve` takes the `conditions` read: they are worked out again first, and it \
                     is refused (409) when they are no longer those, when it is too old, or when it \
                     was answered already. A scale is then asked as if by hand, and followed: `done` \
                     once in place, `failed` after an hour. `refuse` is kept to for 30 days, unless \
                     what it holds for changes. Needs `deploy` for an application, `manage_apps` for \
                     what is of an organisation, `manage_settings` for the server. Audited.",
                )
                .tag("system")
                .operation_id("answerRecommendation")
                .path_param("id", "The recommendation", json!({ "type": "integer" }))
                .body(body(&["decision"], json!({
                    "decision": { "type": "string", "enum": ["approve", "refuse"] },
                    "conditions": { "type": "string", "description": "Those read; needed to approve." },
                    "note": { "type": "string", "maxLength": 500, "description": "Why, for those who read it later." }
                })))
                .response_json(202, "The recommendation, as it is now", schema("Recommendation"))
                .response_json(409, "It changed, it is too old, or it was answered", schema("Problem"))
                .response_json(503, "This server recommends nothing", schema("Problem")),
        )),
        ("GET", "/v1/apps/:id/environments/:env/forecast") => missing(ok(
            env_name(app_id(
                op.summary("Where what an environment takes is going")
                    .description(
                        "The highest memory and CPU of one instance, day by day over the last 30, and \
                         where they are going: what they will be in 30 days, and when they reach the \
                         limit, if they go on. One odd day changes nothing.",
                    )
                    .tag("apps")
                    .operation_id("environmentForecast")
                    .response_json(503, "This server recommends nothing", schema("Problem")),
            )),
            "Its memory, then its CPU",
            list_of("Outlook"),
        )),
        ("GET", "/v1/apps/:id/environments/:env/estimate") => missing(invalid(ok(
            env_name(app_id(
                op.summary("What a deployment would cost, before it")
                    .description(
                        "What the environment would cost a month (730 hours) with these instances and \
                         limits, those not said as they are; at the prices of now, before any plan, \
                         discount or tax, its processor and its memory only. And whether there is \
                         room for it, beside what runs.",
                    )
                    .tag("apps")
                    .operation_id("estimateEnvironment")
                    .query("instances", "How many (1 to 1000)", json!({ "type": "integer" }))
                    .query("memory_mib", "The memory of one (16 to 1048576)", json!({ "type": "integer" }))
                    .query("cpu_millis", "The CPU of one, in thousandths (10 to 1024000)", json!({ "type": "integer" }))
                    .response_json(503, "This server recommends nothing", schema("Problem")),
            )),
            "What it would cost",
            schema("Estimate"),
        ))),
        ("POST", "/v1/capacity/simulate") => invalid(ok(
            op.summary("What would happen if a node were lost, or added")
                .description(
                    "The real placement decides, on the nodes as they are now; nothing is asked of \
                     them, and nothing is kept. Without a cluster, this server is the only node \
                     (`this-server`).",
                )
                .tag("nodes")
                .operation_id("simulateCapacity")
                .body(body(&[], json!({
                    "lose": { "type": "array", "items": { "type": "string" }, "description": "Nodes lost, by name, or a whole region: `region:eu`." },
                    "add": { "type": "array", "description": "Nodes added.", "items": object(&["memory_mib", "cpu_millis"], json!({
                        "count": { "type": "integer", "default": 1 },
                        "memory_mib": { "type": "integer" },
                        "cpu_millis": { "type": "integer" },
                        "labels": { "type": "object", "additionalProperties": { "type": "string" } }
                    })) },
                    "place": object(&["instances", "memory_mib"], json!({
                        "instances": { "type": "integer" },
                        "memory_mib": { "type": "integer", "description": "Of one instance." },
                        "cpu_millis": { "type": "integer", "description": "Of one instance." },
                        "constraints": { "type": "object", "additionalProperties": { "type": "string" } },
                        "regions": { "type": "array", "items": { "type": "string" } },
                        "countries": { "type": "array", "items": { "type": "string" } },
                        "spread": { "type": "string", "enum": ["node", "zone", "region"] }
                    }))
                })))
                .response_json(503, "This server recommends nothing", schema("Problem")),
            "What would happen",
            schema("Simulated"),
        )),
        ("GET", "/v1/repairs") => ok(
            op.summary("What HOSTRIX repaired, or asks to repair")
                .description(
                    "The newest first (`limit`, 50 by default, 500 at most): what was wrong, what \
                     makes HOSTRIX think so and how sure it is, what repairs it and what that may \
                     cost, who allowed it, and what it did.",
                )
                .tag("system")
                .operation_id("listRepairs")
                .query("limit", "How many (1 to 500, 50 by default)", json!({ "type": "integer" })),
            "The repairs",
            list_of("Repair"),
        ),
        ("POST", "/v1/repairs/:id") => missing(invalid(
            op.summary("Answers a repair HOSTRIX asks to make")
                .description(
                    "`approve` makes it now, unless the fault is gone meanwhile; `refuse` leaves it, \
                     and it is not asked again for a while. Needs `deploy` for an interruption, \
                     `manage_settings` for what deletes, `manage_owners` for what may lose data. \
                     Audited.",
                )
                .tag("system")
                .operation_id("answerRepair")
                .path_param("id", "The repair", json!({ "type": "integer" }))
                .body(body(&["decision"], json!({
                    "decision": { "type": "string", "enum": ["approve", "refuse"] }
                })))
                .response_json(202, "The repair, as it is now", schema("Repair"))
                .response_json(409, "Nothing is asked any more", schema("Problem"))
                .response_json(503, "This server repairs nothing by itself", schema("Problem")),
        )),
        ("GET", "/v1/metrics") => invalid(ok(
            op.summary("What the server uses")
                .description(
                    "CPU, load, memory and swap, the disk of the data, the network: the last sample \
                     (every 15 seconds) and the `window` before it (`15m`, `1h` by default, `24h` at \
                     most) averaged into at most 120 points.",
                )
                .tag("system")
                .operation_id("hostMetrics")
                .query("window", "How far back: 15m, 1h, 24h", json!({ "type": "string" }))
                .response_json(503, "The server keeps no metrics", schema("Problem")),
            "The server",
            schema("HostMetrics"),
        )),
        ("GET", "/v1/apps/:id/metrics") => missing(invalid(ok(
            app_id(
                op.summary("What an application uses")
                    .description(
                        "Its live instances, their CPU and memory (a process with its children, a \
                         container from its engine), the network of its containers, the size of its \
                         volumes; the last sample and the `window` before it.",
                    )
                    .tag("apps")
                    .operation_id("appMetrics")
                    .query("window", "How far back: 15m, 1h, 24h", json!({ "type": "string" }))
                    .response_json(503, "The server keeps no metrics", schema("Problem")),
            ),
            "The application",
            schema("AppMetrics"),
        ))),
        ("GET", "/v1/apps/:id/traffic") => missing(invalid(ok(
            app_id(
                op.summary("The requests for an application")
                    .description(
                        "What the proxy counted of the requests it was the application's to answer                          (those of its domains, and of the paths routed to it): how many per second,                          how long until the headers of the answer, how many failed (answered 5xx, or                          not answered by any instance), how available it was (the share that did not                          fail), and how many requests and upgraded connections were under way. The                          last sample (every 15 seconds), the whole `window` as one, and the window                          gathered into at most 120 points. Counted by the proxy of this server, since                          it started.",
                    )
                    .tag("apps")
                    .operation_id("appTraffic")
                    .query("window", "How far back: 15m, 1h, 24h", json!({ "type": "string" }))
                    .response_json(503, "The server keeps no metrics, or does not count the requests of its proxy", schema("Problem")),
            ),
            "The requests for the application",
            schema("AppTraffic"),
        ))),
        ("GET", "/v1/apps/:id/usage") => missing(invalid(ok(
            app_id(
                op.summary("What an application used over the days")
                    .description(
                        "What its instances took of the machine and the requests the proxy counted for                          it, added up hour by hour and kept in the database (`[metrics] keep_days`, 90                          by default), so it survives a restart: the average and the highest of its CPU,                          memory and instances, its volumes, the bytes its containers exchanged, its                          requests, errors, availability and times to answer. `days` back from now (7 by                          default), a point by `hour` (the default up to two days) or by `day` (UTC);                          only the hours and days something was kept of have a point, and `total` is                          everything as one.",
                    )
                    .tag("apps")
                    .operation_id("appUsage")
                    .query("days", "How many days back, today included: 1 to 730 (7 by default)", json!({ "type": "integer", "minimum": 1, "maximum": 730 }))
                    .query("by", "A point by hour or by day", json!({ "type": "string", "enum": ["hour", "day"] }))
                    .response_json(503, "The server keeps no metrics, or not the hours of use", schema("Problem")),
            ),
            "What the application used",
            schema("AppUsage"),
        ))),
        ("GET", "/v1/report") => invalid(ok(
            op.summary("A report of the last days, to take away")
                .description(
                    "For each application the caller may see the metrics of: what it used over the \
                     last `days` (the hours measured, its CPU, memory and instances, its requests, \
                     errors, availability and p95, as the usage of an application says them; null \
                     when the hours of use are not kept or nothing was kept of it) and how many \
                     incidents it had, how many critical, and for how long. Then the incidents \
                     going on in the period, those of the server included for who sees the whole \
                     installation. `format=markdown` answers it as a text to read \
                     (`text/markdown`); `format=csv` as a table (`text/csv`), the applications \
                     (`section=apps`, the default) or the incidents (`section=incidents`), both \
                     as a file to save.",
                )
                .tag("apps")
                .operation_id("report")
                .query("days", "How many days back, today included: 1 to 730 (30 by default)", json!({ "type": "integer", "minimum": 1, "maximum": 730 }))
                .query("format", "How it is written", json!({ "type": "string", "enum": ["json", "csv", "markdown"] }))
                .query("section", "With `format=csv`: which table", json!({ "type": "string", "enum": ["apps", "incidents"] })),
            "The report",
            schema("Report"),
        )),
        ("GET", "/v1/consumption") => invalid(ok(
            op.summary("What the whole installation used, thing by thing and day by day")
                .description(
                    "A machine, a database and a disk count for what they were given, a machine \
                     that is stopped for its disk alone; an application and a bucket for what was \
                     measured. What was not seen (this server was down) or did not work is not \
                     counted. It stays once the thing is gone.",
                )
                .tag("billing")
                .operation_id("consumption")
                .query("month", "A month (`2026-11`); the one under way by default", json!({ "type": "string" }))
                .query("from", "In place of a month: the first day (`2026-11-01`)", json!({ "type": "string", "format": "date" }))
                .query("to", "With `from`: the last day, included; today by default", json!({ "type": "string", "format": "date" })),
            "What was used",
            schema("Consumption"),
        )),
        ("GET", "/v1/organizations/:org/consumption") => missing(invalid(ok(
            org(op.summary("What an organisation used, thing by thing and day by day")
                .description("As `GET /v1/consumption`, for one organisation.")
                .tag("billing")
                .operation_id("organizationConsumption")
                .query("month", "A month (`2026-11`); the one under way by default", json!({ "type": "string" }))
                .query("from", "In place of a month: the first day (`2026-11-01`)", json!({ "type": "string", "format": "date" }))
                .query("to", "With `from`: the last day, included; today by default", json!({ "type": "string", "format": "date" }))),
            "What was used",
            schema("Consumption"),
        ))),
        ("GET", "/v1/billing/settings") => ok(
            op.summary("Who bills, in what, and with which taxes")
                .description("Euros and no taxes until it is said otherwise.")
                .tag("billing")
                .operation_id("billingSettings"),
            "Who bills",
            schema("BillingSettings"),
        ),
        ("PUT", "/v1/billing/settings") => invalid(ok(
            op.summary("Says who bills, in what, and with which taxes")
                .description("The currency stays (409) once there are invoices in it. Audited.")
                .tag("billing")
                .operation_id("setBillingSettings")
                .body(body(&["currency"], json!({
                    "currency": { "type": "string", "pattern": "^[A-Z]{3}$" },
                    "seller": { "type": "string", "maxLength": 200 },
                    "address": { "type": "string", "maxLength": 500 },
                    "tax_number": { "type": "string", "maxLength": 100 },
                    "tax_bps": { "type": "integer", "minimum": 0, "maximum": 10000 },
                    "terms": { "type": "string", "maxLength": 2000 },
                    "automatic": { "type": "boolean" }
                })))
                .response_json(409, "There are invoices in another currency", schema("Problem")),
            "Who bills",
            schema("BillingSettings"),
        )),
        ("GET", "/v1/billing/tariffs") => ok(
            op.summary("The prices there were, are and will be")
                .tag("billing")
                .operation_id("listTariffs"),
            "The tariffs, the first to apply first",
            list_of("Tariff"),
        ),
        ("POST", "/v1/billing/tariffs") => invalid(created(
            op.summary("Sets prices, from a day on")
                .description(
                    "In place of all those before. A price not said is 0. `since` is today at the \
                     earliest, but for the first tariff. Audited.",
                )
                .tag("billing")
                .operation_id("addTariff")
                .body(body(&[], json!({
                    "since": { "type": ["string", "null"], "format": "date", "description": "Today by default." },
                    "rates": body(&[], rates()),
                    "kinds": { "type": "object", "additionalProperties": body(&[], rates()), "description": "The prices of the applications, machines, databases, volumes, buckets or backups, in place of the others." }
                }))),
            "The tariff",
            "Tariff",
        )),
        ("DELETE", "/v1/billing/tariffs/:tariff") => missing(
            op.summary("Takes back prices that do not apply yet")
                .description("Audited.")
                .tag("billing")
                .operation_id("deleteTariff")
                .path_param("tariff", "Which one", json!({ "type": "integer" }))
                .response(204, "Taken back")
                .response_json(409, "They apply already", schema("Problem")),
        ),
        ("GET", "/v1/billing/plans") => ok(
            op.summary("What an organisation may subscribe to")
                .tag("billing")
                .operation_id("listPlans"),
            "The plans, by name",
            list_of("Plan"),
        ),
        ("PUT", "/v1/billing/plans/:plan") => invalid(ok(
            op.summary("Makes a plan, or changes it")
                .description("Who has it keeps what they subscribed to. Audited.")
                .tag("billing")
                .operation_id("setPlan")
                .path_param("plan", "Its name", json!({ "type": "string" }))
                .body(body(&["monthly"], json!({
                    "description": { "type": "string", "maxLength": 500 },
                    "monthly": { "type": "integer", "minimum": 0 },
                    "included": { "type": "integer", "minimum": 0 }
                }))),
            "The plan",
            schema("Plan"),
        )),
        ("DELETE", "/v1/billing/plans/:plan") => missing(
            op.summary("Offers a plan no more")
                .description("Who has it keeps it. Audited.")
                .tag("billing")
                .operation_id("deletePlan")
                .path_param("plan", "Its name", json!({ "type": "string" }))
                .response(204, "Offered no more"),
        ),
        ("POST", "/v1/billing/close") => invalid(ok(
            op.summary("Closes a month")
                .description(
                    "An invoice is made for each organisation that used or subscribed to \
                     something: it no longer changes. From two hours after the end of the month \
                     on (409 before). Done again, it makes those that are missing. Audited.",
                )
                .tag("billing")
                .operation_id("closeMonth")
                .body(body(&["month"], json!({ "month": { "type": "string", "description": "`2026-11`" } })))
                .response_json(409, "It is not over", schema("Problem")),
            "What was made",
            object(&["invoices"], json!({
                "invoices": { "type": "array", "items": { "type": "string" }, "description": "The numbers of the invoices made now." }
            })),
        )),
        ("GET", "/v1/billing/reconciliation") => invalid(ok(
            op.summary("Compares what was counted in a month")
                .description(
                    "The invoices with what is counted now, the applications with their hours of \
                     use, each thing with the time there was. Nothing is changed.",
                )
                .tag("billing")
                .operation_id("reconcile")
                .query("month", "A month (`2026-11`); the one under way by default", json!({ "type": "string" })),
            "What does not add up",
            schema("Reconciliation"),
        )),
        ("GET", "/v1/billing/invoices") => invalid(ok(
            op.summary("The invoices of every organisation")
                .description("The newest first, those of the organisations that are gone too; without those a rule of access keeps from whoever asks.")
                .tag("billing")
                .operation_id("listInvoices")
                .query("month", "Those of a month (`2026-11`) only", json!({ "type": "string" })),
            "The invoices",
            list_of("Invoice"),
        )),
        ("GET", "/v1/billing/invoices/:number") => missing(invalid(ok(
            op.summary("An invoice, whoever it is for")
                .description(
                    "`format=markdown`, `csv` or `html` (a page to print) answers it as a file \
                     to save.",
                )
                .tag("billing")
                .operation_id("anyInvoice")
                .path_param("number", "Its number (`2026-00001`)", json!({ "type": "string" }))
                .query("format", "`json` by default", json!({ "type": "string", "enum": ["json", "csv", "markdown", "html"] })),
            "The invoice",
            schema("Bill"),
        ))),
        ("GET", "/v1/organizations/:org/billing") => missing(ok(
            org(op.summary("How an organisation is billed")
                .description("Its plan, what is taken off, its credits, its budget.")
                .tag("billing")
                .operation_id("organizationBilling")),
            "How it is billed",
            schema("Billing"),
        )),
        ("GET", "/v1/organizations/:org/bill") => missing(invalid(ok(
            org(op.summary("What a month costs an organisation")
                .description(
                    "As its invoice says once the month is closed; worked out now before, with \
                     where the month is going. The amounts are in millionths of the currency.",
                )
                .tag("billing")
                .operation_id("organizationBill")
                .query("month", "A month (`2026-11`); the one under way by default", json!({ "type": "string" }))),
            "The bill",
            schema("Bill"),
        ))),
        ("GET", "/v1/organizations/:org/bills") => missing(invalid(ok(
            org(op.summary("What the last months cost an organisation")
                .description("The newest first; those before anything was used are left out.")
                .tag("billing")
                .operation_id("organizationBills")
                .query("months", "How many: 1 to 36 (12 by default)", json!({ "type": "integer", "minimum": 1, "maximum": 36 }))),
            "The months",
            list_of("BillMonth"),
        ))),
        ("GET", "/v1/organizations/:org/invoices/:number") => missing(invalid(ok(
            org(op.summary("An invoice")
                .description(
                    "`format=markdown`, `csv` or `html` (a page to print) answers it as a file \
                     to save.",
                )
                .tag("billing")
                .operation_id("invoice")
                .path_param("number", "Its number (`2026-00001`)", json!({ "type": "string" }))
                .query("format", "`json` by default", json!({ "type": "string", "enum": ["json", "csv", "markdown", "html"] }))),
            "The invoice",
            schema("Bill"),
        ))),
        ("PUT", "/v1/organizations/:org/plan") => missing(invalid(ok(
            org(op.summary("Subscribes an organisation to a plan")
                .description(
                    "Whole months: from the one under way on for a first plan, from the next one \
                     otherwise. The plan stays as it is now. Audited.",
                )
                .tag("billing")
                .operation_id("subscribe")
                .body(body(&["plan"], json!({
                    "plan": { "type": ["string", "null"], "description": "Null: no plan any more." },
                    "since": { "type": ["string", "null"], "description": "The first month (`2026-11`)." }
                })))),
            "How it is billed",
            schema("Billing"),
        ))),
        ("PUT", "/v1/organizations/:org/discount") => missing(invalid(ok(
            org(op.summary("Takes something off what an organisation pays")
                .description("In place of what was taken off then; with `until`, that comes back after. Audited.")
                .tag("billing")
                .operation_id("setDiscount")
                .body(body(&["percent"], json!({
                    "percent": { "type": "integer", "minimum": 0, "maximum": 100, "description": "0: nothing any more." },
                    "reason": { "type": "string", "maxLength": 200 },
                    "since": { "type": ["string", "null"], "description": "The first month; the one under way by default." },
                    "until": { "type": ["string", "null"], "description": "The last month; for good by default." }
                })))),
            "How it is billed",
            schema("Billing"),
        ))),
        ("PUT", "/v1/organizations/:org/budget") => missing(invalid(ok(
            org(op.summary("Says what an organisation means to spend a month at most")
                .description(
                    "It is told of (the event `budget_alert`, for who may see its bills, and the \
                     alerts of the server) at 80 %, at 100 %, and when the month is going past \
                     it. Nothing stops. Audited.",
                )
                .tag("billing")
                .operation_id("setBudget")
                .body(body(&["amount"], json!({
                    "amount": { "type": ["integer", "null"], "minimum": 1, "description": "In millionths of the currency; null: no budget." }
                })))),
            "How it is billed",
            schema("Billing"),
        ))),
        ("POST", "/v1/organizations/:org/credits") => missing(invalid(created(
            org(op.summary("Gives a credit to an organisation")
                .description("It pays the months to come before the taxes, the first to end first. Audited.")
                .tag("billing")
                .operation_id("giveCredit")
                .body(body(&["amount", "reason"], json!({
                    "amount": { "type": "integer", "minimum": 1 },
                    "reason": { "type": "string", "maxLength": 200 },
                    "expires": { "type": ["string", "null"], "format": "date", "description": "The last day it is worth something." }
                })))),
            "The credit",
            "Credit",
        ))),
        ("DELETE", "/v1/organizations/:org/credits/:credit") => missing(
            org(op.summary("Takes back what is left of a credit")
                .description("Audited.")
                .tag("billing")
                .operation_id("takeCreditBack")
                .path_param("credit", "Which one", json!({ "type": "integer" })))
            .response(204, "Taken back"),
        ),
        ("GET", "/v1/recovery") => invalid(ok(
            op.summary("What would be lost, and how long it would take to be back")
                .description(
                    "The server (for who sees the whole installation) and each application the \
                     caller may see, each with its objectives (RPO, the hours of data that may be \
                     lost; RTO, the minutes a restore may take) and what is measured: the age of \
                     the newest backup holding its data, now and at worst over the last `days`; \
                     how long its last restore took, a control restore included.",
                )
                .tag("apps")
                .operation_id("recovery")
                .query("days", "How many days back, for the worst measures: 1 to 365 (30 by default)", json!({ "type": "integer", "minimum": 1, "maximum": 365 }))
                .response_json(503, "No backup destination", schema("Problem")),
            "The objectives, and the measures",
            object(&["days", "server", "apps"], json!({
                "days": { "type": "integer" },
                "server": { "oneOf": [schema("Recovery"), { "type": "null" }] },
                "apps": { "type": "array", "items": schema("Recovery") }
            })),
        )),
        ("GET", "/v1/apps/:id/recovery") => missing(invalid(ok(
            app_id(
                op.summary("What would be lost of an application, and how long it would take")
                    .description("As `GET /v1/recovery`, for one application.")
                    .tag("apps")
                    .operation_id("appRecovery")
                    .query("days", "How many days back, for the worst measures: 1 to 365 (30 by default)", json!({ "type": "integer", "minimum": 1, "maximum": 365 }))
                    .response_json(503, "No backup destination", schema("Problem")),
            ),
            "Its objectives, and the measures",
            schema("Recovery"),
        ))),
        ("PUT", "/v1/apps/:id/recovery") => missing(invalid(ok(
            app_id(
                op.summary("Says what may be lost of an application, and how long it may take")
                    .description(
                        "Replaces its objectives. One that is not met is a check of the health of \
                         the server, alerted as the others; a backup is then made when what would \
                         be lost exceeds the objective, as `[healing]` allows. Audited.",
                    )
                    .tag("apps")
                    .operation_id("setAppRecovery")
                    .body(body(&[], json!({
                        "rpo_hours": { "type": ["integer", "null"], "minimum": 0, "maximum": 8760, "description": "The hours of data that may be lost; 0: no objective; null or not said: as the server." },
                        "rto_minutes": { "type": ["integer", "null"], "minimum": 0, "maximum": 43200, "description": "The minutes a restore may take; 0: no objective; null or not said: as the server." }
                    })))
                    .response_json(503, "No backup destination", schema("Problem")),
            ),
            "Its objectives, and the measures",
            schema("Recovery"),
        ))),
        ("GET", "/v1/advice") => invalid(ok(
            op.summary("Where something is advised, and what it frees")
                .description(
                    "Every environment the caller may see the metrics of where a change is advised \
                     (see the advice of one environment), those given too much first, the most \
                     memory freed first; `memory_mib` and `cpu_millis` are what lowering frees over \
                     them together. Environments that fit, that run nothing or that were not \
                     measured long enough are left out.",
                )
                .tag("apps")
                .operation_id("adviceOverview")
                .query("days", "How many days back, today included: 1 to 90 (7 by default)", json!({ "type": "integer", "minimum": 1, "maximum": 90 }))
                .response_json(503, "The server keeps no metrics, or not the hours of use", schema("Problem")),
            "What is advised",
            schema("AdviceOverview"),
        )),
        ("GET", "/v1/apps/:id/environments/:env/advice") => missing(invalid(ok(
            env_name(app_id(
                op.summary("What is advised for an environment")
                    .description(
                        "What each of its instances took over the last `days` (the highest and the \
                         average of one, measured every 15 seconds and kept by the hour) against what \
                         it is given (the limits and the instances of the release running), and the \
                         changes advised, each with its reason: a limit is sized on the highest one \
                         instance took plus 30 %, lowered only when that frees a fifth of it, raised \
                         once the highest reached nine tenths of it; one instance fewer only when \
                         several are nearly idle, never under its bounds, and never when it scales by \
                         itself. Nothing is advised before 24 hours were measured (`enough`), and \
                         `note` says why when nothing is. Nothing is ever applied by itself: see \
                         `advice/apply`.",
                    )
                    .tag("apps")
                    .operation_id("environmentAdvice")
                    .query("days", "How many days back, today included: 1 to 90 (7 by default)", json!({ "type": "integer", "minimum": 1, "maximum": 90 }))
                    .response_json(503, "The server keeps no metrics, or not the hours of use", schema("Problem")),
            )),
            "What is advised",
            schema("EnvironmentAdvice"),
        ))),
        ("POST", "/v1/apps/:id/environments/:env/advice/apply") => missing(invalid(
            env_name(app_id(
                op.summary("Applies the advice read for an environment")
                    .description(
                        "`advice` is the `id` of the advice read. It is worked out again, over the same \
                         `days`, and applied only if it is still that one: otherwise (the environment \
                         was scaled since, it took more, or nothing is advised any more) it is refused \
                         (409) and must be read again. Applied as a scale by hand: the release running \
                         is made again with what is proposed (a new version, the same build) and put in \
                         service, the one before running until it is healthy. Answered at once (202); \
                         follow it with the `deployment_*` events. Audited, with the changes and what \
                         they free.",
                    )
                    .tag("apps")
                    .operation_id("applyEnvironmentAdvice")
                    .query("days", "How many days back, today included: 1 to 90 (7 by default)", json!({ "type": "integer", "minimum": 1, "maximum": 90 }))
                    .body(body(&["advice"], json!({
                        "advice": { "type": "string", "description": "The `id` of the advice read." }
                    })))
                    .response_json(202, "Asked for", schema("AdviceApplied"))
                    .response_json(409, "The advice is no longer the one named, or nothing is advised", schema("Problem"))
                    .response_json(503, "The server keeps no metrics, or not the hours of use", schema("Problem")),
            )),
        )),
        ("GET", "/v1/apps/:id/triggers") => missing(ok(
            app_id(
                op.summary("What calls an application without a visitor")
                    .description(
                        "Its queues, the events and the hours that call it, its workflows, as its \
                         release in production says (`[queues]`, `[[triggers]]`, `[workflows]` of \
                         `hostrix.toml`), with what waits in each queue.",
                    )
                    .tag("apps")
                    .operation_id("listTriggers")
                    .response_json(503, "The server makes no executions", schema("Problem")),
            ),
            "What calls it",
            schema("Triggers"),
        )),
        ("GET", "/v1/apps/:id/executions") => missing(invalid(ok(
            app_id(
                op.summary("The executions of an application")
                    .description(
                        "The calls HOSTRIX made to it, or will: asked by the API, messages of its \
                         queues, events, hours, workflows (their steps are in the detail). The newest \
                         first, 50 by default (500 at most); what ended is kept 14 days.",
                    )
                    .tag("apps")
                    .operation_id("listExecutions")
                    .query("state", "Those in this state", json!({ "type": "string", "enum": ["waiting", "running", "succeeded", "failed", "cancelled"] }))
                    .query("source", "Those started by this", json!({ "type": "string", "enum": ["asked", "queue", "event", "schedule", "workflow"] }))
                    .query("name", "Those of this queue, event, schedule, workflow or path", json!({ "type": "string" }))
                    .query("before", "Those older than this one", id("exe"))
                    .query("limit", "How many: 1 to 500", json!({ "type": "integer", "minimum": 1, "maximum": 500 }))
                    .response_json(503, "The server makes no executions", schema("Problem")),
            ),
            "The executions",
            list_of("Execution"),
        ))),
        ("POST", "/v1/apps/:id/executions") => missing(invalid(app_id(
            op.summary("Has HOSTRIX call an application")
                .description(
                    "One of `path` (called as it is), `command` (run once in an instance of its own, \
                     with the release, the variables and the volumes of production; it needs \
                     `manage_secrets` too, and its last lines are its `answer`), `queue` (a \
                     message), `workflow` (a run) or `event` (one of applications, with a dot in its name: the applications of the \
                     same project that ask for it are called). HOSTRIX sends a POST with `payload`, \
                     and tries again after 408, 425, 429, 5xx or no answer, later each time. Made at \
                     least once: `X-Hostrix-Execution` is the same at each attempt. Answered at once \
                     (202) with what was started of this application; with a `key` used before, what \
                     was started then.",
                )
                .tag("apps")
                .operation_id("startExecution")
                .body(body(&[], json!({
                    "path": { "type": "string", "description": "The path called, as /emails." },
                    "command": { "type": "string", "maxLength": 1000, "description": "The command run, as `python manage.py migrate`: once, 15 minutes without timeout_secs." },
                    "queue": { "type": "string" },
                    "workflow": { "type": "string" },
                    "event": { "type": "string", "description": "As order.paid." },
                    "payload": { "description": "What is sent: any JSON; a text goes as it is with a content_type. 256 KiB at most." },
                    "content_type": { "type": "string", "description": "application/json without it." },
                    "delay_secs": { "type": "integer", "minimum": 0, "maximum": 2_592_000, "description": "How long it waits first." },
                    "key": { "type": "string", "description": "Asked twice with the same one, it is made once." },
                    "attempts": { "type": "integer", "minimum": 1, "maximum": 20, "description": "With path or command: 5 without it." },
                    "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 3600, "description": "With path or command: 60 without it." },
                    "backoff_secs": { "type": "integer", "minimum": 1, "maximum": 3600, "description": "With path or command: 10 without it. It doubles each time." }
                })))
                .response_json(202, "What was started", list_of("Execution"))
                .response_json(429, "Too many wait already, or what is sent is too large", schema("Problem"))
                .response_json(503, "The server makes no executions", schema("Problem")),
        ))),
        ("GET", "/v1/apps/:id/executions/:execution") => missing(invalid(ok(
            app_id(
                op.summary("One execution")
                    .description(
                        "With what was sent, the last answer, and the steps of a workflow.",
                    )
                    .tag("apps")
                    .operation_id("getExecution")
                    .path_param("execution", "Its id", id("exe"))
                    .response_json(503, "The server makes no executions", schema("Problem")),
            ),
            "The execution",
            schema("WholeExecution"),
        ))),
        ("POST", "/v1/apps/:id/executions/:execution") => missing(invalid(ok(
            app_id(
                op.summary("Tries an execution again, or stops it")
                    .description(
                        "`retry`: one that failed or was cancelled, with all its attempts; of a \
                         workflow, the steps that did not succeed. `cancel`: one that waits or runs; \
                         the application may have done part of it. Audited.",
                    )
                    .tag("apps")
                    .operation_id("changeExecution")
                    .path_param("execution", "Its id", id("exe"))
                    .body(body(&["do"], json!({
                        "do": { "type": "string", "enum": ["retry", "cancel"] }
                    })))
                    .response_json(409, "Not in a state where this can be done", schema("Problem"))
                    .response_json(503, "The server makes no executions", schema("Problem")),
            ),
            "The execution, as it is now",
            schema("Execution"),
        ))),
        ("GET", "/v1/apps/:id/traces") => missing(invalid(ok(
            app_id(
                op.summary("The newest requests recorded for an application")
                    .description(
                        "Every request the proxy forwards is in a trace (W3C Trace Context): the \
                         application receives it in `traceparent`, the answer says it in \
                         `traceresponse`. The span of each request recorded (`[tracing] \
                         sample_percent`) is kept in memory, the newest `[tracing] keep` for the \
                         whole server; a restart starts again from nothing. The newest first, 50 by \
                         default (500 at most).",
                    )
                    .tag("apps")
                    .operation_id("recentTraces")
                    .query("limit", "How many, the newest first: 1 to 500 (50 by default)", json!({ "type": "integer", "minimum": 1, "maximum": 500 }))
                    .query("min_ms", "Those that took this long or more, in milliseconds", json!({ "type": "integer", "minimum": 0 }))
                    .query("failed", "Only those answered 5xx, or not answered", json!({ "type": "boolean" }))
                    .query("path", "Those whose path starts with this", json!({ "type": "string" }))
                    .response_json(503, "The server keeps no traces", schema("Problem")),
            ),
            "The requests recorded",
            list_of("Span"),
        ))),
        ("GET", "/v1/apps/:id/traces/:trace") => missing(invalid(ok(
            app_id(
                op.summary("One trace: its requests and the lines of the logs that name it")
                    .description(
                        "The requests of the trace to this application still kept, the oldest first, \
                         and the lines of its logs (200 at most) that hold the trace id or the \
                         `X-Request-Id` of one of its first requests: what the application writes is \
                         found when it writes one of them. Not found when nothing is kept of it.",
                    )
                    .tag("apps")
                    .operation_id("trace")
                    .path_param("trace", "The trace id: 32 hexadecimal digits", json!({ "type": "string", "pattern": "^[0-9a-fA-F]{32}$" }))
                    .response_json(503, "The server keeps no traces", schema("Problem")),
            ),
            "The trace",
            schema("Trace"),
        ))),
        ("GET", "/v1/apps/:id/logs") => missing(invalid(ok(
            app_id(
                op.summary("Searches the logs of an application")
                    .description(
                        "What its instances wrote, kept rotated and compressed: the last `limit` lines \
                         (200 by default, 5000 at most), or the first after the number `after`.",
                    )
                    .tag("apps")
                    .operation_id("searchLogs")
                    .query("q", "Text the lines contain, case ignored", json!({ "type": "string" }))
                    .query("instance", "The lines of this instance only", json!({ "type": "string" }))
                    .query("since", "From this time (RFC 3339)", json!({ "type": "string", "format": "date-time" }))
                    .query("until", "Before this time (RFC 3339)", json!({ "type": "string", "format": "date-time" }))
                    .query("after", "The first lines after this number", json!({ "type": "integer" }))
                    .query("limit", "How many lines", json!({ "type": "integer" }))
                    .response_json(503, "The server keeps no logs", schema("Problem")),
            ),
            "The lines, in order",
            list_of("LogLine"),
        ))),
        ("GET", "/v1/apps/:id/logs/follow") => missing(invalid(ok(
            app_id(
                op.summary("Follows the logs of an application live")
                    .description(
                        "The lines after `after`; when there are none yet, waits up to `wait` seconds \
                         (25 by default, 30 at most) for them, and answers an empty list if none came. \
                         Ask again with the number of the last line received.",
                    )
                    .tag("apps")
                    .operation_id("followLogs")
                    .query("after", "The number of the last line received (0 at first)", json!({ "type": "integer" }))
                    .query("wait", "Seconds to wait for new lines", json!({ "type": "integer" }))
                    .response_json(503, "The server keeps no logs", schema("Problem")),
            ),
            "The new lines",
            list_of("LogLine"),
        ))),
        ("GET", "/v1/apps/:id/logs/destination") => missing(ok(
            app_id(op.summary("Where the logs of an application are sent")
                    .description("How many lines went since the server started, and why none goes any more. What \
                         opens the place is never shown.")
                    .tag("apps")
                    .operation_id("whereGoAppLogs"))
            .response_json(503, "The server keeps no logs", schema("Problem")),
            "Where they go, and how it goes",
            schema("LogDestination"),
        )),
        ("PUT", "/v1/apps/:id/logs/destination") => missing(invalid(ok(
            app_id(op.summary("Sends the logs of an application to a service outside this server")
                    .description(
                        "In OpenTelemetry over HTTP (protobuf), as they are written, from now on: `/v1/logs` \
                         is added to the address when it is not there. On the Internet only, reached by HTTPS. A test line is sent first: \
                         nothing is kept when it is not taken. Audited.",
                    )
                    .tag("apps")
                    .operation_id("sendAppLogs")
                    .body(body(&["address"], json!({
                        "address": { "type": "string", "description": "The address the service gives, like `https://otlp.example.com`." },
                        "headers": { "type": "object", "additionalProperties": { "type": "string", "format": "password" }, "description": "What opens it, by the name of the header." }
                    }))))
            .response_json(503, "The server keeps no logs", schema("Problem")),
            "Where they go from now on",
            schema("LogDestination"),
        ))),
        ("DELETE", "/v1/apps/:id/logs/destination") => missing(ok(
            app_id(op.summary("No longer sends the logs of an application elsewhere")
                    .description("What was sent stays there. Audited.")
                    .tag("apps")
                    .operation_id("keepAppLogsHere"))
            .response_json(503, "The server keeps no logs", schema("Problem")),
            "Where they still go",
            schema("LogDestination"),
        )),
        ("GET", "/v1/server/logs") => ok(
            op.summary("Where the logs of all the applications are sent")
                    .description("How many lines went since the server started, and why none goes any more. What \
                         opens the place is never shown.")
                    .tag("system")
                    .operation_id("whereGoAllLogs")
            .response_json(503, "The server keeps no logs", schema("Problem")),
            "Where they go, and how it goes",
            schema("LogDestination"),
        ),
        ("PUT", "/v1/server/logs") => invalid(ok(
            op.summary("Sends the logs of all the applications to a service outside this server")
                    .description(
                        "In OpenTelemetry over HTTP (protobuf), as they are written, from now on: `/v1/logs` \
                         is added to the address when it is not there. On this server, on its network or on the Internet. A test line is sent first: \
                         nothing is kept when it is not taken. Audited.",
                    )
                    .tag("system")
                    .operation_id("sendAllLogs")
                    .body(body(&["address"], json!({
                        "address": { "type": "string", "description": "The address the service gives, like `https://otlp.example.com`." },
                        "headers": { "type": "object", "additionalProperties": { "type": "string", "format": "password" }, "description": "What opens it, by the name of the header." }
                    })))
            .response_json(503, "The server keeps no logs", schema("Problem")),
            "Where they go from now on",
            schema("LogDestination"),
        )),
        ("DELETE", "/v1/server/logs") => missing(ok(
            op.summary("No longer sends the logs of all the applications elsewhere")
                    .description("What was sent stays there. Audited.")
                    .tag("system")
                    .operation_id("keepAllLogsHere")
            .response_json(503, "The server keeps no logs", schema("Problem")),
            "Where they still go",
            schema("LogDestination"),
        )),
        ("GET", "/v1/apps/:id/logs/live") => missing(invalid(
            app_id(
                op.summary("The logs of an application as it writes them (WebSocket)")
                    .description(
                        "Each message is a `LogLine` in JSON. `tail` sends the last lines first; \
                         `after` goes on from the number of a line already read, so nothing is \
                         lost across a reconnection. Signed and checked again as `GET /v1/events`.",
                    )
                    .tag("apps")
                    .operation_id("liveLogs")
                    .query("q", "Text the lines contain, case ignored", json!({ "type": "string" }))
                    .query("instance", "Lines of this instance only", json!({ "type": "string" }))
                    .query("tail", "The last lines to send first (1000 at most)", json!({ "type": "integer" }))
                    .query("after", "The number of the last line already read", json!({ "type": "integer" }))
                    .query("ticket", "A ticket, instead of the `Authorization` header", json!({ "type": "string" }))
                    .response(101, "Switching to the WebSocket protocol")
                    .response_json(426, "Not a WebSocket handshake", schema("Problem"))
                    .response_json(503, "The server keeps no logs", schema("Problem"))
                    .extend(json!({ "x-hostrix-messages": schema("LogLine") })),
            ),
        )),
        ("GET", "/v1/runtimes") => ok(
            op.summary("The language runtimes of the server")
                .description(
                    "Every runtime HOSTRIX knows: whether it installs it itself, the versions \
                     ready on this server (the newest first) and the programs it brings.",
                )
                .tag("system")
                .operation_id("runtimes")
                .response_json(503, "The server does not say what runtimes it holds", schema("Problem")),
            "The runtimes",
            list_of("RuntimeInfo"),
        ),
        ("GET", "/v1/database") => ok(
            op.summary("The embedded database")
                .description(
                    "NUAGE (the engine) and MEMOIRE (the models): their versions, what was \
                     checked of them at start, how many tables the database holds, its size, \
                     and how its backup is. Where the backup goes is not said.",
                )
                .tag("system")
                .operation_id("database"),
            "The database",
            schema("DatabaseInfo"),
        ),
        ("GET", "/v1/metrics/live") => invalid(
            op.summary("What the server uses, as it is measured (WebSocket)")
                .description(
                    "A message for each sample taken (every 15 seconds), the last one at once: \
                     `{\"type\": \"host\", \"sample\": HostSample}`. Signed and checked again as \
                     `GET /v1/events`.",
                )
                .tag("system")
                .operation_id("liveHostMetrics")
                .query("ticket", "A ticket, instead of the `Authorization` header", json!({ "type": "string" }))
                .response(101, "Switching to the WebSocket protocol")
                .response_json(426, "Not a WebSocket handshake", schema("Problem"))
                .response_json(503, "The server keeps no metrics", schema("Problem"))
                .extend(json!({ "x-hostrix-messages": schema("LiveMeasure") })),
        ),
        ("GET", "/v1/apps/:id/metrics/live") => missing(invalid(
            app_id(
                op.summary("What an application uses, as it is measured (WebSocket)")
                    .description(
                        "A message for each sample taken (every 15 seconds), the last ones at once: \
                         `{\"type\": \"app\", \"sample\": AppSample}` and, when the proxy counts its \
                         requests, `{\"type\": \"traffic\", \"sample\": TrafficPoint}`. Signed and \
                         checked again as `GET /v1/events`.",
                    )
                    .tag("apps")
                    .operation_id("liveAppMetrics")
                    .query("ticket", "A ticket, instead of the `Authorization` header", json!({ "type": "string" }))
                    .response(101, "Switching to the WebSocket protocol")
                    .response_json(426, "Not a WebSocket handshake", schema("Problem"))
                    .response_json(503, "The server keeps no metrics", schema("Problem"))
                    .extend(json!({ "x-hostrix-messages": schema("LiveMeasure") })),
            ),
        )),
        ("GET", "/v1/apps/:id/volumes") => missing(ok(
            app_id(
                op.summary("The volumes of an application")
                    .description(
                        "Its persistent volumes (folders of the server, kept across releases), where \
                         the running release mounts them, what they hold, and its quota for all of \
                         them together. Answers 503 when the server keeps no volumes.",
                    )
                    .tag("apps")
                    .operation_id("listVolumes")
                    .response_json(503, "The server keeps no volumes", schema("Problem")),
            ),
            "The volumes and the quota",
            schema("Volumes"),
        )),
        ("DELETE", "/v1/apps/:id/volumes/:name") => missing(
            volume_name(app_id(
                op.summary("Deletes a volume and its data")
                    .description(
                        "For good. Refused (409) while the running release of an environment \
                         mounts it: deploy one without it first.",
                    )
                    .tag("apps")
                    .operation_id("deleteVolume")
                    .response_json(409, "The running release mounts it", schema("Problem"))
                    .response_json(503, "The server keeps no volumes", schema("Problem")),
            ))
            .response(204, "Deleted"),
        ),
        ("POST", "/v1/apps/:id/volumes/:name/link") => missing(
            volume_name(app_id(
                op.summary("Gives the address of all a volume holds, in one file")
                    .description(
                        "An archive (`.tar.gz`) made as it is taken: the application goes on, and what it \
                         writes meanwhile is there or not. The address works for an hour, for whoever has it. \
                         Audited.",
                    )
                    .tag("apps")
                    .operation_id("takeVolume")
                    .response_json(409, "It is on a node, or HOSTRIX may not read all of it", schema("Problem"))
                    .response_json(503, "The server keeps no volumes", schema("Problem")),
            ))
            .response_json(201, "Its address", schema("Download")),
        ),
        ("GET", "/v1/volumes/deleted") => ok(
            op.summary("The volumes of the applications deleted")
                .description(
                    "Set aside for `storage.keep_deleted_days`, those of a service uninstalled \
                     without its data until somebody deletes them. The last deleted first.",
                )
                .tag("apps")
                .operation_id("listDeletedVolumes")
                .response_json(503, "The server keeps no volumes", schema("Problem")),
            "What is set aside",
            list_of("DeletedVolumes"),
        ),
        ("POST", "/v1/volumes/deleted/:id/give") => missing(invalid(ok(
            op.summary("Gives them to an application")
                .description(
                    "What it had in volumes of the same names is set aside in their place: nothing \
                     is lost, and giving them back undoes it. It is started again. Audited.",
                )
                .tag("apps")
                .operation_id("giveDeletedVolumes")
                .path_param("id", "What is set aside", json!({ "type": "string" }))
                .body(body(&["app"], json!({
                    "app": { "type": "string", "description": "The name of the application." }
                })))
                .response_json(409, "Its volumes are on a node", schema("Problem"))
                .response_json(503, "The server keeps no volumes", schema("Problem")),
            "What is still set aside",
            list_of("DeletedVolumes"),
        ))),
        ("DELETE", "/v1/volumes/deleted/:id") => missing(ok(
            op.summary("Deletes them for good")
                .description("Audited.")
                .tag("apps")
                .operation_id("deleteDeletedVolumes")
                .path_param("id", "What is set aside", json!({ "type": "string" }))
                .response_json(503, "The server keeps no volumes", schema("Problem")),
            "What is still set aside",
            list_of("DeletedVolumes"),
        )),
        ("GET", "/v1/apps/:id/backups") => missing(ok(
            app_id(
                op.summary("The backups of an application")
                    .description(
                        "Its own, besides those of the whole server: its volumes alone, encrypted, \
                         as its policy says. Answers 503 when the server has no destination.",
                    )
                    .tag("apps")
                    .operation_id("listAppBackups")
                    .response_json(503, "No backup destination", schema("Problem")),
            ),
            "Its policy, its backups and how they go",
            schema("AppBackups"),
        )),
        ("PUT", "/v1/apps/:id/backups") => missing(invalid(
            app_id(
                op.summary("Sets how an application is backed up")
                    .description(
                        "One every `every_hours`; each destination keeps the `keep_last` newest \
                         (short retention), and the last one of each of the `keep_daily` days, \
                         `keep_weekly` weeks and `keep_monthly` months (long retention). \
                         `destinations`: their names, none for all. Its volumes are frozen while \
                         they are archived. Audited.",
                    )
                    .tag("apps")
                    .operation_id("setAppBackups")
                    .body(backup_policy())
                    .response_json(200, "Set", schema("AppBackups"))
                    .response_json(503, "No backup destination", schema("Problem")),
            ),
        )),
        ("POST", "/v1/apps/:id/backups") => missing(
            app_id(
                op.summary("Backs an application up now")
                    .description(
                        "In the background, with the retention and the destinations of its policy, \
                         followed or not; the list says how it went. Audited.",
                    )
                    .tag("apps")
                    .operation_id("backUpApp")
                    .response_json(202, "Begun", schema("AppBackups"))
                    .response_json(409, "One is being made, or it has no volume", schema("Problem"))
                    .response_json(503, "No backup destination", schema("Problem")),
            ),
        ),
        ("GET", "/v1/apps/:id/backups/restorable") => missing(ok(
            app_id(
                op.summary("The backups an application can be restored from")
                    .description(
                        "Its own and those of the whole server, the newest first, asked of each \
                         destination.",
                    )
                    .tag("apps")
                    .operation_id("listRestorable")
                    .response_json(503, "No backup destination, or none answers", schema("Problem")),
            ),
            "The backups",
            list_of("Restorable"),
        )),
        ("POST", "/v1/apps/:id/backups/check") => missing(invalid(
            app_id(
                op.summary("Checks that a backup of an application restores")
                    .description(
                        "Restored in a folder of its own, from each destination that holds it, in \
                         the background: the application is not touched. `checks` of \
                         `GET /v1/apps/:id/backups` says how it went. Audited.",
                    )
                    .tag("apps")
                    .operation_id("checkAppBackup")
                    .body(body(&[], json!({
                        "backup": { "type": ["string", "null"], "description": "Its name; null or not said: the last one." }
                    })))
                    .response_json(202, "Begun", object(&["backup"], json!({
                        "backup": { "type": "string", "description": "The one checked." }
                    })))
                    .response_json(409, "Another is being checked", schema("Problem"))
                    .response_json(503, "No backup destination", schema("Problem")),
            ),
        )),
        ("POST", "/v1/apps/:id/backups/restore") => missing(invalid(
            app_id(
                op.summary("Brings the volumes of an application back from a backup")
                    .description(
                        "All of them, or one; nothing else on the server changes. In the \
                         background: the backup is fetched and checked, what is there is backed up \
                         first (when it cannot be, nothing is changed), each volume is exchanged at \
                         once, and what runs of the application is started again. `restores` of \
                         `GET /v1/apps/:id/backups` says how it went. Audited.",
                    )
                    .tag("apps")
                    .operation_id("restoreApp")
                    .body(body(&["backup", "confirm"], json!({
                        "backup": { "type": "string", "description": "Its name, of `GET /v1/apps/:id/backups/restorable`." },
                        "volume": { "type": ["string", "null"], "description": "One volume; null or not said: all." },
                        "confirm": { "type": "string", "description": "The name of the application, again: its data is replaced." }
                    })))
                    .response_json(202, "Begun", schema("AppBackups"))
                    .response_json(409, "One is being made or restored", schema("Problem"))
                    .response_json(503, "No backup destination", schema("Problem")),
            ),
        )),
        ("GET", "/v1/apps/:id/environments") => missing(ok(
            app_id(
                op.summary("The environments of an application")
                    .description(
                        "Production and the others (`staging`, `preview-42`…), by name, each with \
                         the release it runs and what it changes for its deployments.",
                    )
                    .tag("apps")
                    .operation_id("listEnvironments"),
            ),
            "The environments",
            list_of("EnvironmentDetail"),
        )),
        ("POST", "/v1/apps/:id/environments") => missing(invalid(
            app_id(
                op.summary("Adds an environment")
                    .description(
                        "Its own releases, instances, domains (`environment` when adding one), \
                         secrets (`NAME@environment`, over `NAME`) and volumes. Its settings replace \
                         those of `hostrix.toml` for its deployments; with `auto_deploy`, a push to \
                         `branch` deploys it. With a base domain, it answers at \
                         `<environment>-<application>.<base>`. 409 when it exists. Audited.",
                    )
                    .tag("apps")
                    .operation_id("createEnvironment")
                    .body(body(&["name"], json!({
                        "name": { "type": "string", "description": "Lower-case letters, digits and dashes, a letter first, at most 32." },
                        "from": { "type": ["string", "null"], "description": "Another environment (`production`), whose branch, size and plain variables it takes where they are not said here. Its secrets are not taken: those of production are given to every environment already." },
                        "branch": { "type": ["string", "null"] },
                        "auto_deploy": { "type": "boolean" },
                        "instances": { "type": ["integer", "null"] },
                        "memory_mib": { "type": ["integer", "null"] },
                        "cpu_millis": { "type": ["integer", "null"] },
                        "env": { "type": "object", "additionalProperties": { "type": "string" } }
                    })))
                    .response_json(201, "Added", schema("EnvironmentDetail"))
                    .response_json(409, "It exists", schema("Problem")),
            ),
        )),
        ("PUT", "/v1/apps/:id/environments/:env") => missing(invalid(ok(
            env_name(app_id(
                op.summary("Replaces what an environment changes")
                    .description("From its next deployment. Audited.")
                    .tag("apps")
                    .operation_id("updateEnvironment")
                    .body(schema("EnvironmentSettings")),
            )),
            "The environment",
            schema("EnvironmentDetail"),
        ))),
        ("DELETE", "/v1/apps/:id/environments/:env") => missing(
            env_name(app_id(
                op.summary("Deletes an environment")
                    .description(
                        "With its domains and settings; its instances stop, its releases and \
                         deployments stay for the audit. Production cannot be deleted (409). Audited.",
                    )
                    .tag("apps")
                    .operation_id("deleteEnvironment")
                    .response_json(409, "Production", schema("Problem")),
            ))
            .response(204, "Deleted"),
        ),
        ("POST", "/v1/apps/:id/environments/:env/deploy") => missing(invalid(
            env_name(app_id(
                op.summary("Deploys an environment")
                    .description(
                        "`commit`, or the tip of the branch the environment follows (its own, else \
                         that of the application); `rebuild`: built again from the start, even \
                         when nothing changed in its files. Answered at once (202); follow it with the \
                         `deployment_*` events. The other environments keep running. Audited.",
                    )
                    .tag("apps")
                    .operation_id("deployEnvironment")
                    .body(body(&[], json!({
                        "commit": { "type": "string", "description": "40 hexadecimal digits." },
                        "rebuild": { "type": "boolean", "default": false }
                    })))
                    .response_json(202, "Asked for", schema("DeployAsked")),
            )),
        )),
        ("POST", "/v1/apps/:id/environments/:env/scale") => missing(invalid(
            env_name(app_id(
                op.summary("Scales an environment by hand")
                    .description(
                        "As many instances (within its bounds), as much memory or CPU each; what is \
                         not said stays. The release running is made again with these (a new \
                         version, the same build: nothing is rebuilt) and put in service, the one \
                         before running until it is healthy; the next deployments keep the scale. \
                         Answered at once (202); follow it with the `deployment_*` events. Audited.",
                    )
                    .tag("apps")
                    .operation_id("scaleEnvironment")
                    .body(body(&[], json!({
                        "instances": { "type": "integer", "minimum": 1, "maximum": 64 },
                        "memory_mib": { "type": "integer", "minimum": 16, "maximum": 1048576 },
                        "cpu_millis": { "type": "integer", "minimum": 10, "maximum": 1024000 }
                    })))
                    .response_json(202, "Asked for", schema("Scale")),
            )),
        )),
        ("GET", "/v1/apps/:id/environments/:env/variables") => missing(ok(
            env_name(app_id(
                op.summary("The variables of an environment")
                    .description(
                        "What is written in HOSTRIX for it: the plain variables with their value, \
                         the secrets without it. Those of `hostrix.toml` are in the repository; \
                         these replace them.",
                    )
                    .tag("apps")
                    .operation_id("getVariables"),
            )),
            "The variables, by name",
            schema("Variables"),
        )),
        ("PATCH", "/v1/apps/:id/environments/:env/variables") => missing(invalid(ok(
            env_name(app_id(
                op.summary("Writes variables of an environment")
                    .description(
                        "Those named change, the others stay. Whether one is a secret: what \
                         `secret` or `plain` says, or what it is already, or what its name or its \
                         value looks like. A secret set in production is given to every environment \
                         without its own; what the project gives stays in the project. They are used from the next deployment, or at once with \
                         `apply` (the commit that runs, deployed again). Secrets take \
                         `manage_secrets` too. Audited, without the values.",
                    )
                    .tag("apps")
                    .operation_id("changeVariables")
                    .body(body(&[], json!({
                        "set": { "type": "object", "additionalProperties": { "type": "string" } },
                        "dotenv": { "type": "string", "description": "The text of a `.env` file." },
                        "secret": { "type": "array", "items": { "type": "string" }, "description": "Those set that are secrets." },
                        "plain": { "type": "array", "items": { "type": "string" }, "description": "Those set that are not, whatever their name." },
                        "unset": { "type": "array", "items": { "type": "string" } },
                        "apply": { "type": "boolean" }
                    }))),
            )),
            "What changed, and the variables now",
            schema("VariablesChanged"),
        )))
        .response_json(409, "Not from here: what is said is kept elsewhere", schema("Problem"))
        .response_json(503, "The server keeps no secrets", schema("Problem")),
        ("PUT", "/v1/apps/:id/environments/:env/bounds") => missing(invalid(
            env_name(app_id(
                op.summary("Sets the bounds of an environment")
                    .description(
                        "The fewest and the most instances it may run, from 1 to 64: scaling, by \
                         hand or automatic, stays within, and so do its deployments. Audited.",
                    )
                    .tag("apps")
                    .operation_id("setEnvironmentBounds")
                    .body(body(&["min_instances", "max_instances"], json!({
                        "min_instances": { "type": "integer", "minimum": 1, "maximum": 64 },
                        "max_instances": { "type": "integer", "minimum": 1, "maximum": 64 }
                    })))
                    .response_json(200, "Set", schema("ScaleBounds")),
            )),
        )),
        ("PUT", "/v1/apps/:id/environments/:env/closed") => missing(invalid(
            env_name(app_id(
                op.summary("Closes a site for works")
                    .description(
                        "Every address of the environment answers 503 at once, with a page in the \
                         language of the visitor that says `message`; its instances go on. The \
                         members of the application still come in, once signed in at \
                         `/.hostrix/door`, and programs with a key in `x-hostrix-token`. Closed \
                         already: the message changes. Audited.",
                    )
                    .tag("apps")
                    .operation_id("closeSite")
                    .body(body(&[], json!({
                        "message": { "type": "string", "maxLength": 300, "description": "What the visitors read; none: what HOSTRIX says by itself." }
                    })))
                    .response_json(200, "Closed", schema("ClosedSite")),
            )),
        )),
        ("DELETE", "/v1/apps/:id/environments/:env/closed") => missing(
            env_name(app_id(
                op.summary("Opens a site again")
                    .description("The end of the works; open already, nothing changes. Audited.")
                    .tag("apps")
                    .operation_id("openSite")
                    .response(204, "Open"),
            )),
        ),
        ("PUT", "/v1/apps/:id/environments/:env/password") => missing(invalid(
            env_name(app_id(
                op.summary("Asks the visitors of a site for a password")
                    .description(
                        "At once: a page asks for it, in the language of the visitor, and whoever \
                         knows it comes in, without an account, for thirty days or as \
                         `access.session_hours` says. The members of the application come in as \
                         themselves, and programs with a key in `x-hostrix-token`. Another password: \
                         everybody is asked again. It is kept hashed, and given back to nobody. \
                         Audited.",
                    )
                    .tag("apps")
                    .operation_id("lockSite")
                    .body(body(&["password"], json!({
                        "password": { "type": "string", "minLength": 6, "description": "What the visitors type." }
                    })))
                    .response_json(200, "Asked for", object(&["locked_since"], json!({ "locked_since": date() }))),
            )),
        )),
        ("DELETE", "/v1/apps/:id/environments/:env/password") => missing(
            env_name(app_id(
                op.summary("Asks the visitors of a site for no password any more")
                    .description(
                        "It is what its `[access]` says again: open to everybody without one. \
                         None was asked for: nothing changes. Audited.",
                    )
                    .tag("apps")
                    .operation_id("unlockSite")
                    .response_json(409, "The preview asks for that of production", schema("Problem"))
                    .response(204, "Not asked for any more"),
            )),
        ),
        ("PUT", "/v1/apps/:id/environments/:env/hook") => missing(
            env_name(app_id(
                op.summary("Gives the address that deploys an environment")
                    .description(
                        "Another service (a CMS, a clock) calls it with a `POST`: the environment is \
                         built again from the tip of its branch, even when nothing changed in its \
                         files, and deployed. What is secret in it is said once; the address before \
                         leads nowhere any more. Audited.",
                    )
                    .tag("apps")
                    .operation_id("addDeployHook")
                    .response_json(201, "The address", object(&["token", "url", "since"], json!({
                        "token": { "type": "string", "description": "What follows `/v1/hooks/`; said once." },
                        "url": { "type": ["string", "null"], "description": "Whole, when `api.public_url` is set." },
                        "since": date()
                    }))),
            )),
        ),
        ("DELETE", "/v1/apps/:id/environments/:env/hook") => missing(
            env_name(app_id(
                op.summary("Takes back the address that deploys an environment")
                    .description("It leads nowhere any more. There was none: nothing changes. Audited.")
                    .tag("apps")
                    .operation_id("removeDeployHook")
                    .response(204, "Taken back"),
            )),
        ),
        ("POST", "/v1/hooks/:key") => missing(invalid(
            op.summary("Deploys the environment of this address")
                .description(
                    "The address made by `PUT /v1/apps/:id/environments/:env/hook`: whoever has it \
                     can only have this environment built again from the tip of its branch, and \
                     deployed. What is sent is not read. Called while a deployment runs, one more \
                     follows it, however many times it was called. Audited.",
                )
                .tag("apps")
                .operation_id("callDeployHook")
                .path_param("key", "What is secret in the address", json!({ "type": "string" }))
                .response_json(202, "Asked for", schema("DeployAsked")),
        )),
        ("GET", "/v1/apps/:id/autoscaling") => missing(
            app_id(
                op.summary("How production scales by itself")
                    .description(
                        "Its policy (off unless set), its bounds, when it last scaled, and what more \
                         instances on one server do: they share its CPU and memory, never making \
                         the application highly available.",
                    )
                    .tag("apps")
                    .operation_id("getAutoscaling")
                    .response_json(200, "The policy", schema("AutoscalePolicy")),
            ),
        ),
        ("PUT", "/v1/apps/:id/autoscaling") => missing(invalid(
            app_id(
                op.summary("Sets how production scales by itself")
                    .description(
                        "One instance more once each stays above `cpu_high_percent` of the CPU it \
                         may use for `out_after_secs`, one less once below `cpu_low_percent` for \
                         `in_after_secs`; nothing for `cooldown_secs` after a change; within its \
                         bounds and the `[autoscaling]` limits of the server. Audited.",
                    )
                    .tag("apps")
                    .operation_id("setAutoscaling")
                    .body(body(&["enabled", "cpu_high_percent", "cpu_low_percent", "out_after_secs", "in_after_secs", "cooldown_secs"], json!({
                        "enabled": { "type": "boolean" },
                        "cpu_high_percent": { "type": "integer", "minimum": 10, "maximum": 100 },
                        "cpu_low_percent": { "type": "integer", "minimum": 0 },
                        "out_after_secs": { "type": "integer", "minimum": 30, "maximum": 3600 },
                        "in_after_secs": { "type": "integer", "minimum": 60, "maximum": 86400 },
                        "cooldown_secs": { "type": "integer", "minimum": 30, "maximum": 86400 }
                    })))
                    .response_json(200, "Set", schema("AutoscalePolicy")),
            ),
        )),
        ("GET", "/v1/apps/:id/canary") => missing(app_id(
            op.summary("The canary release under way in production")
                .description(
                    "Its version, its share of the traffic, and what the proxy saw of it at this \
                     share.",
                )
                .tag("apps")
                .operation_id("getCanary")
                .response_json(200, "The canary, or null", schema("Canary")),
        )),
        ("POST", "/v1/apps/:id/canary") => missing(invalid(
            app_id(
                op.summary("Decides of the canary release under way")
                    .description(
                        "`promote`: all the traffic to it, now; `back`: the traffic back to the \
                         release before, which never stopped. Audited.",
                    )
                    .tag("apps")
                    .operation_id("decideCanary")
                    .body(body(&["decision"], json!({
                        "decision": { "type": "string", "enum": ["promote", "back"] }
                    })))
                    .response_json(202, "Decided", schema("Canary"))
                    .response_json(409, "No canary is under way", schema("Problem")),
            ),
        )),
        ("GET", "/v1/apps/:id/nodes") => missing(app_id(
            op.summary("Whether an application goes on the nodes")
                .description(
                    "The choice over `hostrix.toml` (`[placement] nodes`), and what production \
                     runs with. When no node can take its instances, they run on this server.",
                )
                .tag("apps")
                .operation_id("getOnNodes")
                .response_json(200, "Whether it does", object(&["override", "running", "mode", "online"], json!({
                    "override": { "type": ["boolean", "null"], "description": "What was chosen over `hostrix.toml`; `null`: as it says." },
                    "running": { "type": ["boolean", "null"], "description": "Whether the release running in production may go there." },
                    "mode": { "enum": ["native", "container", null], "description": "How it runs: a container stays on this server." },
                    "online": { "type": "integer", "description": "The nodes there are now." }
                }))),
        )),
        ("PUT", "/v1/apps/:id/nodes") => missing(invalid(app_id(
            op.summary("Chooses whether an application goes on the nodes")
                .description(
                    "Over `[placement] nodes` of `hostrix.toml`, from its next deployment; \
                     `null`: as it says. Audited.",
                )
                .tag("apps")
                .operation_id("setOnNodes")
                .body(body(&["nodes"], json!({
                    "nodes": { "type": ["boolean", "null"] }
                })))
                .response_json(200, "Chosen", object(&["override", "running", "mode", "online"], json!({
                    "override": { "type": ["boolean", "null"], "description": "What was chosen over `hostrix.toml`; `null`: as it says." },
                    "running": { "type": ["boolean", "null"], "description": "Whether the release running in production may go there." },
                    "mode": { "enum": ["native", "container", null], "description": "How it runs: a container stays on this server." },
                    "online": { "type": "integer", "description": "The nodes there are now." }
                }))),
        ))),
        ("GET", "/v1/apps/:id/strategy") => missing(
            app_id(
                op.summary("How the releases of an application replace each other")
                    .description(
                        "`standard`: the old instances stop, then the new ones start (a short \
                         interruption, for an application that cannot run twice at once); \
                         `zero_downtime` (the default): the new ones start and become healthy \
                         first; `blue_green`: prepared and checked beside, switched at once, the \
                         release before kept ready to switch back; `canary`: a share of \
                         the traffic first, judged, then more (production only). The choice \
                         over `hostrix.toml` (`[deploy] strategy`), and what production runs with.",
                    )
                    .tag("apps")
                    .operation_id("getStrategy")
                    .response_json(200, "The strategy", schema("DeployStrategy")),
            ),
        ),
        ("PUT", "/v1/apps/:id/strategy") => missing(invalid(
            app_id(
                op.summary("Chooses how the releases of an application replace each other")
                    .description(
                        "Over `[deploy] strategy` of `hostrix.toml`, from the next deployment, \
                         rollback or scale; `null`: as it says. Audited.",
                    )
                    .tag("apps")
                    .operation_id("setStrategy")
                    .body(body(&["strategy"], json!({
                        "strategy": { "type": ["string", "null"], "enum": ["standard", "zero_downtime", "blue_green", "canary", null] }
                    })))
                    .response_json(200, "Chosen", schema("DeployStrategy")),
            ),
        )),
        ("GET", "/v1/server/sign-in") => op
            .summary("The provider people sign in with")
            .description("For the owners: beside the passwords, OpenID Connect.")
            .tag("nodes")
            .operation_id("getSignInProvider")
            .response_json(200, "The one there is", object(&["provider", "callback", "why_not"], json!({
                    "provider": { "type": ["object", "null"], "required": ["name", "issuer", "client_id", "secret", "trust_unverified_email"], "properties": {
                        "name": { "type": "string" },
                        "issuer": { "type": "string" },
                        "client_id": { "type": "string" },
                        "secret": { "type": "boolean", "description": "Whether HOSTRIX has a secret there: never what it is." },
                        "trust_unverified_email": { "type": "boolean" }
                    } },
                    "callback": { "type": ["string", "null"], "description": "Where it sends people back: to be declared there." },
                    "why_not": { "type": ["string", "null"], "description": "Why it is not decided here." }
                })))
            .response_json(503, "This server does not decide of it", schema("Problem")),
        ("PUT", "/v1/server/sign-in") => invalid(
            op.summary("Signs people in with a provider")
                .description(
                    "It is asked who it is first, then counts at once, instead of the one before. \
                     The accounts have to exist, at the same address. 409 when the configuration \
                     decides of it, or when HOSTRIX has no https:// address. Audited, without its \
                     secret.",
                )
                .tag("nodes")
                .operation_id("chooseSignInProvider")
                .body(body(&["issuer", "name", "client_id"], json!({
                    "issuer": { "type": "string", "description": "Like `https://accounts.google.com`." },
                    "name": { "type": "string", "description": "What the button says." },
                    "client_id": { "type": "string" },
                    "client_secret": { "type": ["string", "null"], "description": "Without it, the one kept for this issuer and this identifier." },
                    "trust_unverified_email": { "type": "boolean", "description": "Whether an address counts when it does not say it verified it: only for one that knows nobody but your people." }
                })))
                .response_json(200, "Kept", object(&["provider", "callback", "why_not"], json!({
                    "provider": { "type": ["object", "null"], "required": ["name", "issuer", "client_id", "secret", "trust_unverified_email"], "properties": {
                        "name": { "type": "string" },
                        "issuer": { "type": "string" },
                        "client_id": { "type": "string" },
                        "secret": { "type": "boolean", "description": "Whether HOSTRIX has a secret there: never what it is." },
                        "trust_unverified_email": { "type": "boolean" }
                    } },
                    "callback": { "type": ["string", "null"], "description": "Where it sends people back: to be declared there." },
                    "why_not": { "type": ["string", "null"], "description": "Why it is not decided here." }
                })))
                .response_json(409, "Not on this server", schema("Problem"))
                .response_json(503, "This server does not decide of it", schema("Problem")),
        ),
        ("DELETE", "/v1/server/sign-in") => op
            .summary("Signs nobody in with a provider any more")
            .description("The passwords go on working. Audited.")
            .tag("nodes")
            .operation_id("forgetSignInProvider")
            .response(204, "None now")
            .response_json(409, "The configuration decides of it", schema("Problem"))
            .response_json(503, "This server does not decide of it", schema("Problem")),
        ("GET", "/v1/server/backups") => ok(
            op.summary("The backups of the whole server")
                .description(
                    "Where they go and what each place holds, asked of it now; the bucket \
                     chosen from the dashboard, when it is.",
                )
                .tag("nodes")
                .operation_id("getServerBackups")
                .response_json(503, "This server does not decide of them", schema("Problem")),
            "The backups",
            schema("ServerBackups"),
        ),
        ("GET", "/v1/server/address") => ok(
            op.summary("Where HOSTRIX itself is")
                .description("The address of its dashboard, its API and its webhooks.")
                .tag("nodes")
                .operation_id("getServerAddress")
                .response_json(503, "This server does not decide of it", schema("Problem")),
            "The address",
            schema("ServerAddress"),
        ),
        ("PUT", "/v1/server/address") => invalid(
            op.summary("Puts HOSTRIX at a name")
                .description(
                    "The name must lead to this server, and has its certificate before it is \
                     taken. hostrixd starts again with it, and stays at the address of its \
                     configuration too: 409 while something is deployed, when an application is \
                     at this name, or when it is not decided here. Audited.",
                )
                .tag("nodes")
                .operation_id("setServerAddress")
                .body(body(&["name"], json!({
                    "name": { "type": "string", "description": "`hostrix.example.com`, or `https://` with it." }
                })))
                .response_json(202, "Kept", object(&["restarts"], json!({
                    "restarts": { "type": "boolean", "description": "Whether hostrixd starts again with it now; else at its next start." }
                })))
                .response_json(409, "Not now, or not here", schema("Problem"))
                .response_json(503, "The authority of the certificates did not give one, or this server does not decide of it", schema("Problem")),
        ),
        ("DELETE", "/v1/server/address") => op
            .summary("Puts HOSTRIX back at the address of its configuration")
            .description("hostrixd starts again. Audited.")
            .tag("nodes")
            .operation_id("removeServerAddress")
            .response_json(202, "Kept", object(&["restarts"], json!({
                "restarts": { "type": "boolean" }
            })))
            .response_json(409, "Not now, or not here", schema("Problem"))
            .response_json(503, "This server does not decide of it", schema("Problem")),
        ("PUT", "/v1/server/domain") => invalid(
            op.summary("Gives the applications names under a domain")
                .description(
                    "Each has `<application>.<domain>`, those that are there too, and its other \
                     environments `<environment>-<application>.<domain>`. Every name under the \
                     domain must lead to this server (a record `*`). hostrixd starts again with \
                     it: 409 while something is deployed, or when it is not decided here. Audited.",
                )
                .tag("nodes")
                .operation_id("setApplicationsDomain")
                .body(body(&["name"], json!({
                    "name": { "type": "string", "description": "`example.com`, or `apps.example.com`." }
                })))
                .response_json(202, "Kept", object(&["restarts"], json!({
                    "restarts": { "type": "boolean", "description": "Whether hostrixd starts again with it now; else at its next start." }
                })))
                .response_json(409, "Not now, or not here", schema("Problem"))
                .response_json(503, "This server does not decide of it", schema("Problem")),
        ),
        ("DELETE", "/v1/server/domain") => op
            .summary("Gives the applications no more names")
            .description("Back to the domain of the configuration, if it has one. The names given stay, until they are removed. hostrixd starts again. Audited.")
            .tag("nodes")
            .operation_id("removeApplicationsDomain")
            .response_json(202, "Kept", object(&["restarts"], json!({
                "restarts": { "type": "boolean" }
            })))
            .response_json(409, "Not now, or not here", schema("Problem"))
            .response_json(503, "This server does not decide of it", schema("Problem")),
        ("PUT", "/v1/server/backups") => invalid(
            op.summary("Sends the backups of the server to a bucket")
                .description(
                    "A small file is written there, read back, listed and deleted first. The \
                     databases, the buckets and the disks of the machines are copied there too, \
                     unless `[copies]` says where. hostrixd starts again with it: 409 while \
                     something is deployed, when the configuration file says where they go, or \
                     when backups are there already and `mine` is not said. Audited.",
                )
                .tag("nodes")
                .operation_id("sendServerBackups")
                .body(body(&["endpoint", "access_key_id", "secret_access_key"], json!({
                    "endpoint": { "type": "string", "description": "Its address, the bucket in its path or not." },
                    "bucket": { "type": "string" },
                    "prefix": { "type": "string", "description": "A folder in it: one a server." },
                    "region": { "type": "string", "description": "Without it, the one its address says, or `auto`." },
                    "access_key_id": { "type": "string" },
                    "secret_access_key": { "type": "string" },
                    "passphrase": { "type": ["string", "null"], "description": "What seals the keys of the server with each backup, 12 characters or more; without it, the one there is, or a new one." },
                    "mine": { "type": "boolean", "description": "The backups found there are those of this server." }
                })))
                .response_json(202, "Kept", object(&["restarts"], json!({
                    "restarts": { "type": "boolean", "description": "Whether hostrixd starts again with it now; else at its next start." },
                    "passphrase": { "type": "string", "description": "The passphrase made for it, said once: a new server needs it." }
                })))
                .response_json(409, "Not now, or not here", schema("Problem"))
                .response_json(503, "This server does not decide of them", schema("Problem")),
        ),
        ("DELETE", "/v1/server/backups") => op
            .summary("No longer sends the backups to the bucket chosen")
            .description("What is there stays there. hostrixd starts again. Audited.")
            .tag("nodes")
            .operation_id("stopServerBackups")
            .response_json(202, "Kept", object(&["restarts"], json!({
                "restarts": { "type": "boolean" }
            })))
            .response_json(409, "Not now, or not here", schema("Problem"))
            .response_json(503, "This server does not decide of them", schema("Problem")),
        ("POST", "/v1/server/backups") => op
            .summary("Backs the whole server up now")
            .description("In the background: `running`, then what each place holds, say how it goes. Audited.")
            .tag("nodes")
            .operation_id("backServerUp")
            .response_json(202, "It is being made", object(&[], json!({})))
            .response_json(409, "One is being made, or they go nowhere", schema("Problem"))
            .response_json(503, "This server does not decide of them", schema("Problem")),
        ("GET", "/v1/server/services") => ok(
            op.summary("What this server gives beside the applications")
                .description(
                    "The databases and the buckets: whether each is on, what it has, and why it \
                     cannot be turned on.",
                )
                .tag("nodes")
                .operation_id("listServerServices")
                .response_json(503, "This server does not decide of them", schema("Problem")),
            "Each of them",
            list_of("ServerService"),
        ),
        ("PUT", "/v1/server/services/:service") => invalid(
            op.summary("Turns a service of the server on or off")
                .description(
                    "`databases`, `objects`, `cluster` (other machines may be its nodes) or \
                     `vulnerabilities` (osv.dev is asked about the libraries). hostrixd starts again with it, a few seconds: 409 \
                     while something is deployed, when it is turned off with something in it, or \
                     when this server cannot (Docker is missing, a variable decides of it). A \
                     choice hostrixd does not start with is taken back. Audited.",
                )
                .tag("nodes")
                .operation_id("chooseServerService")
                .body(body(&["enabled"], json!({
                    "enabled": { "type": "boolean" },
                    "memory_mib": { "type": "integer", "description": "The memory of the databases, all together; as it is without it." },
                    "disk_mib": { "type": "integer", "description": "Their disk, all together." }
                })))
                .response_json(202, "Kept", object(&["restarts"], json!({
                    "restarts": { "type": "boolean", "description": "Whether hostrixd starts again with it now; else at its next start." }
                })))
                .response_json(404, "No such service", schema("Problem"))
                .response_json(409, "Not now, or not on this server", schema("Problem"))
                .response_json(503, "This server does not decide of them", schema("Problem")),
        ),
        ("GET", "/v1/updates") => ok(
            op.summary("The updates of HOSTRIX itself")
                .description(
                    "The version that runs, and the last update prepared: the backup made first, \
                     each node of the cluster, why it stopped. `hostrix-agent` replaces the \
                     programs of this server once it is `ready`.",
                )
                .tag("nodes")
                .operation_id("getUpdates")
                .response_json(503, "This server does not prepare its updates", schema("Problem")),
            "Where it is",
            schema("Updates"),
        ),
        ("POST", "/v1/updates") => invalid(
            op.summary("Prepares an update of HOSTRIX")
                .description(
                    "What `hostrix-agent --update` asks before it replaces anything: the latest \
                     release is checked (its signature, whether this version and each node go to \
                     it), the server is backed up, then the nodes are updated one after the other; \
                     the first that does not come back stops it. Follow it with `GET /v1/updates`. \
                     409 when one is already being prepared, or it is not newer. Audited.",
                )
                .tag("nodes")
                .operation_id("prepareUpdate")
                .body(body(&["version"], json!({
                    "version": { "type": "string", "description": "The version awaited: that of the latest release." },
                    "unsigned": { "type": "boolean", "description": "Takes a release nobody signed, when no key is known here. The nodes never do." }
                })))
                .response_json(202, "Begun", schema("Updates"))
                .response_json(409, "Not newer, or one is under way", schema("Problem"))
                .response_json(503, "This server does not prepare its updates", schema("Problem")),
        ),
        ("GET", "/v1/plugins") => ok(
            op.summary("The adapters built in and the external plugins")
                .description(
                    "Whether external plugins run here and why not, those installed and where each \
                     is, the packages waiting to be approved with what they ask for, and what is \
                     revoked. Without any external plugin, the adapters alone.",
                )
                .tag("plugins")
                .operation_id("listPlugins"),
            "The plugins",
            schema("Plugins"),
        ),
        ("POST", "/v1/plugins") => invalid(
            op.summary("Installs a plugin")
                .description(
                    "A package put on the server in `<data_dir>/plugins/incoming` (none is sent \
                     here; `POST /v1/plugin-offers/:name` brings one), signed by a publisher the configuration trusts for this name. \
                     `permissions` approves what it asks for: all of it and nothing else. It is \
                     tried first, in its sandbox and without the network. 400 when no package \
                     has this digest, when it does not open, or when the trial fails; 409 when its \
                     publisher is not trusted for it, it is revoked, what is approved is not what \
                     it asks for, the configuration lacks something it needs, or it is a step \
                     back without `older`. Audited, before the trial and once installed.",
                )
                .tag("plugins")
                .operation_id("installPlugin")
                .body(body(&["digest", "permissions"], json!({
                    "digest": { "type": "string", "description": "Of `packages`, in `GET /v1/plugins`." },
                    "permissions": { "type": "array", "items": { "type": "string" }, "description": "Those of the package, as they were read." },
                    "older": { "type": "boolean", "description": "Accepts a version older than one installed before." }
                })))
                .response_json(201, "Installed, and enabled", schema("Plugin"))
                .response_json(409, "It may not be installed, and why", schema("Problem"))
                .response_json(503, "This server does not run external plugins, or cannot now: why", schema("Problem")),
        ),
        ("POST", "/v1/plugins/:name/enable") => missing(ok(
            op.summary("Lets a plugin run again")
                .description(
                    "409 when something else than a person holds it: it is revoked, its package or \
                     what it may do changed, the configuration lacks something it needs. Audited.",
                )
                .tag("plugins")
                .operation_id("enablePlugin")
                .path_param("name", "The plugin, like `pushover`", json!({ "type": "string" }))
                .response_json(409, "It cannot run, and why", schema("Problem"))
                .response_json(503, "This server does not run external plugins, or cannot now: why", schema("Problem")),
            "The plugin",
            schema("Plugin"),
        )),
        ("POST", "/v1/plugins/:name/disable") => missing(ok(
            op.summary("Stops a plugin")
                .description(
                    "At once, in the middle of what it does, until it is enabled again. 503 with \
                     `not kept after a restart` when it is stopped but the disk refused to keep it. \
                     Audited.",
                )
                .tag("plugins")
                .operation_id("disablePlugin")
                .path_param("name", "The plugin, like `pushover`", json!({ "type": "string" }))
                .response_json(503, "This server does not run external plugins, or cannot now: why", schema("Problem")),
            "The plugin",
            schema("Plugin"),
        )),
        ("DELETE", "/v1/plugins/:name") => missing(ok(
            op.summary("Removes a plugin")
                .description(
                    "Stopped at once, its package deleted. The versions that were installed are \
                     remembered: an older one still needs `older`. Audited.",
                )
                .tag("plugins")
                .operation_id("removePlugin")
                .path_param("name", "The plugin, like `pushover`", json!({ "type": "string" }))
                .response_json(503, "This server does not run external plugins, or cannot now: why", schema("Problem")),
            "Removed",
            object(&["removed"], json!({ "removed": { "type": "string" } })),
        )),
        ("POST", "/v1/plugin-revocations") => invalid(
            op.summary("Revokes a key, a plugin or a version")
                .description(
                    "Final: what runs of it stops at once, and it is never installed nor enabled \
                     again on this server. To stop a plugin for a while, disable it. Audited.",
                )
                .tag("plugins")
                .operation_id("revokePlugin")
                .body(body(&["what", "reason"], json!({
                    "what": { "type": "string", "description": "`key:<64 hexadecimal digits>`, `plugin:<name>` or `version:<name>@<N.N.N>`." },
                    "reason": { "type": "string", "description": "Why, for who reads it later." }
                })))
                .response_json(201, "Revoked", schema("PluginRevocation"))
                .response_json(503, "This server does not run external plugins, or cannot now: why", schema("Problem")),
        ),
        ("GET", "/v1/edges") => ok(
            op.summary("The edges")
                .description(
                    "The nodes that answer the visitors near them (`hostrix-node --edge-http`): \
                     where they are, whether they answer for what they should, what they could \
                     not apply, what they answered in the last hour.",
                )
                .tag("nodes")
                .operation_id("listEdges"),
            "The edges, by name",
            list_of("Edge"),
        ),
        ("GET", "/v1/apps/:id/edge") => missing(ok(
            app_id(
                op.summary("What answers before the instances of an application")
                    .description(
                        "What `[edge]` of its release in production asked for, what the cache of \
                         this server did since it started, and what the edges of each region \
                         answered in the last hour.",
                    )
                    .tag("apps")
                    .operation_id("getAppEdge"),
            )
            .response_json(503, "This server has no proxy", schema("Problem")),
            "What answers before its instances",
            schema("AppEdge"),
        )),
        ("POST", "/v1/apps/:id/edge/purge") => missing(invalid(ok(
            app_id(
                op.summary("Empties the cache of an application")
                    .description(
                        "What was kept is asked of the application again, on this server and at \
                         every edge: all of it, or some paths, what starts so, or what it \
                         answered with a tag (`Cache-Tag`). Each deployment does it by itself. \
                         An edge that is away does it as soon as it is back: until then, it goes on \
                         with what it kept. Audited.",
                    )
                    .tag("apps")
                    .operation_id("purgeApp")
                    .body(body(&[], json!({
                        "everything": { "type": "boolean" },
                        "paths": { "type": "array", "items": { "type": "string" }, "description": "As asked: `/news?page=2`." },
                        "prefixes": { "type": "array", "items": { "type": "string" }, "description": "`/news/`" },
                        "tags": { "type": "array", "items": { "type": "string" } }
                    }))),
            )
            .response_json(503, "This server has no proxy", schema("Problem")),
            "What this server removed, and the edges that have not done it yet",
            object(&["removed", "waiting"], json!({
                "removed": { "type": "integer", "minimum": 0 },
                "waiting": { "type": "array", "items": { "type": "string" } }
            })),
        ))),
        ("GET", "/v1/nodes") => ok(
            op.summary("The nodes of the cluster")
                .description(
                    "Each node, its state (`registered`: never heard from, `online`, `lost`: \
                     not heard from for `[cluster] heartbeat_timeout_secs`, `revoked`), what it \
                     said it has free, its instances, when it was last heard from. 503 without \
                     `[cluster]`.",
                )
                .tag("nodes")
                .operation_id("listNodes")
                .response_json(503, "No cluster", schema("Problem")),
            "The nodes, by name",
            list_of("Node"),
        ),
        ("POST", "/v1/nodes") => invalid(
            op.summary("Registers a node")
                .description(
                    "Answers, once, what the node needs to join: the certificate of the authority \
                     of the cluster, its own certificate and key (mutual TLS, it connects to \
                     HOSTRIX), and the key of its messages. Nothing keeps a copy: \
                     lost, the node is revoked and registered again. 409 when the name is taken. \
                     Audited, without the keys.",
                )
                .tag("nodes")
                .operation_id("registerNode")
                .body(body(&["name"], json!({
                    "name": { "type": "string", "description": "Lower-case letters, digits and dashes, like `paris-1`." }
                })))
                .response_json(201, "What the node needs, once", schema("Enrollment"))
                .response_json(409, "The name is taken", schema("Problem"))
                .response_json(503, "No cluster", schema("Problem")),
        ),
        ("POST", "/v1/nodes/invitations") => invalid(
            op.summary("Makes the line that turns a machine into a node")
                .description(
                    "Run as root on the machine, once, within an hour: it installs `hostrix-node`, \
                     that joins at the https:// address of HOSTRIX, without any port of its own. \
                     Another one for the same name replaces it. 409 when the name is taken, or when \
                     HOSTRIX has no address. Audited, without the line.",
                )
                .tag("nodes")
                .operation_id("inviteNode")
                .body(body(&["name"], json!({
                    "name": { "type": "string", "description": "Lower-case letters, digits and dashes, like `paris-1`." },
                    "databases": { "type": "boolean", "description": "Whether it may hold copies of the databases, that take their place: Docker is installed there, and they get half of the machine." }
                })))
                .response_json(201, "The line, said once", object(&["command", "until"], json!({
                    "command": { "type": "string" },
                    "until": { "type": "string", "format": "date-time" }
                })))
                .response_json(409, "The name is taken, or HOSTRIX has no address", schema("Problem"))
                .response_json(503, "No cluster", schema("Problem")),
        ),
        ("POST", "/v1/nodes/join") => invalid(
            op.summary("Joins as a node, with an invitation")
                .description("What the installer asks from the machine: registers the node, and answers as `POST /v1/nodes`, once. Audited, without the keys.")
                .tag("nodes")
                .operation_id("joinAsNode")
                .body(body(&["token", "arch"], json!({
                    "token": { "type": "string" },
                    "arch": { "type": "string", "description": "`x86_64` or `aarch64`: that of the server." }
                })))
                .response_json(201, "What the node needs, once", schema("Enrollment"))
                .response_json(401, "The invitation does not work, or no longer", schema("Problem"))
                .response_json(409, "The name was taken meanwhile", schema("Problem"))
                .response_json(503, "No cluster", schema("Problem")),
        ),
        ("DELETE", "/v1/nodes/:name") => missing(ok(
            op.summary("Revokes a node")
                .description(
                    "Its certificates go in the revocation list: it is refused from its next \
                     connection, and its connection ends at its next message. Audited.",
                )
                .tag("nodes")
                .operation_id("revokeNode")
                .path_param("name", "The node, like `paris-1`", json!({ "type": "string" }))
                .response_json(503, "No cluster", schema("Problem")),
            "The node, revoked",
            schema("Node"),
        )),
        ("POST", "/v1/nodes/:name/drain") => missing(ok(
            op.summary("Drains a node")
                .description(
                    "It takes no new instance; the next deployments move those it runs. Audited.",
                )
                .tag("nodes")
                .operation_id("drainNode")
                .path_param("name", "The node, like `paris-1`", json!({ "type": "string" }))
                .response_json(503, "No cluster", schema("Problem")),
            "The node",
            schema("Node"),
        )),
        ("POST", "/v1/nodes/:name/reintegrate") => missing(ok(
            op.summary("Takes a node back into placement")
                .description(
                    "After a drain, or after an incident: a node lost then heard from again is \
                     held out until reintegrated. A revoked node cannot be (409). Audited.",
                )
                .tag("nodes")
                .operation_id("reintegrateNode")
                .path_param("name", "The node, like `paris-1`", json!({ "type": "string" }))
                .response_json(409, "Revoked", schema("Problem"))
                .response_json(503, "No cluster", schema("Problem")),
            "The node",
            schema("Node"),
        )),
        ("PUT", "/v1/nodes/:name/labels") => missing(invalid(ok(
            op.summary("Sets the labels of a node")
                .description("What the constraints of placement match (`disk = nvme`). Its region and its zone stay when they are not given. Audited.")
                .tag("nodes")
                .operation_id("labelNode")
                .path_param("name", "The node, like `paris-1`", json!({ "type": "string" }))
                .body(body(&["labels"], json!({
                    "labels": { "type": "object", "additionalProperties": { "type": "string" } }
                })))
                .response_json(503, "No cluster", schema("Problem")),
            "The node",
            schema("Node"),
        ))),
        ("POST", "/v1/apps/:id/placement") => missing(invalid(ok(
            app_id(
                op.summary("Where the instances of an application would go")
                    .description(
                        "Nothing is recorded. The secrets asked for must be set; the instances of \
                         an application with volumes go to the node that keeps them (the first \
                         time, to one node that takes them all); a node must carry every label \
                         of `constraints`, have the memory, CPU and ports, be online and not \
                         held out. Otherwise 409, with every reason.",
                    )
                    .tag("nodes")
                    .operation_id("planPlacement")
                    .body(body(&["instances", "memory_mib"], json!({
                        "instances": { "type": "integer" },
                        "memory_mib": { "type": "integer", "description": "Of one instance." },
                        "cpu_millis": { "type": "integer", "description": "Of one instance." },
                        "volumes": { "type": "array", "items": { "type": "string" } },
                        "constraints": { "type": "object", "additionalProperties": { "type": "string" } },
                        "regions": { "type": "array", "items": { "type": "string" }, "description": "The regions it may run in, the one preferred first." },
                        "countries": { "type": "array", "items": { "type": "string" }, "description": "The countries its data may be in, as `FR`." },
                        "spread": { "type": "string", "enum": ["node", "zone", "region"], "description": "What the instances are kept apart by." },
                        "secrets": { "type": "array", "items": { "type": "string" } }
                    })))
                    .response_json(409, "Nowhere, and why", schema("Problem"))
                    .response_json(503, "No cluster", schema("Problem")),
            ),
            "Where they would go",
            object(&["nodes", "volumes"], json!({
                "nodes": { "type": "object", "additionalProperties": { "type": "integer" }, "description": "How many instances each node takes." },
                "volumes": { "type": "object", "additionalProperties": { "type": "string" }, "description": "The node that keeps each volume." }
            })),
        ))),
        ("GET", "/v1/templates") => ok(
            op.summary("The projects ready to deploy")
                .description(
                    "Rust, Node.js, Python, Go, PHP, a static site and Rythme: each listens on \
                     `$PORT`, answers `/health` and stops cleanly. Push one to a repository, then \
                     link the repository to an application.",
                )
                .tag("templates")
                .operation_id("listTemplates"),
            "The templates",
            list_of("TemplateSummary"),
        ),
        ("GET", "/v1/templates/:name") => missing(ok(
            op.summary("A project ready to deploy, with its files")
                .tag("templates")
                .operation_id("getTemplate")
                .path_param("name", "The template, like `rust-api`", json!({ "type": "string" })),
            "The template and the content of its files",
            schema("Template"),
        )),
        ("GET", "/v1/apps/:id/previews") => missing(ok(
            app_id(
                op.summary("The previews of the pull requests of an application")
                    .description(
                        "With `[deployments] previews`, each pull request (never one from a fork) \
                         gets its environment `preview-<number>`, deployed at each push to it, at \
                         `preview-<number>-<app>.<base>` when the server has a base domain. It goes \
                         when the pull request is closed, or `preview_ttl_hours` after its last push.",
                    )
                    .tag("apps")
                    .operation_id("listPreviews"),
            ),
            "The previews, by number",
            list_of("Preview"),
        )),
        ("GET", "/v1/apps/:id/needs") => missing(ok(
            app_id(
                op.summary("What the project of an application seems to need")
                    .description(
                        "Read at its last deployment: the variables it expects, the data it keeps, \
                         the services it talks to and the resources it takes, each with why, and \
                         what people decided about it. Nothing applies before a decision. Empty \
                         before the first deployment.",
                    )
                    .tag("apps")
                    .operation_id("listNeeds"),
            ),
            "The proposal and the decisions",
            schema("Needs"),
        )),
        ("POST", "/v1/apps/:id/needs/keys") => missing(ok(
            app_id(
                op.summary("Makes the keys that only the application uses")
                    .description(
                        "Those of the proposal said `own` and not decided yet, that sign its \
                         sessions or encrypt its data (`APP_KEYS`, `JWT_SECRET`, \
                         `SECRET_KEY_BASE`…): each is drawn at random, kept as a secret and \
                         accepted, for the next deployment. One that is set already is only \
                         accepted. Their values are never answered. Audited.",
                    )
                    .tag("apps")
                    .operation_id("makeKeys"),
            ),
            "The names of those made",
            object(&["made"], json!({
                "made": { "type": "array", "items": { "type": "string" } }
            })),
        )),
        ("POST", "/v1/apps/:id/needs/database") => missing(invalid(
            app_id(
                op.summary("Makes the database that a service of the proposal asks for")
                    .description(
                        "`service.postgresql`, `service.mysql` (MariaDB) or `service.redis` \
                         (Valkey): the database is made in the organisation of the application, \
                         given to it, and the item accepted. `database.ready` of the item says \
                         when the application has its address, for the next deployment. Its size \
                         changes at any time. Needs `manage_apps` on the organisation too, and \
                         `[databases] enabled` (`503`). Audited.",
                    )
                    .tag("apps")
                    .operation_id("makeNeedDatabase")
                    .body(body(&["key"], json!({
                        "key": { "type": "string", "description": "The item: `service.NAME`." },
                        "organization": { "type": "string", "description": "For an application of no organisation, the one to put it in, among `database.organizations` of the item, in the project of its name. None when the server has none: `home` is made." }
                    }))),
            )
.response_json(202, "It is being made", object(&["variable"], json!({
                "variable": { "type": "string", "description": "The variable that gives its address." }
            })),
        ))),
        ("PUT", "/v1/apps/:id/needs/:key") => missing(invalid(ok(
            need_key(app_id(
                op.summary("Accepts, modifies or refuses what was proposed")
                    .description(
                        "From the next deployment: an accepted variable with a value is set, a \
                         required one (or a secret) is checked to be given; a volume is mounted; \
                         a service's variable is expected; resources become the limits of an \
                         instance. A modified value must fit its item (a path, a variable name, \
                         MiB, thousandths of a CPU); a secret is never given a value here. \
                         `app.root` is the folder of the application in its repository, and is \
                         decided before the first deployment too. Audited.",
                    )
                    .tag("apps")
                    .operation_id("decideNeed")
                    .body(body(&["choice"], json!({
                        "choice": { "type": "string", "enum": ["accepted", "modified", "refused"] },
                        "value": { "type": "string", "description": "With `modified` only." }
                    }))),
            )),
            "The item and its decision",
            schema("Need"),
        ))),
        ("DELETE", "/v1/apps/:id/needs/:key") => missing(
            need_key(app_id(
                op.summary("Forgets a decision")
                    .description("The item is proposed again, and no longer applies. Audited.")
                    .tag("apps")
                    .operation_id("forgetNeed"),
            ))
            .response(204, "Forgotten"),
        ),
        ("GET", "/v1/apps/:id/secrets" | "/v1/organizations/:org/projects/:project/secrets") => missing(ok(
            of_holder(
                op.summary("The secrets of an application, or of a project")
                    .description(
                        "Their names and versions, never their values: a value goes in, sealed by \
                         envelope encryption, and comes out only where it is given (`at`): into the \
                         instances when they start, into the commands of a build when something is \
                         built, hidden in the logs. Answers 503 when the server keeps no secrets.",
                    )
                    .tag("secrets")
                    .operation_id(of_what("listSecrets")),
            ),
            "The secrets, by name",
            list_of("SecretInfo"),
        ))
        .response_json(503, "The server keeps no secrets", schema("Problem")),
        ("GET", "/v1/apps/:id/secrets/:name" | "/v1/organizations/:org/projects/:project/secrets/:name") => missing(ok(
            secret_name(of_holder(
                op.summary("The history of a secret")
                    .description(
                        "Its versions, the environments whose instances hold it, and what happened \
                         to it (set, restored, revoked, deleted, given elsewhere), by whom: never a \
                         value. The history stays when the versions are forgotten or the secret \
                         deleted.",
                    )
                    .tag("secrets")
                    .operation_id(of_what("getSecretHistory")),
            )),
            "Everything known of it but its value",
            schema("SecretHistory"),
        ))
        .response_json(503, "The server keeps no secrets", schema("Problem")),
        ("POST", "/v1/apps/:id/secrets/:name/revoke" | "/v1/organizations/:org/projects/:project/secrets/:name/revoke") => missing(invalid(ok(
            secret_name(of_holder(
                op.summary("Revokes versions of a secret")
                    .description(
                        "Erases their values and their keys for good: nothing gives them any more, \
                         and they cannot be restored. Exactly one of `version`, `older` and `all`. \
                         A secret whose current version is revoked is given to nothing until it is \
                         set again: a deployment or a restart that needs it fails, saying so. What \
                         already runs keeps what it was given: `held_by` names the environments to \
                         start again. Revoke the credential where it was issued too.",
                    )
                    .tag("secrets")
                    .operation_id(of_what("revokeSecret"))
                    .body(body(&[], json!({
                        "version": { "type": "integer", "description": "This version." },
                        "older": { "type": "boolean", "description": "Every version before the current one." },
                        "all": { "type": "boolean", "description": "Every version, the current one too." }
                    }))),
            )),
            "What was revoked, and what still holds it",
            schema("SecretRevoked"),
        )))
        .response_json(503, "The server keeps no secrets", schema("Problem")),
        ("POST", "/v1/apps/:id/secrets/:name/restore" | "/v1/organizations/:org/projects/:project/secrets/:name/restore") => missing(invalid(
            secret_name(of_holder(
                op.summary("Sets a secret back to an earlier version")
                    .description(
                        "The value of a version kept becomes a new version, without ever leaving \
                         the server. Refused (409) for the current version, and for a revoked one: \
                         its value is gone.",
                    )
                    .tag("secrets")
                    .operation_id(of_what("restoreSecret"))
                    .body(body(&[], json!({
                        "version": { "type": "integer", "description": "The one before the current one, unless given." }
                    })))
                    .response_json(201, "The new version", schema("SecretSet"))
                    .response_json(409, "The current version, a revoked one, or none before is kept", schema("Problem"))
                    .response_json(503, "The server keeps no secrets", schema("Problem")),
            )),
        )),
        ("PUT", "/v1/apps/:id/secrets/:name" | "/v1/organizations/:org/projects/:project/secrets/:name") => missing(invalid(
            secret_name(of_holder(
                op.summary("Sets a secret, or decides when it is given")
                    .description(
                        "With `value`: a new version of the secret (201 for the first one, 200 \
                         after); the 5 newest are kept. The next deployment gives it to the \
                         application; a rollback gives the newest value too. With `at`: when it is \
                         given, to the commands of a build (`build`), to the instances (`run`), or \
                         both; to the instances alone unless said. One of the two at least. The \
                         name is that of an environment variable (letters, digits, `_`, not \
                         starting with a digit); the value is at most 64 KiB. Audited without the \
                         value.",
                    )
                    .tag("secrets")
                    .operation_id(of_what("setSecret"))
                    .body(body(&[], json!({
                        "value": { "type": "string", "writeOnly": true, "description": "Never answered by any route." },
                        "at": schema("SecretStages")
                    })))
                    .response_json(201, "The first version", schema("SecretSet"))
                    .response_json(200, "A new version", schema("SecretSet"))
                    .response_json(503, "The server keeps no secrets", schema("Problem")),
            )),
        )),
        ("DELETE", "/v1/apps/:id/secrets/:name" | "/v1/organizations/:org/projects/:project/secrets/:name") => missing(
            secret_name(of_holder(
                op.summary("Forgets a secret")
                    .description(
                        "Every version, and when it is given; its history stays. A release that \
                         asks for it can no longer start: deploy again first.",
                    )
                    .tag("secrets")
                    .operation_id(of_what("deleteSecret"))
                    .response_json(503, "The server keeps no secrets", schema("Problem")),
            ))
            .response(204, "Forgotten"),
        ),
        ("POST", "/v1/apps/:id/mode") => missing(invalid(
            app_id(
                op.summary("Switches an application to another mode")
                    .description(
                        "Native process, container, or `null` for the choice of HOSTRIX. Checked \
                         first: refused (409, with every reason) when it could not run or its data \
                         would be at risk (volumes cannot go native, nothing is migrated; an \
                         application keeping data needs backups). The server is backed up, then the \
                         commit running in production is deployed again in that mode, with the same \
                         variables, domains and volumes; the release before keeps running until the \
                         new one is healthy, and the mode comes back if the switch fails. Follow it \
                         with the `deployment_*` events.",
                    )
                    .tag("apps")
                    .operation_id("switchAppMode")
                    .body(body(&["mode"], json!({
                        "mode": { "type": ["string", "null"], "enum": ["native", "container", null] }
                    })))
                    .response_json(202, "The mode is set; `redeploying` says whether a deployment started", schema("ModeSwitch"))
                    .response_json(409, "It cannot change, and why", schema("Problem")),
            ),
        )),
        ("PATCH", "/v1/apps/:id") => missing(invalid(ok(
            app_id(
                op.summary("Changes an application")
                    .description("`null` clears the repository or the mode.")
                    .tag("apps")
                    .operation_id("changeApp")
                    .body(body(&[], json!({
                        "name": { "type": "string" },
                        "repository": nullable("string"),
                        "branch": { "type": "string" },
                        "auto_deploy": { "type": "boolean" },
                        "mode": { "enum": ["native", "container", null] }
                    }))),
            ),
            "The application",
            schema("App"),
        )))
        .response_json(409, "An application of this name exists", schema("Problem")),
        ("DELETE", "/v1/apps/:id") => missing(invalid(
            app_id(
                op.summary("Deletes an application")
                    .description(
                        "Its environments and domains go with it; its builds, releases and \
                         deployments stay, for the audit.",
                    )
                    .tag("apps")
                    .operation_id("deleteApp")
                    .query_required("confirm", "The name of the application, repeated", json!({ "type": "string" })),
            )
            .response(204, "Deleted"),
        )),
        ("POST", "/v1/events/ticket") => created(
            op.summary("A ticket to open the WebSocket from a browser")
                .description("It works once, within `expires_in` seconds.")
                .tag("events")
                .operation_id("eventsTicket"),
            "The ticket",
            "Ticket",
        ),
        ("GET", "/v1/events") => missing(invalid(
            op.summary("The live events (WebSocket)")
                .description(
                    "Each message is an `Event` in JSON. A page of another site is refused \
                     (`Origin`). The credential is checked again every minute; the socket \
                     closes with `4401` when it no longer gives access.",
                )
                .tag("events")
                .operation_id("events")
                .query("app", "One application: its id or its name", json!({ "type": "string" }))
                .query("kinds", "Event types, comma-separated", json!({ "type": "string" }))
                .query("replay", "Send the last events kept first", json!({ "type": "boolean" }))
                .query("ticket", "A ticket, instead of the `Authorization` header", json!({ "type": "string" }))
                .response(101, "Switching to the WebSocket protocol")
                .response_json(426, "Not a WebSocket handshake", schema("Problem"))
                .extend(json!({ "x-hostrix-messages": schema("Event") })),
        )),
        ("POST", "/v1/webhooks/github") => op
            .summary("A delivery of the GitHub App")
            .description(
                "Signed by GitHub with the webhook secret (`X-Hub-Signature-256`), identified \
                 by `X-GitHub-Delivery`: the same delivery is handled once.",
            )
            .tag("webhooks")
            .operation_id("githubWebhook")
            .header("x-hub-signature-256", "`sha256=` and the HMAC of the body", json!({ "type": "string" }), true)
            .header("x-github-event", "The event (`push`, `ping`…)", json!({ "type": "string" }), true)
            .header("x-github-delivery", "The identifier of the delivery", json!({ "type": "string" }), true)
            .body(json!({ "type": "object", "description": "The payload of the event, as GitHub sends it." }))
            .response_json(202, "Accepted", schema("Received"))
            .response_json(200, "A `ping`, or a delivery already received", schema("Received"))
            .response_json(400, "Not a delivery of GitHub", schema("Problem"))
            .response_json(401, "The signature does not match the webhook secret", schema("Problem"))
            .response_json(503, "No GitHub App is connected", schema("Problem")),
        ("GET", "/v1/github") => ok(
            op.summary("The GitHub App of this HOSTRIX")
                .tag("github")
                .operation_id("showGithub"),
            "The App, or what prevents connecting one",
            schema("Github"),
        ),
        ("GET", "/v1/clusters") => ok(
            op.summary("The clusters of the regions")
                .description(
                    "Each is a server of HOSTRIX of its own, in another region: how it is, whether \
                     it is connected, what its server has free, its nodes. 503 without \
                     `[cluster]`.",
                )
                .tag("regions")
                .operation_id("listClusters")
                .response_json(503, "No cluster", schema("Problem")),
            "The clusters, by name",
            list_of("Cluster"),
        ),
        ("POST", "/v1/clusters") => missing(invalid(
            op.summary("Registers the cluster of a region")
                .description(
                    "Answers, once, what it needs to join, to be saved there as the file of \
                     `[region] enrollment`: its certificate and key (mutual TLS, it connects to \
                     `[cluster] listen`) and the key of its messages. Nothing keeps a copy. \
                     Audited, without the keys.",
                )
                .tag("regions")
                .operation_id("registerCluster")
                .body(body(&["name", "region"], json!({
                    "name": { "type": "string", "description": "Lower-case letters, digits and dashes, like `paris`." },
                    "region": { "type": "string", "description": "A region other than `local`." }
                })))
                .response_json(201, "What the cluster needs, once", schema("ClusterEnrollment"))
                .response_json(409, "The name is taken, or the region takes nothing new", schema("Problem"))
                .response_json(503, "No cluster", schema("Problem")),
        )),
        ("GET", "/v1/clusters/:cluster") => missing(ok(
            op.summary("A cluster, what it runs, what happened there, what was asked of it")
                .tag("regions")
                .operation_id("showCluster")
                .path_param("cluster", "The cluster, like `paris`", json!({ "type": "string" }))
                .response_json(503, "No cluster", schema("Problem")),
            "The cluster, with its last 100 events and orders",
            schema("ClusterDetail"),
        )),
        ("DELETE", "/v1/clusters/:cluster") => missing(
            op.summary("Removes a cluster")
                .description(
                    "Cut now, its certificates revoked. What it runs goes on, and is no longer \
                     seen here. Audited.",
                )
                .tag("regions")
                .operation_id("removeCluster")
                .path_param("cluster", "The cluster", json!({ "type": "string" }))
                .response(204, "Removed")
                .response_json(503, "No cluster", schema("Problem")),
        ),
        ("POST", "/v1/clusters/:cluster/orders") => missing(invalid(
            op.summary("Asks something of a cluster")
                .description(
                    "To deploy (`commit`: the last of the branch when it is not said), to start \
                     again or to scale an application it has. Given now when it is connected, when \
                     it comes back otherwise, and done there once. A deployment is refused there \
                     (`conflict`) when another commit than `expect` serves by then; without \
                     `expect`, it is the one that served at its last report. With an \
                     `Idempotency-Key`, sent twice it is one order. Audited here and there.",
                )
                .tag("regions")
                .operation_id("askCluster")
                .path_param("cluster", "The cluster", json!({ "type": "string" }))
                .body(body(&["do", "app"], json!({
                    "do": { "type": "string", "enum": ["deploy", "restart", "scale"] },
                    "app": { "type": "string", "description": "The name of the application there." },
                    "environment": { "type": "string", "default": "production" },
                    "commit": { "type": ["string", "null"], "description": "40 hexadecimal digits." },
                    "instances": { "type": ["integer", "null"], "minimum": 1 },
                    "expect": { "type": ["string", "null"], "description": "The commit that must serve there still." },
                    "valid_minutes": { "type": ["integer", "null"], "minimum": 1, "maximum": 10080, "description": "Not done past this; a day when it is not said." }
                })))
                .response_json(202, "The order", schema("ClusterOrder"))
                .response_json(409, "It takes no orders, or the key was given for another order", schema("Problem"))
                .response_json(503, "No cluster", schema("Problem")),
        )),
        ("DELETE", "/v1/clusters/:cluster/orders/:order") => missing(ok(
            op.summary("Cancels an order")
                .description("Only one not given to its cluster yet. Audited.")
                .tag("regions")
                .operation_id("cancelOrder")
                .path_param("cluster", "The cluster", json!({ "type": "string" }))
                .path_param("order", "The order", json!({ "type": "string" }))
                .response_json(409, "The cluster has it already, or it ended", schema("Problem"))
                .response_json(503, "No cluster", schema("Problem")),
            "The order, cancelled",
            schema("ClusterOrder"),
        )),
        ("GET", "/v1/uplink") => ok(
            op.summary("How this server is joined to a global one")
                .description(
                    "For a server that is in a region of another (`[region]`). Cut off, it goes on \
                     alone; what happens waits to be said.",
                )
                .tag("regions")
                .operation_id("showUplink"),
            "The link, or null",
            schema("Uplink"),
        ),
        ("GET", "/health/leader") => op
            .summary("Whether this server leads")
            .description(
                "For what shares the traffic between the servers of a quorum: `200` on the one \
                 that leads (or that is alone), `503` on the others.",
            )
            .tag("quorum")
            .operation_id("healthLeader")
            .response(200, "This server leads")
            .response(503, "Another one does"),
        ("GET", "/v1/machine-images") => ok(
            op.summary("What virtual machines are made from")
                .description("The images the distributions publish, checked when they are fetched, and those of `[[compute.images]]`.")
                .tag("machines")
                .operation_id("listMachineImages")
                .response_json(503, "This server makes no machines", schema("Problem")),
            "The images",
            list_of("MachineImage"),
        ),
        ("GET", "/v1/machine-hosts") => ok(
            op.summary("What runs the virtual machines, and what is taken of it")
                .tag("machines")
                .operation_id("listMachineHosts")
                .response_json(503, "This server makes no machines", schema("Problem")),
            "The hosts",
            list_of("MachineHost"),
        ),
        ("GET", "/v1/database-engines") => ok(
            op.summary("The engines of the databases, and their versions")
                .description("As their publishers make them.")
                .tag("databases")
                .operation_id("listDatabaseEngines")
                .response_json(503, "This server runs no databases", schema("Problem")),
            "The engines",
            list_of("DatabaseEngine"),
        ),
        ("GET", "/v1/catalog") => ok(
            marketplace_off(
                op.summary("What may be installed in one click")
                    .description(
                        "The services and the infrastructures that come with HOSTRIX, and the \
                         services of the publishers of the configuration, as they were last read \
                         (an hour ago at most).",
                    )
                    .operation_id("listCatalog")
                    .query("refresh", "Whether the publishers are asked again", json!({ "type": "boolean" })),
            ),
            "The catalogue",
            schema("Catalog"),
        ),
        ("GET", "/v1/catalog/:service") => missing(ok(
            marketplace_off(
                op.summary("A service, before it is installed")
                    .description("With its files, and what it would do.")
                    .operation_id("readCatalogService")
                    .path_param("service", "Its name", json!({ "type": "string" }))
                    .query("version", "One of its versions; the newest without it", json!({ "type": "string" })),
            ),
            "The service",
            schema("CatalogEdition"),
        )),
        ("GET", "/v1/organizations/:org/installations") => ok(
            missing(org(marketplace_off(
                op.summary("What an organisation has installed").operation_id("listInstallations"),
            ))),
            "What is installed",
            list_of("Installation"),
        ),
        ("POST", "/v1/organizations/:org/installations") => invalid(missing(org(marketplace_off(
            op.summary("Installs a service or an infrastructure")
                .description(
                    "Its application, its settings, its secrets and its databases are made and \
                     answered now; it is deployed in a moment: `state` says it. An infrastructure \
                     is installed whole or not at all, each part named after `name`. What does not \
                     come with HOSTRIX takes the `digest` of what was read. Audited, without the \
                     value of the settings.",
                )
                .operation_id("install")
                .body(body(&["name", "project"], json!({
                    "service": { "type": "string", "description": "This, or `infrastructure`." },
                    "infrastructure": { "type": "string" },
                    "name": { "type": "string", "maxLength": 28 },
                    "project": { "type": "string", "description": "A project of the organisation: its name or its identifier." },
                    "version": { "type": ["string", "null"], "description": "The newest without it." },
                    "digest": { "type": ["string", "null"], "description": "Of what was read: anything else is refused." },
                    "settings": { "type": "object", "additionalProperties": { "type": "string" } }
                })))
                .response_json(202, "What is being installed", list_of("Installed"))
                .response_json(409, "Its name is taken, there is no room, or it is not what was read", schema("Problem")),
        )))),
        ("GET", "/v1/organizations/:org/installations/:installation") => ok(
            of_installation(
                op.summary("Something installed")
                    .description("With what goes away with it.")
                    .operation_id("readInstallation"),
            ),
            "What is installed",
            schema("WholeInstallation"),
        ),
        ("DELETE", "/v1/organizations/:org/installations/:installation") => invalid(of_installation(
            op.summary("Uninstalls something")
                .description(
                    "Its application, its addresses, its secrets, its images, its volumes and its \
                     databases; those another application uses stay. Audited.",
                )
                .operation_id("uninstall")
                .query("confirm", "Its name, repeated", json!({ "type": "string" }))
                .query("keep_data", "Whether its volumes and its databases stay", json!({ "type": "boolean" }))
                .response(202, "It goes away")
                .response_json(409, "It is going away already", schema("Problem")),
        )),
        ("POST", "/v1/organizations/:org/installations/:installation/update") => installation_asked(invalid(
            op.summary("Goes to another version")
                .description(
                    "The newest without `version`. Its volumes are copied first, and its databases \
                     must have a backup; when the other version does not start, the one it had goes \
                     on. Audited.",
                )
                .operation_id("updateInstallation")
                .body(json!({
                    "type": "object",
                    "properties": {
                        "version": { "type": ["string", "null"] },
                        "digest": { "type": ["string", "null"], "description": "Of what was read; needed for what does not come with HOSTRIX." }
                    }
                })),
        )),
        ("POST", "/v1/organizations/:org/installations/:installation/rollback") => installation_asked(invalid(
            op.summary("Goes back to the version before the last update")
                .description("Audited.")
                .operation_id("rollbackInstallation")
                .body(json!({
                    "type": "object",
                    "properties": {
                        "data": { "type": "boolean", "description": "With its data as it was then: what was written since is lost." }
                    }
                })),
        )),
        ("POST", "/v1/organizations/:org/installations/:installation/retry") => installation_asked(
            op.summary("Tries what never ran again")
                .description("Audited.")
                .operation_id("retryInstallation"),
        ),
        ("GET", "/v1/plugin-offers") => ok(
            op.summary("The plugins the publishers offer")
                .tag("plugins")
                .operation_id("listPluginOffers")
                .query("refresh", "Whether the publishers are asked again", json!({ "type": "boolean" }))
                .response_json(503, "This server installs nothing from the catalogue", schema("Problem")),
            "The plugins, the newest version first",
            list_of("PluginOffer"),
        ),
        ("POST", "/v1/plugin-offers/:name") => invalid(missing(
            op.summary("Brings a plugin a publisher offers")
                .description(
                    "Its package is put with those that wait to be approved (`GET /v1/plugins`): \
                     nothing of it runs until then. Audited.",
                )
                .tag("plugins")
                .operation_id("bringPlugin")
                .path_param("name", "The plugin", json!({ "type": "string" }))
                .body(json!({
                    "type": "object",
                    "properties": { "version": { "type": ["string", "null"], "description": "The newest without it." } }
                }))
                .response_json(201, "It waits to be approved", object(&["name", "version", "about", "publisher", "digest"], json!({
                    "name": { "type": "string" },
                    "version": { "type": "string" },
                    "about": { "type": "string" },
                    "publisher": { "type": "string" },
                    "digest": { "type": "string", "description": "What to approve it with." }
                })))
                .response_json(503, "Its publisher does not answer, or this server runs no external plugins", schema("Problem")),
        )),
        ("GET", "/v1/organizations/:org/databases") => ok(
            databases_off(
                op.summary("The databases of an organisation")
                    .tag("databases")
                    .operation_id("listDatabases"),
            ),
            "The databases",
            list_of("ManagedDatabase"),
        ),
        ("POST", "/v1/organizations/:org/databases") => invalid(databases_off(
            op.summary("Makes a database")
                .description(
                    "Written and answered now, there in a moment: `ready` says it. It counts in \
                     what the organisation may have. Audited.",
                )
                .tag("databases")
                .operation_id("createDatabase")
                .body(body(&["name", "engine", "size"], json!({
                    "name": { "type": "string", "maxLength": 40 },
                    "engine": { "type": "string", "enum": ["postgresql", "mariadb", "mysql", "valkey", "redis"] },
                    "engine_version": { "type": ["string", "null"], "description": "A series (`17`), a version of one (`17.12`), or none: the one advised." },
                    "size": schema("DatabaseSize")
                })))
                .response_json(202, "The database, being made", schema("ManagedDatabase"))
                .response_json(409, "The name is taken, or the organisation has no room", schema("Problem")),
        )),
        ("GET", "/v1/organizations/:org/databases/:database") => ok(
            of_database(op.summary("A database").operation_id("readDatabase")),
            "The database",
            schema("ManagedDatabase"),
        ),
        ("PUT", "/v1/organizations/:org/databases/:database") => database_asked(invalid(
            op.summary("Gives a database another size")
                .description("It stops and starts again with it: a few seconds. Audited.")
                .operation_id("resizeDatabase")
                .body(body(&["size"], json!({
                    "size": schema("DatabaseSize"),
                    "version": { "type": ["integer", "null"], "description": "The `version` it was decided on." }
                }))),
        )),
        ("DELETE", "/v1/organizations/:org/databases/:database") => database_asked(
            op.summary("Removes a database and its data")
                .description("Not while an application has it. Audited.")
                .operation_id("deleteDatabase"),
        ),
        ("POST", "/v1/organizations/:org/databases/:database/start") => database_asked(
            op.summary("Starts a database").description("Audited.").operation_id("startDatabase"),
        ),
        ("POST", "/v1/organizations/:org/databases/:database/stop") => database_asked(
            op.summary("Stops a database")
                .description("Its data is written, and kept. Audited.")
                .operation_id("stopDatabase"),
        ),
        ("POST", "/v1/organizations/:org/databases/:database/restart") => database_asked(
            op.summary("Stops then starts a database")
                .description("Audited.")
                .operation_id("restartDatabase"),
        ),
        ("POST", "/v1/organizations/:org/databases/:database/retry") => database_asked(
            op.summary("Tries a database that failed again")
                .description("Audited.")
                .operation_id("retryDatabase"),
        ),
        ("PUT", "/v1/organizations/:org/databases/:database/apps/:app") => database_asked(invalid(
            op.summary("Gives a database to an application")
                .description(
                    "One of the same organisation. Its address, password included, is kept as a \
                     secret of the application, which reads it from its next deployment on; where \
                     applications are kept apart, it is let through to it. Audited.",
                )
                .operation_id("giveDatabase")
                .path_param("app", "The application: its name or its identifier", json!({ "type": "string" }))
                .body(json!({
                    "type": "object",
                    "properties": {
                        "secret": { "type": ["string", "null"], "description": "The name of the secret; without it, `DATABASE_URL`, or `REDIS_URL` for Valkey and Redis." },
                        "environment": { "type": ["string", "null"], "description": "The only environment that has it (`staging`), the others keeping theirs; without it, or `production`: every environment that has none of its own." }
                    }
                })),
        )),
        ("DELETE", "/v1/organizations/:org/databases/:database/apps/:app") => database_asked(
            op.summary("Takes a database back from an application")
                .description("The secret goes away. The instances that run know the address still: change the password. Audited.")
                .operation_id("takeDatabaseBack")
                .path_param("app", "The application: its name or its identifier", json!({ "type": "string" })),
        ),
        ("POST", "/v1/organizations/:org/databases/:database/password") => database_asked(
            op.summary("Gives a database another password")
                .description(
                    "The one before opens nothing any more. The applications it is given to have \
                     the new one in their secret, and those in production start again with it. Audited.",
                )
                .operation_id("changeDatabasePassword"),
        ),
        ("POST", "/v1/organizations/:org/databases/:database/address") => ok(
            of_database(
                op.summary("The address of a database, for a person")
                    .description("With its password, from the server itself (`ssh -L` from elsewhere). Audited.")
                    .operation_id("showDatabaseAddress")
                    .response_json(409, "It is not there yet", schema("Problem")),
            ),
            "Its address",
            object(&["address"], json!({ "address": { "type": "string" } })),
        ),
        ("GET", "/v1/organizations/:org/databases/:database/usage") => ok(
            of_database(
                op.summary("What a database takes")
                    .operation_id("readDatabaseUsage")
                    .response_json(409, "It is not there yet", schema("Problem")),
            ),
            "Now, and since a day",
            schema("DatabaseUsage"),
        ),
        ("GET", "/v1/organizations/:org/databases/:database/backups") => ok(
            of_database(
                op.summary("What a database can be put back from")
                    .operation_id("listDatabaseBackups"),
            ),
            "When it can go back to, and its whole copies",
            schema("DatabaseBackups"),
        ),
        ("POST", "/v1/organizations/:org/databases/:database/backups") => database_asked(
            op.summary("Copies a database whole now")
                .description("Besides the copy of each day. What it writes is kept anyway. Audited.")
                .operation_id("backUpDatabase"),
        ),
        ("POST", "/v1/organizations/:org/databases/:database/restore") => database_asked(invalid(
            op.summary("Puts a database back as it was")
                .description(
                    "As it was at the end of the second `at`, or last kept. It stops meanwhile. What \
                     it holds now can be gone back to as well; if it cannot be put back, it stays as \
                     it is, and `restored` says why. Audited.",
                )
                .operation_id("restoreDatabase")
                .body(body(&["confirm"], json!({
                    "at": { "type": ["string", "null"], "format": "date-time" },
                    "confirm": { "type": "string", "description": "The name of the database." }
                }))),
        )),
        ("POST", "/v1/organizations/:org/databases/:database/copy") => database_asked(invalid(
            op.summary("Makes a copy of a database, to try things on")
                .description(
                    "Another database, of its version and of its size, on the same server, that holds \
                     what this one holds when the copy begins; this one goes on meanwhile. What is \
                     written in one after is not in the other. `imported` of the new one says when it \
                     is there. PostgreSQL, MariaDB and MySQL. Audited.",
                )
                .operation_id("copyDatabase")
                .body(body(&["name"], json!({
                    "name": { "type": "string", "maxLength": 40, "description": "The name of the new one." }
                }))),
        )),
        ("POST", "/v1/organizations/:org/databases/:database/import") => database_asked(invalid(
            op.summary("Has a database take what another one, hosted elsewhere, holds")
                .description(
                    "All of it: tables, views, functions. The other one is only read, and this one is \
                     empty before; when it does not go to its end, it is empty again, and `imported` says \
                     why. PostgreSQL reads PostgreSQL, of its version or an earlier one; MariaDB and MySQL \
                     read both. The address, with its password, is written nowhere once it is done. What \
                     is written there meanwhile does not follow. Audited.",
                )
                .operation_id("importDatabase")
                .body(body(&["from"], json!({
                    "from": { "type": "string", "description": "`postgresql://user:password@host:5432/name`, or `mysql://…`; `?sslmode=require` for all to be encrypted." }
                }))),
        )),
        ("POST", "/v1/organizations/:org/databases/:database/export") => database_asked(
            op.summary("Has all a database holds written in one file, to be taken away")
                .description(
                    "`exported` says when it is there: compressed SQL that any server of its engine reads \
                     under any name, or, for Valkey and Redis, a file they start on. It goes on meanwhile. \
                     The file is kept a day, and replaces the one before. Audited.",
                )
                .operation_id("exportDatabase"),
        ),
        ("POST", "/v1/organizations/:org/databases/:database/export/link") => of_database(
            op.summary("Gives the address of that file")
                .description(
                    "It works for an hour, for whoever has it: a browser, or `curl`. Audited.",
                )
                .operation_id("takeDatabaseExport")
                .response_json(201, "Its address", schema("Download"))
                .response_json(409, "Nothing is there to be taken", schema("Problem")),
        ),
        ("GET", "/v1/downloads/:key") => missing(
            op.summary("The file of this address")
                .description("The address made by `POST /v1/organizations/:org/databases/:database/export/link` or `POST /v1/apps/:id/volumes/:name/link`: whoever has it takes the file.")
                .tag("databases")
                .operation_id("download")
                .path_param("key", "What is secret in the address", json!({ "type": "string" }))
                .response_json(503, "Several files are being written: again soon", schema("Problem"))
                .response(200, "The file"),
        ),
        ("POST", "/v1/organizations/:org/databases/:database/update") => database_asked(invalid(
            op.summary("Gives a database a later version")
                .description(
                    "A whole copy is made first. In its series, its files stay; in another one, all it \
                     holds is written anew. It stops meanwhile. If the new version does not start, the \
                     one before is put back, and `updated` says why. Audited.",
                )
                .operation_id("updateDatabase")
                .body(body(&[], json!({
                    "engine_version": { "type": ["string", "null"], "description": "The version, or its series; null: the newest of its own series." }
                }))),
        )),
        ("PUT", "/v1/organizations/:org/databases/:database/standbys") => database_asked(invalid(
            op.summary("Says on how many other servers a copy follows a database")
                .description(
                    "Each does what the database does, as it does it, and takes its place when it is \
                     lost with its server for 30 seconds, at the same address, unless it was more than \
                     30 seconds behind. The nodes that run databases say so \
                     (`HOSTRIX_NODE_DATABASES`). Audited.",
                )
                .operation_id("setDatabaseStandbys")
                .body(body(&["count"], json!({
                    "count": { "type": "integer", "minimum": 0, "maximum": 2 }
                }))),
        )),
        ("POST", "/v1/organizations/:org/databases/:database/switch") => database_asked(invalid(
            op.summary("Has a copy take the place of a database")
                .description(
                    "The database writes nothing more, its copy has all of it, then takes its place: \
                     a few seconds, nothing lost. The one before follows it. If the copy cannot, the \
                     database goes on where it is, and `switched` says why. When the database is lost, \
                     the copy takes its place however far behind it is. Audited.",
                )
                .operation_id("switchDatabase")
                .body(body(&[], json!({
                    "to": { "type": ["string", "null"], "description": "The server; null: the one whose copy is the least behind." }
                }))),
        )),
        ("GET", "/v1/organizations/:org/machines") => missing(ok(
            org(op.summary("The virtual machines of an organisation")
                .tag("machines")
                .operation_id("listMachines"))
                .response_json(503, "This server makes no machines", schema("Problem")),
            "The machines",
            list_of("VirtualMachine"),
        )),
        ("POST", "/v1/organizations/:org/machines") => missing(invalid(
            org(op.summary("Makes a virtual machine")
                .description(
                    "Written and answered now, there in a moment: `running` and `ssh` say it. It \
                     counts in what the organisation may have. `setup` is run at the first start, \
                     and never shown again. Audited.",
                )
                .tag("machines")
                .operation_id("createMachine")
                .body(body(&["name", "image", "size"], json!({
                    "name": { "type": "string" },
                    "image": { "type": "string", "description": "One of the images, like `debian-13`." },
                    "size": schema("MachineSize"),
                    "keys": { "type": "array", "items": { "type": "string" }, "description": "The public SSH keys that open it." },
                    "setup": { "type": "string", "description": "A script (`#!`) or `#cloud-config`." },
                    "host": { "type": ["string", "null"], "description": "The host it is to be on, one of `/v1/machine-hosts`; without it, HOSTRIX chooses one that costs nothing more. One that is paid for takes `manage_settings` too, here and to resize." }
                }))))
                .response_json(202, "The machine, being made", schema("VirtualMachine"))
                .response_json(409, "The name is taken, or the organisation has no room", schema("Problem"))
                .response_json(503, "This server makes no machines", schema("Problem")),
        )),
        ("GET", "/v1/organizations/:org/machines/:machine") => missing(ok(
            org(op.summary("A virtual machine")
                .tag("machines")
                .operation_id("readMachine"))
                .path_param("machine", "Its name or its identifier", json!({ "type": "string" }))
                .response_json(503, "This server makes no machines", schema("Problem")),
            "The machine",
            schema("VirtualMachine"),
        )),
        ("PUT", "/v1/organizations/:org/machines/:machine") => machine_asked(invalid(
            op.summary("Gives a virtual machine another size")
                .description(
                    "One that runs is stopped and started again with it. The disk only grows. \
                     Audited.",
                )
                .tag("machines")
                .operation_id("resizeMachine")
                .body(body(&["size"], json!({
                    "size": schema("MachineSize"),
                    "version": { "type": ["integer", "null"], "description": "The version it was decided on." }
                }))),
        )),
        ("DELETE", "/v1/organizations/:org/machines/:machine") => machine_asked(
            op.summary("Removes a virtual machine and its disk")
                .description("Nothing keeps a copy. Audited.")
                .tag("machines")
                .operation_id("deleteMachine"),
        ),
        ("POST", "/v1/organizations/:org/machines/:machine/start") => machine_asked(
            op.summary("Starts a virtual machine")
                .description("It starts again with its server from now on. Audited.")
                .tag("machines")
                .operation_id("startMachine"),
        ),
        ("POST", "/v1/organizations/:org/machines/:machine/stop") => machine_asked(
            op.summary("Stops a virtual machine")
                .description("As its power button does; cut after a minute and a half. Its disk is kept. Audited.")
                .tag("machines")
                .operation_id("stopMachine"),
        ),
        ("POST", "/v1/organizations/:org/machines/:machine/restart") => machine_asked(
            op.summary("Stops then starts a virtual machine")
                .description("Audited.")
                .tag("machines")
                .operation_id("restartMachine"),
        ),
        ("POST", "/v1/organizations/:org/machines/:machine/retry") => machine_asked(
            op.summary("Tries again what failed of a virtual machine")
                .description("Its `note` says what failed. Audited.")
                .tag("machines")
                .operation_id("retryMachine"),
        ),
        ("GET", "/v1/organizations/:org/machines/:machine/usage") => ok(
            of_machine(op.summary("What a virtual machine takes of its server now")
                .description("Measured over a second.")
                .tag("machines")
                .operation_id("showMachineUsage")),
            "What it takes",
            schema("MachineUsage"),
        ),
        ("GET", "/v1/organizations/:org/machines/:machine/console") => ok(
            of_machine(invalid(op.summary("What the console of a virtual machine says")
                .description(
                    "For the one SSH does not open. The last 64 KiB are kept while hostrixd runs. \
                     Without anything new, it answers in ten seconds. What commands a terminal \
                     (colors, the cursor) is taken out.",
                )
                .tag("machines")
                .operation_id("readMachineConsole")
                .query("after", "The `next` of the last answer; 0, or none: all that is kept", json!({ "type": "integer" })))),
            "What it said since",
            schema("MachineConsole"),
        ),
        ("POST", "/v1/organizations/:org/machines/:machine/console") => of_machine(invalid(
            op.summary("Types on the console of a virtual machine")
                .description("Audited, without what is typed.")
                .tag("machines")
                .operation_id("typeOnMachineConsole")
                .body(body(&["text"], json!({
                    "text": { "type": "string", "description": "4096 bytes at most; a line ends with `\\n`." }
                })))
                .response(204, "Typed"),
        )),
        ("GET", "/v1/organizations/:org/machines/:machine/snapshots") => ok(
            of_machine(op.summary("The snapshots of the disk of a virtual machine")
                .tag("machines")
                .operation_id("listMachineSnapshots")),
            "The snapshots, the oldest first",
            list_of("MachineSnapshot"),
        ),
        ("POST", "/v1/organizations/:org/machines/:machine/snapshots") => of_machine(invalid(
            op.summary("Keeps the disk of a virtual machine as it is now")
                .description(
                    "Running or not; running, as if its power had been cut then. Kept beside its \
                     disk, five at most: to go back, never a backup. Audited.",
                )
                .tag("machines")
                .operation_id("takeMachineSnapshot")
                .body(body(&["name"], json!({
                    "name": { "type": "string", "description": "Lower-case letters, digits and dashes, a letter first." }
                })))
                .response_json(201, "Its snapshots, this one too", list_of("MachineSnapshot"))
                .response_json(507, "The server has less room left than the disk takes", schema("Problem")),
        )),
        ("DELETE", "/v1/organizations/:org/machines/:machine/snapshots/:snapshot") => of_snapshot(
            op.summary("Lets a snapshot of a virtual machine go")
                .description("Audited.")
                .tag("machines")
                .operation_id("deleteMachineSnapshot")
                .response(204, "Gone"),
        ),
        ("POST", "/v1/organizations/:org/machines/:machine/snapshots/:snapshot/restore") => {
            of_snapshot(
                op.summary("Puts the disk of a virtual machine back as it was")
                    .description(
                        "It is cut, put back, and started again when it is to run. What its disk \
                         holds since is lost; the snapshot stays. Audited.",
                    )
                    .tag("machines")
                    .operation_id("restoreMachineSnapshot")
                    .response(204, "Put back"),
            )
        }
        ("GET", "/v1/organizations/:org/networks") => ok(
            networks_off(op.summary("The private networks of an organisation")
                .description("Two networks never meet, even with the same addresses.")
                .operation_id("listNetworks")),
            "The networks",
            list_of("PrivateNetwork"),
        ),
        ("POST", "/v1/organizations/:org/networks") => networks_off(invalid(
            op.summary("Makes a private network")
                .description(
                    "With one subnet, `main`, and one group, `default`, whose members talk to \
                     each other. It counts in what the organisation may have. Audited.",
                )
                .operation_id("createNetwork")
                .body(body(&["name", "range"], json!({
                    "name": { "type": "string" },
                    "range": { "type": "string", "description": "In 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16 or 100.64.0.0/10, between a /8 and a /28." }
                })))
                .response_json(201, "The network", schema("PrivateNetwork"))
                .response_json(409, "Its name is taken, or the organisation has all it may have", schema("Problem")),
        )),
        ("GET", "/v1/organizations/:org/networks/:network") => ok(
            of_network(op.summary("A private network").operation_id("readNetwork")),
            "The network",
            schema("PrivateNetwork"),
        ),
        ("PUT", "/v1/organizations/:org/networks/:network") => network_changed(of_network(invalid(
            op.summary("Changes what a private network is")
                .description(
                    "All of it at once: what is not given is not there any more. It takes effect \
                     at once; what was open and is still allowed is not cut. Audited.",
                )
                .operation_id("changeNetwork")
                .body(body(&["subnets", "groups"], json!({
                    "subnets": { "type": "array", "maxItems": 64, "items": object(&["name", "range"], json!({
                        "name": { "type": "string" },
                        "range": { "type": "string", "description": "In the network, a /29 at least; the first address is that of the router." }
                    })) },
                    "groups": { "type": "array", "maxItems": 64, "items": schema("SecurityGroup"), "description": "`default` stays." },
                    "routes": { "type": "array", "maxItems": 64, "items": schema("NetworkRoute") },
                    "entrances": { "type": "array", "maxItems": 64, "description": "Where one comes in from outside, where `[compute] entrances` lets it be.", "items": object(&["name", "listen", "to", "port"], json!({
                        "name": { "type": "string" },
                        "listen": { "type": "string", "description": "An address of the server and a port (`203.0.113.5:80`, `0.0.0.0:20080`)." },
                        "protocol": { "type": "string", "enum": ["tcp", "udp"], "description": "`tcp` by default." },
                        "to": { "type": "string", "description": "A machine, or a group (`group:web`): each its turn, among those that answer." },
                        "port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "That of the machines." },
                        "from": { "type": "array", "maxItems": 100, "items": { "type": "string" }, "description": "Who may come in, by address (`203.0.113.0/24`); everyone by default. The rules of the groups are not asked." }
                    })) },
                    "names": { "type": "array", "maxItems": 64, "items": schema("NetworkName") },
                    "version": { "type": ["integer", "null"], "description": "The version it was decided on." }
                }))),
        ))),
        ("DELETE", "/v1/organizations/:org/networks/:network") => network_changed(of_network(
            op.summary("Removes a private network")
                .description("Refused while a machine is in it. Audited.")
                .operation_id("deleteNetwork"),
        )),
        ("GET", "/v1/organizations/:org/networks/:network/check") => ok(
            of_network(invalid(op.summary("Whether a machine may reach another")
                .description("Read in the rules, without sending anything.")
                .operation_id("checkNetwork")
                .query("from", "The machine that begins", json!({ "type": "string" }))
                .query("to", "The name of a member, or an address", json!({ "type": "string" }))
                .query("protocol", "`tcp` by default", json!({ "type": "string", "enum": ["tcp", "udp", "icmp"] }))
                .query("port", "Needed for tcp and udp", json!({ "type": "integer", "minimum": 1, "maximum": 65535 })))),
            "What the rules say",
            object(&["allowed", "why"], json!({
                "allowed": { "type": "boolean" },
                "why": { "type": ["string", "null"], "description": "What refuses it." }
            })),
        ),
        ("PUT", "/v1/organizations/:org/networks/:network/members/:machine") => network_changed(of_member(invalid(
            op.summary("Puts a machine in a private network")
                .description(
                    "Running or not: its second card is plugged, and it asks for its address. \
                     In one network at a time. Asked again, changes how it is there. Audited.",
                )
                .operation_id("joinNetwork")
                .response_json(501, "Its host has no private network: a provider of servers", schema("Problem"))
                .body(body(&[], json!({
                    "subnet": { "type": ["string", "null"], "description": "The first with an address left, by default." },
                    "address": { "type": ["string", "null"], "description": "The first nobody has, by default." },
                    "groups": { "type": ["array", "null"], "items": { "type": "string" }, "description": "`default`, by default." }
                }))),
        ))),
        ("DELETE", "/v1/organizations/:org/networks/:network/members/:machine") => network_changed(of_member(
            op.summary("Takes a machine out of a private network")
                .description("Its card is unplugged, its address is for another. Refused while a route goes through it. Audited.")
                .operation_id("leaveNetwork"),
        )),
        ("POST", "/v1/organizations/:org/networks/:network/peers") => of_network(invalid(
            op.summary("Lets a device or another network in by WireGuard")
                .description(
                    "Without `key` nor `link`, a key is made and told this once, in the file the \
                     device gives WireGuard. With `link`, what another network says of itself \
                     (its `vpn.link`), the two are linked once the other one is told the same of \
                     this one. The rules are for it as for a machine. Audited.",
                )
                .operation_id("addNetworkPeer")
                .body(body(&["name"], json!({
                    "name": { "type": "string", "description": "Lower-case letters, digits and dashes, a letter first." },
                    "key": { "type": ["string", "null"], "description": "Its public key, when it made its own." },
                    "link": { "type": ["string", "null"], "description": "`<key>@paris.example.com:51820/10.80.0.0/16`." },
                    "routes": { "type": "array", "items": { "type": "string" }, "description": "More addresses that are beyond it." },
                    "subnet": { "type": ["string", "null"], "description": "The first with an address left, by default." },
                    "address": { "type": ["string", "null"], "description": "The first nobody has, by default." },
                    "groups": { "type": ["array", "null"], "items": { "type": "string" }, "description": "`default`, by default." }
                })))
                .response_json(201, "It may come in", object(&["network", "file"], json!({
                    "network": schema("PrivateNetwork"),
                    "file": { "type": ["string", "null"], "description": "For WireGuard on the device, its key in it: told this once. None when it has its key." }
                })))
                .response_json(409, "Its name or its key is taken", schema("Problem")),
        )),
        ("DELETE", "/v1/organizations/:org/networks/:network/peers/:peer") => network_changed(of_network(
            op.summary("Lets a device or another network in no more")
                .description("At once, and the routes to what is beyond it with it. Audited.")
                .operation_id("removeNetworkPeer")
                .path_param("peer", "Its name", json!({ "type": "string" })),
        )),
        ("GET", "/v1/organizations/:org/disks") => ok(
            disks_off(op.summary("The disks apart of an organisation")
                .description("Given to a virtual machine, then to another, with what they hold.")
                .tag("machines")
                .operation_id("listDisks")),
            "The disks",
            list_of("Disk"),
        ),
        ("POST", "/v1/organizations/:org/disks") => disk_asked(disks_off(invalid(
            op.summary("Makes a disk, empty")
                .description(
                    "Written and answered now, there in a moment. For `machine`, it is on its \
                     host, and given to it. It counts in what the organisation may have. Audited.",
                )
                .tag("machines")
                .operation_id("createDisk")
                .body(body(&["name", "size_mib"], json!({
                    "name": { "type": "string", "description": "20 characters at most: its machine reads it." },
                    "size_mib": { "type": "integer", "minimum": 1024 },
                    "machine": { "type": ["string", "null"], "description": "The machine it is for: its name or its identifier." }
                }))),
        ))),
        ("GET", "/v1/organizations/:org/disks/:disk") => ok(
            of_disk(op.summary("A disk apart").tag("machines").operation_id("readDisk")),
            "The disk",
            schema("Disk"),
        ),
        ("PUT", "/v1/organizations/:org/disks/:disk") => disk_asked(of_disk(invalid(
            op.summary("Makes a disk larger")
                .description("Its machine running or not; the file system on it is yours to grow. Audited.")
                .tag("machines")
                .operation_id("growDisk")
                .body(body(&["size_mib"], json!({
                    "size_mib": { "type": "integer", "minimum": 1024 },
                    "version": { "type": ["integer", "null"], "description": "The version it was decided on." }
                }))),
        ))),
        ("DELETE", "/v1/organizations/:org/disks/:disk") => disk_asked(of_disk(
            op.summary("Removes a disk and what it holds")
                .description("Refused while a machine is to have it. Nothing keeps a copy. Audited.")
                .tag("machines")
                .operation_id("deleteDisk"),
        )),
        ("POST", "/v1/organizations/:org/disks/:disk/attach") => disk_asked(of_disk(invalid(
            op.summary("Gives a disk to a virtual machine")
                .description(
                    "Without stopping it; a microVM has it once started again. One machine has \
                     it at a time, of the same host. Audited.",
                )
                .tag("machines")
                .operation_id("attachDisk")
                .body(body(&["machine"], json!({
                    "machine": { "type": "string", "description": "Its name or its identifier." }
                }))),
        ))),
        ("POST", "/v1/organizations/:org/disks/:disk/detach") => disk_asked(of_disk(
            op.summary("Takes a disk back from its virtual machine")
                .description("Unmount it there first: `attached` says when it is done. Audited.")
                .tag("machines")
                .operation_id("detachDisk"),
        )),
        ("POST", "/v1/organizations/:org/disks/:disk/retry") => disk_asked(of_disk(
            op.summary("Tries again what failed of a disk")
                .description("One its host lost is made again, empty. Audited.")
                .tag("machines")
                .operation_id("retryDisk"),
        )),
        ("GET", "/v1/organizations/:org/disks/:disk/snapshots") => ok(
            of_disk(op.summary("The snapshots of a disk")
                .tag("machines")
                .operation_id("listDiskSnapshots")
                .response_json(409, "It is not there yet", schema("Problem"))),
            "The snapshots, the oldest first",
            list_of("MachineSnapshot"),
        ),
        ("POST", "/v1/organizations/:org/disks/:disk/snapshots") => of_disk(invalid(
            op.summary("Keeps a disk as it is now")
                .description(
                    "Its machine running or not. Only what changes since takes room. Kept beside \
                     it, five at most: to go back, never a backup. Audited.",
                )
                .tag("machines")
                .operation_id("takeDiskSnapshot")
                .body(body(&["name"], json!({
                    "name": { "type": "string", "description": "Lower-case letters, digits and dashes, a letter first." }
                })))
                .response_json(201, "Its snapshots, this one too", list_of("MachineSnapshot"))
                .response_json(409, "It is not there yet, has one of that name, or something is being done to it", schema("Problem"))
                .response_json(507, "The server has less room left than the disk takes", schema("Problem")),
        )),
        ("DELETE", "/v1/organizations/:org/disks/:disk/snapshots/:snapshot") => of_disk_snapshot(
            op.summary("Lets a snapshot of a disk go")
                .description("Audited.")
                .tag("machines")
                .operation_id("deleteDiskSnapshot")
                .response(204, "Gone"),
        ),
        ("POST", "/v1/organizations/:org/disks/:disk/snapshots/:snapshot/restore") => of_disk_snapshot(
            op.summary("Puts a disk back as it was")
                .description(
                    "Its machine stopped, or without it. What it holds since is lost; the \
                     snapshot stays. Audited.",
                )
                .tag("machines")
                .operation_id("restoreDiskSnapshot")
                .response(204, "Put back"),
        ),
        ("GET", "/v1/organizations/:org/copies") => ok(
            copies_off(op.summary("The copies of the disks and of the buckets")
                .description(
                    "On the destinations `[copies] to` names, those of what was removed too, for \
                     as long as they are kept.",
                )
                .tag("copies")
                .operation_id("listCopies")),
            "What is known of them",
            list_of("Copy"),
        ),
        ("POST", "/v1/organizations/:org/copies/:copy") => of_copy(
            op.summary("Copies something now")
                .description("Only what changed is sent. Done apart: `doing` says how far. Audited.")
                .tag("copies")
                .operation_id("makeCopy"),
        ),
        ("POST", "/v1/organizations/:org/copies/:copy/restore") => of_copy(invalid(
            op.summary("Puts a copy back")
                .description(
                    "The disk of a machine, stopped for it then started again; a disk apart, its \
                     machine stopped or without it: what they hold since is lost. In a bucket, what \
                     is missing comes back, and what is there stays. A database is as it was \
                     then. Done apart. Audited.",
                )
                .tag("copies")
                .operation_id("restoreCopy")
                .body(body(&[], json!({
                    "at": { "type": ["string", "null"], "format": "date-time", "description": "Which one; null: the newest." },
                    "into": { "type": ["string", "null"], "description": "A disk apart, or for a database another one of the same name and engine, it goes into, in place of what that one holds; null: back where it comes from." }
                }))),
        )),
        ("GET", "/v1/organizations/:org/buckets") => ok(
            objects_off(op.summary("The buckets of an organisation")
                .description("Files kept by name, for the programs that speak S3 (`[objects]`).")
                .tag("buckets")
                .operation_id("listBuckets")),
            "The buckets, by name",
            list_of("Bucket"),
        ),
        ("POST", "/v1/organizations/:org/buckets") => objects_off(invalid(
            op.summary("Makes a bucket")
                .description("Its size counts in what the organisation may have. Audited.")
                .tag("buckets")
                .operation_id("createBucket")
                .body(body(&["name"], json!({
                    "name": { "type": "string", "description": "3 to 63 lower-case letters, digits and dashes." },
                    "limit_mib": { "type": "integer", "description": "The most it holds; 10240 unless said." },
                    "settings": schema("BucketSettings")
                })))
                .response_json(201, "The bucket", schema("Bucket"))
                .response_json(409, "The name is taken, on this installation, or the organisation has no room", schema("Problem")),
        )),
        ("GET", "/v1/organizations/:org/buckets/:bucket") => ok(
            of_bucket(op.summary("A bucket").tag("buckets").operation_id("readBucket")),
            "The bucket",
            schema("Bucket"),
        ),
        ("PUT", "/v1/organizations/:org/buckets/:bucket") => ok(
            of_bucket(invalid(op.summary("Changes what a bucket does, or the most it holds")
                .description("The settings replace all of those there were. Audited.")
                .tag("buckets")
                .operation_id("changeBucket")
                .body(body(&["settings"], json!({
                    "settings": schema("BucketSettings"),
                    "limit_mib": { "type": ["integer", "null"] },
                    "version": { "type": ["integer", "null"], "description": "The version it was decided on." }
                })))
                .response_json(409, "It changed meanwhile, or `keep_days` would be less", schema("Problem")))),
            "The bucket",
            schema("Bucket"),
        ),
        ("DELETE", "/v1/organizations/:org/buckets/:bucket") => of_bucket(
            op.summary("Removes a bucket, once it is empty")
                .description("The key of its files goes too: a copy of them cannot be read any more. Audited.")
                .tag("buckets")
                .operation_id("deleteBucket")
                .response(204, "Gone")
                .response_json(409, "It is not empty", schema("Problem")),
        ),
        ("GET", "/v1/organizations/:org/buckets/:bucket/objects") => ok(
            of_bucket(invalid(op.summary("What is in a bucket, a folder at a time")
                .tag("buckets")
                .operation_id("listObjects")
                .query("prefix", "The keys that begin so: `photos/2026/`", json!({ "type": "string" }))
                .query("all", "`true`: what is in the folders too", json!({ "type": "boolean" }))
                .query("versions", "`true`: the older versions, and what was deleted, too", json!({ "type": "boolean" }))
                .query("after", "The `next` of the last answer", json!({ "type": "string" }))
                .query("after_version", "Its `next_version`", json!({ "type": "string" }))
                .query("limit", "1 to 1000; 100 unless said", json!({ "type": "integer" })))),
            "The objects and the folders",
            schema("BucketListing"),
        ),
        ("DELETE", "/v1/organizations/:org/buckets/:bucket/objects") => of_bucket(invalid(
            op.summary("Deletes an object")
                .description(
                    "In a bucket that keeps the versions, it is only said to be deleted; with \
                     `version`, that one is gone for good. Audited.",
                )
                .tag("buckets")
                .operation_id("deleteObject")
                .query("key", "Its key", json!({ "type": "string" }))
                .query("version", "This version of it", json!({ "type": "string" }))
                .response(204, "Deleted"),
        )),
        ("POST", "/v1/organizations/:org/buckets/:bucket/links") => of_bucket(invalid(
            op.summary("Makes an address that reads or writes one object, for a while")
                .description("Whoever has it needs nothing more. Audited.")
                .tag("buckets")
                .operation_id("createObjectLink")
                .body(body(&["key", "does"], json!({
                    "key": { "type": "string" },
                    "does": { "type": "string", "enum": ["read", "write"] },
                    "seconds": { "type": ["integer", "null"], "description": "Up to 7 days; an hour unless said." }
                })))
                .response_json(201, "The address", schema("ObjectLink")),
        )),
        ("GET", "/v1/organizations/:org/object-keys") => ok(
            objects_off(op.summary("The keys programs reach the buckets of an organisation with")
                .tag("buckets")
                .operation_id("listObjectKeys")),
            "The keys, without their secrets",
            list_of("ObjectKey"),
        ),
        ("POST", "/v1/organizations/:org/object-keys") => objects_off(invalid(
            op.summary("Makes a key for a program")
                .description("Its secret is shown this once, and kept nowhere. Audited.")
                .tag("buckets")
                .operation_id("createObjectKey")
                .body(body(&["name"], json!({
                    "name": { "type": "string", "description": "What it is for." },
                    "bucket": { "type": ["string", "null"], "description": "The one bucket it reaches; without it, all those of the organisation." },
                    "write": { "type": "boolean", "description": "Whether it may write and delete; it only reads unless said." }
                })))
                .response_json(201, "The key and its secret", schema("NewObjectKey")),
        )),
        ("DELETE", "/v1/organizations/:org/object-keys/:key") => objects_off(
            op.summary("Revokes a key")
                .description("Nothing signed with it is taken any more, links included. Audited.")
                .tag("buckets")
                .operation_id("revokeObjectKey")
                .path_param("key", "Its identifier", json!({ "type": "string" }))
                .response(204, "Revoked"),
        ),
        ("GET", "/v1/quorum") => ok(
            op.summary("The servers this Control Plane goes on with")
                .description("Which one leads, and how far each of the others follows (`[quorum]`).")
                .tag("quorum")
                .operation_id("showQuorum"),
            "The quorum, or null",
            schema("Quorum"),
        ),
        ("POST", "/v1/quorum/servers") => invalid(
            op.summary("Adds a server to the quorum")
                .description(
                    "Answers, once, what it needs to join: put it on that server and give its path \
                     to `[quorum] ticket`. It receives everything as soon as it starts; it votes \
                     when that helps (an odd number of votes). Nothing keeps a copy. Audited.",
                )
                .tag("quorum")
                .operation_id("addQuorumServer")
                .body(body(&["name", "address"], json!({
                    "name": { "type": "string", "description": "Like `cloud-2`." },
                    "address": { "type": "string", "description": "Where the others reach it, like `cloud-2.example.com:7444`." }
                })))
                .response_json(201, "What the server needs, once", schema("QuorumTicket"))
                .response_json(409, "A server has this name or this address", schema("Problem"))
                .response_json(503, "This server is alone", schema("Problem")),
        ),
        ("DELETE", "/v1/quorum/servers/:server") => missing(
            op.summary("Sends a server away")
                .description(
                    "What it proves itself with is refused from now on. Not the one that leads: \
                     give the lead first. Audited.",
                )
                .tag("quorum")
                .operation_id("removeQuorumServer")
                .path_param("server", "The server, like `cloud-2`", json!({ "type": "string" }))
                .response(204, "It is away")
                .response_json(409, "It leads", schema("Problem"))
                .response_json(503, "This server is alone", schema("Problem")),
        ),
        ("POST", "/v1/quorum/servers/:server/lead") => missing(
            op.summary("Gives the lead to a server")
                .description(
                    "Before the one that leads is stopped or updated. This one starts again and \
                     waits; the API is away for some seconds. Audited.",
                )
                .tag("quorum")
                .operation_id("giveQuorumLead")
                .path_param("server", "The server, like `cloud-2`", json!({ "type": "string" }))
                .response(202, "It is asked to lead")
                .response_json(409, "It leads already, or does not have everything", schema("Problem"))
                .response_json(503, "This server is alone", schema("Problem")),
        ),
        ("GET", "/v1/regions") => ok(
            op.summary("The regions, their zones and the nodes in them")
                .description("One server alone is the region `local`, with the zone `local-a`.")
                .tag("regions")
                .operation_id("listRegions"),
            "The regions, the oldest first",
            list_of("Region"),
        ),
        ("POST", "/v1/regions") => invalid(created(
            op.summary("Makes a region")
                .description("With an `Idempotency-Key`, sent twice it is made once. Audited.")
                .tag("regions")
                .operation_id("createRegion")
                .body(body(&["name"], json!({
                    "name": { "type": "string" },
                    "title": { "type": "string" },
                    "country": { "type": ["string", "null"] }
                }))),
            "The region",
            "Region",
        ))
        .response_json(409, "The name is taken", schema("Problem")),
        ("PUT", "/v1/regions/:region") => missing(invalid(ok(
            op.summary("Changes what is said of a region")
                .description("With `version`, refused when it changed in the meantime. Audited.")
                .tag("regions")
                .operation_id("updateRegion")
                .path_param("region", "The region, like `local`", json!({ "type": "string" }))
                .body(body(&[], json!({
                    "title": { "type": "string" },
                    "country": { "type": ["string", "null"] },
                    "version": { "type": ["integer", "null"] }
                }))),
            "The region",
            schema("Region"),
        )))
        .response_json(409, "It changed in the meantime", schema("Problem")),
        ("DELETE", "/v1/regions/:region") => missing(
            op.summary("Removes a region")
                .tag("regions")
                .operation_id("deleteRegion")
                .path_param("region", "The region", json!({ "type": "string" }))
                .response(204, "Removed")
                .response_json(409, "It still has zones, or is the one of this server", schema("Problem")),
        ),
        ("POST", "/v1/regions/:region/drain") => missing(ok(
            op.summary("Takes a region out of placement")
                .description(
                    "For a maintenance: its nodes take no new instance, what runs there goes on. \
                     Audited.",
                )
                .tag("regions")
                .operation_id("drainRegion")
                .path_param("region", "The region", json!({ "type": "string" })),
            "The region",
            schema("Region"),
        ))
        .response_json(409, "Drained already, or the one of this server", schema("Problem")),
        ("POST", "/v1/regions/:region/reintegrate") => missing(ok(
            op.summary("Puts a region back in placement")
                .tag("regions")
                .operation_id("reintegrateRegion")
                .path_param("region", "The region", json!({ "type": "string" })),
            "The region",
            schema("Region"),
        ))
        .response_json(409, "It takes instances already", schema("Problem")),
        ("POST", "/v1/regions/:region/zones") => missing(invalid(created(
            op.summary("Makes an availability zone in a region")
                .tag("regions")
                .operation_id("createZone")
                .path_param("region", "The region", json!({ "type": "string" }))
                .body(body(&["name"], json!({
                    "name": { "type": "string" },
                    "title": { "type": "string" }
                }))),
            "The region, with the zone",
            "Region",
        )))
        .response_json(409, "The name is taken in this region", schema("Problem")),
        ("DELETE", "/v1/regions/:region/zones/:zone") => missing(
            op.summary("Removes an availability zone")
                .tag("regions")
                .operation_id("deleteZone")
                .path_param("region", "The region", json!({ "type": "string" }))
                .path_param("zone", "The zone", json!({ "type": "string" }))
                .response(204, "Removed")
                .response_json(409, "Nodes are still in it, or this server is", schema("Problem")),
        ),
        ("PUT", "/v1/nodes/:name/zone") => missing(invalid(ok(
            op.summary("Says in which zone a node is")
                .description(
                    "Written in its labels `region` and `zone`, which the constraints of \
                     placement match. Audited.",
                )
                .tag("regions")
                .operation_id("placeNode")
                .path_param("name", "The node, like `paris-1`", json!({ "type": "string" }))
                .body(body(&["region", "zone"], json!({
                    "region": { "type": "string" },
                    "zone": { "type": "string" }
                }))),
            "The region",
            schema("Region"),
        ))),
        ("GET", "/v1/organizations/:org/capacity") => missing(ok(
            org(op.summary("What an organisation may have of the cloud, and what it has")
                .tag("organizations")
                .operation_id("readCapacity")),
            "Its limits and what is used of them",
            schema("CloudCapacity"),
        )),
        ("PUT", "/v1/organizations/:org/capacity") => missing(invalid(ok(
            org(op.summary("Sets what an organisation may have of the cloud")
                .description(
                    "What is left out has no limit. A limit under what is used removes nothing: \
                     nothing more is added. Audited.",
                )
                .tag("organizations")
                .operation_id("setCapacity")
                .body(body(&["limits"], json!({
                    "limits": schema("Meters"),
                    "version": { "type": ["integer", "null"] }
                })))),
            "Its limits and what is used of them",
            schema("CloudCapacity"),
        )))
        .response_json(409, "They changed in the meantime", schema("Problem")),
        ("POST", "/v1/github/connect") => invalid(ok(
            op.summary("Begins to make the GitHub App, from a browser")
                .description(
                    "The browser posts `manifest` as a form field to `url`; GitHub asks to accept, \
                     then sends it back to the dashboard with `code` and `state`. An hour at most.",
                )
                .tag("github")
                .operation_id("beginGithub")
                .body(body(&[], json!({
                    "organization": { "type": ["string", "null"], "description": "The organisation the App belongs to; the account of who accepts otherwise." }
                }))),
            "Where to send what",
            object(&["url", "manifest"], json!({
                "url": { "type": "string" },
                "manifest": { "type": "string", "description": "The App, in JSON." }
            })),
        ))
        .response_json(409, "An App is connected already, or this HOSTRIX has no address in HTTPS", schema("Problem")),
        ("POST", "/v1/github/finish") => invalid(ok(
            op.summary("Ends the connection with what GitHub answered")
                .description(
                    "By who began it. The key of the App and the secret of its webhooks are kept \
                     on the server, never shown; deployments on push work at once. Audited.",
                )
                .tag("github")
                .operation_id("finishGithub")
                .body(body(&["state", "code"], json!({
                    "state": { "type": "string" },
                    "code": { "type": "string" }
                }))),
            "The App connected",
            schema("Github"),
        ))
        .response_json(409, "An App is connected already", schema("Problem"))
        .response_json(503, "GitHub does not answer", schema("Problem")),
        ("POST", "/v1/github/here") => missing(ok(
            op.summary("Has GitHub send the pushes to this HOSTRIX")
                .description(
                    "For the App made from the dashboard, when its pushes go to another address: \
                     that of the server this one was restored from. HOSTRIX does it by itself when \
                     its own address changes. Audited.",
                )
                .tag("github")
                .operation_id("sendGithubHere"),
            "The App, whose pushes come here",
            schema("Github"),
        ))
        .response_json(409, "The App is that of the configuration, or GitHub cannot reach this HOSTRIX", schema("Problem"))
        .response_json(503, "GitHub does not answer", schema("Problem")),
        ("DELETE", "/v1/github") => missing(ok(
            op.summary("Forgets the GitHub App made from the dashboard")
                .description(
                    "Its key is deleted here; on GitHub, its owner deletes it. The applications \
                     keep running and stay connected to their repository. Audited.",
                )
                .tag("github")
                .operation_id("forgetGithub"),
            "The App forgotten",
            schema("GithubApp"),
        ))
        .response_json(409, "The App is that of the configuration", schema("Problem")),
        ("GET", "/v1/github/repositories") => op
            .summary("The repositories the GitHub App reaches")
            .tag("github")
            .operation_id("listRepositories")
            .response_json(200, "The repositories, by name", list_of("Repository"))
            .response_json(503, "No GitHub App is connected", schema("Problem")),
        ("GET", "/v1/repositories/look") => invalid(ok(
            op.summary("What is at the address of a repository")
                .description(
                    "Its branches and the one it shows first, asked now to its server; nothing is \
                     fetched. The address is typed or pasted by a person: `owner/name` on GitHub, \
                     that of a page of it, or what `git clone` is given.",
                )
                .tag("apps")
                .operation_id("lookAtRepository")
                .query("address", "The address of the repository", json!({ "type": "string" }))
                .response_json(503, "Its server does not answer", schema("Problem")),
            "The repository, as an application is given it",
            object(&["repository", "default_branch", "branches"], json!({
                "repository": { "type": "string", "description": "`owner/name` on GitHub, `server/owner/name` elsewhere." },
                "default_branch": { "type": ["string", "null"], "description": "Null when it is empty." },
                "branches": { "type": "array", "items": { "type": "string" }, "description": "200 at most." }
            })),
        )),
        ("PUT", "/v1/repositories/token") => invalid(ok(
            op.summary("Keeps the token that reads private repositories")
                .description(
                    "Those of the server of `address`, which is not GitHub: GitHub has its App. It is \
                     tried on this repository first. Only the applications given their repository by \
                     who manages the installation are fetched with it. Never answered again. Audited, \
                     without it.",
                )
                .tag("apps")
                .operation_id("keepRepositoryToken")
                .body(body(&["address", "token"], json!({
                    "address": { "type": "string", "description": "The address of a private repository." },
                    "token": { "type": "string", "format": "password", "description": "A token of its server that reads the repositories." }
                })))
                .response_json(409, "The repository is on GitHub", schema("Problem"))
                .response_json(503, "Its server does not answer", schema("Problem")),
            "The servers a token is kept for",
            list_of("RepositoryServer"),
        )),
        ("GET", "/v1/repositories/servers") => ok(
            op.summary("The servers a token is kept for")
                .tag("apps")
                .operation_id("listRepositoryServers")
                .response_json(503, "This HOSTRIX fetches no repository", schema("Problem")),
            "The servers, by name",
            list_of("RepositoryServer"),
        ),
        ("DELETE", "/v1/repositories/servers/:server") => missing(ok(
            op.summary("Forgets the token of a server")
                .description(
                    "The applications keep running; those whose repository is private are no longer \
                     deployed. Audited.",
                )
                .tag("apps")
                .operation_id("forgetRepositoryToken")
                .path_param("server", "The server, like `gitlab.com`", json!({ "type": "string" }))
                .response_json(503, "This HOSTRIX fetches no repository", schema("Problem")),
            "The servers left",
            list_of("RepositoryServer"),
        )),
        ("GET", "/v1/registries") => ok(
            op.summary("The registries an account is kept for")
                .description("What reads the private images that the Dockerfiles start from.")
                .tag("apps")
                .operation_id("listRegistries")
                .response_json(503, "No container engine on this server", schema("Problem")),
            "The registries, by name",
            list_of("RegistryAccount"),
        ),
        ("PUT", "/v1/registries") => invalid(ok(
            op.summary("Keeps the account that reads the private images of a registry")
                .description(
                    "It is tried on `image` first; nothing is fetched. Only the applications given \
                     their repository by who manages the installation are built with it, and none \
                     of their commands see it. Its token is never answered again. Audited, without \
                     it.",
                )
                .tag("apps")
                .operation_id("keepRegistryAccount")
                .body(body(&["image", "user", "token"], json!({
                    "image": { "type": "string", "description": "A private image, as in a Dockerfile: `ghcr.io/acme/base:1`." },
                    "user": { "type": "string" },
                    "token": { "type": "string", "format": "password", "description": "A token that only reads the images, or the password." }
                })))
                .response_json(503, "No container engine on this server", schema("Problem")),
            "The registries an account is kept for",
            list_of("RegistryAccount"),
        )),
        ("DELETE", "/v1/registries/:registry") => missing(ok(
            op.summary("Forgets the account of a registry")
                .description(
                    "The applications keep running; those that start from its private images are no \
                     longer built. Audited.",
                )
                .tag("apps")
                .operation_id("forgetRegistryAccount")
                .path_param("registry", "The registry, like `ghcr.io`", json!({ "type": "string" }))
                .response_json(503, "No container engine on this server", schema("Problem")),
            "The registries left",
            list_of("RegistryAccount"),
        )),
        ("PUT", "/v1/apps/:id/image") => missing(invalid(ok(
            app_id(
                op.summary("Deploys an application from an image already built")
                    .description(
                        "Instead of its repository, if it had one; nothing is deployed yet. Its \
                         registry is asked first whether it is there. Each deployment that names \
                         no commit takes what the image is then. A private one is read with the \
                         account kept for its registry, when it is chosen by who manages every \
                         application.",
                    )
                    .tag("apps")
                    .operation_id("setAppImage")
                    .body(body(&["image"], app_image())),
            ),
            "The application",
            schema("App"),
        )))
        .response_json(409, "It is a service of the catalogue", schema("Problem"))
        .response_json(503, "No container engine on this server", schema("Problem")),
        ("POST", "/v1/files/:id") => missing(invalid(created(
            app_id(
                op.summary("Sends the files of an application")
                    .description(
                        "Without a repository: one archive (`.zip`, `.tar.gz`), whose only folder \
                         is taken off, or the files one by one, 200 at most; a page alone becomes \
                         the `index.html`. They replace the image it had, and nothing is \
                         deployed yet. They weigh 100 MiB at most, 500 once unpacked. \
                         The last 5 versions are kept, and those that run. Audited.",
                    )
                    .tag("apps")
                    .operation_id("sendFiles")
                    .body_with("multipart/form-data", object(&["file"], json!({
                        "file": { "type": "array", "items": { "type": "string", "format": "binary" } }
                    }))),
            ),
            "The files kept",
            "FilesReceived",
        )))
        .response_json(
            409,
            "It follows a repository, or is a service of the catalogue",
            schema("Problem"),
        )
        .response_json(413, "They weigh too much", schema("Problem"))
        .response_json(415, "Not a form", schema("Problem"))
        .response_json(503, "This HOSTRIX does not receive files", schema("Problem")),
        ("PUT", "/v1/apps/:id/repository") => missing(invalid(ok(
            app_id(
                op.summary("Connects a repository to an application")
                    .description(
                        "One the GitHub App reaches, or one that anybody reads, on GitHub or on \
                         another server. The branch deployed is its default branch unless one is \
                         given.",
                    )
                    .tag("github")
                    .operation_id("connectRepository")
                    .body(body(&["repository"], json!({
                        "repository": { "type": "string", "description": "`owner/name` on GitHub, or the address of one that is elsewhere." },
                        "branch": { "type": "string" }
                    }))),
            ),
            "The application",
            schema("App"),
        )))
        .response_json(503, "No GitHub App is connected", schema("Problem")),
        ("DELETE", "/v1/apps/:id/repository") => missing(ok(
            app_id(
                op.summary("Disconnects the repository of an application")
                    .tag("github")
                    .operation_id("disconnectRepository"),
            ),
            "The application",
            schema("App"),
        )),
        _ => op,
    }
}

/// An application on a status page.
fn status_app() -> Value {
    object(
        &["app"],
        json!({
            "app": { "type": "string", "description": "Its name." },
            "title": { "type": "string", "maxLength": 80, "description": "How it is called there; empty: its name." }
        }),
    )
}

/// What says the image of an application.
fn app_files() -> Value {
    json!({
        "name": { "type": "string", "description": "What was sent: `shop.zip`." },
        "commit": { "type": "string", "description": "What stands for their commit: `POST /v1/apps/{id}/deploy` takes it." },
        "files": { "type": "integer", "minimum": 1 },
        "bytes": { "type": "integer", "minimum": 0, "description": "What they weigh, packed." },
        "sent_at": { "type": "string", "format": "date-time" }
    })
}

fn app_image() -> Value {
    json!({
        "image": { "type": "string", "description": "As in a Dockerfile: `ghost:5`, `ghcr.io/acme/shop:1`." },
        "port": { "type": ["integer", "null"], "minimum": 1, "maximum": 65535, "description": "The one it listens on; without it, that the image says." },
        "folders": { "type": "array", "items": { "type": "string" }, "maxItems": 16, "description": "Those kept across its deployments, beside those the image says: `/var/lib/ghost/content`." }
    })
}

/// The document of the routes of `app`, as served: errors are
/// `application/problem+json`, and any other error is the `default` answer.
pub fn document(app: &App) -> Value {
    let mut doc = app.openapi_document(&spec());
    let problem = json!({
        "description": "An error",
        "content": { "application/problem+json": { "schema": schema("Problem") } }
    });
    let operations = doc["paths"]
        .as_object_mut()
        .into_iter()
        .flat_map(|paths| paths.values_mut())
        .filter_map(Value::as_object_mut)
        .flat_map(|item| item.values_mut());
    for op in operations {
        let Some(responses) = op["responses"].as_object_mut() else {
            continue;
        };
        for (status, answer) in responses.iter_mut() {
            if status.as_str() >= "400"
                && let Some(content) = answer["content"].as_object_mut()
                && let Some(json) = content.remove("application/json")
            {
                content.insert("application/problem+json".into(), json);
            }
        }
        responses.insert("default".into(), problem.clone());
    }
    doc
}

/// Serves the document of the routes added so far, built once.
pub fn serve(app: &mut App) {
    let doc = document(app);
    let v2 = document_v2(&doc);
    app.get(PATH, move |_req: Request| {
        let doc = doc.clone();
        async move { Json(doc) }
    })
    .doc(Operation::new().hidden());
    app.get(PATH_V2, move |_req: Request| {
        let doc = v2.clone();
        async move { Json(doc) }
    })
    .doc(Operation::new().hidden());
}

/// The document of the version 2, from the one of v1: the same operations,
/// under `/api/v2/…` (`/health` has no version).
pub fn document_v2(v1: &Value) -> Value {
    let mut doc = v1.clone();
    doc["info"]["version"] = json!("v2");
    if let Some(paths) = v1["paths"].as_object() {
        let renamed: serde_json::Map<String, Value> = paths
            .iter()
            .map(|(path, item)| {
                (
                    crate::versions::v2_path(path).unwrap_or_else(|| path.clone()),
                    item.clone(),
                )
            })
            .collect();
        doc["paths"] = Value::Object(renamed);
    }
    doc
}
