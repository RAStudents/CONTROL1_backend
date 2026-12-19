use crate::domain::error::{Error, Result};
use chrono::{
    DateTime, Duration, LocalResult, NaiveDate, NaiveTime, SecondsFormat, TimeZone, Timelike, Utc,
};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const MAX_STATISTICS_PERIOD_DAYS: i64 = 3660;
pub(crate) const MAX_STATISTICS_SNAPSHOT_ROWS: i64 = 250_000;
pub(crate) const STATISTICS_DETAILS_PAGE_SIZE: i64 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StatisticsSide {
    Primary,
    Comparison,
}

impl StatisticsSide {
    pub(crate) const fn wire(self) -> &'static str {
        match self {
            Self::Primary => "PRIMARY",
            Self::Comparison => "COMPARISON",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatisticsPeriod {
    pub(crate) from: NaiveDate,
    pub(crate) through: NaiveDate,
}

impl StatisticsPeriod {
    pub(crate) fn days(&self) -> i64 {
        (self.through - self.from).num_days() + 1
    }

    pub(crate) fn dates(&self) -> Vec<NaiveDate> {
        (0..self.days())
            .map(|offset| self.from + Duration::days(offset))
            .collect()
    }

    pub(crate) fn validate(&self, prefix: &str, invalid: &mut Vec<String>) {
        if self.from > self.through {
            invalid.push(format!("{prefix}.period.from"));
            invalid.push(format!("{prefix}.period.through"));
        } else if self.days() > MAX_STATISTICS_PERIOD_DAYS {
            invalid.push(format!("{prefix}.period"));
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StatisticsSelection {
    #[serde(default)]
    pub(crate) companies: BTreeSet<String>,
    pub(crate) period: StatisticsPeriod,
    #[serde(default)]
    pub(crate) places: BTreeSet<String>,
    #[serde(default)]
    pub(crate) cameras: BTreeSet<String>,
    #[serde(default)]
    pub(crate) types: BTreeSet<String>,
}

impl StatisticsSelection {
    pub(crate) fn same_scope(&self, other: &Self) -> bool {
        self.companies == other.companies
            && self.places == other.places
            && self.cameras == other.cameras
            && self.types == other.types
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StatisticsQuery {
    pub(crate) primary: StatisticsSelection,
    pub(crate) comparison: StatisticsSelection,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatisticsCompany {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) can_open_events: bool,
    #[serde(default)]
    pub(crate) can_export: bool,
    #[serde(default)]
    pub(crate) local_date: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatisticsOption {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) company_ids: BTreeSet<String>,
    #[serde(default)]
    pub(crate) parent_id: Option<String>,
    #[serde(default)]
    pub(crate) archived: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatisticsCatalog {
    #[serde(default)]
    pub(crate) companies: Vec<StatisticsCompany>,
    #[serde(default)]
    pub(crate) places: Vec<StatisticsOption>,
    #[serde(default)]
    pub(crate) cameras: Vec<StatisticsOption>,
    #[serde(default)]
    pub(crate) types: Vec<StatisticsOption>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum Coverage {
    Complete,
    Partial,
    NotObserved,
    NoMatches,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatisticsPoint {
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) count: Option<i64>,
    #[serde(default)]
    pub(crate) hour: Option<u8>,
    #[serde(default = "default_occurrence")]
    pub(crate) occurrence: u8,
}

fn default_occurrence() -> u8 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatisticsScore {
    #[serde(default)]
    pub(crate) points: Option<f64>,
    #[serde(default)]
    pub(crate) volume: Option<f64>,
    #[serde(default)]
    pub(crate) unit: Option<String>,
    #[serde(default = "default_true")]
    pub(crate) complete: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum StatisticsGroup {
    Types,
    Places,
    Combinations,
}

impl StatisticsGroup {
    pub(crate) const ALL: [Self; 3] = [Self::Types, Self::Places, Self::Combinations];

    pub(crate) fn wire(&self) -> &'static str {
        match self {
            Self::Types => "TYPES",
            Self::Places => "PLACES",
            Self::Combinations => "COMBINATIONS",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatisticsRow {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) note: String,
    pub(crate) count: i64,
    #[serde(default)]
    pub(crate) codes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatisticsTotals {
    pub(crate) coverage: Coverage,
    pub(crate) reporting_companies: i64,
    #[serde(default)]
    pub(crate) total: Option<i64>,
    #[serde(default)]
    pub(crate) reviewed: i64,
    #[serde(default)]
    pub(crate) pending: i64,
    #[serde(default)]
    pub(crate) unknown_review: i64,
    #[serde(default)]
    pub(crate) erroneous: i64,
    #[serde(default)]
    pub(crate) daily: Vec<StatisticsPoint>,
    #[serde(default)]
    pub(crate) hourly: Vec<StatisticsPoint>,
    #[serde(default)]
    pub(crate) safety: Option<StatisticsScore>,
    #[serde(default)]
    pub(crate) quality: Option<StatisticsScore>,
    #[serde(default)]
    pub(crate) breakdown: BTreeMap<StatisticsGroup, Vec<StatisticsRow>>,
    #[serde(default)]
    pub(crate) comparable_total: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatisticsSnapshot {
    pub(crate) id: String,
    pub(crate) primary: StatisticsTotals,
    pub(crate) comparison: StatisticsTotals,
    #[serde(default)]
    pub(crate) comparable_days: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatisticsEvent {
    pub(crate) company_id: String,
    pub(crate) id: String,
    pub(crate) occurred: String,
    pub(crate) camera: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatisticsDetails {
    pub(crate) by_day: Vec<StatisticsRow>,
    pub(crate) by_camera: Vec<StatisticsRow>,
    pub(crate) events: Vec<StatisticsEvent>,
    #[serde(default)]
    pub(crate) next_cursor: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatisticsMetadata {
    pub(crate) query: StatisticsQuery,
    pub(crate) catalog: StatisticsCatalog,
}

pub(crate) fn filter_error(fields: &[&str]) -> Error {
    Error::new(422, "FILTER_INVALID").details(json!({"invalid_fields": fields}))
}

pub(crate) fn parse_timezone(value: &str) -> Result<Tz> {
    value.parse().map_err(|_| Error::internal())
}

/// The first UTC instant whose local representation belongs to `date` in `tz`.
pub(crate) fn day_start_utc(tz: Tz, date: NaiveDate) -> DateTime<Utc> {
    let naive = date.and_time(NaiveTime::MIN);
    resolve_local_earliest(tz, naive).with_timezone(&Utc)
}

fn resolve_local_earliest(tz: Tz, naive: chrono::NaiveDateTime) -> DateTime<Tz> {
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(value) => value,
        LocalResult::Ambiguous(first, second) => earliest_ambiguous(tz, first, second),
        LocalResult::None => {
            for minute in 1..=180 {
                let moved = naive + Duration::minutes(minute);
                match tz.from_local_datetime(&moved) {
                    LocalResult::Single(value) => return value,
                    LocalResult::Ambiguous(first, second) => {
                        return earliest_ambiguous(tz, first, second);
                    }
                    LocalResult::None => {}
                }
            }
            tz.from_utc_datetime(&naive)
        }
    }
}

fn earliest_ambiguous(tz: Tz, first: DateTime<Tz>, second: DateTime<Tz>) -> DateTime<Tz> {
    let first_utc = first.with_timezone(&Utc);
    let second_utc = second.with_timezone(&Utc);
    first_utc.min(second_utc).with_timezone(&tz)
}

pub(crate) fn local_components(utc: DateTime<Utc>, tz: Tz) -> (NaiveDate, u8, u8) {
    let local = utc.with_timezone(&tz);
    let naive = local.naive_local();
    let occurrence = match tz.offset_from_local_datetime(&naive) {
        LocalResult::Ambiguous(first, second) => {
            let current = *local.offset();
            if current == first && current != second {
                1
            } else if current == second && current != first {
                2
            } else {
                1
            }
        }
        LocalResult::Single(_) | LocalResult::None => 1,
    };
    (naive.date(), naive.time().hour() as u8, occurrence)
}

pub(crate) fn local_hour_set(tz: Tz, date: NaiveDate) -> BTreeSet<(u8, u8)> {
    let start = day_start_utc(tz, date);
    let end = day_start_utc(tz, date + Duration::days(1));
    let mut result = BTreeSet::new();
    let mut cursor = start;
    while cursor < end {
        let (local_date, hour, occurrence) = local_components(cursor, tz);
        if local_date == date {
            result.insert((hour, occurrence));
        }
        cursor += Duration::minutes(1);
    }
    result
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HourRepeat {
    Single,
    Repeated,
}

pub(crate) fn hour_label(hour: u8, occurrence: u8, repeat: HourRepeat) -> String {
    let time = format!("{hour:02}:00");
    if occurrence == 2 {
        format!("{time} (второй)")
    } else if repeat == HourRepeat::Repeated {
        format!("{time} (первый)")
    } else {
        time
    }
}

pub(crate) fn local_date_label(date: NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

pub(crate) fn timestamp_label(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

pub(crate) fn score_uses_volume(first: &StatisticsScore, second: &StatisticsScore) -> bool {
    first.complete
        && second.complete
        && first.points.is_some()
        && second.points.is_some()
        && first.volume.is_some_and(|v| v > 0.0)
        && second.volume.is_some_and(|v| v > 0.0)
        && first
            .unit
            .as_deref()
            .is_some_and(|unit| !unit.trim().is_empty())
        && first.unit == second.unit
}

pub(crate) fn format_hourly_axis(repeated_hours: &BTreeSet<u8>) -> Vec<(u8, u8, String)> {
    let mut axis = Vec::new();
    for hour in 0..24u8 {
        let repeat = if repeated_hours.contains(&hour) {
            HourRepeat::Repeated
        } else {
            HourRepeat::Single
        };
        axis.push((hour, 1, hour_label(hour, 1, repeat)));
        if repeat == HourRepeat::Repeated {
            axis.push((hour, 2, hour_label(hour, 2, HourRepeat::Repeated)));
        }
    }
    axis
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn period_comparison_and_days_are_inclusive() {
        let period = StatisticsPeriod {
            from: NaiveDate::from_ymd_opt(2025, 3, 1).unwrap(),
            through: NaiveDate::from_ymd_opt(2025, 3, 30).unwrap(),
        };
        assert_eq!(period.days(), 30);
        assert_eq!(period.dates().len(), 30);
        let mut invalid = Vec::new();
        period.validate("primary", &mut invalid);
        assert!(invalid.is_empty());
        let reversed = StatisticsPeriod {
            from: NaiveDate::from_ymd_opt(2025, 3, 2).unwrap(),
            through: NaiveDate::from_ymd_opt(2025, 3, 1).unwrap(),
        };
        reversed.validate("primary", &mut invalid);
        assert_eq!(
            invalid,
            vec!["primary.period.from", "primary.period.through"]
        );
    }

    #[test]
    fn dst_repeated_hour_is_distinguished_by_occurrence() {
        let tz: Tz = "Europe/Riga".parse().unwrap();
        let date = NaiveDate::from_ymd_opt(2025, 10, 26).unwrap();
        let first: DateTime<Utc> = "2025-10-26T00:30:00Z".parse().unwrap();
        let second: DateTime<Utc> = "2025-10-26T01:30:00Z".parse().unwrap();
        assert_eq!(local_components(first, tz), (date, 3, 1));
        assert_eq!(local_components(second, tz), (date, 3, 2));
        let hours = local_hour_set(tz, date);
        assert!(hours.contains(&(3, 1)));
        assert!(hours.contains(&(3, 2)));
        assert_eq!(hours.len(), 25);
    }

    #[test]
    fn dst_gap_hour_does_not_exist_in_local_axis() {
        let tz: Tz = "Europe/Riga".parse().unwrap();
        let date = NaiveDate::from_ymd_opt(2025, 3, 30).unwrap();
        let hours = local_hour_set(tz, date);
        assert_eq!(hours.len(), 23);
        assert!(!hours.contains(&(3, 1)));
    }

    #[test]
    fn hourly_labels_match_contract_helpers() {
        assert_eq!(hour_label(3, 1, HourRepeat::Single), "03:00");
        assert_eq!(hour_label(3, 1, HourRepeat::Repeated), "03:00 (первый)");
        assert_eq!(hour_label(3, 2, HourRepeat::Repeated), "03:00 (второй)");
        let axis = format_hourly_axis(&BTreeSet::from([3]));
        assert_eq!(axis.len(), 25);
        assert_eq!(axis.iter().filter(|(h, _, _)| *h == 3).count(), 2);
    }

    #[test]
    fn wire_names_match_kotlin_models_and_camel_case() {
        let snapshot = StatisticsSnapshot {
            id: "st_test".into(),
            primary: StatisticsTotals {
                coverage: Coverage::NotObserved,
                reporting_companies: 1,
                total: None,
                reviewed: 0,
                pending: 0,
                unknown_review: 0,
                erroneous: 0,
                daily: vec![StatisticsPoint {
                    label: "2025-03-01".into(),
                    count: None,
                    hour: None,
                    occurrence: 1,
                }],
                hourly: vec![StatisticsPoint {
                    label: "03:00 (второй)".into(),
                    count: Some(0),
                    hour: Some(3),
                    occurrence: 2,
                }],
                safety: Some(StatisticsScore {
                    points: Some(1.5),
                    volume: None,
                    unit: None,
                    complete: true,
                }),
                quality: None,
                breakdown: BTreeMap::from([(
                    StatisticsGroup::Types,
                    vec![StatisticsRow {
                        id: "row".into(),
                        title: "Helmet".into(),
                        note: String::new(),
                        count: 1,
                        codes: vec!["helmet".into()],
                    }],
                )]),
                comparable_total: None,
            },
            comparison: StatisticsTotals {
                coverage: Coverage::NoMatches,
                reporting_companies: 0,
                total: None,
                reviewed: 0,
                pending: 0,
                unknown_review: 0,
                erroneous: 0,
                daily: Vec::new(),
                hourly: Vec::new(),
                safety: None,
                quality: None,
                breakdown: BTreeMap::new(),
                comparable_total: None,
            },
            comparable_days: 2,
        };
        let value = serde_json::to_value(snapshot).unwrap();
        assert_eq!(value["comparableDays"], json!(2));
        assert_eq!(value["primary"]["reportingCompanies"], json!(1));
        assert_eq!(value["primary"]["unknownReview"], json!(0));
        assert_eq!(value["primary"]["coverage"], json!("NOT_OBSERVED"));
        assert_eq!(value["primary"]["comparableTotal"], json!(null));
        assert_eq!(
            value["primary"]["breakdown"]["TYPES"][0]["codes"],
            json!(["helmet"])
        );
        let restored: StatisticsSnapshot = serde_json::from_value(value).unwrap();
        assert_eq!(restored.primary.coverage, Coverage::NotObserved);
    }

    #[test]
    fn selection_scope_comparison_ignores_only_period() {
        let base = StatisticsSelection {
            companies: BTreeSet::from(["a".into()]),
            period: StatisticsPeriod {
                from: NaiveDate::from_ymd_opt(2025, 3, 1).unwrap(),
                through: NaiveDate::from_ymd_opt(2025, 3, 2).unwrap(),
            },
            places: BTreeSet::from(["p".into()]),
            cameras: BTreeSet::new(),
            types: BTreeSet::new(),
        };
        let other_period = StatisticsSelection {
            period: StatisticsPeriod {
                from: NaiveDate::from_ymd_opt(2025, 2, 1).unwrap(),
                through: NaiveDate::from_ymd_opt(2025, 2, 2).unwrap(),
            },
            ..base.clone()
        };
        assert!(base.same_scope(&other_period));
        let other_place = StatisticsSelection {
            places: BTreeSet::from(["q".into()]),
            ..base.clone()
        };
        assert!(!base.same_scope(&other_place));
    }

    #[test]
    fn volume_comparability_requires_both_known_positive_same_unit() {
        let base = StatisticsScore {
            points: Some(10.0),
            volume: Some(2.0),
            unit: Some("CAMERA_HOURS".into()),
            complete: true,
        };
        assert!(score_uses_volume(&base, &base));
        let other = StatisticsScore {
            unit: Some("OTHER".into()),
            ..base
        };
        assert!(!score_uses_volume(&base, &other));
        let incomplete = StatisticsScore {
            complete: false,
            ..base.clone()
        };
        assert!(!score_uses_volume(&base, &incomplete));
    }
}
