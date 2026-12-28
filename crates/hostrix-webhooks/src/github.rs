//! What a GitHub delivery says, for the events HOSTRIX acts on: a push, a
//! pull request, a release, and the installations of the App. The rest is
//! received and ignored ([`GitHubEvent::Other`]).

use hostrix_contracts::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use crate::Delivery;

/// A push of commits, or of a tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Push {
    /// The repository (`owner/name`).
    pub repository: String,
    /// Everybody may read it.
    pub public: bool,
    /// The branch pushed to, when it is a branch.
    pub branch: Option<String>,
    /// The tag pushed, when it is a tag.
    pub tag: Option<String>,
    /// The commit at the tip after the push (40 zeros when deleted).
    pub after: String,
    /// The commit before.
    pub before: String,
    /// The branch or the tag was deleted.
    pub deleted: bool,
    /// The history was rewritten.
    pub forced: bool,
    /// Who pushed.
    pub pusher: String,
    /// The message of the tip commit, first line.
    pub message: Option<String>,
    /// The installation of the App, when the delivery comes from one.
    pub installation: Option<u64>,
}

/// Something done to a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    /// The repository (`owner/name`).
    pub repository: String,
    /// Everybody may read it.
    pub public: bool,
    /// `opened`, `synchronize`, `reopened`, `closed`…
    pub action: String,
    /// Its number.
    pub number: u64,
    /// The branch proposed.
    pub head_branch: String,
    /// Its last commit.
    pub head_commit: String,
    /// The branch it goes into.
    pub base_branch: String,
    /// Closed by a merge.
    pub merged: bool,
    /// The proposed branch is in a fork: its code is not trusted.
    pub from_fork: bool,
    /// The installation of the App.
    pub installation: Option<u64>,
}

/// Something done to a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The repository (`owner/name`).
    pub repository: String,
    /// Everybody may read it.
    pub public: bool,
    /// `published`, `released`, `deleted`…
    pub action: String,
    /// Its tag.
    pub tag: String,
    /// A draft or a pre-release.
    pub prerelease: bool,
    /// The installation of the App.
    pub installation: Option<u64>,
}

/// What a delivery is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitHubEvent {
    /// The webhook was made or tested.
    Ping,
    /// A push.
    Push(Push),
    /// A pull request.
    PullRequest(PullRequest),
    /// A release.
    Release(Release),
    /// The App was installed, removed, suspended… on an account.
    Installation {
        /// `created`, `deleted`, `suspend`, `unsuspend`, `new_permissions_accepted`.
        action: String,
        /// The installation.
        id: u64,
        /// The account.
        account: String,
    },
    /// Anything else: received, not acted on.
    Other(String),
}

#[derive(Deserialize)]
struct Repo {
    full_name: String,
    private: Option<bool>,
}

#[derive(Deserialize)]
struct Id {
    id: u64,
}

#[derive(Deserialize)]
struct Login {
    #[serde(alias = "name")]
    login: String,
}

#[derive(Deserialize)]
struct HeadCommit {
    message: String,
}

#[derive(Deserialize)]
struct PushPayload {
    #[serde(rename = "ref")]
    reference: String,
    before: String,
    after: String,
    #[serde(default)]
    deleted: bool,
    #[serde(default)]
    forced: bool,
    repository: Repo,
    pusher: Login,
    head_commit: Option<HeadCommit>,
    installation: Option<Id>,
}

#[derive(Deserialize)]
struct Branch {
    #[serde(rename = "ref")]
    reference: String,
    sha: String,
    repo: Option<Repo>,
}

#[derive(Deserialize)]
struct Pr {
    number: u64,
    head: Branch,
    base: Branch,
    #[serde(default)]
    merged: bool,
}

#[derive(Deserialize)]
struct PullRequestPayload {
    action: String,
    pull_request: Pr,
    repository: Repo,
    installation: Option<Id>,
}

#[derive(Deserialize)]
struct ReleaseBody {
    tag_name: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
}

#[derive(Deserialize)]
struct ReleasePayload {
    action: String,
    release: ReleaseBody,
    repository: Repo,
    installation: Option<Id>,
}

#[derive(Deserialize)]
struct InstallationBody {
    id: u64,
    account: Login,
}

#[derive(Deserialize)]
struct InstallationPayload {
    action: String,
    installation: InstallationBody,
}

fn read<T: serde::de::DeserializeOwned>(payload: &Value, event: &str) -> HostrixResult<T> {
    T::deserialize(payload).map_err(|e| {
        HostrixError::invalid(format!(
            "the `{event}` delivery is not as GitHub sends it: {e}"
        ))
    })
}

