//! The rules people add: a measure that stays above a level for a while.
//!
//! The monitor has its own thresholds (the memory at 90 % for 3 minutes,
//! the processors at 95 % for 10…). A [`Rule`] says another one: *the
//! processors of the server at 90 % for 5 minutes*, *the memory of `shop`
//! above 800 MiB for a quarter of an hour*, *a twentieth of the requests of
//! any application failing for 10 minutes*. It is checked with the others,
//! every minute, on what the metrics kept: it holds when **every** measure
//! of the last minutes is at the level or above (a peak is not a level),
//! alerts once when it starts to hold, and says when it no longer does.
//!
//! A rule only tells: nothing is repaired because of it.

use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_metrics::{AppSample, HostSample, TrafficPoint};

use crate::{Check, Fault, Level, faults};

/// What a rule is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum On {
    /// The server as a whole.
    Server,
    /// Each application, one by one.
    Apps,
    /// The application of this name.
    App(String),
}

/// What a rule measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    /// The processors: of the server, in percent of all of them; of an
    /// application, in percent of one (200: two busy).
    CpuPercent,
    /// The memory of the server used, in percent.
    MemoryPercent,
    /// The disk of the data used, in percent.
    DiskPercent,
    /// The memory of an application, all its instances together, in MiB.
    MemoryMib,
    /// The share of the requests of an application that fail, in percent.
    ErrorPercent,
    /// The time within which 95 requests in 100 of an application are
    /// answered, in milliseconds.
    P95Ms,
}

impl Metric {
    /// The metrics of the server, as they are written.
    pub const OF_SERVER: [&'static str; 3] = ["cpu_percent", "memory_percent", "disk_percent"];
    /// The metrics of an application, as they are written.
    pub const OF_APPS: [&'static str; 4] = ["cpu_percent", "memory_mib", "error_percent", "p95_ms"];

    fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "cpu_percent" => Metric::CpuPercent,
            "memory_percent" => Metric::MemoryPercent,
            "disk_percent" => Metric::DiskPercent,
            "memory_mib" => Metric::MemoryMib,
            "error_percent" => Metric::ErrorPercent,
            "p95_ms" => Metric::P95Ms,
            _ => return None,
        })
    }

    /// As it is written.
    pub fn word(self) -> &'static str {
        match self {
            Metric::CpuPercent => "cpu_percent",
            Metric::MemoryPercent => "memory_percent",
            Metric::DiskPercent => "disk_percent",
            Metric::MemoryMib => "memory_mib",
            Metric::ErrorPercent => "error_percent",
            Metric::P95Ms => "p95_ms",
        }
    }

    /// What it measures, and in what.
    fn said(self) -> (&'static str, &'static str) {
        match self {
            Metric::CpuPercent => ("the processors", " %"),
            Metric::MemoryPercent => ("the memory", " %"),
            Metric::DiskPercent => ("the disk", " %"),
            Metric::MemoryMib => ("its memory", " MiB"),
            Metric::ErrorPercent => ("its failed requests", " %"),
            Metric::P95Ms => ("its time to answer (p95)", " ms"),
        }
    }

    pub(crate) fn fault(self) -> Fault {
        match self {
            Metric::CpuPercent => Fault::Cpu,
            Metric::MemoryPercent | Metric::MemoryMib => Fault::Memory,
            Metric::DiskPercent => Fault::Disk,
            Metric::ErrorPercent | Metric::P95Ms => Fault::Http,
        }
    }
}

/// A measure that must not stay at a level for a while.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// Its name, said in the alert.
    pub name: String,
    /// What it is about.
    pub on: On,
    /// What it measures.
    pub metric: Metric,
    /// The level: it holds at this or above.
    pub above: u64,
    /// For how long.
    pub over: Duration,
    /// How serious it is when it holds.
    pub level: Level,
}

