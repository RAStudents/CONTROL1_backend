use crate::domain::{
    error::{Error, Result},
    limits::MAX_EXPORT_BYTES,
    statistics::{
        StatisticsGroup, StatisticsMetadata, StatisticsOption, StatisticsPoint, StatisticsScore,
        StatisticsSnapshot, score_uses_volume, timestamp_label,
    },
};
use rust_xlsxwriter::{Chart, ChartType, Format, Workbook, Worksheet, XlsxError};
use std::collections::{BTreeSet, HashMap};

use super::statistics_repository::ExportEventRow;

pub(crate) struct StatisticsExportData {
    pub(crate) snapshot: StatisticsSnapshot,
    pub(crate) metadata: StatisticsMetadata,
    pub(crate) events: Vec<ExportEventRow>,
}

fn xlsx_error(_: XlsxError) -> Error {
    Error::internal()
}

fn text_cell(worksheet: &mut Worksheet, row: u32, col: u16, value: &str) -> Result<()> {
    worksheet
        .write_string(row, col, value)
        .map_err(xlsx_error)?;
    Ok(())
}

fn number_cell(worksheet: &mut Worksheet, row: u32, col: u16, value: f64) -> Result<()> {
    worksheet
        .write_number(row, col, value)
        .map_err(xlsx_error)?;
    Ok(())
}

fn optional_text(worksheet: &mut Worksheet, row: u32, col: u16, value: Option<&str>) -> Result<()> {
    match value {
        Some(value) => text_cell(worksheet, row, col, value),
        None => Ok(()),
    }
}

fn join_ids(values: &BTreeSet<String>) -> String {
    values.iter().cloned().collect::<Vec<_>>().join(", ")
}

