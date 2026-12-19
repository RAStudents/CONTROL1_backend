use crate::application::statistics::catalog::{CatalogData, CompanyInfo};
use crate::domain::{
    error::{Error, Result},
    statistics::{
        Coverage, MAX_STATISTICS_SNAPSHOT_ROWS, StatisticsGroup, StatisticsPoint, StatisticsRow,
        StatisticsScore, StatisticsSelection, StatisticsTotals, day_start_utc, format_hourly_axis,
        local_components, local_date_label, local_hour_set,
    },
};
use crate::infrastructure::statistics_repository::{
    self as repo, EventWeightRow, ObservationDayRow, ObservationVolumeRow, SnapshotEventInsert,
    SnapshotRowInsert,
};
use chrono::{Duration, NaiveDate};
use sqlx::PgConnection;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use uuid::Uuid;

pub(crate) struct MaterializedSide {
    pub(crate) totals: StatisticsTotals,
    pub(crate) rows: Vec<SnapshotRowInsert>,
    pub(crate) events: Vec<SnapshotEventInsert>,
    pub(crate) complete_dates: HashSet<NaiveDate>,
}

#[derive(Clone)]
struct MatchedEvent {
    company_id: Uuid,
    row: repo::EventRow,
    local_date: NaiveDate,
    local_hour: u8,
    local_occurrence: u8,
    type_option_id: String,
    type_label: String,
    place_option_id: String,
    location_label: String,
    device_label: String,
}

#[derive(Clone, Debug)]
struct Scope {
    active: bool,
    places: HashMap<Uuid, BTreeSet<String>>,
    cameras: HashMap<Uuid, BTreeSet<String>>,
}

impl Scope {
    fn matches(&self, company: Uuid, location_id: &str, device_id: &str) -> bool {
        if !self.active {
            return true;
        }
        let by_place = self
            .places
            .get(&company)
            .is_some_and(|places| places.contains(location_id));
        let by_camera = self
            .cameras
            .get(&company)
            .is_some_and(|cameras| cameras.contains(device_id));
        by_place || by_camera
    }
}

struct ObservationData {
    raw_days: Vec<ObservationDayRow>,
    scoped_days: Vec<ObservationDayRow>,
    scoped_volumes: Vec<ObservationVolumeRow>,
    scoped_hours: HashSet<(Uuid, NaiveDate, u8, u8)>,
}

type ObservationKey<'a> = (Uuid, NaiveDate, &'a str, &'a str);

#[derive(Clone, Copy)]
struct VolumeContext<'a> {
    days: &'a [ObservationDayRow],
    volumes: &'a [ObservationVolumeRow],
    companies: &'a [Uuid],
    selection: &'a StatisticsSelection,
}

fn build_scope(
    selection: &StatisticsSelection,
    companies: &[&CompanyInfo],
    catalog: &CatalogData,
) -> Scope {
    let active = !selection.places.is_empty() || !selection.cameras.is_empty();
    let mut places = HashMap::new();
    let mut cameras = HashMap::new();
    for company in companies {
        places.insert(
            company.id,
            catalog.resolve_place_filter(company.id, &selection.places),
        );
        cameras.insert(
            company.id,
            catalog.resolve_camera_filter(company.id, &selection.cameras),
        );
    }
    Scope {
        active,
        places,
        cameras,
    }
}

fn within_period(date: NaiveDate, selection: &StatisticsSelection) -> bool {
    date >= selection.period.from && date < selection.period.through + Duration::days(1)
}

async fn load_observations(
    conn: &mut PgConnection,
    selection: &StatisticsSelection,
    company_ids: &[Uuid],
    companies: &[&CompanyInfo],
    catalog: &CatalogData,
) -> Result<ObservationData> {
    if company_ids.is_empty() {
        return Ok(ObservationData {
            raw_days: Vec::new(),
            scoped_days: Vec::new(),
            scoped_volumes: Vec::new(),
            scoped_hours: HashSet::new(),
        });
    }
    let scope = build_scope(selection, companies, catalog);
    let raw_days = repo::observation_days(
        conn,
        company_ids,
        selection.period.from,
        selection.period.through,
    )
    .await?;
    let raw_volumes = repo::observation_volumes(
        conn,
        company_ids,
        selection.period.from,
        selection.period.through,
    )
    .await?;
    let raw_hours = repo::observation_hours(
        conn,
        company_ids,
        selection.period.from,
        selection.period.through,
    )
    .await?;
    let raw_days: Vec<_> = raw_days
        .into_iter()
        .filter(|row| within_period(row.local_date, selection))
        .collect();
    let scoped_days = raw_days
        .iter()
        .filter(|row| scope.matches(row.company_id, &row.location_id, &row.device_id))
        .cloned()
        .collect();
    let scoped_volumes = raw_volumes
        .into_iter()
        .filter(|row| {
            within_period(row.local_date, selection)
                && scope.matches(row.company_id, &row.location_id, &row.device_id)
        })
        .collect();
    let scoped_hours = raw_hours
        .into_iter()
        .filter(|row| {
            within_period(row.local_date, selection)
                && scope.matches(row.company_id, &row.location_id, &row.device_id)
                && (0..=23).contains(&row.hour)
                && (1..=2).contains(&row.occurrence)
        })
        .map(|row| {
            (
                row.company_id,
                row.local_date,
                u8::try_from(row.hour).unwrap_or(0),
                u8::try_from(row.occurrence).unwrap_or(1),
            )
        })
        .collect();
    Ok(ObservationData {
        raw_days,
        scoped_days,
        scoped_volumes,
        scoped_hours,
    })
}