impl Rule {
    /// The rule `name` as a configuration writes it: `on` is `server`,
    /// `apps` or the name of an application; `severity` is `warning` or
    /// `critical`.
    pub fn new(
        name: &str,
        on: &str,
        metric: &str,
        above: u64,
        for_minutes: u32,
        severity: &str,
    ) -> HostrixResult<Self> {
        let wrong = |what: String| HostrixError::Config(format!("the alert rule {name}: {what}"));
        let on = match on {
            "server" => On::Server,
            "apps" => On::Apps,
            "" => return Err(wrong("`on` is empty".into())),
            app => On::App(app.to_owned()),
        };
        let allowed: &[&str] = match on {
            On::Server => &Metric::OF_SERVER,
            On::Apps | On::App(_) => &Metric::OF_APPS,
        };
        let metric = Metric::parse(metric)
            .filter(|m| allowed.contains(&m.word()))
            .ok_or_else(|| {
                wrong(format!(
                    "`{metric}` is not measured there (one of {})",
                    allowed.join(", ")
                ))
            })?;
        let level = match severity {
            "warning" => Level::Warning,
            "critical" => Level::Critical,
            other => {
                return Err(wrong(format!(
                    "`{other}` is not a severity (warning, critical)"
                )));
            }
        };
        if !(1..=1440).contains(&for_minutes) {
            return Err(wrong(format!(
                "`for_minutes` is from 1 to 1440 (it is {for_minutes})"
            )));
        }
        Ok(Rule {
            name: name.to_owned(),
            on,
            metric,
            above,
            over: Duration::from_secs(u64::from(for_minutes) * 60),
            level,
        })
    }

    fn minutes(&self) -> u64 {
        self.over.as_secs() / 60
    }

    /// How it is, when `lasted` is the least measured over its minutes,
    /// and what to say.
    #[allow(clippy::cast_precision_loss)]
    pub(crate) fn judge(&self, lasted: f64) -> (Level, String) {
        let (what, unit) = self.metric.said();
        if lasted >= self.above as f64 {
            (
                self.level,
                format!(
                    "{what} stayed at {lasted:.0}{unit} or more over the last {} minute(s) (the rule says {}{unit})",
                    self.minutes(),
                    self.above
                ),
            )
        } else {
            (
                Level::Ok,
                format!(
                    "{what} did not stay at {}{unit} over the last {} minute(s)",
                    self.above,
                    self.minutes()
                ),
            )
        }
    }
}

/// What was measured, as the rules read it: the points of the last
/// `window`, the oldest first.
pub(crate) trait Measured {
    /// Of the server.
    fn host(&self, window: Duration) -> Vec<HostSample>;
    /// Of the instances of `app`.
    fn app(&self, app: AppId, window: Duration) -> Vec<AppSample>;
    /// Of the requests of `app`.
    fn traffic(&self, app: AppId, window: Duration) -> Vec<TrafficPoint>;
}

impl Measured for hostrix_metrics::Metrics {
    fn host(&self, window: Duration) -> Vec<HostSample> {
        hostrix_metrics::Metrics::host(self, window).points
    }

    fn app(&self, app: AppId, window: Duration) -> Vec<AppSample> {
        hostrix_metrics::Metrics::app(self, app, window).points
    }

    fn traffic(&self, app: AppId, window: Duration) -> Vec<TrafficPoint> {
        hostrix_metrics::Metrics::traffic(self, app, window)
            .map(|history| history.points)
            .unwrap_or_default()
    }
}

fn share(used: u64, total: u64) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let share = used as f64 * 100.0 / total as f64;
    share
}

