use crate::application::access::{
    self as auth, AccessLock,
    TenantPermission::{DevicesCreate, DevicesDelete, DevicesRead, DevicesUpdate},
};
use crate::application::events;
use crate::application::{CachePolicy, Outcome, ReplayStatus, RequestContext};
use crate::domain::error::{Error, Result};
use crate::infrastructure::event_repository::{CommitChanges, lock_key, save, saved};
use crate::infrastructure::queries::devices as queries;
use crate::infrastructure::support as api;
use crate::state::App;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

const LOCATIONS_CREATE_ENDPOINT: &str = "POST /api/v1/companies/{company_id}/locations";
const DEVICES_CREATE_ENDPOINT: &str = "POST /api/v1/companies/{company_id}/devices";

#[derive(FromRow)]
struct DeviceRow {
    id: String,
    location_id: String,
    external_id: String,
    name: String,
    health: String,
}

impl DeviceRow {
    fn status(&self) -> &'static str {
        match self.health.as_str() {
            "OK" => "ONLINE_OK",
            "CRITICAL" => "ERROR",
            "WARNING" => "WARNING",
            _ => "UNKNOWN",
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "location_id": self.location_id,
            "external_id": self.external_id,
            "name": self.name,
            "status": self.status(),
        })
    }
}

struct DeviceInput {
    location_id: String,
    external_id: String,
    name: String,
}

fn validation_error(fields: impl IntoIterator<Item = String>) -> Error {
    let mut fields: Vec<String> = fields.into_iter().collect();
    fields.sort();
    fields.dedup();
    Error::new(422, "VALIDATION_ERROR").details(json!({"invalid_fields": fields}))
}

fn idempotency_key(context: &RequestContext) -> Result<String> {
    context
        .idempotency_key
        .as_deref()
        .and_then(|value| Uuid::parse_str(value).ok())
        .map(|value| value.to_string())
        .ok_or_else(|| validation_error(["idempotency_key".to_owned()]))
}

fn request_hash(endpoint: &str, company: Uuid, value: &Value) -> Result<String> {
    Ok(api::sha(
        [
            format!("{endpoint}:{company}:").into_bytes(),
            api::canonical(value)?,
        ]
        .concat(),
    ))
}