async fn load_matched_events(
    conn: &mut PgConnection,
    selection: &StatisticsSelection,
    companies: &[&CompanyInfo],
    catalog: &CatalogData,
) -> Result<Vec<MatchedEvent>> {
    let mut matched = Vec::new();
    let global_scope_filter = !selection.places.is_empty() || !selection.cameras.is_empty();
    for company in companies {
        let places = catalog.resolve_place_filter(company.id, &selection.places);
        let cameras = catalog.resolve_camera_filter(company.id, &selection.cameras);
        if global_scope_filter && places.is_empty() && cameras.is_empty() {
            continue;
        }
        let type_filter = catalog.resolve_type_filter(company.id, &selection.types);
        if type_filter.as_ref().is_some_and(BTreeSet::is_empty) {
            continue;
        }
        let start = day_start_utc(company.timezone, selection.period.from);
        let end = day_start_utc(
            company.timezone,
            selection.period.through + Duration::days(1),
        );
        let place_list: Vec<String> = places.into_iter().collect();
        let camera_list: Vec<String> = cameras.into_iter().collect();
        let type_list: Vec<String> = type_filter
            .map(|values| values.into_iter().collect())
            .unwrap_or_default();
        let rows = repo::selection_events(
            conn,
            repo::SelectionEventQuery {
                company: company.id,
                start,
                end,
                places: &place_list,
                cameras: &camera_list,
                types: &type_list,
            },
        )
        .await?;
        for row in rows {
            let (local_date, local_hour, local_occurrence) =
                local_components(row.occurred_at, company.timezone);
            if !within_period(local_date, selection) {
                continue;
            }
            let type_ref = catalog.event_type_ref(company.id, &row.event_type_id);
            let place_option_id = format!("p:{}:{}", company.id, row.location_id);
            matched.push(MatchedEvent {
                company_id: company.id,
                location_label: catalog.location_label(company.id, &row.location_id),
                device_label: catalog.device_label(company.id, &row.device_id),
                local_date,
                local_hour,
                local_occurrence,
                type_option_id: type_ref.option_id,
                type_label: type_ref.label,
                place_option_id,
                row,
            });
            if matched.len() as i64 > MAX_STATISTICS_SNAPSHOT_ROWS {
                return Err(Error::new(422, "SNAPSHOT_TOO_LARGE")
                    .details(serde_json::json!({"max_items": MAX_STATISTICS_SNAPSHOT_ROWS})));
            }
        }
    }
    Ok(matched)
}

fn day_states(days: &[ObservationDayRow]) -> HashMap<(Uuid, NaiveDate), bool> {
    let mut states: HashMap<(Uuid, NaiveDate), bool> = HashMap::new();
    for row in days {
        let entry = states
            .entry((row.company_id, row.local_date))
            .or_insert(true);
        if row.coverage != "COMPLETE" {
            *entry = false;
        }
    }
    states
}

fn aggregate_volume(context: &VolumeContext<'_>, direction: &str) -> (Option<f64>, Option<String>) {
    let required_days: HashSet<ObservationKey<'_>> = context
        .days
        .iter()
        .map(|row| {
            (
                row.company_id,
                row.local_date,
                row.location_id.as_str(),
                row.device_id.as_str(),
            )
        })
        .collect();
    if required_days.is_empty() || context.companies.is_empty() {
        return (None, None);
    }
    let dates = context.selection.period.dates();
    if dates.is_empty() {
        return (None, None);
    }
    let observed_pairs: HashSet<(Uuid, NaiveDate)> = context
        .days
        .iter()
        .map(|row| (row.company_id, row.local_date))
        .collect();
    let covers_entire_selection = dates.iter().all(|date| {
        context
            .companies
            .iter()
            .all(|company| observed_pairs.contains(&(*company, *date)))
    });
    if !covers_entire_selection {
        return (None, None);
    }
    let selected: Vec<&ObservationVolumeRow> = context
        .volumes
        .iter()
        .filter(|row| row.direction == direction)
        .collect();
    let Some(first) = selected.first() else {
        return (None, None);
    };
    let unit = first.unit.clone();
    if unit.trim().is_empty() {
        return (None, None);
    }
    let mut covered: HashSet<ObservationKey<'_>> = HashSet::new();
    let mut total = 0.0;
    for row in selected {
        if row.unit != unit || !row.volume.is_finite() || row.volume < 0.0 {
            return (None, None);
        }
        let key = (
            row.company_id,
            row.local_date,
            row.location_id.as_str(),
            row.device_id.as_str(),
        );
        if !required_days.contains(&key) || !covered.insert(key) {
            return (None, None);
        }
        total += row.volume;
    }
    if covered.len() != required_days.len() {
        return (None, None);
    }
    if total.is_finite() && total > 0.0 {
        (Some(total), Some(unit))
    } else {
        (None, None)
    }
}