impl GitHubEvent {
    /// What `delivery` is about.
    pub fn from_delivery(delivery: &Delivery) -> HostrixResult<Self> {
        let payload = &delivery.payload;
        Ok(match delivery.event.as_str() {
            "ping" => GitHubEvent::Ping,
            "push" => {
                let p: PushPayload = read(payload, "push")?;
                GitHubEvent::Push(Push {
                    public: p.repository.private == Some(false),
                    repository: p.repository.full_name,
                    branch: p.reference.strip_prefix("refs/heads/").map(str::to_string),
                    tag: p.reference.strip_prefix("refs/tags/").map(str::to_string),
                    after: p.after,
                    before: p.before,
                    deleted: p.deleted,
                    forced: p.forced,
                    pusher: p.pusher.login,
                    message: p
                        .head_commit
                        .and_then(|c| c.message.lines().next().map(str::to_string)),
                    installation: p.installation.map(|i| i.id),
                })
            }
            "pull_request" => {
                let p: PullRequestPayload = read(payload, "pull_request")?;
                let from_fork = match (&p.pull_request.head.repo, &p.pull_request.base.repo) {
                    (Some(head), Some(base)) => head.full_name != base.full_name,
                    // A fork that was deleted.
                    _ => true,
                };
                GitHubEvent::PullRequest(PullRequest {
                    public: p.repository.private == Some(false),
                    repository: p.repository.full_name,
                    action: p.action,
                    number: p.pull_request.number,
                    head_branch: p.pull_request.head.reference,
                    head_commit: p.pull_request.head.sha,
                    base_branch: p.pull_request.base.reference,
                    merged: p.pull_request.merged,
                    from_fork,
                    installation: p.installation.map(|i| i.id),
                })
            }
            "release" => {
                let p: ReleasePayload = read(payload, "release")?;
                GitHubEvent::Release(Release {
                    public: p.repository.private == Some(false),
                    repository: p.repository.full_name,
                    action: p.action,
                    tag: p.release.tag_name,
                    prerelease: p.release.prerelease || p.release.draft,
                    installation: p.installation.map(|i| i.id),
                })
            }
            "installation" => {
                let p: InstallationPayload = read(payload, "installation")?;
                GitHubEvent::Installation {
                    action: p.action,
                    id: p.installation.id,
                    account: p.installation.account.login,
                }
            }
            other => GitHubEvent::Other(other.to_string()),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn delivery(event: &str, payload: Value) -> Delivery {
        Delivery {
            id: "1".into(),
            event: event.into(),
            payload,
        }
    }

    const AFTER: &str = "0123456789abcdef0123456789abcdef01234567";

    fn push(reference: &str) -> Value {
        json!({
            "ref": reference,
            "before": "0000000000000000000000000000000000000000",
            "after": AFTER,
            "created": true, "deleted": false, "forced": false,
            "repository": { "id": 1, "full_name": "max/shop", "name": "shop" },
            "pusher": { "name": "max", "email": "max@example.com" },
            "head_commit": { "id": AFTER, "message": "Add the basket\n\nWith tests." },
            "commits": [],
            "installation": { "id": 77, "node_id": "x" }
        })
    }

    #[test]
    fn a_push_says_where_and_what() {
        let GitHubEvent::Push(p) =
            GitHubEvent::from_delivery(&delivery("push", push("refs/heads/main"))).unwrap()
        else {
            panic!("not a push");
        };
        assert_eq!(p.repository, "max/shop");
        assert_eq!(p.branch.as_deref(), Some("main"));
        assert_eq!(p.tag, None);
        assert_eq!(p.after, AFTER);
        assert_eq!(p.pusher, "max");
        assert_eq!(p.message.as_deref(), Some("Add the basket"));
        assert_eq!(p.installation, Some(77));

        let GitHubEvent::Push(t) =
            GitHubEvent::from_delivery(&delivery("push", push("refs/tags/v1.2.0"))).unwrap()
        else {
            panic!("not a push");
        };
        assert_eq!((t.branch, t.tag.as_deref()), (None, Some("v1.2.0")));
    }

    #[test]
    fn a_pull_request_from_a_fork_is_marked() {
        let pr = |head_repo: Value| {
            json!({
                "action": "synchronize",
                "number": 12,
                "pull_request": {
                    "number": 12, "merged": false,
                    "head": { "ref": "feature", "sha": AFTER, "repo": head_repo },
                    "base": { "ref": "main", "sha": "b", "repo": { "full_name": "max/shop" } }
                },
                "repository": { "full_name": "max/shop" }
            })
        };
        let GitHubEvent::PullRequest(own) = GitHubEvent::from_delivery(&delivery(
            "pull_request",
            pr(json!({ "full_name": "max/shop" })),
        ))
        .unwrap() else {
            panic!()
        };
        assert_eq!(
            (own.number, own.action.as_str(), own.head_branch.as_str()),
            (12, "synchronize", "feature")
        );
        assert!(!own.from_fork);
        assert_eq!(own.installation, None);
        for fork in [json!({ "full_name": "eve/shop" }), Value::Null] {
            let GitHubEvent::PullRequest(p) =
                GitHubEvent::from_delivery(&delivery("pull_request", pr(fork))).unwrap()
            else {
                panic!()
            };
            assert!(p.from_fork);
        }
    }

    #[test]
    fn releases_installations_and_the_rest() {
        let release = json!({
            "action": "published",
            "release": { "tag_name": "v2.0.0", "prerelease": false, "draft": false },
            "repository": { "full_name": "max/shop" },
            "installation": { "id": 77 }
        });
        assert_eq!(
            GitHubEvent::from_delivery(&delivery("release", release)).unwrap(),
            GitHubEvent::Release(Release {
                public: false,
                repository: "max/shop".into(),
                action: "published".into(),
                tag: "v2.0.0".into(),
                prerelease: false,
                installation: Some(77),
            })
        );
        let installed = json!({ "action": "deleted", "installation": { "id": 77, "account": { "login": "max" } } });
        assert_eq!(
            GitHubEvent::from_delivery(&delivery("installation", installed)).unwrap(),
            GitHubEvent::Installation {
                action: "deleted".into(),
                id: 77,
                account: "max".into()
            }
        );
        assert_eq!(
            GitHubEvent::from_delivery(&delivery("ping", json!({}))).unwrap(),
            GitHubEvent::Ping
        );
        assert_eq!(
            GitHubEvent::from_delivery(&delivery("star", json!({}))).unwrap(),
            GitHubEvent::Other("star".into())
        );
        let err = GitHubEvent::from_delivery(&delivery("push", json!({ "ref": 3 }))).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
    }
}