fn valid_name(raw: &str, invalid: &mut Vec<String>, field: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 120 || trimmed.contains('\0') {
        invalid.push(field.to_owned());
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn parse_location(body: &Value) -> Result<String> {
    let Some(object) = body.as_object() else {
        return Err(validation_error(["body".to_owned()]));
    };
    let mut invalid = Vec::new();
    for key in object.keys() {
        if key != "name" {
            invalid.push(key.clone());
        }
    }
    let name = match object.get("name").and_then(Value::as_str) {
        Some(raw) => valid_name(raw, &mut invalid, "name"),
        None => {
            invalid.push("name".to_owned());
            None
        }
    };
    if !invalid.is_empty() {
        return Err(validation_error(invalid));
    }
    name.ok_or_else(Error::internal)
}

fn parse_device(body: &Value) -> Result<DeviceInput> {
    let Some(object) = body.as_object() else {
        return Err(validation_error(["body".to_owned()]));
    };
    let mut invalid = Vec::new();
    for key in object.keys() {
        if !matches!(key.as_str(), "location_id" | "external_id" | "name") {
            invalid.push(key.clone());
        }
    }
    let location_id = match object.get("location_id").and_then(Value::as_str) {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.contains('\0') {
                invalid.push("location_id".to_owned());
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
        None => {
            invalid.push("location_id".to_owned());
            None
        }
    };
    let external_id = match object.get("external_id").and_then(Value::as_str) {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty()
                || trimmed.chars().count() > 128
                || trimmed.contains('\0')
                || trimmed.chars().any(char::is_whitespace)
            {
                invalid.push("external_id".to_owned());
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
        None => {
            invalid.push("external_id".to_owned());
            None
        }
    };
    let name = match object.get("name").and_then(Value::as_str) {
        Some(raw) => valid_name(raw, &mut invalid, "name"),
        None => {
            invalid.push("name".to_owned());
            None
        }
    };
    if !invalid.is_empty() {
        return Err(validation_error(invalid));
    }
    Ok(DeviceInput {
        location_id: location_id.ok_or_else(Error::internal)?,
        external_id: external_id.ok_or_else(Error::internal)?,
        name: name.ok_or_else(Error::internal)?,
    })
}

async fn authorize(
    conn: &mut PgConnection,
    who: &crate::domain::access::Identity,
    company: Uuid,
    permission: crate::domain::access::TenantPermission,
) -> Result<()> {
    auth::access(conn, who, company, AccessLock::Shared)
        .await?
        .require(&[permission])
}

async fn mutation_before(conn: &mut PgConnection, company: Uuid) -> Result<(i64, Value, Value)> {
    let previous: i64 = sqlx::query_scalar(queries::SELECT_COMPANY_STREAM_COUNTERS_FOR_UPDATE)
        .bind(company)
        .fetch_one(&mut *conn)
        .await?;
    let before_options = events::options_value(conn, company).await?;
    let before_summary = events::summary_value(conn, company, previous).await?;
    Ok((previous, before_options, before_summary))
}

async fn mutation_after(
    conn: &mut PgConnection,
    company: Uuid,
    previous: i64,
    before_options: Value,
    before_summary: Value,
) -> Result<()> {
    let next_options = events::options_value(conn, company).await?;
    let mut next_summary = events::summary_value(conn, company, previous).await?;
    let options_changed = before_options != next_options;
    let summary_changed = before_summary != next_summary;
    if options_changed || summary_changed {
        let seq = events::allocate(conn, company, 1, 1).await?;
        next_summary["summary_as_of_sequence"] = json!(seq);
        events::outbox(
            conn,
            company,
            seq,
            CommitChanges {
                summary: summary_changed.then_some(next_summary),
                options: options_changed.then_some(next_options),
                ..Default::default()
            },
        )
        .await?;
    }
    Ok(())
}

async fn set_audit_actor(conn: &mut PgConnection, user: Uuid) -> Result<()> {
    sqlx::query(queries::SET_AUDIT_ACTOR)
        .bind(user.to_string())
        .execute(&mut *conn)
        .await?;
    Ok(())
}

async fn location_exists(conn: &mut PgConnection, company: Uuid, location: &str) -> Result<bool> {
    let found: Option<i32> = sqlx::query_scalar(queries::LOCATION_EXISTS)
        .bind(company)
        .bind(location)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(found.is_some())
}

async fn lock_location(conn: &mut PgConnection, company: Uuid, location: &str) -> Result<()> {
    let found: Option<i32> = sqlx::query_scalar(queries::LOCATION_SELECT_FOR_UPDATE)
        .bind(company)
        .bind(location)
        .fetch_optional(&mut *conn)
        .await?;
    if found.is_none() {
        return Err(Error::missing());
    }
    Ok(())
}

async fn lock_device(conn: &mut PgConnection, company: Uuid, device: &str) -> Result<DeviceRow> {
    sqlx::query_as(queries::DEVICE_SELECT_FOR_UPDATE)
        .bind(company)
        .bind(device)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(Error::missing)
}

pub(crate) async fn overview(
    app: App,
    company: String,
    context: RequestContext,
) -> Result<Outcome> {
    let company = events::company(&company)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    authorize(&mut tx, &who, company, DevicesRead).await?;
    let locations: Vec<(String, String)> = sqlx::query_as(queries::OVERVIEW_SELECT_LOCATIONS)
        .bind(company)
        .fetch_all(&mut *tx)
        .await?;
    let devices: Vec<DeviceRow> = sqlx::query_as(queries::OVERVIEW_SELECT_DEVICES)
        .bind(company)
        .fetch_all(&mut *tx)
        .await?;
    let value = json!({
        "locations": locations
            .into_iter()
            .map(|(id, name)| json!({"id": id, "name": name}))
            .collect::<Vec<_>>(),
        "devices": devices.iter().map(DeviceRow::to_json).collect::<Vec<_>>(),
    });
    let tag = format!("\"{}\"", api::sha(api::canonical(&value)?));
    tx.commit().await?;
    Ok(Outcome::cached(&tag, value, CachePolicy::Conditional))
}

pub(crate) async fn create_location(
    app: App,
    company: String,
    context: RequestContext,
    data: Result<Value>,
) -> Result<Outcome> {
    let company = events::company(&company)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    authorize(&mut tx, &who, company, DevicesCreate).await?;
    let key = idempotency_key(&context)?;
    let name = parse_location(&data?)?;
    let hash = request_hash(LOCATIONS_CREATE_ENDPOINT, company, &json!({"name": &name}))?;
    lock_key(&mut tx, who.sub, company, LOCATIONS_CREATE_ENDPOINT, &key).await?;
    if let Some((code, dto)) = saved(
        &mut tx,
        (who.sub, company, LOCATIONS_CREATE_ENDPOINT, &key),
        &hash,
    )
    .await?
    {
        tx.commit().await?;
        return Ok(events::response(code, dto, ReplayStatus::Replayed));
    }
    let (previous, before_options, before_summary) = mutation_before(&mut tx, company).await?;
    let duplicate: Option<i32> = sqlx::query_scalar(queries::LOCATION_NAME_EXISTS)
        .bind(company)
        .bind(&name)
        .fetch_optional(&mut *tx)
        .await?;
    if duplicate.is_some() {
        return Err(Error::new(409, "DUPLICATE_LOCATION"));
    }
    let id = format!("loc_{}", Uuid::new_v4().simple());
    sqlx::query(queries::LOCATION_INSERT)
        .bind(company)
        .bind(&id)
        .bind(&name)
        .execute(&mut *tx)
        .await?;
    let dto = json!({"id": id, "name": name});
    mutation_after(&mut tx, company, previous, before_options, before_summary).await?;
    save(
        &mut tx,
        (who.sub, company, LOCATIONS_CREATE_ENDPOINT, &key),
        &hash,
        201,
        &dto,
    )
    .await?;
    tx.commit().await?;
    Ok(events::response(201, dto, ReplayStatus::Original))
}

pub(crate) async fn update_location(
    app: App,
    (company, location): (String, String),
    context: RequestContext,
    data: Result<Value>,
) -> Result<Outcome> {
    let company = events::company(&company)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    authorize(&mut tx, &who, company, DevicesUpdate).await?;
    let name = parse_location(&data?)?;
    let (previous, before_options, before_summary) = mutation_before(&mut tx, company).await?;
    lock_location(&mut tx, company, &location).await?;
    let duplicate: Option<i32> = sqlx::query_scalar(queries::LOCATION_NAME_EXISTS_OTHER)
        .bind(company)
        .bind(&name)
        .bind(&location)
        .fetch_optional(&mut *tx)
        .await?;
    if duplicate.is_some() {
        return Err(Error::new(409, "DUPLICATE_LOCATION"));
    }
    sqlx::query(queries::LOCATION_UPDATE)
        .bind(company)
        .bind(&location)
        .bind(&name)
        .execute(&mut *tx)
        .await?;
    let dto = json!({"id": location, "name": name});
    mutation_after(&mut tx, company, previous, before_options, before_summary).await?;
    tx.commit().await?;
    Ok(Outcome::Json(dto))
}

pub(crate) async fn delete_location(
    app: App,
    (company, location): (String, String),
    context: RequestContext,
) -> Result<Outcome> {
    let company = events::company(&company)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    authorize(&mut tx, &who, company, DevicesDelete).await?;
    let (previous, before_options, before_summary) = mutation_before(&mut tx, company).await?;
    lock_location(&mut tx, company, &location).await?;
    let used: Option<i32> = sqlx::query_scalar(queries::LOCATION_HAS_DEVICES)
        .bind(company)
        .bind(&location)
        .fetch_optional(&mut *tx)
        .await?;
    if used.is_some() {
        return Err(Error::new(409, "LOCATION_NOT_EMPTY"));
    }
    sqlx::query(queries::LOCATION_DELETE)
        .bind(company)
        .bind(&location)
        .execute(&mut *tx)
        .await?;
    mutation_after(&mut tx, company, previous, before_options, before_summary).await?;
    tx.commit().await?;
    Ok(Outcome::Empty {
        code: 204,
        replayed: ReplayStatus::Original,
    })
}

pub(crate) async fn create_device(
    app: App,
    company: String,
    context: RequestContext,
    data: Result<Value>,
) -> Result<Outcome> {
    let company = events::company(&company)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    authorize(&mut tx, &who, company, DevicesCreate).await?;
    let key = idempotency_key(&context)?;
    let input = parse_device(&data?)?;
    let hash = request_hash(
        DEVICES_CREATE_ENDPOINT,
        company,
        &json!({
            "location_id": &input.location_id,
            "external_id": &input.external_id,
            "name": &input.name,
        }),
    )?;
    lock_key(&mut tx, who.sub, company, DEVICES_CREATE_ENDPOINT, &key).await?;
    if let Some((code, dto)) = saved(
        &mut tx,
        (who.sub, company, DEVICES_CREATE_ENDPOINT, &key),
        &hash,
    )
    .await?
    {
        tx.commit().await?;
        return Ok(events::response(code, dto, ReplayStatus::Replayed));
    }
    let (previous, before_options, before_summary) = mutation_before(&mut tx, company).await?;
    if !location_exists(&mut tx, company, &input.location_id).await? {
        return Err(Error::missing());
    }
    let duplicate: Option<i32> = sqlx::query_scalar(queries::DEVICE_EXTERNAL_ID_EXISTS)
        .bind(company)
        .bind(&input.location_id)
        .bind(&input.external_id)
        .fetch_optional(&mut *tx)
        .await?;
    if duplicate.is_some() {
        return Err(Error::new(409, "DUPLICATE_DEVICE"));
    }
    let id = format!("dev_{}", Uuid::new_v4().simple());
    set_audit_actor(&mut tx, who.sub).await?;
    sqlx::query(queries::DEVICE_INSERT)
        .bind(company)
        .bind(&id)
        .bind(&input.name)
        .bind(&input.location_id)
        .bind(&input.external_id)
        .execute(&mut *tx)
        .await?;
    let dto = json!({
        "id": id,
        "location_id": input.location_id,
        "external_id": input.external_id,
        "name": input.name,
        "status": "UNKNOWN",
    });
    mutation_after(&mut tx, company, previous, before_options, before_summary).await?;
    save(
        &mut tx,
        (who.sub, company, DEVICES_CREATE_ENDPOINT, &key),
        &hash,
        201,
        &dto,
    )
    .await?;
    tx.commit().await?;
    Ok(events::response(201, dto, ReplayStatus::Original))
}

pub(crate) async fn update_device(
    app: App,
    (company, device): (String, String),
    context: RequestContext,
    data: Result<Value>,
) -> Result<Outcome> {
    let company = events::company(&company)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    authorize(&mut tx, &who, company, DevicesUpdate).await?;
    let input = parse_device(&data?)?;
    let (previous, before_options, before_summary) = mutation_before(&mut tx, company).await?;
    let old = lock_device(&mut tx, company, &device).await?;
    if !location_exists(&mut tx, company, &input.location_id).await? {
        return Err(Error::missing());
    }
    let duplicate: Option<i32> = sqlx::query_scalar(queries::DEVICE_EXTERNAL_ID_EXISTS_OTHER)
        .bind(company)
        .bind(&input.location_id)
        .bind(&input.external_id)
        .bind(&device)
        .fetch_optional(&mut *tx)
        .await?;
    if duplicate.is_some() {
        return Err(Error::new(409, "DUPLICATE_DEVICE"));
    }
    set_audit_actor(&mut tx, who.sub).await?;
    sqlx::query(queries::DEVICE_UPDATE)
        .bind(company)
        .bind(&device)
        .bind(&input.location_id)
        .bind(&input.external_id)
        .bind(&input.name)
        .execute(&mut *tx)
        .await?;
    let updated = DeviceRow {
        id: device,
        location_id: input.location_id,
        external_id: input.external_id,
        name: input.name,
        health: old.health,
    };
    let dto = updated.to_json();
    mutation_after(&mut tx, company, previous, before_options, before_summary).await?;
    tx.commit().await?;
    Ok(Outcome::Json(dto))
}

pub(crate) async fn delete_device(
    app: App,
    (company, device): (String, String),
    context: RequestContext,
) -> Result<Outcome> {
    let company = events::company(&company)?;
    let who = context.identity;
    let mut tx = app.pool.begin().await?;
    authorize(&mut tx, &who, company, DevicesDelete).await?;
    let (previous, before_options, before_summary) = mutation_before(&mut tx, company).await?;
    lock_device(&mut tx, company, &device).await?;
    let in_use: Option<i32> = sqlx::query_scalar(queries::DEVICE_HAS_OPERATIONS)
        .bind(company)
        .bind(&device)
        .fetch_optional(&mut *tx)
        .await?;
    if in_use.is_some() {
        return Err(Error::new(409, "DEVICE_IN_USE"));
    }
    set_audit_actor(&mut tx, who.sub).await?;
    sqlx::query(queries::DEVICE_DELETE)
        .bind(company)
        .bind(&device)
        .execute(&mut *tx)
        .await?;
    mutation_after(&mut tx, company, previous, before_options, before_summary).await?;
    tx.commit().await?;
    Ok(Outcome::Empty {
        code: 204,
        replayed: ReplayStatus::Original,
    })
}