fn aggregate_score(
    events: &[MatchedEvent],
    weights: &[EventWeightRow],
    direction: &str,
    volumes: &VolumeContext<'_>,
) -> StatisticsScore {
    let mut sum = 0.0;
    let mut unknown = false;
    for event in events.iter().filter(|event| !event.row.is_erroneous) {
        let event_weights: Vec<&EventWeightRow> = weights
            .iter()
            .filter(|weight| {
                weight.company_id == event.company_id
                    && weight.event_type_id == event.row.event_type_id
                    && weight.category_code == event.row.category_code
            })
            .collect();
        if event_weights.is_empty() {
            unknown = true;
            continue;
        }
        let matching: Vec<&EventWeightRow> = event_weights
            .into_iter()
            .filter(|weight| weight.direction == direction)
            .collect();
        if matching.is_empty() {
            continue;
        }
        let valid = matching
            .iter()
            .filter(|weight| {
                weight.valid_from <= event.row.occurred_at
                    && weight
                        .valid_to
                        .is_none_or(|until| event.row.occurred_at < until)
            })
            .max_by_key(|weight| weight.valid_from);
        match valid.and_then(|weight| weight.coefficient) {
            Some(coefficient) if coefficient.is_finite() && coefficient >= 0.0 => {
                sum += coefficient;
            }
            Some(_) | None => unknown = true,
        }
    }
    let (volume, unit) = aggregate_volume(volumes, direction);
    StatisticsScore {
        points: if unknown { None } else { Some(sum) },
        volume,
        unit,
        complete: !unknown,
    }
}

fn build_breakdown(
    events: &[MatchedEvent],
) -> (
    BTreeMap<StatisticsGroup, Vec<StatisticsRow>>,
    Vec<SnapshotRowInsert>,
) {
    let mut type_counts: BTreeMap<String, (String, BTreeSet<String>, i64)> = BTreeMap::new();
    let mut place_counts: BTreeMap<String, (String, i64)> = BTreeMap::new();
    let mut combo_counts: BTreeMap<(String, String), (String, BTreeSet<String>, i64)> =
        BTreeMap::new();
    for event in events.iter().filter(|event| !event.row.is_erroneous) {
        let type_entry = type_counts
            .entry(event.type_option_id.clone())
            .or_insert_with(|| (event.type_label.clone(), BTreeSet::new(), 0));
        type_entry.1.insert(event.row.event_type_id.clone());
        type_entry.2 += 1;
        let place_entry = place_counts
            .entry(event.place_option_id.clone())
            .or_insert_with(|| (event.location_label.clone(), 0));
        place_entry.1 += 1;
        let combo_entry = combo_counts
            .entry((event.type_option_id.clone(), event.place_option_id.clone()))
            .or_insert_with(|| {
                (
                    format!("{} · {}", event.type_label, event.location_label),
                    BTreeSet::new(),
                    0,
                )
            });
        combo_entry.1.insert(event.row.event_type_id.clone());
        combo_entry.2 += 1;
    }

    let mut breakdown: BTreeMap<StatisticsGroup, Vec<StatisticsRow>> = BTreeMap::new();
    let mut rows = Vec::new();

    let mut type_rows: Vec<(String, String, BTreeSet<String>, i64)> = type_counts
        .into_iter()
        .map(|(option_id, (title, codes, count))| (option_id, title, codes, count))
        .collect();
    type_rows.sort_by(|left, right| {
        right
            .3
            .cmp(&left.3)
            .then_with(|| left.1.to_lowercase().cmp(&right.1.to_lowercase()))
            .then_with(|| left.0.cmp(&right.0))
    });
    let mut type_response = Vec::new();
    for (option_id, title, codes, count) in type_rows {
        let row_id = format!("row_{}", Uuid::new_v4().simple());
        let codes: Vec<String> = codes.into_iter().collect();
        type_response.push(StatisticsRow {
            id: row_id.clone(),
            title: title.clone(),
            note: String::new(),
            count,
            codes: codes.clone(),
        });
        rows.push(SnapshotRowInsert {
            row_id,
            group_kind: "TYPES",
            type_ref: Some(option_id),
            place_ref: None,
            title,
            note: String::new(),
            count,
            codes,
        });
    }
    breakdown.insert(StatisticsGroup::Types, type_response);

    let mut place_rows: Vec<(String, String, i64)> = place_counts
        .into_iter()
        .map(|(id, (title, count))| (id, title, count))
        .collect();
    place_rows.sort_by(|left, right| {
        right
            .2
            .cmp(&left.2)
            .then_with(|| left.1.to_lowercase().cmp(&right.1.to_lowercase()))
            .then_with(|| left.0.cmp(&right.0))
    });
    let mut place_response = Vec::new();
    for (option_id, title, count) in place_rows {
        let row_id = format!("row_{}", Uuid::new_v4().simple());
        place_response.push(StatisticsRow {
            id: row_id.clone(),
            title: title.clone(),
            note: String::new(),
            count,
            codes: Vec::new(),
        });
        rows.push(SnapshotRowInsert {
            row_id,
            group_kind: "PLACES",
            type_ref: None,
            place_ref: Some(option_id),
            title,
            note: String::new(),
            count,
            codes: Vec::new(),
        });
    }
    breakdown.insert(StatisticsGroup::Places, place_response);

    let mut combo_rows: Vec<(String, String, String, BTreeSet<String>, i64)> = combo_counts
        .into_iter()
        .map(|((type_id, place_id), (title, codes, count))| {
            (type_id, place_id, title, codes, count)
        })
        .collect();
    combo_rows.sort_by(|left, right| {
        right
            .4
            .cmp(&left.4)
            .then_with(|| left.2.to_lowercase().cmp(&right.2.to_lowercase()))
            .then_with(|| left.0.cmp(&right.0))
            .then_with(|| left.1.cmp(&right.1))
    });
    let mut combo_response = Vec::new();
    for (type_id, place_id, title, codes, count) in combo_rows {
        let row_id = format!("row_{}", Uuid::new_v4().simple());
        let codes: Vec<String> = codes.into_iter().collect();
        combo_response.push(StatisticsRow {
            id: row_id.clone(),
            title: title.clone(),
            note: String::new(),
            count,
            codes: codes.clone(),
        });
        rows.push(SnapshotRowInsert {
            row_id,
            group_kind: "COMBINATIONS",
            type_ref: Some(type_id),
            place_ref: Some(place_id),
            title,
            note: String::new(),
            count,
            codes,
        });
    }
    breakdown.insert(StatisticsGroup::Combinations, combo_response);
    (breakdown, rows)
}