/// Each of `rules` on the server, or on each of `apps` (id and name) it is
/// about. Nothing is said of a rule until the measures cover its minutes.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn check(rules: &[Rule], apps: &[(AppId, &str)], measured: &dyn Measured) -> Vec<Check> {
    const MIB: f64 = 1_048_576.0;
    let mut checks = Vec::new();
    for rule in rules {
        let window = rule.over * 3 / 2;
        let mut judged = |subject: String, app: Option<AppId>, points: &[(DateTime<Utc>, f64)]| {
            if let Some(lasted) = faults::lasting(points, rule.over) {
                let (level, message) = rule.judge(lasted);
                checks.push(
                    crate::check(rule.metric.fault(), subject, app, level, message)
                        .showing(crate::Symptom::RuleHeld),
                );
            }
        };
        match &rule.on {
            On::Server => {
                let points: Vec<_> = measured
                    .host(window)
                    .iter()
                    .filter_map(|p| {
                        Some((
                            p.at,
                            match rule.metric {
                                Metric::CpuPercent => p.cpu_percent,
                                Metric::MemoryPercent if p.memory_total > 0 => {
                                    share(p.memory_used, p.memory_total)
                                }
                                Metric::DiskPercent if p.disk_total > 0 => {
                                    share(p.disk_used, p.disk_total)
                                }
                                _ => return None,
                            },
                        ))
                    })
                    .collect();
                judged(format!("rule {}", rule.name), None, &points);
            }
            On::Apps | On::App(_) => {
                for (app, name) in apps {
                    if matches!(&rule.on, On::App(only) if only != name) {
                        continue;
                    }
                    let points: Vec<_> = match rule.metric {
                        Metric::CpuPercent | Metric::MemoryMib => measured
                            .app(*app, window)
                            .iter()
                            .map(|p| {
                                (
                                    p.at,
                                    if rule.metric == Metric::CpuPercent {
                                        p.cpu_percent
                                    } else {
                                        p.memory_bytes as f64 / MIB
                                    },
                                )
                            })
                            .collect(),
                        // Without requests, nothing fails and nothing is slow.
                        _ => measured
                            .traffic(*app, window)
                            .iter()
                            .map(|p| {
                                (
                                    p.at,
                                    if rule.metric == Metric::ErrorPercent {
                                        p.error_percent.unwrap_or(0.0)
                                    } else {
                                        p.p95_ms.map_or(0.0, |ms| ms as f64)
                                    },
                                )
                            })
                            .collect(),
                    };
                    judged(format!("rule {}: {name}", rule.name), Some(*app), &points);
                }
            }
        }
    }
    checks
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// The failed requests (percent) and the p95 (ms) of a moment; `None`:
    /// no request.
    type Answered = Option<(f64, u64)>;

    /// What was measured, made up: a value every 15 seconds up to now.
    #[derive(Default)]
    struct Simulated {
        /// CPU, memory and disk of the server, in percent, each time.
        host: Vec<(f64, u64, u64)>,
        /// CPU (percent of one) and memory (MiB) of each application.
        apps: Vec<(AppId, Vec<(f64, u64)>)>,
        /// Failed requests (percent) and p95 (ms) of each; `None`: none.
        traffic: Vec<(AppId, Vec<Answered>)>,
    }

    fn at(index: usize, of: usize) -> DateTime<Utc> {
        let end = chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 12, 22, 12, 0, 0)
            .single()
            .unwrap();
        end - chrono::Duration::seconds(15 * i64::try_from(of - 1 - index).unwrap())
    }

    impl Measured for Simulated {
        fn host(&self, _window: Duration) -> Vec<HostSample> {
            self.host
                .iter()
                .enumerate()
                .map(|(i, (cpu, memory, disk))| HostSample {
                    at: at(i, self.host.len()),
                    cpu_percent: *cpu,
                    load: [0.0; 3],
                    memory_used: *memory,
                    memory_total: 100,
                    swap_used: 0,
                    swap_total: 0,
                    disk_used: *disk,
                    disk_total: 100,
                    net_rx_per_sec: 0,
                    net_tx_per_sec: 0,
                })
                .collect()
        }

        fn app(&self, app: AppId, _window: Duration) -> Vec<AppSample> {
            let Some((_, samples)) = self.apps.iter().find(|(id, _)| *id == app) else {
                return Vec::new();
            };
            samples
                .iter()
                .enumerate()
                .map(|(i, (cpu, mib))| AppSample {
                    at: at(i, samples.len()),
                    instances: 1,
                    cpu_percent: *cpu,
                    memory_bytes: mib << 20,
                    disk_bytes: 0,
                    net_rx_per_sec: None,
                    net_tx_per_sec: None,
                    beside: Default::default(),
                })
                .collect()
        }

        fn traffic(&self, app: AppId, _window: Duration) -> Vec<TrafficPoint> {
            let Some((_, points)) = self.traffic.iter().find(|(id, _)| *id == app) else {
                return Vec::new();
            };
            points
                .iter()
                .enumerate()
                .map(|(i, point)| TrafficPoint {
                    at: at(i, points.len()),
                    seconds: 15.0,
                    requests: if point.is_some() { 100 } else { 0 },
                    requests_per_sec: 0.0,
                    by_class: [0; 5],
                    errors: 0,
                    unanswered: 0,
                    error_percent: point.map(|(failed, _)| failed),
                    availability_percent: None,
                    p50_ms: None,
                    p95_ms: point.map(|(_, p95)| p95),
                    p99_ms: None,
                    under_way: 0,
                    upgraded: 0,
                })
                .collect()
        }
    }

    fn rule(name: &str, on: &str, metric: &str, above: u64, minutes: u32) -> Rule {
        Rule::new(name, on, metric, above, minutes, "warning").unwrap()
    }

    fn level<'a>(checks: &'a [Check], subject: &str) -> Option<&'a Check> {
        checks.iter().find(|c| c.subject == subject)
    }

    #[test]
    fn a_rule_holds_only_when_the_level_lasted_all_its_minutes() {
        let rules = [
            rule("busy", "server", "cpu_percent", 90, 5),
            Rule::new("full", "server", "memory_percent", 95, 5, "critical").unwrap(),
            rule("disk", "server", "disk_percent", 80, 1),
        ];
        // Six minutes at 93 % and more: it lasted.
        let mut measured = Simulated {
            host: (0..24).map(|i| (93.0 + f64::from(i % 3), 96, 50)).collect(),
            ..Simulated::default()
        };
        let checks = check(&rules, &[], &measured);
        let busy = level(&checks, "rule busy").unwrap();
        assert_eq!(
            (busy.level, busy.fault, busy.app),
            (Level::Warning, Fault::Cpu, None)
        );
        assert_eq!(busy.symptom, Some(crate::Symptom::RuleHeld));
        assert_eq!(
            busy.message,
            "the processors stayed at 93 % or more over the last 5 minute(s) (the rule says 90 %)"
        );
        let full = level(&checks, "rule full").unwrap();
        assert_eq!((full.level, full.fault), (Level::Critical, Fault::Memory));
        let disk = level(&checks, "rule disk").unwrap();
        assert_eq!((disk.level, disk.fault), (Level::Ok, Fault::Disk));
        assert_eq!(disk.symptom, None);
        assert_eq!(
            disk.message,
            "the disk did not stay at 80 % over the last 1 minute(s)"
        );

        // One measure under the level within the minutes: a peak, not a level.
        measured.host[15].0 = 60.0;
        let checks = check(&rules, &[], &measured);
        assert_eq!(level(&checks, "rule busy").unwrap().level, Level::Ok);
        // The same dip before the minutes looked at does not count.
        measured.host[15].0 = 99.0;
        measured.host[1].0 = 10.0;
        let checks = check(&rules, &[], &measured);
        assert_eq!(level(&checks, "rule busy").unwrap().level, Level::Warning);
        // Exactly at the level holds.
        measured.host.iter_mut().for_each(|h| h.0 = 90.0);
        let checks = check(&rules, &[], &measured);
        assert_eq!(level(&checks, "rule busy").unwrap().level, Level::Warning);

        // Too little measured to cover the minutes: nothing is said yet.
        measured.host.truncate(8);
        let checks = check(&rules, &[], &measured);
        assert!(level(&checks, "rule busy").is_none());
        assert!(level(&checks, "rule disk").is_some(), "a minute is covered");
        assert!(check(&rules, &[], &Simulated::default()).is_empty());
    }

    #[test]
    fn a_rule_on_applications_is_checked_on_each_it_is_about() {
        let (shop, blog, idle) = (AppId::new(), AppId::new(), AppId::new());
        let apps = [(shop, "shop"), (blog, "blog"), (idle, "idle")];
        let measured = Simulated {
            apps: vec![
                (shop, (0..24).map(|_| (150.0, 900)).collect()),
                (blog, (0..24).map(|_| (20.0, 100)).collect()),
            ],
            traffic: vec![
                (shop, (0..48).map(|_| Some((12.0, 800))).collect()),
                // No request half of the time: nothing fails then.
                (
                    blog,
                    (0..48)
                        .map(|i| (i % 2 == 0).then_some((50.0, 3000)))
                        .collect(),
                ),
            ],
            ..Simulated::default()
        };
        let rules = [
            rule("hungry", "apps", "memory_mib", 800, 5),
            rule("hot", "shop", "cpu_percent", 100, 5),
            rule("failing", "apps", "error_percent", 5, 10),
            rule("slow", "apps", "p95_ms", 500, 10),
            rule("elsewhere", "nowhere", "cpu_percent", 1, 5),
        ];
        let checks = check(&rules, &apps, &measured);
        let of = |subject: &str| level(&checks, subject).map(|c| (c.level, c.app));
        assert_eq!(of("rule hungry: shop"), Some((Level::Warning, Some(shop))));
        assert_eq!(of("rule hungry: blog"), Some((Level::Ok, Some(blog))));
        assert_eq!(
            of("rule hungry: idle"),
            None,
            "never measured: nothing said"
        );
        assert_eq!(of("rule hot: shop"), Some((Level::Warning, Some(shop))));
        assert_eq!(of("rule hot: blog"), None, "a rule of shop only");
        assert_eq!(of("rule failing: shop"), Some((Level::Warning, Some(shop))));
        assert_eq!(of("rule failing: blog"), Some((Level::Ok, Some(blog))));
        assert_eq!(of("rule slow: shop"), Some((Level::Warning, Some(shop))));
        assert_eq!(of("rule slow: blog"), Some((Level::Ok, Some(blog))));
        assert!(!checks.iter().any(|c| c.subject.contains("elsewhere")));
        let failing = level(&checks, "rule failing: shop").unwrap();
        assert_eq!(failing.fault, Fault::Http);
        assert_eq!(
            failing.message,
            "its failed requests stayed at 12 % or more over the last 10 minute(s) (the rule says 5 %)"
        );
        let hungry = level(&checks, "rule hungry: shop").unwrap();
        assert!(
            hungry.message.contains("900 MiB or more"),
            "{}",
            hungry.message
        );
    }

    #[test]
    fn a_rule_is_read_as_it_is_written_or_refused() {
        let read = Rule::new("busy", "server", "cpu_percent", 90, 5, "critical").unwrap();
        assert_eq!(
            read,
            Rule {
                name: "busy".into(),
                on: On::Server,
                metric: Metric::CpuPercent,
                above: 90,
                over: Duration::from_secs(300),
                level: Level::Critical,
            }
        );
        assert_eq!(rule("a", "apps", "p95_ms", 1, 1).on, On::Apps);
        assert_eq!(
            rule("a", "shop", "p95_ms", 1, 1440).on,
            On::App("shop".into())
        );
        for (on, metric, minutes, severity, said) in [
            (
                "server",
                "p95_ms",
                5,
                "warning",
                "`p95_ms` is not measured there",
            ),
            (
                "apps",
                "disk_percent",
                5,
                "warning",
                "`disk_percent` is not measured there",
            ),
            (
                "server",
                "load",
                5,
                "warning",
                "`load` is not measured there",
            ),
            ("", "cpu_percent", 5, "warning", "`on` is empty"),
            (
                "server",
                "cpu_percent",
                0,
                "warning",
                "`for_minutes` is from 1 to 1440",
            ),
            (
                "server",
                "cpu_percent",
                1441,
                "warning",
                "`for_minutes` is from 1 to 1440",
            ),
            (
                "server",
                "cpu_percent",
                5,
                "info",
                "`info` is not a severity",
            ),
        ] {
            let error = Rule::new("r", on, metric, 1, minutes, severity).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Config);
            assert!(
                error.to_string().contains("the alert rule r:") && error.to_string().contains(said),
                "{error}"
            );
        }
        for word in Metric::OF_SERVER.iter().chain(&Metric::OF_APPS) {
            assert_eq!(Metric::parse(word).unwrap().word(), *word);
        }
    }
}
