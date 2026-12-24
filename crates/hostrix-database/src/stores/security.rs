//! What the builds are made of, the vulnerabilities known in it, and those an
//! application lives with.

use std::collections::BTreeSet;

use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;

use super::{Stores, missing};
use crate::db_error;
use crate::models::{
    AnomalyRecord, BuildParts, ComplianceRecord, ContainmentRecord, PartList, SecurityIncident,
    VulnerabilitiesTold, VulnerabilityWaiver,
};
use chrono::{DateTime, Utc};

/// What the builds are made of.
#[derive(Debug, Clone, Copy)]
pub struct SecurityStore<'a>(pub(super) &'a Stores);

impl SecurityStore<'_> {
    /// `build`, of `app`, is made of what `content` says, whose digest is
    /// `digest`.
    pub async fn made_of(
        &self,
        app: AppId,
        build: BuildId,
        digest: &str,
        content: &str,
    ) -> HostrixResult<()> {
        if self.list(digest).await?.is_none() {
            let mut list = PartList {
                digest: digest.to_owned(),
                content: content.to_owned(),
                looked_at: None,
                found: None,
            };
            if let Err(error) = list.insert(self.0.db()).await {
                // Another build of the same libraries was first.
                if self.list(digest).await?.is_none() {
                    return Err(db_error(error));
                }
            }
        }
        BuildParts::delete_by_key(self.0.db(), build)
            .await
            .map_err(db_error)?;
        let mut of_it = BuildParts {
            build,
            app,
            parts: digest.to_owned(),
        };
        of_it.insert(self.0.db()).await.map_err(db_error)
    }

    /// The list of `digest`.
    pub async fn list(&self, digest: &str) -> HostrixResult<Option<PartList>> {
        PartList::find(self.0.db(), digest.to_owned())
            .await
            .map_err(db_error)
    }

    /// The list of `build`; `None` when it was not read.
    pub async fn of_build(&self, build: BuildId) -> HostrixResult<Option<PartList>> {
        let of_it = BuildParts::find(self.0.db(), build)
            .await
            .map_err(db_error)?;
        match of_it {
            Some(of_it) => self.list(&of_it.parts).await,
            None => Ok(None),
        }
    }

    /// The vulnerabilities known now in the list of `digest`.
    pub async fn looked(&self, digest: &str, found: &str) -> HostrixResult<()> {
        let list = self.list(digest).await?;
        let mut list = list.ok_or_else(|| missing("list of libraries", digest))?;
        list.looked_at = Some(self.0.now());
        list.found = Some(found.to_owned());
        list.update(self.0.db()).await.map_err(db_error)
    }

    /// Forgets the lists of no build; how many.
    pub async fn tidy(&self) -> HostrixResult<usize> {
        let used = BuildParts::query()
            .all(self.0.db())
            .await
            .map_err(db_error)?;
        let used: BTreeSet<String> = used.into_iter().map(|b| b.parts).collect();
        let all = PartList::query().all(self.0.db()).await.map_err(db_error)?;
        let mut gone = 0;
        for list in all.iter().filter(|list| !used.contains(&list.digest)) {
            PartList::delete_by_key(self.0.db(), list.digest.clone())
                .await
                .map_err(db_error)?;
            gone += 1;
        }
        Ok(gone)
    }

    /// The vulnerabilities of `app` that were told.
    pub async fn told(&self, app: AppId) -> HostrixResult<Option<String>> {
        let told = VulnerabilitiesTold::find(self.0.db(), app).await;
        Ok(told.map_err(db_error)?.map(|told| told.told))
    }

    /// Those of `app` told are now `told`.
    pub async fn tell(&self, app: AppId, told: &str) -> HostrixResult<()> {
        VulnerabilitiesTold::delete_by_key(self.0.db(), app)
            .await
            .map_err(db_error)?;
        let mut row = VulnerabilitiesTold {
            app,
            told: told.to_owned(),
        };
        row.insert(self.0.db()).await.map_err(db_error)
    }

    /// Lets `waiver.app` live with a vulnerability; the one there was about
    /// it is replaced.
    pub async fn waive(
        &self,
        mut waiver: VulnerabilityWaiver,
    ) -> HostrixResult<VulnerabilityWaiver> {
        self.unwaive(waiver.app, &waiver.advisory).await?;
        waiver.id = 0;
        waiver.created_at = self.0.now();
        waiver.insert(self.0.db()).await.map_err(db_error)?;
        Ok(waiver)
    }

    /// No longer lets it; whether it did.
    pub async fn unwaive(&self, app: AppId, advisory: &str) -> HostrixResult<bool> {
        let gone = VulnerabilityWaiver::delete_many()
            .filter(VulnerabilityWaiver::APP.eq(app))
            .filter(VulnerabilityWaiver::ADVISORY.eq(advisory.to_owned()))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(gone > 0)
    }

    /// What `app` lives with, those over included.
    pub async fn waivers(&self, app: AppId) -> HostrixResult<Vec<VulnerabilityWaiver>> {
        VulnerabilityWaiver::query()
            .filter(VulnerabilityWaiver::APP.eq(app))
            .order_by(VulnerabilityWaiver::ADVISORY.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// How `rule` stood when it was last looked at.
    pub async fn compliance(&self, rule: &str) -> HostrixResult<Option<ComplianceRecord>> {
        ComplianceRecord::find(self.0.db(), rule.to_owned())
            .await
            .map_err(db_error)
    }

    /// How a rule stands now.
    pub async fn note_compliance(&self, mut now: ComplianceRecord) -> HostrixResult<()> {
        ComplianceRecord::delete_by_key(self.0.db(), now.rule.clone())
            .await
            .map_err(db_error)?;
        now.insert(self.0.db()).await.map_err(db_error)
    }

    /// Forgets the rules that are not in `rules`: no longer asked.
    pub async fn keep_compliance(&self, rules: &[&str]) -> HostrixResult<()> {
        let kept = ComplianceRecord::query().all(self.0.db()).await;
        for record in kept.map_err(db_error)? {
            if !rules.contains(&record.rule.as_str()) {
                ComplianceRecord::delete_by_key(self.0.db(), record.rule)
                    .await
                    .map_err(db_error)?;
            }
        }
        Ok(())
    }

    /// Keeps something unusual; `None` when the same was within a day. Those
    /// older than 400 days are forgotten.
    pub async fn note_anomaly(
        &self,
        mut seen: AnomalyRecord,
    ) -> HostrixResult<Option<AnomalyRecord>> {
        let same = AnomalyRecord::query()
            .filter(AnomalyRecord::ABOUT.eq(seen.about.clone()))
            .filter(AnomalyRecord::KIND.eq(seen.kind.clone()))
            .filter(AnomalyRecord::AT.ge(seen.at - chrono::Duration::days(1)))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        if same.is_some() {
            return Ok(None);
        }
        AnomalyRecord::delete_many()
            .filter(AnomalyRecord::AT.lt(self.0.now() - chrono::Duration::days(400)))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        seen.insert(self.0.db()).await.map_err(db_error)?;
        Ok(Some(seen))
    }

    /// What was unusual, the latest first; only what nobody said was expected
    /// when `open`.
    pub async fn anomalies(&self, open: bool, limit: u64) -> HostrixResult<Vec<AnomalyRecord>> {
        AnomalyRecord::query()
            .when_some(open.then_some("open"), |q, state| {
                q.filter(AnomalyRecord::STATE.eq(state.to_owned()))
            })
            .order_by(AnomalyRecord::ID.desc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// What `user` did that was unusual since `since`.
    pub async fn anomalies_of(
        &self,
        user: UserId,
        since: DateTime<Utc>,
    ) -> HostrixResult<Vec<AnomalyRecord>> {
        AnomalyRecord::query()
            .filter(AnomalyRecord::USER.eq(user))
            .filter(AnomalyRecord::AT.ge(since))
            .order_by(AnomalyRecord::ID.desc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// One of them.
    pub async fn anomaly(&self, id: i64) -> HostrixResult<AnomalyRecord> {
        AnomalyRecord::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| HostrixError::not_found("anomaly", id))
    }

    /// `by` says whether it was expected.
    pub async fn answer_anomaly(
        &self,
        id: i64,
        expected: bool,
        by: UserId,
    ) -> HostrixResult<AnomalyRecord> {
        let mut record = self.anomaly(id).await?;
        record.state = if expected { "expected" } else { "open" }.to_owned();
        record.decided_by = Some(by);
        record.decided_at = Some(self.0.now());
        record.update(self.0.db()).await.map_err(db_error)?;
        Ok(record)
    }

    /// `seen` is part of `incident`.
    pub async fn link_anomaly(&self, mut seen: AnomalyRecord, incident: i64) -> HostrixResult<()> {
        seen.state = "incident".to_owned();
        seen.incident = Some(incident);
        seen.update(self.0.db()).await.map_err(db_error)
    }

    /// Opens a security incident.
    pub async fn open_incident(
        &self,
        mut incident: SecurityIncident,
    ) -> HostrixResult<SecurityIncident> {
        incident.insert(self.0.db()).await.map_err(db_error)?;
        Ok(incident)
    }

    /// Records how one goes.
    pub async fn save_incident(&self, incident: &SecurityIncident) -> HostrixResult<()> {
        incident.update(self.0.db()).await.map_err(db_error)
    }

    /// One of them.
    pub async fn incident(&self, id: i64) -> HostrixResult<SecurityIncident> {
        SecurityIncident::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| HostrixError::not_found("security incident", id))
    }

    /// The one open about `user`.
    pub async fn incident_about(&self, user: UserId) -> HostrixResult<Option<SecurityIncident>> {
        SecurityIncident::query()
            .filter(SecurityIncident::USER.eq(user))
            .filter(SecurityIncident::STATE.eq("open".to_owned()))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Them, the latest first; only those that are not over when `open`.
    pub async fn incidents(&self, open: bool, limit: u64) -> HostrixResult<Vec<SecurityIncident>> {
        SecurityIncident::query()
            .when_some(open.then_some("open"), |q, state| {
                q.filter(SecurityIncident::STATE.eq(state.to_owned()))
            })
            .order_by(SecurityIncident::ID.desc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// What was proposed for `incident`, in order.
    pub async fn containments(&self, incident: i64) -> HostrixResult<Vec<ContainmentRecord>> {
        ContainmentRecord::query()
            .filter(ContainmentRecord::INCIDENT.eq(incident))
            .order_by(ContainmentRecord::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// One of those of `incident`.
    pub async fn containment(&self, incident: i64, id: i64) -> HostrixResult<ContainmentRecord> {
        ContainmentRecord::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .filter(|one| one.incident == incident)
            .ok_or_else(|| HostrixError::not_found("measure", id))
    }

    /// Proposes one.
    pub async fn ask_containment(&self, mut asked: ContainmentRecord) -> HostrixResult<()> {
        asked.insert(self.0.db()).await.map_err(db_error)
    }

    /// Records what became of one.
    pub async fn save_containment(&self, asked: &ContainmentRecord) -> HostrixResult<()> {
        asked.update(self.0.db()).await.map_err(db_error)
    }
}