fn daily_points(
    events: &[MatchedEvent],
    selection: &StatisticsSelection,
    companies: &[&CompanyInfo],
    states: &HashMap<(Uuid, NaiveDate), bool>,
) -> Vec<StatisticsPoint> {
    let mut counts: HashMap<NaiveDate, i64> = HashMap::new();
    for event in events {
        *counts.entry(event.local_date).or_insert(0) += 1;
    }
    selection
        .period
        .dates()
        .into_iter()
        .map(|date| {
            let observed = companies
                .iter()
                .any(|company| states.contains_key(&(company.id, date)));
            StatisticsPoint {
                label: local_date_label(date),
                count: observed.then(|| counts.get(&date).copied().unwrap_or(0)),
                hour: None,
                occurrence: 1,
            }
        })
        .collect()
}

fn hourly_points(
    events: &[MatchedEvent],
    selection: &StatisticsSelection,
    companies: &[&CompanyInfo],
    states: &HashMap<(Uuid, NaiveDate), bool>,
    hours: &HashSet<(Uuid, NaiveDate, u8, u8)>,
) -> Vec<StatisticsPoint> {
    if selection.period.days() != 1 {
        return Vec::new();
    }
    let date = selection.period.from;
    let mut local_hours: HashMap<Uuid, BTreeSet<(u8, u8)>> = HashMap::new();
    let mut repeated_hours: BTreeSet<u8> = BTreeSet::new();
    for company in companies {
        let set = local_hour_set(company.timezone, date);
        for (hour, occurrence) in &set {
            if *occurrence == 2 {
                repeated_hours.insert(*hour);
            }
        }
        local_hours.insert(company.id, set);
    }
    let mut counts: HashMap<(u8, u8), i64> = HashMap::new();
    for event in events {
        if event.local_date == date {
            *counts
                .entry((event.local_hour, event.local_occurrence))
                .or_insert(0) += 1;
        }
    }
    let observed_for = |company: &CompanyInfo, hour: u8, occurrence: u8| -> bool {
        match states.get(&(company.id, date)) {
            None => false,
            Some(true) => local_hours
                .get(&company.id)
                .is_some_and(|set| set.contains(&(hour, occurrence))),
            Some(false) => {
                hours.contains(&(company.id, date, hour, occurrence))
                    && local_hours
                        .get(&company.id)
                        .is_some_and(|set| set.contains(&(hour, occurrence)))
            }
        }
    };
    format_hourly_axis(&repeated_hours)
        .into_iter()
        .map(|(hour, occurrence, label)| {
            let observed = companies
                .iter()
                .any(|company| observed_for(company, hour, occurrence));
            StatisticsPoint {
                label,
                count: observed.then(|| counts.get(&(hour, occurrence)).copied().unwrap_or(0)),
                hour: Some(hour),
                occurrence,
            }
        })
        .collect()
}

