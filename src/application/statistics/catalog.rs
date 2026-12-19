use crate::application::statistics::CompanyFlags;
use crate::domain::error::{Error, Result};
use crate::domain::statistics::{
    StatisticsCatalog, StatisticsCompany, StatisticsOption, StatisticsQuery, StatisticsSelection,
    filter_error, parse_timezone,
};
use crate::infrastructure::statistics_repository::{self as repo, CompanyRow};
use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::PgConnection;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub(crate) struct CompanyInfo {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    pub(crate) timezone: chrono_tz::Tz,
    pub(crate) can_open_events: bool,
    pub(crate) can_export: bool,
    pub(crate) local_date: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct PlaceOptionData {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) company_id: Uuid,
    pub(crate) location_id: String,
    pub(crate) archived: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct CameraOptionData {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) company_id: Uuid,
    pub(crate) device_id: String,
    pub(crate) parent_id: Option<String>,
    pub(crate) archived: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct TypeOptionData {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) company_ids: BTreeSet<String>,
    pub(crate) archived: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct EventTypeRef {
    pub(crate) option_id: String,
    pub(crate) label: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CatalogData {
    pub(crate) companies: Vec<CompanyInfo>,
    pub(crate) places: Vec<PlaceOptionData>,
    pub(crate) cameras: Vec<CameraOptionData>,
    pub(crate) types: Vec<TypeOptionData>,
    pub(crate) place_by_id: HashMap<String, PlaceOptionData>,
    pub(crate) camera_by_id: HashMap<String, CameraOptionData>,
    pub(crate) type_by_id: HashMap<String, TypeOptionData>,
    pub(crate) event_type_map: HashMap<(Uuid, String), EventTypeRef>,
    pub(crate) type_option_events: HashMap<(Uuid, String), Vec<String>>,
    pub(crate) location_names: HashMap<(Uuid, String), String>,
    pub(crate) device_names: HashMap<(Uuid, String), String>,
}

impl CatalogData {
    pub(crate) fn to_dto(&self) -> StatisticsCatalog {
        StatisticsCatalog {
            companies: self
                .companies
                .iter()
                .map(|company| StatisticsCompany {
                    id: company.id.to_string(),
                    name: company.name.clone(),
                    can_open_events: company.can_open_events,
                    can_export: company.can_export,
                    local_date: company.local_date.clone(),
                })
                .collect(),
            places: self
                .places
                .iter()
                .map(|place| StatisticsOption {
                    id: place.id.clone(),
                    label: place.label.clone(),
                    company_ids: BTreeSet::from([place.company_id.to_string()]),
                    parent_id: None,
                    archived: place.archived,
                })
                .collect(),
            cameras: self
                .cameras
                .iter()
                .map(|camera| StatisticsOption {
                    id: camera.id.clone(),
                    label: camera.label.clone(),
                    company_ids: BTreeSet::from([camera.company_id.to_string()]),
                    parent_id: camera.parent_id.clone(),
                    archived: camera.archived,
                })
                .collect(),
            types: self
                .types
                .iter()
                .map(|kind| StatisticsOption {
                    id: kind.id.clone(),
                    label: kind.label.clone(),
                    company_ids: kind.company_ids.clone(),
                    parent_id: None,
                    archived: kind.archived,
                })
                .collect(),
        }
    }

    pub(crate) fn event_type_ref(&self, company: Uuid, event_type_id: &str) -> EventTypeRef {
        self.event_type_map
            .get(&(company, event_type_id.to_owned()))
            .cloned()
            .unwrap_or_else(|| EventTypeRef {
                option_id: format!("l:{company}:{event_type_id}"),
                label: event_type_id.to_owned(),
            })
    }

    pub(crate) fn location_label(&self, company: Uuid, location_id: &str) -> String {
        self.location_names
            .get(&(company, location_id.to_owned()))
            .cloned()
            .unwrap_or_else(|| location_id.to_owned())
    }

    pub(crate) fn device_label(&self, company: Uuid, device_id: &str) -> String {
        self.device_names
            .get(&(company, device_id.to_owned()))
            .cloned()
            .unwrap_or_else(|| device_id.to_owned())
    }

    pub(crate) fn resolve_place_filter(
        &self,
        company: Uuid,
        selected: &BTreeSet<String>,
    ) -> BTreeSet<String> {
        selected
            .iter()
            .filter_map(|id| self.place_by_id.get(id))
            .filter(|place| place.company_id == company)
            .map(|place| place.location_id.clone())
            .collect()
    }

    pub(crate) fn resolve_camera_filter(
        &self,
        company: Uuid,
        selected: &BTreeSet<String>,
    ) -> BTreeSet<String> {
        selected
            .iter()
            .filter_map(|id| self.camera_by_id.get(id))
            .filter(|camera| camera.company_id == company)
            .map(|camera| camera.device_id.clone())
            .collect()
    }

    pub(crate) fn resolve_type_filter(
        &self,
        company: Uuid,
        selected: &BTreeSet<String>,
    ) -> Option<BTreeSet<String>> {
        if selected.is_empty() {
            return None;
        }
        let mut result = BTreeSet::new();
        for option_id in selected {
            if let Some(values) = self.type_option_events.get(&(company, option_id.clone())) {
                result.extend(values.iter().cloned());
            }
        }
        Some(result)
    }
}

pub(crate) async fn load_catalog_data(
    conn: &mut PgConnection,
    companies: &[CompanyRow],
    flags: &HashMap<Uuid, CompanyFlags>,
    now: DateTime<Utc>,
) -> Result<CatalogData> {
    if companies.is_empty() {
        return Ok(CatalogData::default());
    }
    let ids: Vec<Uuid> = companies.iter().map(|company| company.id).collect();
    let current_types = repo::event_types(conn, &ids).await?;
    let current_locations = repo::locations(conn, &ids).await?;
    let current_devices = repo::devices(conn, &ids).await?;
    let historical_types = repo::historical_event_types(conn, &ids).await?;
    let historical_locations = repo::historical_locations(conn, &ids).await?;
    let historical_devices = repo::historical_devices(conn, &ids).await?;
    let mappings = repo::type_mappings(conn, &ids).await?;

    let mut company_infos = Vec::with_capacity(companies.len());
    for row in companies {
        let timezone = parse_timezone(&row.business_timezone)?;
        let local_date = now.with_timezone(&timezone).date_naive().to_string();
        let flag = flags.get(&row.id).copied().unwrap_or_default();
        company_infos.push(CompanyInfo {
            id: row.id,
            name: row.name.clone(),
            timezone,
            can_open_events: flag.can_open_events,
            can_export: flag.can_export,
            local_date: Some(local_date),
        });
    }

    let mut type_names: HashMap<(Uuid, String), String> = HashMap::new();
    let mut current_type_set: BTreeSet<(Uuid, String)> = BTreeSet::new();
    for row in current_types {
        type_names.insert((row.company_id, row.id.clone()), row.name.clone());
        current_type_set.insert((row.company_id, row.id));
    }
    let mut mapped_types: BTreeMap<(Uuid, String), (String, String)> = BTreeMap::new();
    for row in mappings {
        mapped_types.insert(
            (row.company_id, row.event_type_id),
            (row.canonical_id, row.label),
        );
    }
    let mut all_types: BTreeSet<(Uuid, String)> = current_type_set.clone();
    for row in historical_types {
        all_types.insert((row.company_id, row.event_type_id));
    }

    let mut option_map: BTreeMap<String, TypeOptionData> = BTreeMap::new();
    let mut event_type_map = HashMap::new();
    let mut type_option_events: HashMap<(Uuid, String), Vec<String>> = HashMap::new();
    for (company_id, event_type_id) in all_types {
        let (option_id, label, archived) = if let Some((canonical_id, label)) =
            mapped_types.get(&(company_id, event_type_id.clone()))
        {
            (format!("t:{canonical_id}"), label.clone(), false)
        } else {
            let name = type_names
                .get(&(company_id, event_type_id.clone()))
                .cloned()
                .unwrap_or_else(|| event_type_id.clone());
            (
                format!("l:{company_id}:{event_type_id}"),
                name,
                !current_type_set.contains(&(company_id, event_type_id.clone())),
            )
        };
        event_type_map.insert(
            (company_id, event_type_id.clone()),
            EventTypeRef {
                option_id: option_id.clone(),
                label: label.clone(),
            },
        );
        type_option_events
            .entry((company_id, option_id.clone()))
            .or_default()
            .push(event_type_id);
        let entry = option_map
            .entry(option_id.clone())
            .or_insert_with(|| TypeOptionData {
                id: option_id.clone(),
                label: label.clone(),
                company_ids: BTreeSet::new(),
                archived,
            });
        entry.company_ids.insert(company_id.to_string());
        entry.archived = entry.archived && archived;
    }
    for values in type_option_events.values_mut() {
        values.sort();
        values.dedup();
    }
    let mut types: Vec<TypeOptionData> = option_map.into_values().collect();
    types.sort_by(|left, right| {
        left.label
            .to_lowercase()
            .cmp(&right.label.to_lowercase())
            .then_with(|| left.id.cmp(&right.id))
    });
    let type_by_id = types
        .iter()
        .map(|option| (option.id.clone(), option.clone()))
        .collect();

    let mut location_info: BTreeMap<(Uuid, String), (String, bool)> = BTreeMap::new();
    for row in current_locations {
        location_info.insert((row.company_id, row.id.clone()), (row.name.clone(), false));
    }
    for row in historical_locations {
        location_info
            .entry((row.company_id, row.location_id.clone()))
            .or_insert_with(|| (row.location_id.clone(), true));
    }
    let mut location_names = HashMap::new();
    let mut places = Vec::with_capacity(location_info.len());
    for ((company_id, location_id), (name, archived)) in location_info {
        location_names.insert((company_id, location_id.clone()), name.clone());
        places.push(PlaceOptionData {
            id: format!("p:{company_id}:{location_id}"),
            label: name,
            company_id,
            location_id,
            archived,
        });
    }
    places.sort_by(|left, right| {
        left.label
            .to_lowercase()
            .cmp(&right.label.to_lowercase())
            .then_with(|| left.id.cmp(&right.id))
    });
    let place_by_id = places
        .iter()
        .map(|option| (option.id.clone(), option.clone()))
        .collect();

    let mut device_info: BTreeMap<(Uuid, String), (String, String, bool)> = BTreeMap::new();
    for row in current_devices {
        device_info.insert(
            (row.company_id, row.id.clone()),
            (row.name.clone(), row.location_id.clone(), false),
        );
    }
    for row in historical_devices {
        device_info
            .entry((row.company_id, row.device_id.clone()))
            .or_insert_with(|| (row.device_id.clone(), row.location_id.clone(), true));
    }
    let mut device_names = HashMap::new();
    let mut cameras = Vec::with_capacity(device_info.len());
    for ((company_id, device_id), (name, location_id, archived)) in device_info {
        device_names.insert((company_id, device_id.clone()), name.clone());
        cameras.push(CameraOptionData {
            id: format!("c:{company_id}:{device_id}"),
            label: name,
            company_id,
            device_id,
            parent_id: Some(format!("p:{company_id}:{location_id}")),
            archived,
        });
    }
    cameras.sort_by(|left, right| {
        left.label
            .to_lowercase()
            .cmp(&right.label.to_lowercase())
            .then_with(|| left.id.cmp(&right.id))
    });
    let camera_by_id = cameras
        .iter()
        .map(|option| (option.id.clone(), option.clone()))
        .collect();

    Ok(CatalogData {
        companies: company_infos,
        places,
        cameras,
        types,
        place_by_id,
        camera_by_id,
        type_by_id,
        event_type_map,
        type_option_events,
        location_names,
        device_names,
    })
}

pub(crate) fn normalize_query(query: &StatisticsQuery) -> Result<StatisticsQuery> {
    let mut invalid = Vec::new();
    let mut normalize_side = |selection: &StatisticsSelection, prefix: &str| {
        selection.period.validate(prefix, &mut invalid);
        let mut companies = BTreeSet::new();
        for value in &selection.companies {
            match Uuid::parse_str(value) {
                Ok(id) => {
                    companies.insert(id.to_string());
                }
                Err(_) => invalid.push(format!("{prefix}.companies")),
            }
        }
        for (field, values) in [
            ("places", &selection.places),
            ("cameras", &selection.cameras),
            ("types", &selection.types),
        ] {
            if values
                .iter()
                .any(|value| value.is_empty() || value.len() > 1024 || value.contains('\0'))
            {
                invalid.push(format!("{prefix}.{field}"));
            }
        }
        StatisticsSelection {
            companies,
            period: selection.period.clone(),
            places: selection.places.clone(),
            cameras: selection.cameras.clone(),
            types: selection.types.clone(),
        }
    };
    let primary = normalize_side(&query.primary, "primary");
    let comparison = normalize_side(&query.comparison, "comparison");
    if !invalid.is_empty() {
        invalid.sort();
        invalid.dedup();
        let fields: Vec<&str> = invalid.iter().map(String::as_str).collect();
        return Err(filter_error(&fields));
    }
    Ok(StatisticsQuery {
        primary,
        comparison,
    })
}

pub(crate) fn validate_options(query: &StatisticsQuery, catalog: &CatalogData) -> Result<()> {
    let mut invalid = Vec::new();
    for (prefix, selection) in [
        ("primary", &query.primary),
        ("comparison", &query.comparison),
    ] {
        let mut company_ids = BTreeSet::new();
        for company in &selection.companies {
            if let Ok(id) = Uuid::parse_str(company) {
                company_ids.insert(id.to_string());
            }
        }
        for (field, values) in [
            ("places", &selection.places),
            ("cameras", &selection.cameras),
            ("types", &selection.types),
        ] {
            let valid = values.iter().all(|id| {
                let companies = match field {
                    "places" => catalog
                        .place_by_id
                        .get(id)
                        .map(|option| BTreeSet::from([option.company_id.to_string()])),
                    "cameras" => catalog
                        .camera_by_id
                        .get(id)
                        .map(|option| BTreeSet::from([option.company_id.to_string()])),
                    _ => catalog
                        .type_by_id
                        .get(id)
                        .map(|option| option.company_ids.clone()),
                };
                companies.is_some_and(|companies| !companies.is_disjoint(&company_ids))
            });
            if !valid {
                invalid.push(format!("{prefix}.{field}"));
            }
        }
    }
    if invalid.is_empty() {
        Ok(())
    } else {
        Err(Error::new(422, "FILTER_INVALID").details(json!({"invalid_fields": invalid})))
    }
}