fn option_labels(values: &BTreeSet<String>, options: &[StatisticsOption]) -> String {
    let index: HashMap<&str, &StatisticsOption> = options
        .iter()
        .map(|option| (option.id.as_str(), option))
        .collect();
    values
        .iter()
        .map(|id| {
            index
                .get(id.as_str())
                .map_or_else(|| id.clone(), |option| option.label.clone())
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn company_names(ids: &BTreeSet<String>, metadata: &StatisticsMetadata) -> String {
    let index: HashMap<&str, &str> = metadata
        .catalog
        .companies
        .iter()
        .map(|company| (company.id.as_str(), company.name.as_str()))
        .collect();
    ids.iter()
        .map(|id| {
            index
                .get(id.as_str())
                .map_or_else(|| id.clone(), |name| (*name).to_owned())
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn write_parameters(workbook: &mut Workbook, metadata: &StatisticsMetadata) -> Result<()> {
    let worksheet = workbook.add_worksheet();
    worksheet.set_name("Parameters").map_err(xlsx_error)?;
    let header = Format::new().set_bold();
    for (col, title) in ["Parameter", "Primary", "Comparison"].iter().enumerate() {
        worksheet
            .write_string_with_format(0, col as u16, *title, &header)
            .map_err(xlsx_error)?;
    }
    let primary = &metadata.query.primary;
    let comparison = &metadata.query.comparison;
    let rows: Vec<(&str, String, String)> = vec![
        (
            "Companies (IDs)",
            join_ids(&primary.companies),
            join_ids(&comparison.companies),
        ),
        (
            "Companies (names)",
            company_names(&primary.companies, metadata),
            company_names(&comparison.companies, metadata),
        ),
        (
            "Period from",
            primary.period.from.to_string(),
            comparison.period.from.to_string(),
        ),
        (
            "Period through",
            primary.period.through.to_string(),
            comparison.period.through.to_string(),
        ),
        (
            "Places (IDs)",
            join_ids(&primary.places),
            join_ids(&comparison.places),
        ),
        (
            "Places (labels)",
            option_labels(&primary.places, &metadata.catalog.places),
            option_labels(&comparison.places, &metadata.catalog.places),
        ),
        (
            "Cameras (IDs)",
            join_ids(&primary.cameras),
            join_ids(&comparison.cameras),
        ),
        (
            "Cameras (labels)",
            option_labels(&primary.cameras, &metadata.catalog.cameras),
            option_labels(&comparison.cameras, &metadata.catalog.cameras),
        ),
        (
            "Types (IDs)",
            join_ids(&primary.types),
            join_ids(&comparison.types),
        ),
        (
            "Types (labels)",
            option_labels(&primary.types, &metadata.catalog.types),
            option_labels(&comparison.types, &metadata.catalog.types),
        ),
    ];
    for (index, (label, primary_value, comparison_value)) in rows.iter().enumerate() {
        let row = index as u32 + 1;
        text_cell(worksheet, row, 0, label)?;
        text_cell(worksheet, row, 1, primary_value)?;
        text_cell(worksheet, row, 2, comparison_value)?;
    }
    let _ = worksheet.autofit();
    Ok(())
}

fn coverage_wire(coverage: crate::domain::statistics::Coverage) -> &'static str {
    match coverage {
        crate::domain::statistics::Coverage::Complete => "COMPLETE",
        crate::domain::statistics::Coverage::Partial => "PARTIAL",
        crate::domain::statistics::Coverage::NotObserved => "NOT_OBSERVED",
        crate::domain::statistics::Coverage::NoMatches => "NO_MATCHES",
    }
}

fn score_state(score: &Option<StatisticsScore>) -> &'static str {
    match score {
        None => "NOT_AVAILABLE",
        Some(score) if !score.complete => "UNKNOWN_WEIGHT",
        Some(score) if score.volume.is_some() => "VOLUME",
        Some(_) => "POINTS",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScopeRelation {
    Same,
    Different,
}

fn score_comparison_status(
    primary: &Option<StatisticsScore>,
    comparison: &Option<StatisticsScore>,
    scope: ScopeRelation,
) -> &'static str {
    let (Some(primary), Some(comparison)) = (primary, comparison) else {
        return "NOT_COMPARABLE";
    };
    if scope != ScopeRelation::Same || !score_uses_volume(primary, comparison) {
        return "NOT_COMPARABLE";
    }
    let (Some(first_points), Some(second_points)) = (primary.points, comparison.points) else {
        return "NOT_COMPARABLE";
    };
    let (Some(first_volume), Some(second_volume)) = (primary.volume, comparison.volume) else {
        return "NOT_COMPARABLE";
    };
    let first = first_points / first_volume;
    let second = second_points / second_volume;
    if first < second {
        "IMPROVED"
    } else if first > second {
        "WORSENED"
    } else {
        "UNCHANGED"
    }
}

fn value_or_missing<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(|| "N/A".to_owned(), |value| value.to_string())
}

#[derive(Clone, Copy)]
struct ScoreRows<'a> {
    direction: &'a str,
    primary: &'a Option<StatisticsScore>,
    comparison: &'a Option<StatisticsScore>,
    scope: ScopeRelation,
}

fn write_score_rows(
    worksheet: &mut Worksheet,
    start_row: u32,
    scores: ScoreRows<'_>,
) -> Result<()> {
    let ScoreRows {
        direction,
        primary,
        comparison,
        scope,
    } = scores;
    let rows = [
        (
            format!("{direction} points"),
            value_or_missing(primary.as_ref().and_then(|s| s.points)),
            value_or_missing(comparison.as_ref().and_then(|s| s.points)),
        ),
        (
            format!("{direction} volume"),
            value_or_missing(primary.as_ref().and_then(|s| s.volume)),
            value_or_missing(comparison.as_ref().and_then(|s| s.volume)),
        ),
        (
            format!("{direction} unit"),
            primary
                .as_ref()
                .and_then(|s| s.unit.clone())
                .unwrap_or_else(|| "N/A".into()),
            comparison
                .as_ref()
                .and_then(|s| s.unit.clone())
                .unwrap_or_else(|| "N/A".into()),
        ),
        (
            format!("{direction} complete"),
            primary.as_ref().is_some_and(|s| s.complete).to_string(),
            comparison.as_ref().is_some_and(|s| s.complete).to_string(),
        ),
        (
            format!("{direction} state"),
            score_state(primary).to_owned(),
            score_state(comparison).to_owned(),
        ),
        (
            format!("{direction} comparison"),
            score_comparison_status(primary, comparison, scope).to_owned(),
            String::new(),
        ),
    ];
    for (offset, (label, first, second)) in rows.iter().enumerate() {
        let row = start_row + offset as u32;
        text_cell(worksheet, row, 0, label)?;
        text_cell(worksheet, row, 1, first)?;
        text_cell(worksheet, row, 2, second)?;
    }
    Ok(())
}

fn comparable_change(snapshot: &StatisticsSnapshot, scope: ScopeRelation) -> (String, String) {
    if snapshot.comparable_days <= 0 || scope != ScopeRelation::Same {
        return ("N/A".into(), "N/A".into());
    }
    let (Some(primary), Some(comparison)) = (
        snapshot.primary.comparable_total,
        snapshot.comparison.comparable_total,
    ) else {
        return ("N/A".into(), "N/A".into());
    };
    let difference = primary - comparison;
    let percent = (comparison > 0).then(|| 100.0 * difference as f64 / comparison as f64);
    (difference.to_string(), value_or_missing(percent))
}

fn write_summary(workbook: &mut Workbook, data: &StatisticsExportData) -> Result<()> {
    let snapshot = &data.snapshot;
    let scope = if data
        .metadata
        .query
        .primary
        .same_scope(&data.metadata.query.comparison)
    {
        ScopeRelation::Same
    } else {
        ScopeRelation::Different
    };
    let worksheet = workbook.add_worksheet();
    worksheet.set_name("Summary").map_err(xlsx_error)?;
    let header = Format::new().set_bold();
    for (col, title) in ["Metric", "Primary", "Comparison"].iter().enumerate() {
        worksheet
            .write_string_with_format(0, col as u16, *title, &header)
            .map_err(xlsx_error)?;
    }
    let primary = &snapshot.primary;
    let comparison = &snapshot.comparison;
    let (difference, percent) = comparable_change(snapshot, scope);
    let rows: Vec<(String, String, String)> = vec![
        (
            "Snapshot ID".into(),
            snapshot.id.clone(),
            snapshot.id.clone(),
        ),
        (
            "Comparable days".into(),
            snapshot.comparable_days.to_string(),
            snapshot.comparable_days.to_string(),
        ),
        (
            "Coverage".into(),
            coverage_wire(primary.coverage).to_owned(),
            coverage_wire(comparison.coverage).to_owned(),
        ),
        (
            "Reporting companies".into(),
            primary.reporting_companies.to_string(),
            comparison.reporting_companies.to_string(),
        ),
        (
            "Total".into(),
            value_or_missing(primary.total),
            value_or_missing(comparison.total),
        ),
        (
            "Reviewed".into(),
            primary.reviewed.to_string(),
            comparison.reviewed.to_string(),
        ),
        (
            "Pending".into(),
            primary.pending.to_string(),
            comparison.pending.to_string(),
        ),
        (
            "Unknown review".into(),
            primary.unknown_review.to_string(),
            comparison.unknown_review.to_string(),
        ),
        (
            "Erroneous".into(),
            primary.erroneous.to_string(),
            comparison.erroneous.to_string(),
        ),
        (
            "Comparable total".into(),
            value_or_missing(primary.comparable_total),
            value_or_missing(comparison.comparable_total),
        ),
        (
            "Comparable total difference".into(),
            difference,
            String::new(),
        ),
        (
            "Comparable total change percent".into(),
            percent,
            String::new(),
        ),
    ];
    for (index, (label, first, second)) in rows.iter().enumerate() {
        let row = index as u32 + 1;
        text_cell(worksheet, row, 0, label)?;
        text_cell(worksheet, row, 1, first)?;
        text_cell(worksheet, row, 2, second)?;
    }
    let score_row = rows.len() as u32 + 1;
    write_score_rows(
        worksheet,
        score_row,
        ScoreRows {
            direction: "Safety",
            primary: &primary.safety,
            comparison: &comparison.safety,
            scope,
        },
    )?;
    write_score_rows(
        worksheet,
        score_row + 6,
        ScoreRows {
            direction: "Quality",
            primary: &primary.quality,
            comparison: &comparison.quality,
            scope,
        },
    )?;
    let _ = worksheet.autofit();
    Ok(())
}

fn point_row(
    point: Option<&StatisticsPoint>,
) -> (Option<&str>, Option<u8>, Option<u8>, Option<i64>) {
    point.map_or((None, None, None, None), |point| {
        (
            Some(point.label.as_str()),
            point.hour,
            Some(point.occurrence),
            point.count,
        )
    })
}

fn write_dynamics_row(
    worksheet: &mut Worksheet,
    row: u32,
    index: i64,
    primary: Option<&StatisticsPoint>,
    comparison: Option<&StatisticsPoint>,
) -> Result<()> {
    number_cell(worksheet, row, 0, index as f64)?;
    let (primary_label, primary_hour, primary_occ, primary_count) = point_row(primary);
    optional_text(worksheet, row, 1, primary_label)?;
    if let Some(hour) = primary_hour {
        number_cell(worksheet, row, 2, f64::from(hour))?;
    }
    if let Some(occ) = primary_occ {
        number_cell(worksheet, row, 3, f64::from(occ))?;
    }
    if let Some(count) = primary_count {
        number_cell(worksheet, row, 4, count as f64)?;
    }
    let (comparison_label, comparison_hour, comparison_occ, comparison_count) =
        point_row(comparison);
    optional_text(worksheet, row, 5, comparison_label)?;
    if let Some(hour) = comparison_hour {
        number_cell(worksheet, row, 6, f64::from(hour))?;
    }
    if let Some(occ) = comparison_occ {
        number_cell(worksheet, row, 7, f64::from(occ))?;
    }
    if let Some(count) = comparison_count {
        number_cell(worksheet, row, 8, count as f64)?;
    }
    Ok(())
}

fn dynamics_single_day(data: &StatisticsExportData) -> bool {
    data.metadata.query.primary.period.from == data.metadata.query.primary.period.through
}

fn write_dynamics(workbook: &mut Workbook, data: &StatisticsExportData) -> Result<()> {
    let worksheet = workbook.add_worksheet();
    worksheet.set_name("Dynamics").map_err(xlsx_error)?;
    let header = Format::new().set_bold();
    let headers = [
        "Index",
        "Primary Label",
        "Primary Hour",
        "Primary Occurrence",
        "Primary Count",
        "Comparison Label",
        "Comparison Hour",
        "Comparison Occurrence",
        "Comparison Count",
    ];
    for (col, title) in headers.iter().enumerate() {
        worksheet
            .write_string_with_format(0, col as u16, *title, &header)
            .map_err(xlsx_error)?;
    }
    let primary = &data.snapshot.primary;
    let comparison = &data.snapshot.comparison;
    let mut row_count = 0u32;
    if dynamics_single_day(data) {
        let mut keys = BTreeSet::new();
        for point in &primary.hourly {
            keys.insert((point.hour.unwrap_or(0), point.occurrence));
        }
        for point in &comparison.hourly {
            keys.insert((point.hour.unwrap_or(0), point.occurrence));
        }
        for (index, (hour, occurrence)) in keys.into_iter().enumerate() {
            let first = primary
                .hourly
                .iter()
                .find(|p| p.hour.unwrap_or(0) == hour && p.occurrence == occurrence);
            let second = comparison
                .hourly
                .iter()
                .find(|p| p.hour.unwrap_or(0) == hour && p.occurrence == occurrence);
            write_dynamics_row(worksheet, index as u32 + 1, index as i64 + 1, first, second)?;
            row_count += 1;
        }
    } else {
        let length = primary.daily.len().max(comparison.daily.len());
        for index in 0..length {
            write_dynamics_row(
                worksheet,
                index as u32 + 1,
                index as i64 + 1,
                primary.daily.get(index),
                comparison.daily.get(index),
            )?;
            row_count += 1;
        }
    }
    if row_count > 0 {
        let mut chart = Chart::new(ChartType::Line);
        chart.title().set_name("Dynamics");
        chart
            .add_series()
            .set_name("Primary")
            .set_categories(("Dynamics", 1, 1, row_count, 1))
            .set_values(("Dynamics", 1, 4, row_count, 4));
        chart
            .add_series()
            .set_name("Comparison")
            .set_categories(("Dynamics", 1, 5, row_count, 5))
            .set_values(("Dynamics", 1, 8, row_count, 8));
        worksheet
            .insert_chart(row_count + 2, 0, &chart)
            .map_err(xlsx_error)?;
    }
    let _ = worksheet.autofit();
    Ok(())
}

fn write_breakdown(workbook: &mut Workbook, snapshot: &StatisticsSnapshot) -> Result<()> {
    let worksheet = workbook.add_worksheet();
    worksheet.set_name("Breakdown").map_err(xlsx_error)?;
    let header = Format::new().set_bold();
    for (col, title) in ["Side", "Group", "Row ID", "Title", "Note", "Count", "Codes"]
        .iter()
        .enumerate()
    {
        worksheet
            .write_string_with_format(0, col as u16, *title, &header)
            .map_err(xlsx_error)?;
    }
    let mut row = 1u32;
    let mut chart_range: Option<(u32, u32)> = None;
    for (side, totals) in [
        ("PRIMARY", &snapshot.primary),
        ("COMPARISON", &snapshot.comparison),
    ] {
        for group in StatisticsGroup::ALL {
            let start = row;
            if let Some(rows) = totals.breakdown.get(&group) {
                for item in rows {
                    text_cell(worksheet, row, 0, side)?;
                    text_cell(worksheet, row, 1, group.wire())?;
                    text_cell(worksheet, row, 2, &item.id)?;
                    text_cell(worksheet, row, 3, &item.title)?;
                    text_cell(worksheet, row, 4, &item.note)?;
                    number_cell(worksheet, row, 5, item.count as f64)?;
                    text_cell(worksheet, row, 6, &item.codes.join(", "))?;
                    row += 1;
                }
            }
            if side == "PRIMARY" && chart_range.is_none() && row > start {
                chart_range = Some((start, row - 1));
            }
        }
    }
    if let Some((first, last)) = chart_range {
        let mut chart = Chart::new(ChartType::Bar);
        chart.title().set_name("Breakdown");
        chart
            .add_series()
            .set_name("Primary count")
            .set_categories(("Breakdown", first, 3, last, 3))
            .set_values(("Breakdown", first, 5, last, 5));
        worksheet
            .insert_chart(row + 2, 0, &chart)
            .map_err(xlsx_error)?;
    }
    let _ = worksheet.autofit();
    Ok(())
}

fn write_events(workbook: &mut Workbook, data: &StatisticsExportData) -> Result<()> {
    let worksheet = workbook.add_worksheet();
    worksheet.set_name("Events").map_err(xlsx_error)?;
    let header = Format::new().set_bold();
    let headers = [
        "Side",
        "Company ID",
        "Event ID",
        "Occurred",
        "Local Date",
        "Local Hour",
        "Local Occurrence",
        "Status",
        "Erroneous",
        "Event Type ID",
        "Event Type Name",
        "Category Code",
        "Location ID",
        "Location Name",
        "Device ID",
        "Device Name",
        "Type Option ID",
        "Place Option ID",
    ];
    for (col, title) in headers.iter().enumerate() {
        worksheet
            .write_string_with_format(0, col as u16, *title, &header)
            .map_err(xlsx_error)?;
    }
    for (index, event) in data.events.iter().enumerate() {
        let row = index as u32 + 1;
        let occurred = timestamp_label(event.occurred_at);
        let text_columns = [
            (0u16, event.side.as_str()),
            (1, event.company_id.as_str()),
            (2, event.event_id.as_str()),
            (3, occurred.as_str()),
            (4, event.local_date.as_str()),
            (7, event.status.as_str()),
            (8, if event.is_erroneous { "true" } else { "false" }),
            (9, event.event_type_id.as_str()),
            (10, event.event_type_name.as_str()),
            (11, event.category_code.as_str()),
            (12, event.location_id.as_str()),
            (13, event.location_name.as_str()),
            (14, event.device_id.as_str()),
            (15, event.device_name.as_str()),
            (16, event.type_option_id.as_str()),
            (17, event.place_option_id.as_str()),
        ];
        for (col, value) in text_columns {
            text_cell(worksheet, row, col, value)?;
        }
        number_cell(worksheet, row, 5, f64::from(event.local_hour))?;
        number_cell(worksheet, row, 6, f64::from(event.local_occurrence))?;
    }
    let _ = worksheet.autofit();
    Ok(())
}

pub(crate) fn build_workbook(data: &StatisticsExportData) -> Result<Vec<u8>> {
    let mut workbook = Workbook::new();
    write_parameters(&mut workbook, &data.metadata)?;
    write_summary(&mut workbook, data)?;
    write_dynamics(&mut workbook, data)?;
    write_breakdown(&mut workbook, &data.snapshot)?;
    write_events(&mut workbook, data)?;
    let bytes = workbook.save_to_buffer().map_err(xlsx_error)?;
    if bytes.len() as i64 > MAX_EXPORT_BYTES {
        return Err(Error::new(422, "EXPORT_LIMIT_EXCEEDED"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::statistics::{
        Coverage, StatisticsCatalog, StatisticsPeriod, StatisticsQuery, StatisticsRow,
        StatisticsSelection, StatisticsTotals,
    };
    use chrono::{NaiveDate, TimeZone, Utc};
    use std::collections::{BTreeMap, BTreeSet};

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }

    #[test]
    fn workbook_contains_editable_sheets_and_chart_parts() {
        let period = StatisticsPeriod {
            from: NaiveDate::from_ymd_opt(2025, 3, 1).unwrap(),
            through: NaiveDate::from_ymd_opt(2025, 3, 2).unwrap(),
        };
        let selection = StatisticsSelection {
            companies: BTreeSet::from(["00000000-0000-0000-0000-000000000001".into()]),
            period,
            places: BTreeSet::new(),
            cameras: BTreeSet::new(),
            types: BTreeSet::new(),
        };
        let totals = StatisticsTotals {
            coverage: Coverage::Complete,
            reporting_companies: 1,
            total: Some(1),
            reviewed: 0,
            pending: 1,
            unknown_review: 0,
            erroneous: 0,
            daily: vec![
                StatisticsPoint {
                    label: "2025-03-01".into(),
                    count: Some(1),
                    hour: None,
                    occurrence: 1,
                },
                StatisticsPoint {
                    label: "2025-03-02".into(),
                    count: Some(0),
                    hour: None,
                    occurrence: 1,
                },
            ],
            hourly: Vec::new(),
            safety: Some(StatisticsScore {
                points: Some(2.0),
                volume: Some(1.0),
                unit: Some("CAMERA_HOURS".into()),
                complete: true,
            }),
            quality: None,
            breakdown: BTreeMap::from([(
                StatisticsGroup::Types,
                vec![StatisticsRow {
                    id: "row_1".into(),
                    title: "Helmet".into(),
                    note: String::new(),
                    count: 1,
                    codes: vec!["helmet".into()],
                }],
            )]),
            comparable_total: Some(1),
        };
        let data = StatisticsExportData {
            snapshot: StatisticsSnapshot {
                id: "st_test".into(),
                primary: totals.clone(),
                comparison: totals,
                comparable_days: 2,
            },
            metadata: StatisticsMetadata {
                query: StatisticsQuery {
                    primary: selection.clone(),
                    comparison: selection,
                },
                catalog: StatisticsCatalog::default(),
            },
            events: vec![ExportEventRow {
                side: "PRIMARY".into(),
                company_id: "00000000-0000-0000-0000-000000000001".into(),
                event_id: "=1+1".into(),
                occurred_at: Utc.with_ymd_and_hms(2025, 3, 1, 10, 0, 0).unwrap(),
                local_date: "2025-03-01".into(),
                local_hour: 12,
                local_occurrence: 1,
                event_type_id: "helmet".into(),
                event_type_name: "Helmet".into(),
                category_code: "safety".into(),
                location_id: "workshop".into(),
                location_name: "Workshop".into(),
                device_id: "camera".into(),
                device_name: "Camera".into(),
                type_option_id: "t:helmet".into(),
                place_option_id: "p:workshop".into(),
                status: "NEW".into(),
                is_erroneous: false,
            }],
        };
        let bytes = build_workbook(&data).unwrap();
        assert!(bytes.starts_with(b"PK\x03\x04"));
        assert!(contains(&bytes, b"xl/charts/chart1.xml"));
        assert!(contains(&bytes, b"xl/worksheets/sheet2.xml"));
        assert!(contains(&bytes, b"xl/worksheets/sheet5.xml"));
    }
}