pub(crate) async fn materialize_side(
    conn: &mut PgConnection,
    selection: &StatisticsSelection,
    catalog: &CatalogData,
    weights: &[EventWeightRow],
) -> Result<MaterializedSide> {
    let selected_strings: BTreeSet<String> = selection.companies.clone();
    let companies: Vec<&CompanyInfo> = catalog
        .companies
        .iter()
        .filter(|company| selected_strings.contains(&company.id.to_string()))
        .collect();
    let company_ids: Vec<Uuid> = companies.iter().map(|company| company.id).collect();
    let observations =
        load_observations(conn, selection, &company_ids, &companies, catalog).await?;
    let events = load_matched_events(conn, selection, &companies, catalog).await?;
    let states = day_states(&observations.scoped_days);

    let breakdown = build_breakdown(&events);
    let daily = daily_points(&events, selection, &companies, &states);
    let hourly = hourly_points(
        &events,
        selection,
        &companies,
        &states,
        &observations.scoped_hours,
    );

    let volume_context = VolumeContext {
        days: &observations.scoped_days,
        volumes: &observations.scoped_volumes,
        companies: &company_ids,
        selection,
    };
    let safety = aggregate_score(&events, weights, "SAFETY", &volume_context);
    let quality = aggregate_score(&events, weights, "QUALITY", &volume_context);

    let event_count = events.len() as i64;
    let filters_active = !selection.places.is_empty()
        || !selection.cameras.is_empty()
        || !selection.types.is_empty();
    let period_data_exists = !observations.raw_days.is_empty();
    let has_scoped_observation = !observations.scoped_days.is_empty();
    let all_complete = !companies.is_empty()
        && selection.period.dates().iter().all(|date| {
            companies
                .iter()
                .all(|company| states.get(&(company.id, *date)) == Some(&true))
        });
    let coverage = if !period_data_exists {
        Coverage::NotObserved
    } else if filters_active && event_count == 0 {
        Coverage::NoMatches
    } else if !has_scoped_observation {
        Coverage::NotObserved
    } else if all_complete {
        Coverage::Complete
    } else {
        Coverage::Partial
    };
    let total = match coverage {
        Coverage::Complete | Coverage::Partial => Some(event_count),
        Coverage::NoMatches => None,
        Coverage::NotObserved => (event_count > 0).then_some(event_count),
    };
    let reporting_companies: HashSet<Uuid> = observations
        .raw_days
        .iter()
        .map(|row| row.company_id)
        .collect();

    let mut reviewed = 0;
    let mut pending = 0;
    let mut unknown_review = 0;
    let mut erroneous = 0;
    for event in &events {
        match event.row.status.as_str() {
            "ACKNOWLEDGED" => reviewed += 1,
            "NEW" => pending += 1,
            _ => unknown_review += 1,
        }
        if event.row.is_erroneous {
            erroneous += 1;
        }
    }

    let mut complete_dates = HashSet::new();
    for date in selection.period.dates() {
        if !companies.is_empty()
            && companies
                .iter()
                .all(|company| states.get(&(company.id, date)) == Some(&true))
        {
            complete_dates.insert(date);
        }
    }
    let event_inserts = events
        .iter()
        .map(|event| SnapshotEventInsert {
            company_id: event.company_id,
            event_id: event.row.id.clone(),
            occurred_at: event.row.occurred_at,
            local_date: event.local_date,
            local_hour: i16::from(event.local_hour),
            local_occurrence: i16::from(event.local_occurrence),
            event_type_id: event.row.event_type_id.clone(),
            event_type_name: event.type_label.clone(),
            category_code: event.row.category_code.clone(),
            location_id: event.row.location_id.clone(),
            location_name: event.location_label.clone(),
            device_id: event.row.device_id.clone(),
            device_name: event.device_label.clone(),
            type_option_id: event.type_option_id.clone(),
            place_option_id: event.place_option_id.clone(),
            status: event.row.status.clone(),
            is_erroneous: event.row.is_erroneous,
        })
        .collect();

    let totals = StatisticsTotals {
        coverage,
        reporting_companies: reporting_companies.len() as i64,
        total,
        reviewed,
        pending,
        unknown_review,
        erroneous,
        daily,
        hourly,
        safety: Some(safety),
        quality: Some(quality),
        breakdown: breakdown.0,
        comparable_total: None,
    };
    Ok(MaterializedSide {
        totals,
        rows: breakdown.1,
        events: event_inserts,
        complete_dates,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::statistics::StatisticsPeriod;
    use chrono::{TimeZone, Utc};

    fn company_id() -> Uuid {
        Uuid::from_u128(1)
    }

    fn sample_event() -> MatchedEvent {
        let occurred_at = Utc.with_ymd_and_hms(2025, 3, 1, 10, 0, 0).unwrap();
        MatchedEvent {
            company_id: company_id(),
            row: repo::EventRow {
                id: "event-1".into(),
                event_type_id: "helmet".into(),
                category_code: "safety".into(),
                location_id: "workshop".into(),
                device_id: "camera".into(),
                occurred_at,
                status: "NEW".into(),
                is_erroneous: false,
            },
            local_date: NaiveDate::from_ymd_opt(2025, 3, 1).unwrap(),
            local_hour: 12,
            local_occurrence: 1,
            type_option_id: "t:helmet".into(),
            type_label: "Helmet".into(),
            place_option_id: "p:workshop".into(),
            location_label: "Workshop".into(),
            device_label: "Camera".into(),
        }
    }

    fn weight(
        event_type_id: &str,
        direction: &str,
        coefficient: Option<f64>,
        valid_from: &str,
        valid_to: Option<&str>,
    ) -> EventWeightRow {
        EventWeightRow {
            company_id: company_id(),
            event_type_id: event_type_id.into(),
            category_code: "safety".into(),
            direction: direction.into(),
            coefficient,
            valid_from: valid_from.parse().unwrap(),
            valid_to: valid_to.map(|value| value.parse().unwrap()),
        }
    }

    fn sample_selection(from: &str, through: &str) -> StatisticsSelection {
        StatisticsSelection {
            companies: BTreeSet::new(),
            period: StatisticsPeriod {
                from: from.parse().unwrap(),
                through: through.parse().unwrap(),
            },
            places: BTreeSet::new(),
            cameras: BTreeSet::new(),
            types: BTreeSet::new(),
        }
    }

    fn day(company_id: Uuid, date: &str, location_id: &str, device_id: &str) -> ObservationDayRow {
        ObservationDayRow {
            company_id,
            local_date: date.parse().unwrap(),
            location_id: location_id.into(),
            device_id: device_id.into(),
            coverage: "COMPLETE".into(),
        }
    }

    fn volume_for(
        date: &str,
        device_id: &str,
        direction: &str,
        amount: f64,
        unit: &str,
    ) -> ObservationVolumeRow {
        ObservationVolumeRow {
            company_id: company_id(),
            local_date: date.parse().unwrap(),
            location_id: "workshop".into(),
            device_id: device_id.into(),
            direction: direction.into(),
            volume: amount,
            unit: unit.into(),
        }
    }

    fn volume(direction: &str, amount: f64, unit: &str) -> ObservationVolumeRow {
        volume_for("2025-03-01", "camera", direction, amount, unit)
    }

    #[test]
    fn weights_use_version_at_occurrence_and_unknown_weights_fail_side() {
        let event = sample_event();
        let selection = sample_selection("2025-03-01", "2025-03-01");
        let no_volume = VolumeContext {
            days: &[],
            volumes: &[],
            companies: &[],
            selection: &selection,
        };
        let past = weight(
            "helmet",
            "SAFETY",
            Some(10.0),
            "2025-01-01T00:00:00Z",
            Some("2025-03-01T00:00:00Z"),
        );
        let current = weight("helmet", "SAFETY", Some(2.5), "2025-03-01T00:00:00Z", None);
        let score = aggregate_score(
            std::slice::from_ref(&event),
            &[past.clone(), current],
            "SAFETY",
            &no_volume,
        );
        assert_eq!(score.points, Some(2.5));
        assert!(score.complete);
        assert_eq!(score.volume, None);
        assert_eq!(score.unit, None);
        let quality = aggregate_score(
            std::slice::from_ref(&event),
            &[
                past,
                weight("helmet", "SAFETY", Some(1.0), "2025-03-01T00:00:00Z", None),
            ],
            "QUALITY",
            &no_volume,
        );
        assert_eq!(quality.points, Some(0.0));
        assert!(quality.complete);

        let mut missing = event.clone();
        missing.row.event_type_id = "unconfigured".into();
        let unknown = aggregate_score(&[missing], &[], "SAFETY", &no_volume);
        assert_eq!(unknown.points, None);
        assert!(!unknown.complete);

        let null_weight = weight("unconfigured", "SAFETY", None, "2025-03-01T00:00:00Z", None);
        let unknown = aggregate_score(
            std::slice::from_ref(&event),
            &[null_weight],
            "SAFETY",
            &no_volume,
        );
        assert_eq!(unknown.points, None);
        assert!(!unknown.complete);

        let gap = weight("helmet", "SAFETY", Some(3.0), "2025-04-01T00:00:00Z", None);
        let unknown = aggregate_score(std::slice::from_ref(&event), &[gap], "SAFETY", &no_volume);
        assert_eq!(unknown.points, None);
        assert!(!unknown.complete);

        let mut erroneous = event;
        erroneous.row.is_erroneous = true;
        let ignored = aggregate_score(&[erroneous], &[], "SAFETY", &no_volume);
        assert_eq!(ignored.points, Some(0.0));
        assert!(ignored.complete);
    }

    #[test]
    fn volume_is_omitted_when_missing_zero_or_units_conflict() {
        let selection = sample_selection("2025-03-01", "2025-03-02");
        let companies = vec![company_id()];
        let days = vec![
            day(company_id(), "2025-03-01", "workshop", "camera"),
            day(company_id(), "2025-03-02", "workshop", "camera"),
        ];
        let context = VolumeContext {
            days: &days,
            volumes: &[],
            companies: &companies,
            selection: &selection,
        };
        assert_eq!(aggregate_volume(&context, "SAFETY"), (None, None));

        let zero = vec![
            volume_for("2025-03-01", "camera", "SAFETY", 0.0, "CAMERA_HOURS"),
            volume_for("2025-03-02", "camera", "SAFETY", 0.0, "CAMERA_HOURS"),
        ];
        let context = VolumeContext {
            volumes: &zero,
            ..context
        };
        assert_eq!(aggregate_volume(&context, "SAFETY"), (None, None));

        let conflict = vec![
            volume_for("2025-03-01", "camera", "SAFETY", 2.0, "CAMERA_HOURS"),
            volume_for("2025-03-02", "camera", "SAFETY", 1.0, "HOURS"),
        ];
        let context = VolumeContext {
            volumes: &conflict,
            ..context
        };
        assert_eq!(aggregate_volume(&context, "SAFETY"), (None, None));

        let mixed = vec![
            volume_for("2025-03-01", "camera", "SAFETY", 2.5, "CAMERA_HOURS"),
            volume_for("2025-03-02", "camera", "SAFETY", 1.5, "CAMERA_HOURS"),
            volume("QUALITY", 99.0, "ITEMS"),
        ];
        let context = VolumeContext {
            volumes: &mixed,
            ..context
        };
        assert_eq!(
            aggregate_volume(&context, "SAFETY"),
            (Some(4.0), Some("CAMERA_HOURS".into()))
        );
    }

    #[test]
    fn volume_requires_every_scoped_day_and_device_for_direction() {
        let selection = sample_selection("2025-03-01", "2025-03-02");
        let companies = vec![company_id()];
        let days = vec![
            day(company_id(), "2025-03-01", "workshop", "camera_a"),
            day(company_id(), "2025-03-02", "workshop", "camera_a"),
        ];
        let partial = vec![volume_for(
            "2025-03-01",
            "camera_a",
            "SAFETY",
            2.5,
            "CAMERA_HOURS",
        )];
        let context = VolumeContext {
            days: &days,
            volumes: &partial,
            companies: &companies,
            selection: &selection,
        };
        assert_eq!(aggregate_volume(&context, "SAFETY"), (None, None));
        let event = sample_event();
        let score = aggregate_score(
            std::slice::from_ref(&event),
            &[weight(
                "helmet",
                "SAFETY",
                Some(2.5),
                "2025-03-01T00:00:00Z",
                None,
            )],
            "SAFETY",
            &context,
        );
        assert_eq!(score.points, Some(2.5));
        assert!(score.complete);
        assert_eq!(score.volume, None);
        assert_eq!(score.unit, None);

        let other_direction_only = vec![
            volume_for("2025-03-01", "camera_a", "SAFETY", 2.5, "CAMERA_HOURS"),
            volume_for("2025-03-02", "camera_a", "QUALITY", 10.0, "ITEMS"),
        ];
        let context = VolumeContext {
            volumes: &other_direction_only,
            ..context
        };
        assert_eq!(aggregate_volume(&context, "SAFETY"), (None, None));

        let same_day = sample_selection("2025-03-01", "2025-03-01");
        let devices = vec![
            day(company_id(), "2025-03-01", "workshop", "camera_a"),
            day(company_id(), "2025-03-01", "workshop", "camera_b"),
        ];
        let one_device = vec![volume_for(
            "2025-03-01",
            "camera_a",
            "SAFETY",
            3.0,
            "CAMERA_HOURS",
        )];
        let context = VolumeContext {
            days: &devices,
            volumes: &one_device,
            companies: &companies,
            selection: &same_day,
        };
        assert_eq!(aggregate_volume(&context, "SAFETY"), (None, None));
    }

    #[test]
    fn volume_requires_all_selected_companies_and_dates() {
        let selection = sample_selection("2025-03-01", "2025-03-02");
        let companies = vec![company_id(), Uuid::from_u128(2)];
        let days = vec![
            day(company_id(), "2025-03-01", "workshop", "camera_a"),
            day(company_id(), "2025-03-02", "workshop", "camera_a"),
        ];
        let volumes = vec![
            volume_for("2025-03-01", "camera_a", "SAFETY", 1.0, "CAMERA_HOURS"),
            volume_for("2025-03-02", "camera_a", "SAFETY", 2.0, "CAMERA_HOURS"),
        ];
        let context = VolumeContext {
            days: &days,
            volumes: &volumes,
            companies: &companies,
            selection: &selection,
        };
        assert_eq!(aggregate_volume(&context, "SAFETY"), (None, None));

        let single_company = vec![company_id()];
        let missing_date = sample_selection("2025-03-01", "2025-03-03");
        let context = VolumeContext {
            companies: &single_company,
            selection: &missing_date,
            ..context
        };
        assert_eq!(aggregate_volume(&context, "SAFETY"), (None, None));
    }

    #[test]
    fn breakdown_excludes_erroneous_and_collects_mapped_codes() {
        let mut first = sample_event();
        first.row.id = "a".into();
        first.row.event_type_id = "helmet_a".into();
        let mut second = sample_event();
        second.row.id = "b".into();
        second.row.event_type_id = "helmet_b".into();
        second.row.device_id = "camera-2".into();
        let mut erroneous = sample_event();
        erroneous.row.id = "c".into();
        erroneous.row.is_erroneous = true;
        let mut other = sample_event();
        other.row.id = "d".into();
        other.row.event_type_id = "vest".into();
        other.type_option_id = "l:vest".into();
        other.type_label = "Vest".into();
        other.place_option_id = "p:warehouse".into();
        other.location_label = "Warehouse".into();
        let (breakdown, rows) = build_breakdown(&[first, second, erroneous, other]);
        let types = breakdown.get(&StatisticsGroup::Types).unwrap();
        assert_eq!(types.len(), 2);
        assert_eq!(types[0].count, 2);
        assert_eq!(types[0].codes, vec!["helmet_a", "helmet_b"]);
        assert_eq!(types[1].title, "Vest");
        let places = breakdown.get(&StatisticsGroup::Places).unwrap();
        assert_eq!(places[0].title, "Workshop");
        assert_eq!(places[0].count, 2);
        let combinations = breakdown.get(&StatisticsGroup::Combinations).unwrap();
        assert_eq!(combinations.len(), 2);
        assert_eq!(combinations[0].title, "Helmet · Workshop");
        assert_eq!(rows.len(), 6);
        assert_eq!(
            rows.iter().filter(|row| row.group_kind == "TYPES").count(),
            2
        );
    }

    #[test]
    fn daily_and_hourly_points_break_without_confirmed_observation() {
        let company = CompanyInfo {
            id: company_id(),
            name: "A".into(),
            timezone: "Europe/Riga".parse().unwrap(),
            can_open_events: true,
            can_export: true,
            local_date: None,
        };
        let selection = StatisticsSelection {
            companies: BTreeSet::from([company_id().to_string()]),
            period: StatisticsPeriod {
                from: NaiveDate::from_ymd_opt(2025, 3, 1).unwrap(),
                through: NaiveDate::from_ymd_opt(2025, 3, 1).unwrap(),
            },
            places: BTreeSet::new(),
            cameras: BTreeSet::new(),
            types: BTreeSet::new(),
        };
        let event = MatchedEvent {
            local_hour: 10,
            ..sample_event()
        };
        let date = selection.period.from;
        let states = HashMap::from([((company_id(), date), true)]);
        let daily = daily_points(
            std::slice::from_ref(&event),
            &selection,
            &[&company],
            &states,
        );
        assert_eq!(daily.len(), 1);
        assert_eq!(daily[0].count, Some(1));
        let hourly = hourly_points(&[event], &selection, &[&company], &states, &HashSet::new());
        assert_eq!(hourly.len(), 24);
        assert_eq!(
            hourly
                .iter()
                .find(|point| point.hour == Some(10))
                .and_then(|point| point.count),
            Some(1)
        );

        let no_data = HashMap::new();
        let daily = daily_points(&[], &selection, &[&company], &no_data);
        assert_eq!(daily[0].count, None);
        let partial = HashMap::from([((company_id(), date), false)]);
        let hourly = hourly_points(&[], &selection, &[&company], &partial, &HashSet::new());
        assert!(hourly.iter().all(|point| point.count.is_none()));

        let dst_company = CompanyInfo {
            timezone: "Europe/Riga".parse().unwrap(),
            ..company
        };
        let dst_selection = StatisticsSelection {
            period: StatisticsPeriod {
                from: NaiveDate::from_ymd_opt(2025, 10, 26).unwrap(),
                through: NaiveDate::from_ymd_opt(2025, 10, 26).unwrap(),
            },
            ..selection
        };
        let dst_date = dst_selection.period.from;
        let states = HashMap::from([((company_id(), dst_date), true)]);
        let hourly = hourly_points(
            &[],
            &dst_selection,
            &[&dst_company],
            &states,
            &HashSet::new(),
        );
        assert_eq!(hourly.len(), 25);
        assert!(
            hourly
                .iter()
                .any(|point| point.hour == Some(3) && point.occurrence == 2)
        );
    }
}
